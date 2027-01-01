//! Helpers purs / persistance meta du runtime provider : troncature,
//! digest de transcript, contexte de handoff, reprise de session persistée.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use rucher_protocol::{Message, MessageRole, Run, RunId, ThreadId, Usage};
use rucher_providers::ProviderSession;
use rucher_store::Store;
use serde::Serialize;
use tracing::warn;

use super::{ActiveRun, SessionKey};

/// Taille maximale (octets) du transcript cumulé injecté sans reprise.
/// Transcript cumulé des tours précédents, réinjecté dans une session neuve
/// quand le provider ne permet pas la reprise de conversation.
pub(super) const MAX_TRANSCRIPT_DIGEST_BYTES: usize = 24 * 1024;

/// Persiste la meta `provider_session:<thread>` (provider, reprise, agent).
pub(super) async fn persist_provider_session(
    store: &Store,
    thread_id: ThreadId,
    provider_id: &str,
    resume_id: &str,
    agent_id: Option<&str>,
) {
    let payload = serde_json::json!({
        "providerId": provider_id,
        "resumeId": resume_id,
        "agentId": agent_id,
    })
    .to_string();
    let _ = store
        .set_meta(format!("provider_session:{thread_id}"), payload)
        .await;
}

/// Persiste une valeur sérialisée en meta de thread (plan/commandes provider) ;
/// un échec est journalisé en avertissement sans interrompre le tour.
pub(super) async fn persist_thread_meta<T: Serialize>(store: &Store, key: &str, value: &T) {
    match serde_json::to_string(value) {
        Ok(serialized) => {
            if let Err(err) = store.set_meta(key.to_owned(), serialized).await {
                warn!(%key, error = %err, "persist meta thread échoué");
            }
        }
        Err(err) => warn!(%key, error = %err, "sérialisation meta thread échouée"),
    }
}

/// Retire l'entrée du run des sessions actives si elle nous appartient encore.
pub(super) fn cleanup_run(
    sessions: &Arc<Mutex<HashMap<SessionKey, Arc<ActiveRun>>>>,
    active: &Arc<ActiveRun>,
    thread_id: ThreadId,
    run_id: RunId,
) {
    let key = (thread_id, run_id);
    {
        let mut map = crate::lock_mutex(sessions);
        if map
            .get(&key)
            .is_some_and(|existing| Arc::ptr_eq(existing, active))
        {
            map.remove(&key);
        }
    }
    *crate::lock_mutex(&active.current) = None;
}

/// Vide `current` si la session courante est encore celle du tour terminé.
pub(super) fn clear_current(active: &ActiveRun, session: &Arc<dyn ProviderSession>) {
    let mut current = crate::lock_mutex(&active.current);
    if current
        .as_ref()
        .is_some_and(|existing| Arc::ptr_eq(existing, session))
    {
        *current = None;
    }
}

pub(super) fn add_usage(total: &mut Option<Usage>, usage: Option<Usage>) {
    if let Some(usage) = usage {
        *total = Some(match *total {
            Some(current) => Usage {
                input_tokens: current.input_tokens.saturating_add(usage.input_tokens),
                output_tokens: current.output_tokens.saturating_add(usage.output_tokens),
            },
            None => usage,
        });
    }
}

/// Ajoute une section au transcript cumulé, borné à `MAX_TRANSCRIPT_DIGEST_BYTES`
/// (les passages les plus récents sont conservés).
pub(super) fn append_to_digest(digest: &mut String, addition: &str) {
    if addition.is_empty() {
        return;
    }
    if !digest.is_empty() && !digest.ends_with('\n') {
        digest.push('\n');
    }
    digest.push_str(addition);
    if digest.len() > MAX_TRANSCRIPT_DIGEST_BYTES {
        let mut cut = digest.len() - MAX_TRANSCRIPT_DIGEST_BYTES;
        while cut < digest.len() && !digest.is_char_boundary(cut) {
            cut += 1;
        }
        digest.drain(..cut);
    }
}

/// Tronque à `max_bytes` octets (frontière UTF-8) avec marqueur de troncature.
pub(super) fn truncate_with_marker(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    const MARKER: &str = "\n[... tronqué]";
    let mut end = max_bytes.saturating_sub(MARKER.len()).min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{}", &text[..end], MARKER)
}

/// Aperçu une ligne d'au plus `max_chars` caractères (résumés de sous-agents).
pub(super) fn preview(text: &str, max_chars: usize) -> String {
    let one_line: String = text
        .chars()
        .take(max_chars)
        .map(|ch| if ch == '\n' || ch == '\r' { ' ' } else { ch })
        .collect();
    one_line.trim().to_owned()
}

/// Identifiant de conversation provider persisté pour un thread (meta
/// `provider_session:<thread>`), s'il appartient bien au provider demandé.
pub(crate) async fn stored_resume_id(
    store: &Store,
    thread_id: ThreadId,
    provider_id: &str,
) -> Option<String> {
    let stored = store
        .get_meta(format!("provider_session:{thread_id}"))
        .await
        .ok()
        .flatten()?;
    let value = serde_json::from_str::<serde_json::Value>(&stored).ok()?;
    if value.get("providerId").and_then(|id| id.as_str()) != Some(provider_id) {
        return None;
    }
    value
        .get("resumeId")
        .and_then(|id| id.as_str())
        .map(str::to_owned)
}

/// Taille maximale (en octets) du contexte de handoff injecté au provider.
pub(super) const HANDOFF_MAX_BYTES: usize = 12_000;

/// Tronque `text` à `max_bytes` sans jamais couper un caractère UTF-8.
pub(super) fn truncate_on_char_boundary(text: &mut String, max_bytes: usize) {
    if text.len() <= max_bytes {
        return;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
}

/// Messages antérieurs au run `run_id` : seuls les runs déjà créés avant lui
/// (ou hérités sans run, ex. fork) entrent dans le contexte de handoff ; les
/// tours encore en file derrière `run_id` ne doivent pas fuiter.
pub(super) fn prior_messages_for_handoff<'a>(
    messages: &'a [Message],
    runs: &[Run],
    run_id: RunId,
) -> Vec<&'a Message> {
    let mut prior_run_ids = HashSet::new();
    for run in runs {
        if run.id == run_id {
            break;
        }
        prior_run_ids.insert(run.id);
    }
    messages
        .iter()
        .filter(|message| match message.run_id {
            Some(id) => prior_run_ids.contains(&id),
            None => true,
        })
        .collect()
}

/// Contexte borné des derniers messages, injecté quand aucune session provider
/// n'est reprenable (changement de provider, fork, provider sans reprise).
///
/// Accumule les messages du plus récent au plus ancien dans le budget, puis
/// rétablit l'ordre chronologique : les messages les plus récents et la
/// balise de fin ne sont jamais tronqués au profit des plus anciens.
pub(super) fn handoff_context(prior_messages: &[&rucher_protocol::Message]) -> String {
    const HEADER: &str = "[Contexte des messages précédents]\n";
    const FOOTER: &str = "[Fin du contexte]\n\n";
    let mut budget = HANDOFF_MAX_BYTES.saturating_sub(HEADER.len() + FOOTER.len());
    let mut lines: Vec<String> = Vec::new();
    for message in prior_messages.iter().rev().take(12) {
        if budget == 0 {
            break;
        }
        let role = match message.role {
            MessageRole::User => "Utilisateur",
            MessageRole::Assistant => "Assistant",
            MessageRole::System => "Système",
        };
        let snippet: String = message.content.chars().take(1200).collect();
        let mut line = format!("{role}: {snippet}\n");
        if line.len() > budget {
            truncate_on_char_boundary(&mut line, budget);
        }
        budget = budget.saturating_sub(line.len());
        if !line.is_empty() {
            lines.push(line);
        }
    }
    lines.reverse();
    let mut context = String::with_capacity(HANDOFF_MAX_BYTES);
    context.push_str(HEADER);
    for line in &lines {
        context.push_str(line);
    }
    context.push_str(FOOTER);
    context
}
