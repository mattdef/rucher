//! Runtime provider : superviseur multi-tours qui pilote les sessions
//! providers (racine et sous-agents délégués) et alimente l'orchestrateur.
//!
//! Découpage : [`collect`] (tour/activités/deltas), [`subagent`] (délégations),
//! [`permissions`] (routage des permissions), [`helpers`] (troncature, digest,
//! handoff, persistance meta).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rucher_core::{Command, DomainError, Effect};
use rucher_protocol::{
    ActivityKind, MessageId, MessageRole, Notification, NotificationMethod, PermissionId,
    ProjectId, RunId, RuntimeMode, SubagentStatus, SubagentUpdated, ThreadId, Usage,
    truncate_chars,
};
use rucher_providers::{
    AgentDef, Provider, ProviderEvent, ProviderRegistry, ProviderSession, StartSessionParams,
    TurnPart, TurnPrompt,
};
use rucher_store::Store;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

use crate::delegation::parse_delegations;
use crate::registry::SharedRegistry;
use crate::{EffectError, EffectExecutor, Orchestrator, OrchestratorError};

mod collect;
mod helpers;
mod permissions;
mod subagent;

use collect::{CollectTurn, TurnKind, TurnRole, collect_turn, record_activity};
use helpers::{
    MAX_TRANSCRIPT_DIGEST_BYTES, add_usage, append_to_digest, cleanup_run, clear_current,
    handoff_context, persist_provider_session, prior_messages_for_handoff,
    truncate_on_char_boundary,
};
use subagent::{
    RunSubagentParams, build_results_prompt, correction_prompt, final_content, run_subagent,
};

pub(crate) use helpers::stored_resume_id;

type SessionKey = (ThreadId, RunId);

/// Tours maximum de l'orchestrateur (racine délégante) par run.
const MAX_ORCHESTRATOR_TURNS: usize = 4;
/// Délégations totales maximum par run, toutes rondes confondues.
const MAX_TOTAL_DELEGATIONS: usize = 12;

/// Route d'une permission provider vers la session qui l'a émise.
#[derive(Clone)]
struct PermissionRoute {
    pub(super) session: Arc<dyn ProviderSession>,
    pub(super) request_id: String,
}

/// État d'un run actif piloté par le superviseur : un run domaine peut
/// couvrir plusieurs tours provider et plusieurs sessions (sous-agents).
struct ActiveRun {
    pub(super) cancel: CancellationToken,
    /// Session provider du tour courant (racine ou sous-agent), s'il y en a une.
    pub(super) current: Mutex<Option<Arc<dyn ProviderSession>>>,
    /// Correspondance identifiant de permission domaine → session provider.
    pub(super) permissions: Mutex<HashMap<PermissionId, PermissionRoute>>,
    pub(super) stream_message_id: MessageId,
    pub(super) task: Mutex<Option<JoinHandle<()>>>,
}

/// Exécuteur d'effets qui pilote les sessions providers et alimente l'orchestrateur.
///
/// Les effets VCS (`CaptureCheckpoint`, `Rollback`) sont ignorés ici : ils sont
/// traités par l'exécuteur VCS.
pub struct ProviderRuntime {
    registry: SharedRegistry,
    orchestrator: Orchestrator,
    store: Store,
    sessions: Arc<Mutex<HashMap<SessionKey, Arc<ActiveRun>>>>,
}

impl ProviderRuntime {
    pub fn new(
        registry: impl Into<SharedRegistry>,
        orchestrator: Orchestrator,
        store: Store,
    ) -> Self {
        Self {
            registry: registry.into(),
            orchestrator,
            store,
            sessions: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Nombre de runs actuellement actifs (diagnostic/tests).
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

    fn remove_run(&self, key: SessionKey) -> Option<Arc<ActiveRun>> {
        crate::lock_mutex(&self.sessions).remove(&key)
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

        // Résolution de l'agent du thread : un agent inconnu/désactivé fait
        // échouer le run proprement (jamais d'erreur d'effet déterministe).
        let agent_id = detail.summary.agent_id.clone();
        let agent: Option<AgentDef> = match &agent_id {
            Some(id) => match self.registry.agents().get(id).cloned() {
                Some(agent) => Some(agent),
                None => {
                    self.fail_run(
                        thread_id,
                        run_id,
                        format!("agent inconnu ou désactivé: {id}"),
                    )
                    .await;
                    return Ok(());
                }
            },
            None => None,
        };

        // Texte aplati complet (digest/contexte, marqueurs image inclus) et
        // texte provider (images transmises en pièces jointes, sans marqueurs).
        let user_message = detail
            .messages
            .iter()
            .find(|message| message.run_id == Some(run_id) && message.role == MessageRole::User);
        let user_attachments: Vec<rucher_protocol::MessageAttachment> = user_message
            .map(|message| message.attachments.clone())
            .unwrap_or_default();
        let (user_request_text, provider_base_text) = match user_message {
            Some(message) => {
                let mut full = message.content.clone();
                let mut provider_text = message.content.clone();
                for attachment in &message.attachments {
                    let marker = match attachment {
                        rucher_protocol::MessageAttachment::File { path, label } => format!(
                            "[Fichier joint: {}{}]",
                            path,
                            label
                                .as_deref()
                                .map(|l| format!(" ({l})"))
                                .unwrap_or_default()
                        ),
                        rucher_protocol::MessageAttachment::Quote {
                            path,
                            start_line,
                            end_line,
                            snippet,
                            comment,
                        } => format!(
                            "[Citation {path}:{start_line}-{end_line}]\n{snippet}{}",
                            comment
                                .as_deref()
                                .map(|c| format!("\nCommentaire: {c}"))
                                .unwrap_or_default()
                        ),
                        rucher_protocol::MessageAttachment::Thread { thread_id, title } => {
                            format!("[Thread référencé: {title} ({thread_id})]")
                        }
                        rucher_protocol::MessageAttachment::Model {
                            provider_id,
                            model_id,
                        } => format!("[Modèle référencé: {provider_id}/{model_id}]"),
                        rucher_protocol::MessageAttachment::Project {
                            project_id,
                            name,
                            path,
                        } => {
                            format!("[Projet référencé: {name} ({path}, {project_id})]")
                        }
                        rucher_protocol::MessageAttachment::PullRequest { reference } => {
                            format!("[Pull request: {reference}]")
                        }
                        rucher_protocol::MessageAttachment::Image {
                            mime_type, label, ..
                        } => format!(
                            "[Image jointe: {} ({mime_type})]",
                            label.as_deref().unwrap_or("image")
                        ),
                    };
                    full.push_str("\n\n");
                    full.push_str(&marker);
                    if !matches!(attachment, rucher_protocol::MessageAttachment::Image { .. }) {
                        provider_text.push_str("\n\n");
                        provider_text.push_str(&marker);
                    }
                }
                (full, provider_text)
            }
            None => (String::new(), String::new()),
        };
        let mut prompt = user_request_text.clone();
        let mut provider_text = provider_base_text;
        if let Some(id) = &agent_id
            && let Some(prefix) = self.registry.agents().root_prompt_prefix(id)
        {
            prompt = format!("{prefix}\n\n{prompt}");
            provider_text = format!("{prefix}\n\n{provider_text}");
        }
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
        let stored_agent_id: Option<String> = stored_session
            .as_ref()
            .and_then(|value| value.get("agentId"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        let resume_id = if provider_info.capabilities.resume {
            stored_session.as_ref().and_then(|value| {
                let provider = value.get("providerId")?.as_str()?;
                let resume = value.get("resumeId")?.as_str()?;
                (provider == provider_id && stored_agent_id.as_deref() == agent_id.as_deref())
                    .then(|| resume.to_owned())
            })
        } else {
            None
        };
        // Handoff minimal quand aucune session provider n'est reprenable
        // (changement de provider/agent, fork, provider sans reprise) :
        // injecté avant le bloc agent.
        if resume_id.is_none() && !prior_messages.is_empty() {
            let handoff = handoff_context(&prior_messages);
            prompt = format!("{handoff}{prompt}");
            provider_text = format!("{handoff}{provider_text}");
        }
        let mut transcript_digest = prompt.clone();
        truncate_on_char_boundary(&mut transcript_digest, MAX_TRANSCRIPT_DIGEST_BYTES);
        // Prompt du premier tour : texte provider (+ images jointes en pièces séparées).
        let mut turn_parts: Vec<TurnPart> = Vec::new();
        if !provider_text.is_empty() {
            turn_parts.push(TurnPart::Text(provider_text));
        }
        for attachment in &user_attachments {
            if let rucher_protocol::MessageAttachment::Image {
                blob,
                mime_type,
                label,
                ..
            } = attachment
            {
                match crate::attachments::blob_path(&self.store, blob) {
                    Ok(path) => turn_parts.push(TurnPart::Image {
                        path,
                        mime_type: mime_type.clone(),
                        label: label.clone(),
                    }),
                    Err(err) => {
                        self.fail_run(
                            thread_id,
                            run_id,
                            format!("image jointe introuvable: {err}"),
                        )
                        .await;
                        return Ok(());
                    }
                }
            }
        }
        let initial_turn_prompt = TurnPrompt::from_parts(turn_parts);
        let session_resume_id = resume_id.clone();
        let params = StartSessionParams {
            thread_id,
            run_id,
            cwd: cwd.clone(),
            model_id: model_id.clone(),
            model_variant: model_variant.clone(),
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
        let resume_capable = provider_info.capabilities.resume;
        if resume_capable && let Some(resume_id) = session.resume_id() {
            persist_provider_session(
                &self.store,
                thread_id,
                &provider_id,
                &resume_id,
                agent_id.as_deref(),
            )
            .await;
        }
        let initial_resume_id = if resume_capable {
            session.resume_id().or(session_resume_id)
        } else {
            None
        };

        let active = Arc::new(ActiveRun {
            cancel: CancellationToken::new(),
            current: Mutex::new(Some(Arc::clone(&session))),
            permissions: Mutex::new(HashMap::new()),
            stream_message_id: MessageId::new(),
            task: Mutex::new(None),
        });
        let key = (thread_id, run_id);
        crate::lock_mutex(&self.sessions).insert(key, Arc::clone(&active));
        let handle = tokio::spawn(run_supervisor(SupervisorParams {
            registry: self.registry.current(),
            orchestrator: self.orchestrator.clone(),
            store: self.store.clone(),
            sessions: Arc::clone(&self.sessions),
            active: Arc::clone(&active),
            thread_id,
            run_id,
            agent,
            provider,
            provider_id,
            model_id,
            model_variant,
            runtime_mode,
            cwd,
            initial_session: session,
            initial_events: event_rx,
            initial_prompt: initial_turn_prompt,
            user_request_text,
            resume_capable,
            resume_id: initial_resume_id,
            transcript_digest,
        }));
        *crate::lock_mutex(&active.task) = Some(handle);
        Ok(())
    }

    async fn cancel_run(&self, thread_id: ThreadId, run_id: RunId) -> Result<(), EffectError> {
        let Some(active) = self.remove_run((thread_id, run_id)) else {
            return Ok(());
        };
        active.cancel.cancel();
        let current = crate::lock_mutex(&active.current).clone();
        if let Some(session) = current {
            if let Err(err) = session.cancel().await {
                warn!(%thread_id, %run_id, error = %err, "provider cancel failed");
            }
            if let Err(err) = session.shutdown().await {
                debug!(%thread_id, %run_id, error = %err, "provider shutdown failed after cancel");
            }
        }
        if let Some(handle) = crate::lock_mutex(&active.task).take() {
            handle.abort();
        }
        *crate::lock_mutex(&active.current) = None;
        Ok(())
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
            Effect::CaptureCheckpoint { .. } | Effect::Rollback { .. } | Effect::Restore { .. } => {
                Ok(())
            }
        }
    }
}

/// Paramètres du superviseur multi-tours d'un run.
struct SupervisorParams {
    registry: Arc<ProviderRegistry>,
    orchestrator: Orchestrator,
    store: Store,
    sessions: Arc<Mutex<HashMap<SessionKey, Arc<ActiveRun>>>>,
    active: Arc<ActiveRun>,
    thread_id: ThreadId,
    run_id: RunId,
    agent: Option<AgentDef>,
    provider: Arc<dyn Provider>,
    provider_id: String,
    model_id: String,
    model_variant: Option<String>,
    runtime_mode: RuntimeMode,
    cwd: PathBuf,
    initial_session: Arc<dyn ProviderSession>,
    initial_events: mpsc::UnboundedReceiver<ProviderEvent>,
    initial_prompt: TurnPrompt,
    user_request_text: String,
    resume_capable: bool,
    resume_id: Option<String>,
    transcript_digest: String,
}

/// Superviseur multi-tours : pilote les tours racine (une session par tour),
/// exécute séquentiellement les sous-agents délégués, puis finalise le run.
#[allow(clippy::too_many_lines)]
async fn run_supervisor(params: SupervisorParams) {
    let SupervisorParams {
        registry,
        orchestrator,
        store,
        sessions,
        active,
        thread_id,
        run_id,
        agent,
        provider,
        provider_id,
        model_id,
        model_variant,
        runtime_mode,
        cwd,
        initial_session,
        initial_events,
        initial_prompt,
        user_request_text,
        resume_capable,
        resume_id: initial_resume_id,
        transcript_digest: initial_digest,
    } = params;

    let mut session = initial_session;
    let mut events = initial_events;
    let mut transcript_digest = initial_digest;
    let mut resume_id = initial_resume_id;
    let mut next_prompt: Option<String> = None;
    let mut usage_total: Option<Usage> = None;
    let mut total_delegations = 0usize;
    let mut subagent_index = 0usize;
    let mut stderr_recorded = 0usize;

    for round in 1..=MAX_ORCHESTRATOR_TURNS {
        if active.cancel.is_cancelled() {
            cleanup_run(&sessions, &active, thread_id, run_id);
            return;
        }
        let prompt_to_send: TurnPrompt = if round == 1 {
            initial_prompt.clone()
        } else {
            let Some(prompt) = next_prompt.take() else {
                cleanup_run(&sessions, &active, thread_id, run_id);
                return;
            };
            let use_resume = resume_capable && resume_id.is_some();
            let (event_tx, event_rx) = mpsc::unbounded_channel();
            let start_params = StartSessionParams {
                thread_id,
                run_id,
                cwd: cwd.clone(),
                model_id: model_id.clone(),
                model_variant: model_variant.clone(),
                runtime_mode,
                resume_id: if use_resume { resume_id.clone() } else { None },
            };
            match provider.start_session(start_params, event_tx).await {
                Ok(new_session) => {
                    session = Arc::from(new_session);
                    events = event_rx;
                }
                Err(err) => {
                    if !active.cancel.is_cancelled() {
                        let _ = orchestrator
                            .submit_internal(
                                thread_id,
                                Command::ProviderTurnFailed {
                                    run_id,
                                    message: format!("échec démarrage provider: {err}"),
                                },
                            )
                            .await;
                    }
                    cleanup_run(&sessions, &active, thread_id, run_id);
                    return;
                }
            }
            *crate::lock_mutex(&active.current) = Some(Arc::clone(&session));
            TurnPrompt::text(if use_resume {
                prompt
            } else {
                format!("{transcript_digest}\n\n{prompt}")
            })
        };
        if round == 1 {
            *crate::lock_mutex(&active.current) = Some(Arc::clone(&session));
        }
        if active.cancel.is_cancelled() {
            let _ = session.shutdown().await;
            clear_current(&active, &session);
            cleanup_run(&sessions, &active, thread_id, run_id);
            return;
        }
        if let Err(err) = session.send_turn(prompt_to_send).await {
            let _ = session.shutdown().await;
            clear_current(&active, &session);
            if !active.cancel.is_cancelled() {
                let _ = orchestrator
                    .submit_internal(
                        thread_id,
                        Command::ProviderTurnFailed {
                            run_id,
                            message: format!("échec envoi du tour: {err}"),
                        },
                    )
                    .await;
            }
            cleanup_run(&sessions, &active, thread_id, run_id);
            return;
        }
        let collected = collect_turn(
            CollectTurn {
                orchestrator: &orchestrator,
                store: &store,
                active: &active,
                thread_id,
                run_id,
                session: Arc::clone(&session),
                role: TurnRole::Root,
                stream_text: agent.as_ref().is_none_or(|agent| !agent.delegates),
                stderr_recorded: &mut stderr_recorded,
            },
            &mut events,
        )
        .await;

        if resume_capable {
            if let Some(new_resume_id) = session.resume_id() {
                resume_id = Some(new_resume_id);
            }
            if let Some(current_resume_id) = &resume_id {
                persist_provider_session(
                    &store,
                    thread_id,
                    &provider_id,
                    current_resume_id,
                    agent.as_ref().map(|agent| agent.id.as_str()),
                )
                .await;
            }
        }
        let _ = session.shutdown().await;
        clear_current(&active, &session);

        match collected.kind {
            TurnKind::Cancelled => {
                cleanup_run(&sessions, &active, thread_id, run_id);
                return;
            }
            TurnKind::Failed { message } => {
                if !active.cancel.is_cancelled() {
                    let _ = orchestrator
                        .submit_internal(thread_id, Command::ProviderTurnFailed { run_id, message })
                        .await;
                }
                cleanup_run(&sessions, &active, thread_id, run_id);
                return;
            }
            TurnKind::Completed { text, usage } => {
                add_usage(&mut usage_total, usage);
                let delegates = agent.as_ref().is_some_and(|agent| agent.delegates);
                if !delegates {
                    if !active.cancel.is_cancelled() {
                        complete_native_subagents(&store, &orchestrator, thread_id, run_id).await;
                        let _ = orchestrator
                            .submit_internal(
                                thread_id,
                                Command::ProviderTurnCompleted {
                                    run_id,
                                    content: text,
                                    usage: usage_total,
                                },
                            )
                            .await;
                    }
                    cleanup_run(&sessions, &active, thread_id, run_id);
                    return;
                }

                let parsed = parse_delegations(&text);
                append_to_digest(
                    &mut transcript_digest,
                    &format!("[Orchestrateur]\n{}", parsed.cleaned),
                );
                match parsed.result {
                    Err(message) => {
                        if round < MAX_ORCHESTRATOR_TURNS && !active.cancel.is_cancelled() {
                            next_prompt = Some(correction_prompt(&message));
                            continue;
                        }
                        let content = final_content(&parsed.cleaned, &[]);
                        finalize_root(FinalizeRootParams {
                            store: &store,
                            orchestrator: &orchestrator,
                            active: &active,
                            thread_id,
                            run_id,
                            content,
                            usage: usage_total,
                        })
                        .await;
                        cleanup_run(&sessions, &active, thread_id, run_id);
                        return;
                    }
                    Ok(list) if list.is_empty() => {
                        let content = final_content(&parsed.cleaned, &[]);
                        finalize_root(FinalizeRootParams {
                            store: &store,
                            orchestrator: &orchestrator,
                            active: &active,
                            thread_id,
                            run_id,
                            content,
                            usage: usage_total,
                        })
                        .await;
                        cleanup_run(&sessions, &active, thread_id, run_id);
                        return;
                    }
                    Ok(list) => {
                        let names: Vec<String> = list
                            .iter()
                            .map(|delegation| delegation.agent.clone())
                            .collect();
                        let invalid = list
                            .iter()
                            .find(|delegation| {
                                registry
                                    .agents()
                                    .get(&delegation.agent)
                                    .is_none_or(|agent| agent.delegates)
                            })
                            .map(|delegation| delegation.agent.clone());
                        let over_total = total_delegations + list.len() > MAX_TOTAL_DELEGATIONS;
                        if invalid.is_none() && !over_total && round < MAX_ORCHESTRATOR_TURNS {
                            record_activity(
                                &store,
                                &orchestrator,
                                thread_id,
                                run_id,
                                ActivityKind::Info,
                                format!("Délégation (tour {round}) : {}", names.join(", ")),
                            )
                            .await;
                            let mut results: Vec<(String, SubagentStatus, String)> = Vec::new();
                            for delegation in &list {
                                if active.cancel.is_cancelled() {
                                    cleanup_run(&sessions, &active, thread_id, run_id);
                                    return;
                                }
                                subagent_index += 1;
                                total_delegations += 1;
                                let outcome = run_subagent(RunSubagentParams {
                                    registry: &registry,
                                    orchestrator: &orchestrator,
                                    store: &store,
                                    active: &active,
                                    thread_id,
                                    run_id,
                                    agent_id: &delegation.agent,
                                    task: &delegation.task,
                                    index: subagent_index,
                                    parent_provider: &provider_id,
                                    parent_model: &model_id,
                                    parent_variant: model_variant.as_deref(),
                                    parent_runtime_mode: runtime_mode,
                                    cwd: &cwd,
                                    user_request: &user_request_text,
                                })
                                .await;
                                add_usage(&mut usage_total, outcome.usage);
                                append_to_digest(
                                    &mut transcript_digest,
                                    &format!(
                                        "[{}] {}",
                                        delegation.agent,
                                        truncate_chars(&outcome.result_text, 4_000)
                                    ),
                                );
                                results.push((
                                    delegation.agent.clone(),
                                    outcome.status,
                                    outcome.result_text,
                                ));
                            }
                            if active.cancel.is_cancelled() {
                                cleanup_run(&sessions, &active, thread_id, run_id);
                                return;
                            }
                            next_prompt = Some(build_results_prompt(&results));
                            continue;
                        }
                        if let Some(invalid_agent) = &invalid
                            && round < MAX_ORCHESTRATOR_TURNS
                            && !active.cancel.is_cancelled()
                        {
                            next_prompt = Some(correction_prompt(&format!(
                                "agent inconnu, désactivé ou délégant : {invalid_agent}"
                            )));
                            continue;
                        }
                        if invalid.is_none() {
                            record_activity(
                                &store,
                                &orchestrator,
                                thread_id,
                                run_id,
                                ActivityKind::Error,
                                format!(
                                    "Délégations non exécutées (limite atteinte) : {}",
                                    names.join(", ")
                                ),
                            )
                            .await;
                        }
                        let content = final_content(&parsed.cleaned, &names);
                        finalize_root(FinalizeRootParams {
                            store: &store,
                            orchestrator: &orchestrator,
                            active: &active,
                            thread_id,
                            run_id,
                            content,
                            usage: usage_total,
                        })
                        .await;
                        cleanup_run(&sessions, &active, thread_id, run_id);
                        return;
                    }
                }
            }
        }
    }
    cleanup_run(&sessions, &active, thread_id, run_id);
}

/// Finalise un run racine complété : sous-agents natifs terminés, puis
/// `ProviderTurnCompleted` (sauf annulation entre-temps).
struct FinalizeRootParams<'a> {
    store: &'a Store,
    orchestrator: &'a Orchestrator,
    active: &'a ActiveRun,
    thread_id: ThreadId,
    run_id: RunId,
    content: String,
    usage: Option<Usage>,
}

async fn finalize_root(params: FinalizeRootParams<'_>) {
    let FinalizeRootParams {
        store,
        orchestrator,
        active,
        thread_id,
        run_id,
        content,
        usage,
    } = params;
    if active.cancel.is_cancelled() {
        return;
    }
    complete_native_subagents(store, orchestrator, thread_id, run_id).await;
    if active.cancel.is_cancelled() {
        return;
    }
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
}

/// Passe en `completed` les sous-agents natifs encore actifs et les notifie.
async fn complete_native_subagents(
    store: &Store,
    orchestrator: &Orchestrator,
    thread_id: ThreadId,
    run_id: RunId,
) {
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
}

#[cfg(test)]
mod tests {
    use rucher_protocol::{
        Message, MessageId, MessageRole, Run, RunId, SubagentStatus, ThreadId, Usage,
    };

    use super::helpers::{
        HANDOFF_MAX_BYTES, add_usage, handoff_context, prior_messages_for_handoff,
        truncate_on_char_boundary, truncate_with_marker,
    };
    use super::subagent::{MAX_RESULTS_PROMPT_BYTES, build_results_prompt, correction_prompt};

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

    #[test]
    fn add_usage_sature_et_reste_none_sans_usage() {
        let mut total: Option<Usage> = None;
        add_usage(&mut total, None);
        assert_eq!(total, None);
        add_usage(
            &mut total,
            Some(Usage {
                input_tokens: u64::MAX,
                output_tokens: 3,
            }),
        );
        add_usage(
            &mut total,
            Some(Usage {
                input_tokens: 5,
                output_tokens: 4,
            }),
        );
        assert_eq!(
            total,
            Some(Usage {
                input_tokens: u64::MAX,
                output_tokens: 7,
            })
        );
    }

    #[test]
    fn results_prompt_est_borne_et_commence_par_le_prefixe() {
        let prompt = build_results_prompt(&[
            (
                "explorer".to_owned(),
                SubagentStatus::Completed,
                "résultat court".to_owned(),
            ),
            (
                "coder".to_owned(),
                SubagentStatus::Failed,
                "x".repeat(200_000),
            ),
            (
                "docs".to_owned(),
                SubagentStatus::Completed,
                "jamais atteint".to_owned(),
            ),
        ]);
        assert!(prompt.starts_with("[Résultats des agents délégués — "));
        assert!(prompt.contains("[Fin des résultats des agents délégués]"));
        assert!(prompt.contains("outils mutants ou d'exécution du provider"));
        assert!(prompt.contains("outils de lecture seule restent autorisés"));
        assert!(!prompt.contains("sans utiliser d'outil natif"));
        assert!(!prompt.contains("N'utilise jamais les outils natifs du provider"));
        assert!(prompt.len() <= MAX_RESULTS_PROMPT_BYTES);
        assert!(std::str::from_utf8(prompt.as_bytes()).is_ok());
    }

    #[test]
    fn correction_prompt_rappelle_les_outils_mutants_interdits() {
        let prompt = correction_prompt("motif de test");
        assert!(prompt.contains("[Délégation invalide]"));
        assert!(prompt.contains("motif de test"));
        assert!(prompt.contains("N'utilise aucun outil mutant ou d'exécution du provider."));
        assert!(prompt.ends_with("N'utilise aucun outil mutant ou d'exécution du provider."));
    }

    #[test]
    fn truncate_with_marker_respecte_la_borne() {
        let text = "é".repeat(100);
        let truncated = truncate_with_marker(&text, 50);
        assert!(truncated.len() <= 50);
        assert!(truncated.ends_with("[... tronqué]"));
        assert_eq!(truncate_with_marker("court", 50), "court");
    }
}
