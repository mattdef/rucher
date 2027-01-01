use std::collections::VecDeque;
use std::fmt::Display;
use std::str::FromStr;

use rucher_core::{Effect, Event, PendingRestore, ThreadConfig, ThreadLifecycle, ThreadState};
use rucher_protocol::{
    ActivityEntry, ActivityKind, Checkpoint, CheckpointId, Message, MessageRole, PermissionId,
    PermissionRequest, Project, ProjectId, QueuedTurn, Run, RunId, RunStatus, RuntimeMode,
    SearchHit, SearchHitKind, SubagentInfo, SubagentStatus, ThreadDetail, ThreadId,
    ThreadSearchResult, ThreadStatus, ThreadSummary, Usage, WorktreeInfo,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::Serialize;
use serde::de::{DeserializeOwned, value::StrDeserializer};
use serde_json::Value;

use crate::error::StoreError;

mod activity;
mod load;

pub(crate) use activity::*;
pub(crate) use load::*;

/// Lot atomique : événements de domaine, projections et effets outbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitBatch {
    pub thread_id: ThreadId,
    /// Horodatage (ms UTC) utilisé pour `available_at`/`created_at` des effets.
    pub now: i64,
    pub events: Vec<Event>,
    pub effects: Vec<Effect>,
    /// Clés `meta` à supprimer dans la même transaction (ex. invalidation
    /// `provider_session:<thread>` sur restauration Handoff terminée).
    pub meta_deletes: Vec<String>,
}

impl CommitBatch {
    pub fn new(thread_id: ThreadId, now: i64) -> Self {
        Self {
            thread_id,
            now,
            events: Vec::new(),
            effects: Vec::new(),
            meta_deletes: Vec::new(),
        }
    }

    pub fn with_events(mut self, events: Vec<Event>) -> Self {
        self.events = events;
        self
    }

    pub fn with_effects(mut self, effects: Vec<Effect>) -> Self {
        self.effects = effects;
        self
    }

    pub fn with_meta_deletes(mut self, keys: Vec<String>) -> Self {
        self.meta_deletes = keys;
        self
    }
}

/// Nouvelle entrée d'activité à persister (l'id est attribué par SQLite).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewActivity {
    pub thread_id: Option<ThreadId>,
    pub run_id: Option<RunId>,
    pub kind: ActivityKind,
    pub message: String,
    pub created_at: i64,
}

/// Snapshot complet des projections, utilisé au démarrage et par les clients.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Projections {
    pub projects: Vec<Project>,
    pub threads: Vec<ThreadDetail>,
    pub activity: Vec<ActivityEntry>,
}

/// Métadonnées d'atelier d'un thread, lues dans la seule table `threads`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadWorkspaceInfo {
    pub project_id: ProjectId,
    pub worktree_path: Option<String>,
    pub pending_restore: bool,
    pub archived: bool,
}

/// Métadonnées Git d'un thread, lues dans la seule table `threads`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadGitInfo {
    pub project_id: ProjectId,
    pub worktree: Option<WorktreeInfo>,
    pub pending_restore: bool,
    pub archived: bool,
}

/// Métadonnées minimales pour décider d'un envoi sur un thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadSendInfo {
    pub project_id: ProjectId,
    pub title: String,
    pub has_user_message: bool,
}

pub(crate) fn enum_to_db<T: Serialize>(value: &T) -> Result<String, StoreError> {
    match serde_json::to_value(value)? {
        Value::String(text) => Ok(text),
        other => Err(StoreError::InvalidStoredValue(format!(
            "expected enum string, got {other}"
        ))),
    }
}

pub(crate) fn enum_from_db<T: DeserializeOwned>(value: &str) -> Result<T, StoreError> {
    // Désérialisation directe de la chaîne stockée, sans allocation d'un
    // `serde_json::Value::String` intermédiaire.
    let deserializer = StrDeserializer::<serde_json::Error>::new(value);
    T::deserialize(deserializer)
        .map_err(|err| StoreError::InvalidStoredValue(format!("invalid enum '{value}': {err}")))
}

fn parse_id<T>(value: &str) -> Result<T, StoreError>
where
    T: FromStr,
    T::Err: Display,
{
    value
        .parse::<T>()
        .map_err(|err| StoreError::InvalidStoredValue(format!("invalid id '{value}': {err}")))
}

fn usage_cols(usage: Option<Usage>) -> (Option<i64>, Option<i64>) {
    match usage {
        Some(usage) => (
            Some(usage.input_tokens.min(i64::MAX as u64) as i64),
            Some(usage.output_tokens.min(i64::MAX as u64) as i64),
        ),
        None => (None, None),
    }
}

fn read_usage(input: Option<i64>, output: Option<i64>) -> Option<Usage> {
    match (input, output) {
        (Some(input_tokens), Some(output_tokens)) => Some(Usage {
            input_tokens: input_tokens.max(0) as u64,
            output_tokens: output_tokens.max(0) as u64,
        }),
        _ => None,
    }
}

fn role_rank(role: MessageRole) -> u8 {
    match role {
        MessageRole::User => 0,
        MessageRole::Assistant => 1,
        MessageRole::System => 2,
    }
}

// --- Écriture des projections (dans la transaction de commit) --------------

pub(crate) fn apply_event(
    tx: &Transaction<'_>,
    thread_id: ThreadId,
    event: &Event,
) -> Result<(), StoreError> {
    match event {
        Event::ThreadCreated {
            thread_id,
            config,
            created_at,
        } => insert_thread(tx, *thread_id, config, *created_at)?,
        Event::ThreadUpdated {
            title,
            provider_id,
            model_id,
            model_variant,
            agent_id,
            runtime_mode,
            at,
        } => {
            let mode = enum_to_db(runtime_mode)?;
            let changed = tx.execute(
                "UPDATE threads SET title = ?2, provider_id = ?3, model_id = ?4, \
                 model_variant = ?5, agent_id = ?6, runtime_mode = ?7, updated_at = MAX(updated_at, ?8) \
                 WHERE id = ?1",
                params![
                    thread_id.to_string(),
                    title,
                    provider_id,
                    model_id,
                    model_variant,
                    agent_id,
                    mode,
                    at
                ],
            )?;
            if changed == 0 {
                return Err(StoreError::ThreadNotFound(thread_id));
            }
        }
        Event::ThreadOrganized {
            title,
            pinned,
            settled,
            snoozed_until,
            clear_snooze,
            last_read_at,
            at,
        } => {
            let changed = tx.execute(
                "UPDATE threads SET \
                 title = COALESCE(?2, title), \
                 pinned = COALESCE(?3, pinned), \
                 settled = COALESCE(?4, settled), \
                 snoozed_until = CASE WHEN ?5 THEN NULL ELSE COALESCE(?6, snoozed_until) END, \
                 last_read_at = COALESCE(?7, last_read_at), \
                 unread = CASE WHEN ?7 IS NOT NULL THEN 0 ELSE unread END, \
                 updated_at = MAX(updated_at, ?8) \
                 WHERE id = ?1",
                params![
                    thread_id.to_string(),
                    title,
                    pinned.map(i64::from),
                    settled.map(i64::from),
                    i64::from(*clear_snooze),
                    snoozed_until,
                    last_read_at,
                    at
                ],
            )?;
            if changed == 0 {
                return Err(StoreError::ThreadNotFound(thread_id));
            }
        }
        Event::ThreadArchived { at } => {
            let changed = tx.execute(
                "UPDATE threads SET archived = 1, updated_at = MAX(updated_at, ?2) WHERE id = ?1",
                params![thread_id.to_string(), at],
            )?;
            if changed == 0 {
                return Err(StoreError::ThreadNotFound(thread_id));
            }
        }
        Event::ThreadUnarchived { at } => {
            let changed = tx.execute(
                "UPDATE threads SET archived = 0, settled = 0, updated_at = MAX(updated_at, ?2) WHERE id = ?1",
                params![thread_id.to_string(), at],
            )?;
            if changed == 0 {
                return Err(StoreError::ThreadNotFound(thread_id));
            }
        }
        Event::MessageAdded { message } => {
            insert_message(tx, message)?;
            let changed = tx.execute(
                "UPDATE threads SET updated_at = MAX(updated_at, ?2), unread = 1 WHERE id = ?1",
                params![thread_id.to_string(), message.created_at],
            )?;
            if changed == 0 {
                return Err(StoreError::ThreadNotFound(thread_id));
            }
        }
        Event::TurnQueued { run } => {
            insert_run(tx, run)?;
            touch_thread(tx, thread_id, run.created_at)?;
        }
        Event::QueuedTurnEdited {
            run_id,
            content,
            at,
        } => {
            let role = enum_to_db(&MessageRole::User)?;
            tx.execute(
                "UPDATE messages SET content = ?2 WHERE run_id = ?1 AND role = ?3",
                params![run_id.to_string(), content, role],
            )?;
            touch_thread(tx, thread_id, *at)?;
        }
        Event::QueuedTurnRemoved { run_id, at, .. } => {
            tx.execute(
                "DELETE FROM messages WHERE run_id = ?1",
                params![run_id.to_string()],
            )?;
            tx.execute(
                "DELETE FROM runs WHERE id = ?1",
                params![run_id.to_string()],
            )?;
            touch_thread(tx, thread_id, *at)?;
        }
        Event::QueuedTurnPromoted { run_id, at, .. } => {
            let changed = tx.execute(
                "UPDATE runs SET queue_position = COALESCE((SELECT MIN(queue_position) FROM runs WHERE thread_id = ?2), 0) - 1 WHERE id = ?1",
                params![run_id.to_string(), thread_id.to_string()],
            )?;
            if changed == 0 {
                return Err(StoreError::RunNotFound(*run_id));
            }
            touch_thread(tx, thread_id, *at)?;
        }
        Event::ThreadRewound {
            thread_id,
            from_message_id,
            at,
        } => {
            let target = tx
                .query_row(
                    "SELECT rowid, run_id, created_at FROM messages WHERE id = ?1 AND thread_id = ?2",
                    params![from_message_id.to_string(), thread_id.to_string()],
                    |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, i64>(2)?,
                        ))
                    },
                )
                .optional()?;
            if let Some((rowid, run_id, created_at)) = target {
                if let Some(run_id) = run_id {
                    let run_created: Option<i64> = tx
                        .query_row(
                            "SELECT created_at FROM runs WHERE id = ?1",
                            params![run_id],
                            |row| row.get(0),
                        )
                        .optional()?;
                    let cutoff = run_created.unwrap_or(created_at);
                    // `parent_run_id` n'a pas de FK : supprimer aussi les
                    // sous-agents des runs effacés par le rewind.
                    tx.execute(
                        "DELETE FROM subagents WHERE thread_id = ?1 AND parent_run_id IN \
                         (SELECT id FROM runs WHERE thread_id = ?1 AND created_at >= ?2)",
                        params![thread_id.to_string(), cutoff],
                    )?;
                    tx.execute(
                        "DELETE FROM runs WHERE thread_id = ?1 AND created_at >= ?2",
                        params![thread_id.to_string(), cutoff],
                    )?;
                }
                tx.execute(
                    "DELETE FROM messages WHERE thread_id = ?1 AND rowid >= ?2",
                    params![thread_id.to_string(), rowid],
                )?;
            }
            touch_thread(tx, *thread_id, *at)?;
        }
        Event::RunPromoted { run_id, at, .. } => {
            let changed = tx.execute(
                "UPDATE threads SET active_run_id = ?2, updated_at = MAX(updated_at, ?3) \
                 WHERE id = ?1",
                params![thread_id.to_string(), run_id.to_string(), at],
            )?;
            if changed == 0 {
                return Err(StoreError::ThreadNotFound(thread_id));
            }
        }
        Event::RunStarted { run_id, started_at } => {
            let status = enum_to_db(&RunStatus::Running)?;
            tx.execute(
                "UPDATE runs SET status = ?2, started_at = ?3 WHERE id = ?1",
                params![run_id.to_string(), status, started_at],
            )?;
            touch_thread(tx, thread_id, *started_at)?;
        }
        Event::PermissionRequested { permission } => {
            tx.execute(
                "INSERT INTO permissions (id, thread_id, run_id, tool, detail, risk, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    permission.id.to_string(),
                    permission.thread_id.to_string(),
                    permission.run_id.to_string(),
                    permission.tool,
                    permission.detail,
                    permission.risk,
                    permission.created_at,
                ],
            )?;
            let status = enum_to_db(&RunStatus::WaitingPermission)?;
            tx.execute(
                "UPDATE runs SET status = ?2 WHERE id = ?1",
                params![permission.run_id.to_string(), status],
            )?;
            touch_thread(tx, thread_id, permission.created_at)?;
        }
        Event::PermissionResolved {
            run_id,
            permission_id,
            resolved_at,
            ..
        } => {
            tx.execute(
                "DELETE FROM permissions WHERE id = ?1",
                params![permission_id.to_string()],
            )?;
            let remaining: i64 = tx.query_row(
                "SELECT COUNT(*) FROM permissions WHERE run_id = ?1",
                params![run_id.to_string()],
                |row| row.get(0),
            )?;
            if remaining == 0 {
                let running = enum_to_db(&RunStatus::Running)?;
                let waiting = enum_to_db(&RunStatus::WaitingPermission)?;
                tx.execute(
                    "UPDATE runs SET status = ?2 WHERE id = ?1 AND status = ?3",
                    params![run_id.to_string(), running, waiting],
                )?;
            }
            touch_thread(tx, thread_id, *resolved_at)?;
        }
        Event::RunCompleted {
            run_id,
            message,
            usage,
            finished_at,
            ..
        } => {
            let status = enum_to_db(&RunStatus::Completed)?;
            let (usage_input, usage_output) = usage_cols(*usage);
            tx.execute(
                "UPDATE runs SET status = ?2, error = NULL, usage_input = ?3, \
                 usage_output = ?4, finished_at = ?5 WHERE id = ?1",
                params![
                    run_id.to_string(),
                    status,
                    usage_input,
                    usage_output,
                    finished_at
                ],
            )?;
            clear_active_run(tx, thread_id, *run_id, *finished_at)?;
            clear_permissions(tx, *run_id)?;
            if let Some(message) = message {
                insert_message(tx, message)?;
            }
        }
        Event::RunFailed {
            run_id,
            error,
            finished_at,
            ..
        } => {
            let status = enum_to_db(&RunStatus::Failed)?;
            tx.execute(
                "UPDATE runs SET status = ?2, error = ?3, finished_at = ?4 WHERE id = ?1",
                params![run_id.to_string(), status, error, finished_at],
            )?;
            clear_active_run(tx, thread_id, *run_id, *finished_at)?;
            clear_permissions(tx, *run_id)?;
        }
        Event::RunCancelled {
            run_id,
            finished_at,
            ..
        } => {
            let status = enum_to_db(&RunStatus::Cancelled)?;
            tx.execute(
                "UPDATE runs SET status = ?2, finished_at = ?3 WHERE id = ?1",
                params![run_id.to_string(), status, finished_at],
            )?;
            clear_active_run(tx, thread_id, *run_id, *finished_at)?;
            clear_permissions(tx, *run_id)?;
        }
        Event::RunInterrupted {
            run_id,
            finished_at,
            ..
        } => {
            let status = enum_to_db(&RunStatus::Interrupted)?;
            tx.execute(
                "UPDATE runs SET status = ?2, finished_at = ?3 WHERE id = ?1",
                params![run_id.to_string(), status, finished_at],
            )?;
            clear_active_run(tx, thread_id, *run_id, *finished_at)?;
            clear_permissions(tx, *run_id)?;
        }
        Event::CheckpointRecorded { checkpoint } => {
            tx.execute(
                "INSERT INTO checkpoints \
                 (id, thread_id, run_id, git_ref, commit_hash, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    checkpoint.id.to_string(),
                    checkpoint.thread_id.to_string(),
                    checkpoint.run_id.to_string(),
                    checkpoint.git_ref,
                    checkpoint.commit,
                    checkpoint.created_at,
                ],
            )?;
            touch_thread(tx, thread_id, checkpoint.created_at)?;
        }
        Event::RollbackRequested { .. } => {}
        // Restauration unifiée : parité stricte avec `ThreadState::apply`.
        // La demande persiste `pending_restore` sans tronquer ; l'achèvement
        // supprime exactement les identifiants portés par l'événement.
        Event::RestoreRequested {
            restore_id,
            checkpoint_id,
            run_ids,
            message_ids,
            strategy,
            restore_files,
            at,
            ..
        } => {
            let pending = PendingRestore {
                restore_id: *restore_id,
                checkpoint_id: *checkpoint_id,
                run_ids: run_ids.clone(),
                message_ids: message_ids.clone(),
                strategy: *strategy,
                restore_files: *restore_files,
            };
            let payload = serde_json::to_string(&pending)?;
            let changed = tx.execute(
                "UPDATE threads SET pending_restore = ?2, updated_at = MAX(updated_at, ?3) \
                 WHERE id = ?1",
                params![thread_id.to_string(), payload, at],
            )?;
            if changed == 0 {
                return Err(StoreError::ThreadNotFound(thread_id));
            }
        }
        Event::RestoreCompleted {
            restore_id,
            run_ids,
            message_ids,
            at,
            ..
        } => {
            // Parité stricte avec `ThreadState::apply` : une restauration
            // soldée qui n'est pas celle en attente est ignorée entièrement
            // (ni troncature, ni levée du pending d'une autre restauration).
            if pending_restore_matches(tx, thread_id, *restore_id)? {
                delete_ids_in(tx, "messages", message_ids)?;
                // Les checkpoints et permissions des runs supprimés partent
                // en cascade (FK ON DELETE CASCADE) ; les sous-agents n'ont
                // pas de FK sur le run parent : suppression explicite.
                for run_id in run_ids {
                    tx.execute(
                        "DELETE FROM subagents WHERE parent_run_id = ?1",
                        params![run_id.to_string()],
                    )?;
                    tx.execute(
                        "UPDATE threads SET active_run_id = NULL \
                         WHERE id = ?1 AND active_run_id = ?2",
                        params![thread_id.to_string(), run_id.to_string()],
                    )?;
                }
                delete_ids_in(tx, "runs", run_ids)?;
                let changed = tx.execute(
                    "UPDATE threads SET pending_restore = NULL, \
                     updated_at = MAX(updated_at, ?2) WHERE id = ?1",
                    params![thread_id.to_string(), at],
                )?;
                if changed == 0 {
                    return Err(StoreError::ThreadNotFound(thread_id));
                }
            }
        }
        Event::RestoreFailed { restore_id, at, .. } => {
            if pending_restore_matches(tx, thread_id, *restore_id)? {
                let changed = tx.execute(
                    "UPDATE threads SET pending_restore = NULL, \
                     updated_at = MAX(updated_at, ?2) WHERE id = ?1",
                    params![thread_id.to_string(), at],
                )?;
                if changed == 0 {
                    return Err(StoreError::ThreadNotFound(thread_id));
                }
            }
        }
    }
    Ok(())
}

/// Vrai si la restauration en attente du thread est celle-ci. Un payload
/// `pending_restore` corrompu remonte une erreur plutôt que d'être ignoré.
fn pending_restore_matches(
    tx: &Transaction<'_>,
    thread_id: ThreadId,
    restore_id: rucher_protocol::RestoreId,
) -> Result<bool, StoreError> {
    let raw: Option<Option<String>> = tx
        .query_row(
            "SELECT pending_restore FROM threads WHERE id = ?1",
            params![thread_id.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    match raw {
        None => Err(StoreError::ThreadNotFound(thread_id)),
        Some(None) => Ok(false),
        Some(Some(raw)) => {
            let pending: PendingRestore = serde_json::from_str(&raw)?;
            Ok(pending.restore_id == restore_id)
        }
    }
}

/// Supprime les lignes de `table` dont l'`id` est dans `ids` (jamais par
/// timestamp) ; `table` est une constante interne, jamais une entrée externe.
fn delete_ids_in<T>(tx: &Transaction<'_>, table: &str, ids: &[T]) -> Result<(), StoreError>
where
    T: std::fmt::Display,
{
    for chunk in ids.chunks(500) {
        if chunk.is_empty() {
            continue;
        }
        let placeholders = chunk.iter().map(|_| "?").collect::<Vec<_>>().join(", ");
        let values: Vec<String> = chunk.iter().map(ToString::to_string).collect();
        tx.execute(
            &format!("DELETE FROM {table} WHERE id IN ({placeholders})"),
            rusqlite::params_from_iter(values),
        )?;
    }
    Ok(())
}

fn insert_thread(
    tx: &Transaction<'_>,
    thread_id: ThreadId,
    config: &ThreadConfig,
    created_at: i64,
) -> Result<(), StoreError> {
    let runtime_mode = enum_to_db(&config.runtime_mode)?;
    let (worktree_path, branch) = match &config.worktree {
        Some(worktree) => (Some(worktree.path.as_str()), Some(worktree.branch.as_str())),
        None => (None, None),
    };
    tx.execute(
        "INSERT INTO threads \
         (id, project_id, title, provider_id, model_id, model_variant, agent_id, runtime_mode, \
          worktree_path, branch, conversation_rollback, active_run_id, archived, created_at, \
          updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL, 0, ?12, ?12)",
        params![
            thread_id.to_string(),
            config.project_id.to_string(),
            config.title,
            config.provider_id,
            config.model_id,
            config.model_variant,
            config.agent_id,
            runtime_mode,
            worktree_path,
            branch,
            i64::from(config.conversation_rollback),
            created_at,
        ],
    )?;
    Ok(())
}

fn insert_run(tx: &Transaction<'_>, run: &Run) -> Result<(), StoreError> {
    let status = enum_to_db(&run.status)?;
    let (usage_input, usage_output) = usage_cols(run.usage);
    let queue_position: i64 = tx.query_row(
        "SELECT COALESCE(MAX(queue_position), 0) + 1 FROM runs WHERE thread_id = ?1",
        params![run.thread_id.to_string()],
        |row| row.get(0),
    )?;
    tx.execute(
        "INSERT INTO runs \
         (id, thread_id, status, error, usage_input, usage_output, created_at, started_at, \
          finished_at, queue_position) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            run.id.to_string(),
            run.thread_id.to_string(),
            status,
            run.error,
            usage_input,
            usage_output,
            run.created_at,
            run.started_at,
            run.finished_at,
            queue_position,
        ],
    )?;
    Ok(())
}

fn insert_message(tx: &Transaction<'_>, message: &Message) -> Result<(), StoreError> {
    let role = enum_to_db(&message.role)?;
    let (usage_input, usage_output) = usage_cols(message.usage);
    let attachments = serde_json::to_string(&message.attachments)?;
    tx.execute(
        "INSERT INTO messages \
         (id, thread_id, run_id, role, content, usage_input, usage_output, created_at, attachments) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            message.id.to_string(),
            message.thread_id.to_string(),
            message.run_id.map(|id| id.to_string()),
            role,
            message.content,
            usage_input,
            usage_output,
            message.created_at,
            attachments,
        ],
    )?;
    Ok(())
}

fn touch_thread(tx: &Transaction<'_>, thread_id: ThreadId, at: i64) -> Result<(), StoreError> {
    let changed = tx.execute(
        "UPDATE threads SET updated_at = MAX(updated_at, ?2) WHERE id = ?1",
        params![thread_id.to_string(), at],
    )?;
    if changed == 0 {
        return Err(StoreError::ThreadNotFound(thread_id));
    }
    Ok(())
}

fn clear_active_run(
    tx: &Transaction<'_>,
    thread_id: ThreadId,
    run_id: RunId,
    at: i64,
) -> Result<(), StoreError> {
    let changed = tx.execute(
        "UPDATE threads SET active_run_id = CASE WHEN active_run_id = ?2 THEN NULL \
         ELSE active_run_id END, updated_at = MAX(updated_at, ?3) WHERE id = ?1",
        params![thread_id.to_string(), run_id.to_string(), at],
    )?;
    if changed == 0 {
        return Err(StoreError::ThreadNotFound(thread_id));
    }
    Ok(())
}

fn clear_permissions(tx: &Transaction<'_>, run_id: RunId) -> Result<(), StoreError> {
    tx.execute(
        "DELETE FROM permissions WHERE run_id = ?1",
        params![run_id.to_string()],
    )?;
    Ok(())
}

// --- Lecture des projections ------------------------------------------------

#[derive(Debug, Clone)]
struct ThreadRow {
    id: ThreadId,
    project_id: ProjectId,
    title: String,
    provider_id: String,
    model_id: String,
    model_variant: Option<String>,
    agent_id: Option<String>,
    runtime_mode: RuntimeMode,
    worktree_path: Option<String>,
    branch: Option<String>,
    conversation_rollback: bool,
    active_run_id: Option<RunId>,
    archived: bool,
    pinned: bool,
    settled: bool,
    snoozed_until: Option<i64>,
    last_read_at: Option<i64>,
    unread: bool,
    created_at: i64,
    updated_at: i64,
    pending_restore: Option<PendingRestore>,
}

impl ThreadRow {
    fn worktree(&self) -> Option<WorktreeInfo> {
        match (&self.worktree_path, &self.branch) {
            (Some(path), Some(branch)) => Some(WorktreeInfo {
                path: path.clone(),
                branch: branch.clone(),
            }),
            _ => None,
        }
    }
}

pub(crate) fn insert_project(conn: &Connection, project: &Project) -> Result<(), StoreError> {
    let exists = conn
        .query_row(
            "SELECT id FROM projects WHERE path = ?1",
            params![project.path],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    if exists.is_some() {
        return Err(StoreError::ProjectAlreadyExists(project.path.clone()));
    }
    conn.execute(
        "INSERT INTO projects (id, name, path, created_at, is_git) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            project.id.to_string(),
            project.name,
            project.path,
            project.created_at,
            i64::from(project.is_git)
        ],
    )?;
    Ok(())
}

pub(crate) fn find_project_by_path(
    conn: &Connection,
    path: &str,
) -> Result<Option<Project>, StoreError> {
    let raw = conn
        .query_row(
            "SELECT id, name, path, created_at, is_git FROM projects WHERE path = ?1",
            params![path],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            },
        )
        .optional()?;
    raw.map(|(id, name, path, created_at, is_git)| {
        Ok(Project {
            id: parse_id(&id)?,
            name,
            path,
            created_at,
            is_git: is_git != 0,
        })
    })
    .transpose()
}

pub(crate) fn get_project(
    conn: &Connection,
    project_id: ProjectId,
) -> Result<Option<Project>, StoreError> {
    let raw = conn
        .query_row(
            "SELECT id, name, path, created_at, is_git FROM projects WHERE id = ?1",
            params![project_id.to_string()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            },
        )
        .optional()?;
    raw.map(|(id, name, path, created_at, is_git)| {
        Ok(Project {
            id: parse_id(&id)?,
            name,
            path,
            created_at,
            is_git: is_git != 0,
        })
    })
    .transpose()
}

pub(crate) fn cancel_subagents(
    conn: &Connection,
    thread_id: ThreadId,
    parent_run_id: RunId,
) -> Result<Vec<SubagentInfo>, StoreError> {
    finish_running_subagents(conn, thread_id, parent_run_id, SubagentStatus::Cancelled)
}

/// Passe en `completed` les sous-agents encore actifs d'un run terminé.
pub(crate) fn complete_subagents(
    conn: &Connection,
    thread_id: ThreadId,
    parent_run_id: RunId,
) -> Result<Vec<SubagentInfo>, StoreError> {
    finish_running_subagents(conn, thread_id, parent_run_id, SubagentStatus::Completed)
}

fn finish_running_subagents(
    conn: &Connection,
    thread_id: ThreadId,
    parent_run_id: RunId,
    target: SubagentStatus,
) -> Result<Vec<SubagentInfo>, StoreError> {
    let running = enum_to_db(&SubagentStatus::Running)?;
    let target = enum_to_db(&target)?;
    // Lignes effectivement modifiées : capturées avant la mise à jour, pour
    // ne renvoyer (et donc notifier) que les sous-agents qui ont changé.
    let changed_ids: Vec<String> = {
        let mut stmt = conn.prepare_cached(
            "SELECT id FROM subagents WHERE thread_id = ?1 AND parent_run_id = ?2 AND status = ?3",
        )?;
        let rows = stmt.query_map(
            params![
                thread_id.to_string(),
                parent_run_id.to_string(),
                running.clone()
            ],
            |row| row.get::<_, String>(0),
        )?;
        rows.collect::<Result<_, _>>()?
    };
    if changed_ids.is_empty() {
        return Ok(Vec::new());
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0);
    conn.execute(
        "UPDATE subagents SET status = ?3, updated_at = MAX(updated_at, ?4) \
         WHERE thread_id = ?1 AND parent_run_id = ?2 AND status = ?5",
        params![
            thread_id.to_string(),
            parent_run_id.to_string(),
            target,
            now,
            running
        ],
    )?;
    let subagents = load_subagents(conn, thread_id)?;
    Ok(subagents
        .into_iter()
        .filter(|subagent| {
            subagent.parent_run_id == Some(parent_run_id)
                && changed_ids.iter().any(|id| id == &subagent.id)
        })
        .collect())
}
