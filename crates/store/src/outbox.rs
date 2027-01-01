use std::fmt;

use rucher_core::Effect;
use rucher_protocol::{RestoreId, RunId, ThreadId};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::error::StoreError;

/// Nombre maximal de tentatives avant qu'un effet ne soit déclaré mort.
pub const MAX_OUTBOX_ATTEMPTS: u32 = 5;
const BACKOFF_BASE_MS: i64 = 1_000;
const BACKOFF_MAX_MS: i64 = 60_000;

/// Voie d'exécution d'un effet : un provider bloqué ne retient pas les effets VCS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lane {
    Provider,
    Vcs,
}

impl Lane {
    pub const ALL: [Lane; 2] = [Lane::Provider, Lane::Vcs];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::Vcs => "vcs",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "provider" => Some(Self::Provider),
            "vcs" => Some(Self::Vcs),
            _ => None,
        }
    }
}

impl fmt::Display for Lane {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Voie associée à chaque type d'effet.
pub fn lane_for_effect(effect: &Effect) -> Lane {
    match effect {
        Effect::StartRun { .. } | Effect::CancelRun { .. } | Effect::RespondPermission { .. } => {
            Lane::Provider
        }
        Effect::CaptureCheckpoint { .. } | Effect::Rollback { .. } | Effect::Restore { .. } => {
            Lane::Vcs
        }
    }
}

/// Effet loué par un worker, prêt à être exécuté.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxItem {
    pub id: i64,
    pub lane: Lane,
    pub effect: Effect,
    /// Nombre de tentatives, incluant la location courante.
    pub attempts: u32,
    pub created_at: i64,
    pub available_at: i64,
    pub lease_until: i64,
}

/// Résultat d'un échec d'effet replacé dans l'outbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryOutcome {
    Requeued { available_at: i64, attempts: u32 },
    Dead { attempts: u32 },
}

/// Backoff exponentiel plafonné : 1 s, 2 s, 4 s, 8 s… jusqu'à 60 s.
pub fn outbox_backoff_ms(attempts: u32) -> i64 {
    let exponent = attempts.saturating_sub(1).min(10);
    BACKOFF_BASE_MS
        .saturating_mul(1_i64 << exponent)
        .min(BACKOFF_MAX_MS)
}

/// Ajoute les effets d'un commit dans l'outbox (dans l'ordre fourni).
pub(crate) fn enqueue_effects(
    tx: &Transaction<'_>,
    effects: &[Effect],
    now: i64,
) -> Result<(), StoreError> {
    for effect in effects {
        let thread_id = effect.thread_id().to_string();
        let lane = lane_for_effect(effect).as_str();
        let kind = effect.kind();
        let payload = serde_json::to_string(effect)?;
        tx.execute(
            "INSERT INTO outbox \
             (thread_id, lane, kind, payload, state, attempts, available_at, lease_until, \
              last_error, created_at) \
             VALUES (?1, ?2, ?3, ?4, 'pending', 0, ?5, NULL, NULL, ?5)",
            params![thread_id, lane, kind, payload, now],
        )?;
    }
    Ok(())
}

/// Réclame le plus ancien effet disponible de la voie `lane`.
///
/// Les baux expirés (`lease_until <= now`) sont d'abord remis en attente (ou
/// déclarés morts s'ils ont atteint `MAX_OUTBOX_ATTEMPTS`).
pub(crate) fn claim_outbox(
    conn: &mut Connection,
    lane: Lane,
    now: i64,
    lease_ms: i64,
) -> Result<Option<OutboxItem>, StoreError> {
    let tx = conn.transaction()?;
    // À vide (cas écrasant du polling), éviter un UPDATE systématique :
    // on ne touche aux baux expirés que s'il y en a réellement.
    let has_expired_lease: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM outbox WHERE state = 'leased' \
         AND lease_until IS NOT NULL AND lease_until <= ?1)",
        params![now],
        |row| row.get(0),
    )?;
    if has_expired_lease {
        tx.execute(
            "UPDATE outbox \
             SET state = CASE WHEN attempts >= ?1 THEN 'dead' ELSE 'pending' END, \
                 available_at = ?2, \
                 lease_until = NULL, \
                 last_error = COALESCE(last_error, 'lease expired') \
             WHERE state = 'leased' AND lease_until IS NOT NULL AND lease_until <= ?2",
            params![i64::from(MAX_OUTBOX_ATTEMPTS), now],
        )?;
    }

    let raw = tx
        .query_row(
            "SELECT id, lane, payload, attempts, created_at, available_at \
             FROM outbox \
             WHERE state = 'pending' AND lane = ?1 AND available_at <= ?2 \
             ORDER BY id \
             LIMIT 1",
            params![lane.as_str(), now],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            },
        )
        .optional()?;

    let Some((id, lane_name, payload, attempts, created_at, available_at)) = raw else {
        tx.commit()?;
        return Ok(None);
    };

    let attempts = attempts.max(0);
    let new_attempts = attempts + 1;
    let lease_until = now.saturating_add(lease_ms);
    tx.execute(
        "UPDATE outbox SET state = 'leased', attempts = ?2, lease_until = ?3 \
         WHERE id = ?1 AND state = 'pending'",
        params![id, new_attempts, lease_until],
    )?;
    tx.commit()?;

    let lane = Lane::parse(&lane_name).ok_or_else(|| {
        StoreError::InvalidStoredValue(format!("invalid outbox lane: {lane_name}"))
    })?;
    let effect: Effect = serde_json::from_str(&payload)?;
    Ok(Some(OutboxItem {
        id,
        lane,
        effect,
        attempts: new_attempts as u32,
        created_at,
        available_at,
        lease_until,
    }))
}

/// Acquitte un effet loué : il passe à l'état `acked` et n'est plus jamais réclamé.
pub(crate) fn ack_outbox(conn: &Connection, id: i64) -> Result<(), StoreError> {
    let changed = conn.execute(
        "UPDATE outbox SET state = 'acked', lease_until = NULL \
         WHERE id = ?1 AND state = 'leased'",
        params![id],
    )?;
    if changed == 0 {
        return Err(StoreError::OutboxItemNotLeased(id));
    }
    Ok(())
}

/// Signale l'échec d'un effet loué : remise en attente avec backoff ou mort.
pub(crate) fn retry_outbox(
    conn: &Connection,
    id: i64,
    now: i64,
    error: &str,
) -> Result<RetryOutcome, StoreError> {
    let raw = conn
        .query_row(
            "SELECT attempts, state FROM outbox WHERE id = ?1",
            params![id],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?;
    let Some((attempts, state)) = raw else {
        return Err(StoreError::OutboxItemNotFound(id));
    };
    if state != "leased" {
        return Err(StoreError::OutboxItemNotLeased(id));
    }

    let attempts = attempts.max(0) as u32;
    if attempts >= MAX_OUTBOX_ATTEMPTS {
        conn.execute(
            "UPDATE outbox SET state = 'dead', lease_until = NULL, last_error = ?2 \
             WHERE id = ?1",
            params![id, error],
        )?;
        return Ok(RetryOutcome::Dead { attempts });
    }

    let available_at = now.saturating_add(outbox_backoff_ms(attempts));
    conn.execute(
        "UPDATE outbox SET state = 'pending', available_at = ?2, lease_until = NULL, \
         last_error = ?3 WHERE id = ?1",
        params![id, available_at, error],
    )?;
    Ok(RetryOutcome::Requeued {
        available_at,
        attempts,
    })
}

/// Supprime les effets terminés (acquittés ou morts) pour borner la table outbox.
pub(crate) fn purge_finished(conn: &Connection) -> Result<usize, StoreError> {
    let changed = conn.execute("DELETE FROM outbox WHERE state IN ('acked', 'dead')", [])?;
    Ok(changed)
}

/// Au démarrage : retire de la circulation les effets loués par un process mort.
///
/// Ils passent à l'état `dead` et ne sont jamais rejoués.
pub(crate) fn discard_leased_outbox(conn: &Connection) -> Result<usize, StoreError> {
    let changed = conn.execute(
        "UPDATE outbox SET state = 'dead', lease_until = NULL, \
         last_error = 'discarded after restart' WHERE state = 'leased'",
        [],
    )?;
    Ok(changed)
}

/// Au démarrage : retire les effets encore en attente d'un run interrompu.
pub(crate) fn discard_run_effects(
    conn: &Connection,
    thread_id: ThreadId,
    run_id: RunId,
) -> Result<usize, StoreError> {
    let pending: Vec<(i64, String)> = {
        let mut stmt = conn.prepare_cached(
            "SELECT id, payload FROM outbox WHERE state = 'pending' AND thread_id = ?1",
        )?;
        let rows = stmt.query_map(params![thread_id.to_string()], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    let mut discarded = 0;
    for (id, payload) in pending {
        let Ok(effect) = serde_json::from_str::<Effect>(&payload) else {
            continue;
        };
        if effect.run_id() != run_id {
            continue;
        }
        discarded += conn.execute(
            "UPDATE outbox SET state = 'dead', last_error = 'discarded: run interrupted' \
             WHERE id = ?1 AND state = 'pending'",
            params![id],
        )?;
    }
    Ok(discarded)
}

/// Au démarrage : retire les effets de restauration encore en attente d'une
/// restauration interrompue (jamais rejoués ; le domaine est intact car la
/// troncature n'a pas été commitée).
pub(crate) fn discard_restore_effects(
    conn: &Connection,
    thread_id: ThreadId,
    restore_id: RestoreId,
) -> Result<usize, StoreError> {
    let pending: Vec<i64> = {
        let mut stmt = conn.prepare_cached(
            "SELECT id FROM outbox WHERE state IN ('pending', 'leased') AND thread_id = ?1",
        )?;
        let rows = stmt.query_map(params![thread_id.to_string()], |row| row.get::<_, i64>(0))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    let mut discarded = 0;
    for id in pending {
        let payload: String = conn.query_row(
            "SELECT payload FROM outbox WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )?;
        let Ok(effect) = serde_json::from_str::<Effect>(&payload) else {
            continue;
        };
        if !matches!(effect, Effect::Restore { restore_id: id_restore, .. } if id_restore == restore_id)
        {
            continue;
        }
        discarded += conn.execute(
            "UPDATE outbox SET state = 'dead', lease_until = NULL, \
             last_error = 'discarded: restore interrupted by restart' \
             WHERE id = ?1 AND state IN ('pending', 'leased')",
            params![id],
        )?;
    }
    Ok(discarded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_grows_then_caps() {
        assert_eq!(outbox_backoff_ms(1), 1_000);
        assert_eq!(outbox_backoff_ms(2), 2_000);
        assert_eq!(outbox_backoff_ms(3), 4_000);
        assert_eq!(outbox_backoff_ms(4), 8_000);
        assert_eq!(outbox_backoff_ms(7), 60_000);
        assert_eq!(outbox_backoff_ms(50), 60_000);
    }

    #[test]
    fn lane_round_trips() {
        for lane in Lane::ALL {
            assert_eq!(Lane::parse(lane.as_str()), Some(lane));
        }
        assert_eq!(Lane::parse("other"), None);
    }
}
