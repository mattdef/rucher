use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rucher_core::{Command, DomainError, Effect, Event};
use rucher_protocol::{
    ActivityEntry, ActivityKind, DeltaKind, MessageId, MessageRole, Notification,
    NotificationMethod, PermissionDecision, PermissionId, ProjectId, RunDelta, RunId, ThreadId,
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
        self.sessions.lock().unwrap().len()
    }

    async fn project_path(&self, project_id: ProjectId) -> Option<PathBuf> {
        let projections = self.store.load_projections().await.ok()?;
        projections
            .projects
            .into_iter()
            .find(|project| project.id == project_id)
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
        let active = self.sessions.lock().unwrap().remove(&key)?;
        if let Some(handle) = active.event_task.lock().unwrap().take() {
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
        let prompt = detail
            .messages
            .iter()
            .find(|message| message.run_id == Some(run_id) && message.role == MessageRole::User)
            .map(|message| message.content.clone())
            .unwrap_or_default();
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
        let resume_id = if provider_info.capabilities.resume {
            self.store
                .get_meta(resume_key.clone())
                .await
                .ok()
                .flatten()
                .and_then(|value| serde_json::from_str::<serde_json::Value>(&value).ok())
                .and_then(|value| {
                    let provider = value.get("providerId")?.as_str()?;
                    let resume = value.get("resumeId")?.as_str()?;
                    (provider == provider_id).then(|| resume.to_owned())
                })
        } else {
            None
        };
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
        self.sessions
            .lock()
            .unwrap()
            .insert(key, Arc::clone(&active));
        let task = tokio::spawn(run_event_loop(
            self.orchestrator.clone(),
            self.store.clone(),
            Arc::clone(&self.sessions),
            thread_id,
            run_id,
            Arc::clone(&active),
            event_rx,
        ));
        *active.event_task.lock().unwrap() = Some(task);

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
        let active = self
            .sessions
            .lock()
            .unwrap()
            .get(&(thread_id, run_id))
            .cloned();
        let Some(active) = active else {
            return Ok(());
        };
        let provider_request_id = active.permission_ids.lock().unwrap().remove(&permission_id);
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

    while let Some(event) = events.recv().await {
        match event {
            ProviderEvent::TurnStarted => {}
            ProviderEvent::TextDelta(delta) => {
                accumulated.push_str(&delta);
                publish_delta(
                    &orchestrator,
                    thread_id,
                    run_id,
                    active.stream_message_id,
                    DeltaKind::Text,
                    delta,
                );
            }
            ProviderEvent::ThinkingDelta(delta) => {
                publish_delta(
                    &orchestrator,
                    thread_id,
                    run_id,
                    active.stream_message_id,
                    DeltaKind::Thinking,
                    delta,
                );
            }
            ProviderEvent::ToolCallStarted { id, name, summary } => {
                record_activity(
                    &store,
                    &orchestrator,
                    thread_id,
                    run_id,
                    ActivityKind::Info,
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
                    ActivityKind::Info,
                    format!("outil {id} {status} : {summary}"),
                )
                .await;
            }
            ProviderEvent::PermissionRequested { id, tool, detail } => {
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
                            active
                                .permission_ids
                                .lock()
                                .unwrap()
                                .insert(permission.id, id);
                        }
                    }
                    Err(err) => {
                        debug!(%thread_id, %run_id, error = %err, "permission provider ignorée (run obsolète)");
                    }
                }
            }
            ProviderEvent::TurnCompleted { usage } => {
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
                break;
            }
            ProviderEvent::TurnFailed { message } => {
                if let Err(err) = orchestrator
                    .submit_internal(thread_id, Command::ProviderTurnFailed { run_id, message })
                    .await
                {
                    debug!(%thread_id, %run_id, error = %err, "TurnFailed ignoré (run obsolète)");
                }
                terminal = true;
                break;
            }
            ProviderEvent::Exited { code } => {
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
                break;
            }
        }
    }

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
        let mut map = sessions.lock().unwrap();
        if map
            .get(&key)
            .is_some_and(|existing| Arc::ptr_eq(existing, &active))
        {
            map.remove(&key);
        }
    }
    let _ = active.session.shutdown().await;
    let _ = active.event_task.lock().unwrap().take();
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
