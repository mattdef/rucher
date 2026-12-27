use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rucher_core::{Command, DomainError, Effect, Event};
use rucher_protocol::{
    ActivityEntry, ActivityKind, DeltaKind, Message, MessageId, MessageRole, Notification,
    NotificationMethod, PermissionDecision, PermissionId, ProjectId, Run, RunDelta, RunId,
    SubagentInfo, SubagentUpdated, ThreadId,
};
use rucher_providers::{ProviderEvent, ProviderRegistry, ProviderSession, StartSessionParams};
use rucher_store::{NewActivity, Store};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{debug, warn};

use crate::{EffectError, EffectExecutor, Orchestrator, OrchestratorError, now_ms};

type SessionKey = (ThreadId, RunId);

struct ActiveSession {
    session: Arc<dyn ProviderSession>,
    /// Correspondance identifiant de permission domaine → identifiant provider.
    permission_ids: Mutex<HashMap<PermissionId, String>>,
    stream_message_id: MessageId,
    event_task: Mutex<Option<JoinHandle<()>>>,
}

/// Exécuteur d'effets qui pilote les sessions providers et alimente l'orchestrateur.
///
/// Les effets VCS (`CaptureCheckpoint`, `Rollback`) sont ignorés ici : ils seront
/// traités par l'exécuteur VCS (sous-tâches 10 et 11).
pub struct ProviderRuntime {
    registry: Arc<ProviderRegistry>,
    orchestrator: Orchestrator,
    store: Store,
    sessions: Arc<Mutex<HashMap<SessionKey, Arc<ActiveSession>>>>,
}

impl ProviderRuntime {
    pub fn new(registry: Arc<ProviderRegistry>, orchestrator: Orchestrator, store: Store) -> Self {
        Self {
            registry,
            orchestrator,
            store,
            sessions: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Nombre de sessions actuellement actives (diagnostic/tests).
    pub fn active_sessions(&self) -> usize {
        crate::lock_mutex(&self.sessions).len()
    }

    async fn project_path(&self, project_id: ProjectId) -> Option<PathBuf> {
        self.store
            .get_project(project_id)
            .await
            .ok()
            .flatten()
            .map(|project| PathBuf::from(project.path))
    }

    async fn fail_run(&self, thread_id: ThreadId, run_id: RunId, message: String) {
        if let Err(err) = self
            .orchestrator
            .submit_internal(thread_id, Command::ProviderTurnFailed { run_id, message })
            .await
        {
            debug!(%thread_id, %run_id, error = %err, "ProviderTurnFailed ignoré (commande obsolète)");
        }
    }

    fn abort_session(&self, key: SessionKey) -> Option<Arc<ActiveSession>> {
        let active = crate::lock_mutex(&self.sessions).remove(&key)?;
        if let Some(handle) = crate::lock_mutex(&active.event_task).take() {
            handle.abort();
        }
        Some(active)
    }

    async fn start_run(&self, thread_id: ThreadId, run_id: RunId) -> Result<(), EffectError> {
        // Le run passe Running avant tout contact provider ; un Stop concurrent
        // rendra les commandes suivantes obsolètes sans effet.
        match self
            .orchestrator
            .submit_internal(thread_id, Command::RunStarted { run_id })
            .await
        {
            Ok(_) => {}
            Err(OrchestratorError::Domain(
                DomainError::RunNotFound(_)
                | DomainError::RunNotActive(_)
                | DomainError::ThreadArchived
                | DomainError::ThreadNotCreated,
            )) => return Ok(()),
            Err(err) => return Err(EffectError::new(err.to_string())),
        }

        let detail = match self.store.load_thread_detail(thread_id).await {
            Ok(Some(detail)) => detail,
            Ok(None) => return Ok(()),
            Err(err) => return Err(EffectError::new(format!("load thread: {err}"))),
        };
        if !detail.runs.iter().any(|run| run.id == run_id) {
            return Ok(());
        }
        let mut prompt = detail
            .messages
            .iter()
            .find(|message| message.run_id == Some(run_id) && message.role == MessageRole::User)
            .map(|message| {
                let mut content = message.content.clone();
                for attachment in &message.attachments {
                    content.push_str("\n\n");
                    match attachment {
                        rucher_protocol::MessageAttachment::File { path, label } => {
                            content.push_str(&format!(
                                "[Fichier joint: {}{}]",
                                path,
                                label
                                    .as_deref()
                                    .map(|l| format!(" ({l})"))
                                    .unwrap_or_default()
                            ));
                        }
                        rucher_protocol::MessageAttachment::Quote {
                            path,
                            start_line,
                            end_line,
                            snippet,
                            comment,
                        } => {
                            content.push_str(&format!(
                                "[Citation {path}:{start_line}-{end_line}]\n{snippet}{}",
                                comment
                                    .as_deref()
                                    .map(|c| format!("\nCommentaire: {c}"))
                                    .unwrap_or_default()
                            ));
                        }
                        rucher_protocol::MessageAttachment::Thread { thread_id, title } => {
                            content.push_str(&format!("[Thread référencé: {title} ({thread_id})]"));
                        }
                        rucher_protocol::MessageAttachment::Model {
                            provider_id,
                            model_id,
                        } => {
                            content
                                .push_str(&format!("[Modèle référencé: {provider_id}/{model_id}]"));
                        }
                        rucher_protocol::MessageAttachment::Project {
                            project_id,
                            name,
                            path,
                        } => {
                            content.push_str(&format!(
                                "[Projet référencé: {name} ({path}, {project_id})]"
                            ));
                        }
                        rucher_protocol::MessageAttachment::PullRequest { reference } => {
                            content.push_str(&format!("[Pull request: {reference}]"));
                        }
                    }
                }
                content
            })
            .unwrap_or_default();
        let prior_messages = prior_messages_for_handoff(&detail.messages, &detail.runs, run_id);
        let provider_id = detail.summary.provider_id.clone();
        let model_id = detail.summary.model_id.clone();
        let model_variant = detail.summary.model_variant.clone();
        let runtime_mode = detail.summary.runtime_mode;
        let project_id = detail.summary.project_id;
        let cwd = match &detail.summary.worktree {
            Some(worktree) => PathBuf::from(&worktree.path),
            None => self
                .project_path(project_id)
                .await
                .unwrap_or_else(|| PathBuf::from(".")),
        };

        let Some(provider) = self.registry.get(&provider_id) else {
            self.fail_run(
                thread_id,
                run_id,
                format!("provider inconnu: {provider_id}"),
            )
            .await;
            return Ok(());
        };
        let provider_info = provider.info();
        if !provider_info.available {
            self.fail_run(
                thread_id,
                run_id,
                format!("provider indisponible: {provider_id}"),
            )
            .await;
            return Ok(());
        }

        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let resume_key = format!("provider_session:{thread_id}");
        let stored_session = self
            .store
            .get_meta(resume_key.clone())
            .await
            .ok()
            .flatten()
            .and_then(|value| serde_json::from_str::<serde_json::Value>(&value).ok());
        let resume_id = if provider_info.capabilities.resume {
            stored_session.as_ref().and_then(|value| {
                let provider = value.get("providerId")?.as_str()?;
                let resume = value.get("resumeId")?.as_str()?;
                (provider == provider_id).then(|| resume.to_owned())
            })
        } else {
            None
        };
        // Handoff minimal quand aucune session provider n'est reprenable (changement de
        // provider, fork, provider sans reprise) : injecter un contexte borné.
        if resume_id.is_none() && !prior_messages.is_empty() {
            prompt = format!("{}{prompt}", handoff_context(&prior_messages));
        }
        let params = StartSessionParams {
            thread_id,
            run_id,
            cwd,
            model_id,
            model_variant,
            runtime_mode,
            resume_id,
        };
        let session: Arc<dyn ProviderSession> = match provider.start_session(params, event_tx).await
        {
            Ok(session) => Arc::from(session),
            Err(err) => {
                self.fail_run(
                    thread_id,
                    run_id,
                    format!("échec démarrage provider: {err}"),
                )
                .await;
                return Ok(());
            }
        };
        if provider_info.capabilities.resume
            && let Some(resume_id) = session.resume_id()
        {
            let payload = serde_json::json!({
                "providerId": provider_id,
                "resumeId": resume_id,
            })
            .to_string();
            let _ = self.store.set_meta(resume_key, payload).await;
        }

        let active = Arc::new(ActiveSession {
            session: Arc::clone(&session),
            permission_ids: Mutex::new(HashMap::new()),
            stream_message_id: MessageId::new(),
            event_task: Mutex::new(None),
        });
        let key = (thread_id, run_id);
        crate::lock_mutex(&self.sessions).insert(key, Arc::clone(&active));
        let task = tokio::spawn(run_event_loop(
            self.orchestrator.clone(),
            self.store.clone(),
            Arc::clone(&self.sessions),
            thread_id,
            run_id,
            Arc::clone(&active),
            event_rx,
        ));
        *crate::lock_mutex(&active.event_task) = Some(task);

        if let Err(err) = session.send_turn(prompt).await {
            if let Some(active) = self.abort_session(key) {
                let _ = active.session.shutdown().await;
            }
            self.fail_run(thread_id, run_id, format!("échec envoi du tour: {err}"))
                .await;
        }
        Ok(())
    }

    async fn cancel_run(&self, thread_id: ThreadId, run_id: RunId) -> Result<(), EffectError> {
        let Some(active) = self.abort_session((thread_id, run_id)) else {
            return Ok(());
        };
        if let Err(err) = active.session.cancel().await {
            warn!(%thread_id, %run_id, error = %err, "provider cancel failed");
        }
        if let Err(err) = active.session.shutdown().await {
            debug!(%thread_id, %run_id, error = %err, "provider shutdown failed after cancel");
        }
        Ok(())
    }

    async fn respond_permission(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
        permission_id: PermissionId,
        decision: PermissionDecision,
    ) -> Result<(), EffectError> {
        let active = crate::lock_mutex(&self.sessions)
            .get(&(thread_id, run_id))
            .cloned();
        let Some(active) = active else {
            return Ok(());
        };
        let provider_request_id = crate::lock_mutex(&active.permission_ids).remove(&permission_id);
        let Some(provider_request_id) = provider_request_id else {
            warn!(%thread_id, %run_id, %permission_id, "permission provider introuvable");
            return Ok(());
        };
        active
            .session
            .respond_permission(&provider_request_id, decision)
            .await
            .map_err(|err| EffectError::new(err.to_string()))
    }
}

impl EffectExecutor for ProviderRuntime {
    async fn execute(&self, effect: Effect) -> Result<(), EffectError> {
        match effect {
            Effect::StartRun { thread_id, run_id } => self.start_run(thread_id, run_id).await,
            Effect::CancelRun { thread_id, run_id } => self.cancel_run(thread_id, run_id).await,
            Effect::RespondPermission {
                thread_id,
                run_id,
                permission_id,
                decision,
            } => {
                self.respond_permission(thread_id, run_id, permission_id, decision)
                    .await
            }
            Effect::CaptureCheckpoint { .. } | Effect::Rollback { .. } => Ok(()),
        }
    }
}

/// Plafond d'entrées d'activité `providerStderr` enregistrées par run.
const MAX_STDERR_ACTIVITIES_PER_RUN: usize = 100;

/// Fenêtre de coalescence des deltas de streaming (`run.delta`) : les deltas
/// consécutifs d'un même flux sont regroupés pour éviter de saturer le bus de
/// notifications et les clients lents.
const DELTA_COALESCE_MS: u64 = 40;

fn flush_pending_deltas(
    orchestrator: &Orchestrator,
    thread_id: ThreadId,
    run_id: RunId,
    message_id: MessageId,
    text: &mut String,
    thinking: &mut String,
) {
    if !text.is_empty() {
        publish_delta(
            orchestrator,
            thread_id,
            run_id,
            message_id,
            DeltaKind::Text,
            std::mem::take(text),
        );
    }
    if !thinking.is_empty() {
        publish_delta(
            orchestrator,
            thread_id,
            run_id,
            message_id,
            DeltaKind::Thinking,
            std::mem::take(thinking),
        );
    }
}

async fn run_event_loop(
    orchestrator: Orchestrator,
    store: Store,
    sessions: Arc<Mutex<HashMap<SessionKey, Arc<ActiveSession>>>>,
    thread_id: ThreadId,
    run_id: RunId,
    active: Arc<ActiveSession>,
    mut events: mpsc::UnboundedReceiver<ProviderEvent>,
) {
    let mut accumulated = String::new();
    let mut terminal = false;
    let mut stderr_recorded = 0usize;
    let mut pending_text = String::new();
    let mut pending_thinking = String::new();
    let delta_flush = tokio::time::sleep(Duration::from_millis(DELTA_COALESCE_MS));
    tokio::pin!(delta_flush);

    'events: loop {
        let event = tokio::select! {
            event = events.recv() => event,
            _ = &mut delta_flush, if !pending_text.is_empty() || !pending_thinking.is_empty() => {
                flush_pending_deltas(
                    &orchestrator,
                    thread_id,
                    run_id,
                    active.stream_message_id,
                    &mut pending_text,
                    &mut pending_thinking,
                );
                delta_flush
                    .as_mut()
                    .reset(tokio::time::Instant::now() + Duration::from_millis(DELTA_COALESCE_MS));
                continue 'events;
            }
        };
        let Some(event) = event else { break };
        match event {
            ProviderEvent::TurnStarted => {}
            ProviderEvent::TextDelta(delta) => {
                accumulated.push_str(&delta);
                pending_text.push_str(&delta);
            }
            ProviderEvent::ThinkingDelta(delta) => {
                pending_thinking.push_str(&delta);
            }
            ProviderEvent::ToolCallStarted { id, name, summary } => {
                record_activity(
                    &store,
                    &orchestrator,
                    thread_id,
                    run_id,
                    ActivityKind::Tool,
                    format!("outil {name} ({id}) démarré : {summary}"),
                )
                .await;
            }
            ProviderEvent::ToolCallFinished { id, ok, summary } => {
                let status = if ok { "terminé" } else { "échoué" };
                record_activity(
                    &store,
                    &orchestrator,
                    thread_id,
                    run_id,
                    ActivityKind::Tool,
                    format!("outil {id} {status} : {summary}"),
                )
                .await;
            }
            ProviderEvent::PermissionRequested { id, tool, detail } => {
                flush_pending_deltas(
                    &orchestrator,
                    thread_id,
                    run_id,
                    active.stream_message_id,
                    &mut pending_text,
                    &mut pending_thinking,
                );
                match orchestrator
                    .submit_internal(
                        thread_id,
                        Command::ProviderPermissionRequested {
                            run_id,
                            tool,
                            detail,
                            risk: None,
                        },
                    )
                    .await
                {
                    Ok(outcome) => {
                        if let Some(permission) =
                            outcome.events.iter().find_map(|event| match event {
                                Event::PermissionRequested { permission } => Some(permission),
                                _ => None,
                            })
                        {
                            crate::lock_mutex(&active.permission_ids).insert(permission.id, id);
                        }
                    }
                    Err(err) => {
                        debug!(%thread_id, %run_id, error = %err, "permission provider ignorée (run obsolète)");
                    }
                }
            }
            ProviderEvent::Stderr(line) => {
                if stderr_recorded < MAX_STDERR_ACTIVITIES_PER_RUN {
                    stderr_recorded += 1;
                    record_activity(
                        &store,
                        &orchestrator,
                        thread_id,
                        run_id,
                        ActivityKind::ProviderStderr,
                        line,
                    )
                    .await;
                    if stderr_recorded == MAX_STDERR_ACTIVITIES_PER_RUN {
                        record_activity(
                            &store,
                            &orchestrator,
                            thread_id,
                            run_id,
                            ActivityKind::ProviderStderr,
                            format!(
                                "stderr provider tronqué après {MAX_STDERR_ACTIVITIES_PER_RUN} lignes"
                            ),
                        )
                        .await;
                    }
                }
            }
            ProviderEvent::TurnCompleted { usage } => {
                flush_pending_deltas(
                    &orchestrator,
                    thread_id,
                    run_id,
                    active.stream_message_id,
                    &mut pending_text,
                    &mut pending_thinking,
                );
                match store.complete_subagents(thread_id, run_id).await {
                    Ok(subagents) => {
                        for subagent in subagents {
                            let payload = SubagentUpdated {
                                thread_id,
                                subagent,
                            };
                            if let Ok(notification) =
                                Notification::new(NotificationMethod::SubagentUpdated, &payload)
                            {
                                orchestrator.publish(notification);
                            }
                        }
                    }
                    Err(err) => warn!(error = %err, "failed to complete subagents"),
                }
                let content = std::mem::take(&mut accumulated);
                if let Err(err) = orchestrator
                    .submit_internal(
                        thread_id,
                        Command::ProviderTurnCompleted {
                            run_id,
                            content,
                            usage,
                        },
                    )
                    .await
                {
                    debug!(%thread_id, %run_id, error = %err, "TurnCompleted ignoré (run obsolète)");
                }
                terminal = true;
                break 'events;
            }
            ProviderEvent::TurnFailed { message } => {
                flush_pending_deltas(
                    &orchestrator,
                    thread_id,
                    run_id,
                    active.stream_message_id,
                    &mut pending_text,
                    &mut pending_thinking,
                );
                if let Err(err) = orchestrator
                    .submit_internal(thread_id, Command::ProviderTurnFailed { run_id, message })
                    .await
                {
                    debug!(%thread_id, %run_id, error = %err, "TurnFailed ignoré (run obsolète)");
                }
                terminal = true;
                break 'events;
            }
            ProviderEvent::SubagentUpdated {
                id,
                name,
                status,
                summary,
            } => {
                let subagent = SubagentInfo {
                    id,
                    parent_run_id: Some(run_id),
                    name,
                    status,
                    summary,
                    transcript: Vec::new(),
                };
                if let Err(err) = store
                    .upsert_subagent(thread_id, subagent.clone(), now_ms())
                    .await
                {
                    warn!(error = %err, "failed to persist subagent");
                }
                let payload = SubagentUpdated {
                    thread_id,
                    subagent,
                };
                if let Ok(notification) =
                    Notification::new(NotificationMethod::SubagentUpdated, &payload)
                {
                    orchestrator.publish(notification);
                }
            }
            ProviderEvent::Exited { code } => {
                flush_pending_deltas(
                    &orchestrator,
                    thread_id,
                    run_id,
                    active.stream_message_id,
                    &mut pending_text,
                    &mut pending_thinking,
                );
                if let Err(err) = orchestrator
                    .submit_internal(
                        thread_id,
                        Command::ProviderTurnFailed {
                            run_id,
                            message: format!("provider exited ({code:?})"),
                        },
                    )
                    .await
                {
                    debug!(%thread_id, %run_id, error = %err, "Exited ignoré (run obsolète)");
                }
                terminal = true;
                break 'events;
            }
        }
    }
    flush_pending_deltas(
        &orchestrator,
        thread_id,
        run_id,
        active.stream_message_id,
        &mut pending_text,
        &mut pending_thinking,
    );

    if !terminal {
        // Flux fermé sans événement terminal : si le run est encore actif, il échoue.
        let _ = orchestrator
            .submit_internal(
                thread_id,
                Command::ProviderTurnFailed {
                    run_id,
                    message: "provider event stream closed unexpectedly".to_owned(),
                },
            )
            .await;
    }

    let key = (thread_id, run_id);
    {
        let mut map = crate::lock_mutex(&sessions);
        if map
            .get(&key)
            .is_some_and(|existing| Arc::ptr_eq(existing, &active))
        {
            map.remove(&key);
        }
    }
    let _ = active.session.shutdown().await;
    let _ = crate::lock_mutex(&active.event_task).take();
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
const HANDOFF_MAX_BYTES: usize = 12_000;

/// Tronque `text` à `max_bytes` sans jamais couper un caractère UTF-8.
fn truncate_on_char_boundary(text: &mut String, max_bytes: usize) {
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
fn prior_messages_for_handoff<'a>(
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
fn handoff_context(prior_messages: &[&rucher_protocol::Message]) -> String {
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

fn publish_delta(
    orchestrator: &Orchestrator,
    thread_id: ThreadId,
    run_id: RunId,
    message_id: MessageId,
    kind: DeltaKind,
    delta: String,
) {
    let params = RunDelta {
        thread_id,
        run_id,
        message_id,
        kind,
        delta,
    };
    match Notification::new(NotificationMethod::RunDelta, &params) {
        Ok(notification) => orchestrator.publish(notification),
        Err(err) => warn!(error = %err, "failed to serialize run.delta"),
    }
}

async fn record_activity(
    store: &Store,
    orchestrator: &Orchestrator,
    thread_id: ThreadId,
    run_id: RunId,
    kind: ActivityKind,
    message: String,
) {
    let entry = NewActivity {
        thread_id: Some(thread_id),
        run_id: Some(run_id),
        kind,
        message,
        created_at: now_ms(),
    };
    match store.append_activity(entry).await {
        Ok(entry) => publish_activity(orchestrator, &entry),
        Err(err) => warn!(error = %err, "failed to append provider activity"),
    }
}

fn publish_activity(orchestrator: &Orchestrator, entry: &ActivityEntry) {
    match Notification::new(NotificationMethod::ActivityAppended, entry) {
        Ok(notification) => orchestrator.publish(notification),
        Err(err) => warn!(error = %err, "failed to serialize activity.appended"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(content: String) -> Message {
        Message {
            id: MessageId::new(),
            thread_id: ThreadId::new(),
            run_id: None,
            role: MessageRole::Assistant,
            content,
            usage: None,
            attachments: Vec::new(),
            created_at: 0,
        }
    }

    #[test]
    fn truncation_respects_utf8_boundaries() {
        let mut text = format!("x{}", "é".repeat(7_000));
        truncate_on_char_boundary(&mut text, 12_000);
        assert!(text.len() <= 12_000);
        // 12 000 tombe au milieu d'un « é » : on recule à la frontière précédente.
        assert_eq!(text.len(), 11_999);
        assert_eq!(text.chars().count(), 6_000);
    }

    #[test]
    fn handoff_context_keeps_most_recent_messages_and_footer() {
        let messages: Vec<Message> = (0..14)
            .map(|index| message(format!("message-{index:02} {}", "é".repeat(1200))))
            .collect();
        let refs: Vec<&Message> = messages.iter().collect();
        let context = handoff_context(&refs);
        assert!(context.len() <= HANDOFF_MAX_BYTES);
        assert!(context.starts_with("[Contexte des messages précédents]\n"));
        assert!(context.ends_with("[Fin du contexte]\n\n"));
        assert!(context.contains("message-13"));
        assert!(!context.contains("message-00"));
        assert!(std::str::from_utf8(context.as_bytes()).is_ok());
    }

    #[test]
    fn handoff_context_is_bounded_and_valid_utf8() {
        let long = "é".repeat(7_000);
        let messages: Vec<Message> = (0..14).map(|_| message(long.clone())).collect();
        let refs: Vec<&Message> = messages.iter().collect();
        let context = handoff_context(&refs);
        assert!(context.len() <= HANDOFF_MAX_BYTES);
        assert!(context.len() >= HANDOFF_MAX_BYTES - 4);
        assert!(context.starts_with("[Contexte des messages précédents]\n"));
        assert!(context.ends_with("[Fin du contexte]\n\n"));
        // Le contenu reste du texte valide (aucune panique sur un caractère coupé).
        assert!(context.chars().count() >= 6_000);
    }

    fn run(id: RunId, created_at: i64) -> Run {
        Run {
            id,
            thread_id: ThreadId::new(),
            status: rucher_protocol::RunStatus::Queued,
            error: None,
            usage: None,
            diff_stats: None,
            created_at,
            started_at: None,
            finished_at: None,
        }
    }

    #[test]
    fn prior_messages_exclude_current_and_future_queued_runs() {
        let thread_id = ThreadId::new();
        let first_run = RunId::new();
        let current_run = RunId::new();
        let queued_run = RunId::new();
        let runs = vec![
            run(first_run, 10),
            run(current_run, 20),
            run(queued_run, 30),
        ];
        let message_for = |run_id: Option<RunId>, content: &str| Message {
            id: MessageId::new(),
            thread_id,
            run_id,
            role: MessageRole::User,
            content: content.to_owned(),
            usage: None,
            attachments: Vec::new(),
            created_at: 0,
        };
        let messages = vec![
            message_for(None, "hérité"),
            message_for(Some(first_run), "premier"),
            message_for(Some(current_run), "courant"),
            message_for(Some(queued_run), "file"),
        ];
        let prior = prior_messages_for_handoff(&messages, &runs, current_run);
        let contents: Vec<&str> = prior
            .iter()
            .map(|message| message.content.as_str())
            .collect();
        assert_eq!(contents, vec!["hérité", "premier"]);
    }
}
