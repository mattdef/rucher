use std::collections::HashMap;

use rucher_core::{Command, CommandContext, Event, ThreadConfig, ThreadState, decide, effects_for};
use rucher_protocol::{
    ActivityKind, CheckpointId, Message, MessageAttachment, Notification, NotificationMethod,
    PermissionDecision, PermissionId, PermissionResolved, QueueUpdated, RunCompleted, RunId,
    RunStarted, RuntimeMode, SendMode, SubagentUpdated, ThreadDetail, ThreadId,
};
use rucher_store::{CommitBatch, NewActivity, Store};
use serde::Serialize;
use tokio::sync::{broadcast, mpsc, oneshot};
use tracing::error;

use crate::error::OrchestratorError;
use crate::now_ms;

/// Résultat d'une commande acceptée et commitée par l'orchestrateur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmitOutcome {
    pub thread_id: ThreadId,
    /// Vrai si un message a été mis en file derrière un run actif.
    pub queued: bool,
    /// Événements de domaine produits par cette commande (utile aux runtimes).
    pub events: Vec<Event>,
}

enum ActorMessage {
    Submit {
        thread_id: Option<ThreadId>,
        // Boxée : `Command` est volumineuse, cela garde `ActorMessage` compact.
        command: Box<Command>,
        reply: oneshot::Sender<Result<SubmitOutcome, OrchestratorError>>,
    },
    Shutdown {
        reply: oneshot::Sender<()>,
    },
}

/// Handle clonable vers l'acteur orchestrateur.
///
/// Un acquittement signifie « intention commitée » (événements + projections +
/// outbox dans une transaction), pas « effet terminé ».
#[derive(Debug, Clone)]
pub struct Orchestrator {
    tx: mpsc::Sender<ActorMessage>,
    notifications: broadcast::Sender<Notification>,
}

impl Orchestrator {
    /// Charge les projections, interrompt les runs actifs orphelins, retire les
    /// effets perdus et démarre l'acteur.
    pub async fn start(store: Store) -> Result<Self, OrchestratorError> {
        let states = recover(&store).await?;
        // Les notifications haute fréquence (deltas, sorties PTY) sont coalescées
        // en amont ; cette marge couvre les rafales d'événements d'un run long
        // sans couper les clients WebSocket.
        let (notifications, _) = broadcast::channel(4096);
        let (tx, rx) = mpsc::channel(256);
        let actor_store = store.clone();
        let actor_notifications = notifications.clone();
        tokio::spawn(async move {
            run_actor(actor_store, states, actor_notifications, rx).await;
        });
        Ok(Self { tx, notifications })
    }

    /// Abonnement aux notifications JSON-RPC poussées aux clients.
    pub fn subscribe(&self) -> broadcast::Receiver<Notification> {
        self.notifications.subscribe()
    }

    /// Publie une notification arbitraire (ex. `run.delta` émis par un provider).
    pub fn publish(&self, notification: Notification) {
        let _ = self.notifications.send(notification);
    }

    /// Soumet une commande brute (client ou interne).
    pub async fn submit(
        &self,
        thread_id: Option<ThreadId>,
        command: Command,
    ) -> Result<SubmitOutcome, OrchestratorError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(ActorMessage::Submit {
                thread_id,
                command: Box::new(command),
                reply: reply_tx,
            })
            .await
            .map_err(|_| OrchestratorError::Closed)?;
        reply_rx.await.map_err(|_| OrchestratorError::Closed)?
    }

    pub async fn create_thread(
        &self,
        config: ThreadConfig,
    ) -> Result<SubmitOutcome, OrchestratorError> {
        self.submit(None, Command::CreateThread { config }).await
    }

    /// Crée un thread avec un identifiant pré-généré (ex. worktree déjà créé).
    pub async fn create_thread_with_id(
        &self,
        thread_id: ThreadId,
        config: ThreadConfig,
    ) -> Result<SubmitOutcome, OrchestratorError> {
        self.submit(Some(thread_id), Command::CreateThread { config })
            .await
    }

    pub async fn send_message(
        &self,
        thread_id: ThreadId,
        content: impl Into<String>,
    ) -> Result<SubmitOutcome, OrchestratorError> {
        self.send_message_with(thread_id, content, Vec::new(), SendMode::Queue)
            .await
    }

    pub async fn send_message_with(
        &self,
        thread_id: ThreadId,
        content: impl Into<String>,
        attachments: Vec<MessageAttachment>,
        mode: SendMode,
    ) -> Result<SubmitOutcome, OrchestratorError> {
        self.submit(
            Some(thread_id),
            Command::SendMessage {
                content: content.into(),
                attachments,
                mode,
            },
        )
        .await
    }

    pub async fn update_thread(
        &self,
        thread_id: ThreadId,
        title: Option<String>,
        provider_id: Option<String>,
        model_id: Option<String>,
        model_variant: Option<Option<String>>,
        runtime_mode: Option<RuntimeMode>,
    ) -> Result<SubmitOutcome, OrchestratorError> {
        self.update_thread_with_agent(
            thread_id,
            title,
            provider_id,
            model_id,
            model_variant,
            runtime_mode,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update_thread_with_agent(
        &self,
        thread_id: ThreadId,
        title: Option<String>,
        provider_id: Option<String>,
        model_id: Option<String>,
        model_variant: Option<Option<String>>,
        runtime_mode: Option<RuntimeMode>,
        agent_id: Option<String>,
    ) -> Result<SubmitOutcome, OrchestratorError> {
        self.submit(
            Some(thread_id),
            Command::UpdateThread {
                title,
                provider_id,
                model_id,
                model_variant,
                runtime_mode,
                agent_id,
            },
        )
        .await
    }

    pub async fn organize_thread(
        &self,
        thread_id: ThreadId,
        title: Option<String>,
        pinned: Option<bool>,
        settled: Option<bool>,
        snoozed_until: Option<Option<i64>>,
        mark_read: bool,
    ) -> Result<SubmitOutcome, OrchestratorError> {
        self.submit(
            Some(thread_id),
            Command::OrganizeThread {
                title,
                pinned,
                settled,
                snoozed_until,
                mark_read,
            },
        )
        .await
    }

    pub async fn unarchive_thread(
        &self,
        thread_id: ThreadId,
    ) -> Result<SubmitOutcome, OrchestratorError> {
        self.submit(Some(thread_id), Command::UnarchiveThread).await
    }

    pub async fn seed_messages(
        &self,
        thread_id: ThreadId,
        messages: Vec<Message>,
    ) -> Result<SubmitOutcome, OrchestratorError> {
        self.submit(Some(thread_id), Command::SeedMessages { messages })
            .await
    }

    pub async fn rewind_thread(
        &self,
        thread_id: ThreadId,
        from_message_id: rucher_protocol::MessageId,
        restore_files: bool,
    ) -> Result<SubmitOutcome, OrchestratorError> {
        self.submit(
            Some(thread_id),
            Command::RewindThread {
                from_message_id,
                restore_files,
            },
        )
        .await
    }

    pub async fn edit_queued_turn(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
        content: String,
    ) -> Result<SubmitOutcome, OrchestratorError> {
        self.submit(Some(thread_id), Command::EditQueuedTurn { run_id, content })
            .await
    }

    pub async fn remove_queued_turn(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
    ) -> Result<SubmitOutcome, OrchestratorError> {
        self.submit(Some(thread_id), Command::RemoveQueuedTurn { run_id })
            .await
    }

    pub async fn promote_queued_turn(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
    ) -> Result<SubmitOutcome, OrchestratorError> {
        self.submit(Some(thread_id), Command::PromoteQueuedTurn { run_id })
            .await
    }

    pub async fn stop(&self, thread_id: ThreadId) -> Result<SubmitOutcome, OrchestratorError> {
        self.submit(Some(thread_id), Command::Stop).await
    }

    pub async fn archive_thread(
        &self,
        thread_id: ThreadId,
    ) -> Result<SubmitOutcome, OrchestratorError> {
        self.submit(Some(thread_id), Command::ArchiveThread).await
    }

    pub async fn respond_permission(
        &self,
        thread_id: ThreadId,
        permission_id: PermissionId,
        decision: PermissionDecision,
    ) -> Result<SubmitOutcome, OrchestratorError> {
        self.submit(
            Some(thread_id),
            Command::RespondPermission {
                permission_id,
                decision,
            },
        )
        .await
    }

    pub async fn rollback(
        &self,
        thread_id: ThreadId,
        checkpoint_id: CheckpointId,
        conversation_rollback: bool,
    ) -> Result<SubmitOutcome, OrchestratorError> {
        self.submit(
            Some(thread_id),
            Command::Rollback {
                checkpoint_id,
                conversation_rollback,
            },
        )
        .await
    }

    /// Commande interne venue d'un worker ou d'un runtime provider.
    pub async fn submit_internal(
        &self,
        thread_id: ThreadId,
        command: Command,
    ) -> Result<SubmitOutcome, OrchestratorError> {
        self.submit(Some(thread_id), command).await
    }

    /// Arrête proprement l'acteur après traitement des messages en cours.
    pub async fn shutdown(&self) -> Result<(), OrchestratorError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self
            .tx
            .send(ActorMessage::Shutdown { reply: reply_tx })
            .await
            .is_err()
        {
            return Ok(());
        }
        reply_rx.await.map_err(|_| OrchestratorError::Closed)
    }
}

async fn run_actor(
    store: Store,
    mut states: HashMap<ThreadId, ThreadState>,
    notifications: broadcast::Sender<Notification>,
    mut rx: mpsc::Receiver<ActorMessage>,
) {
    while let Some(message) = rx.recv().await {
        match message {
            ActorMessage::Submit {
                thread_id,
                command,
                reply,
            } => {
                let result =
                    handle_submit(&store, &mut states, &notifications, thread_id, *command).await;
                let _ = reply.send(result);
            }
            ActorMessage::Shutdown { reply } => {
                let _ = reply.send(());
                break;
            }
        }
    }
}

async fn recover(store: &Store) -> Result<HashMap<ThreadId, ThreadState>, OrchestratorError> {
    // Effets loués par un process mort : jamais rejoués.
    store.discard_leased_outbox().await?;
    // Borne la table outbox : les effets terminés/morts ne servent plus.
    let _ = store.purge_outbox().await?;

    let loaded = store.load_thread_states().await?;
    let mut states = HashMap::with_capacity(loaded.len());
    for mut state in loaded {
        let Some(thread_id) = state.id else {
            continue;
        };
        if let Some(run_id) = state.active_run {
            // Les effets encore en attente pour ce run orphelin sont retirés.
            store.discard_run_effects(thread_id, run_id).await?;
            let now = now_ms();
            let ctx = CommandContext::new(now);
            match decide(&state, Command::InterruptRun { run_id }, &ctx) {
                Ok(events) if !events.is_empty() => {
                    let effects = effects_for(&events);
                    let batch = CommitBatch::new(thread_id, now)
                        .with_events(events.clone())
                        .with_effects(effects);
                    store.commit(batch).await?;
                    // Ne pas laisser de sous-agents `Running` orphelins du run interrompu.
                    let _ = store.cancel_subagents(thread_id, run_id).await;
                    state.apply_all(&events);
                    if let Err(err) = state.check_invariants() {
                        error!(%thread_id, error = %err, "domain invariants broken after recovery");
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    error!(%thread_id, %run_id, error = %err, "recovery: cannot interrupt active run");
                }
            }
        }
        states.insert(thread_id, state);
    }
    Ok(states)
}

async fn handle_submit(
    store: &Store,
    states: &mut HashMap<ThreadId, ThreadState>,
    notifications: &broadcast::Sender<Notification>,
    thread_id: Option<ThreadId>,
    command: Command,
) -> Result<SubmitOutcome, OrchestratorError> {
    let now = now_ms();
    let (base_state, resolved_id, is_new) = match thread_id {
        Some(id) => match states.get(&id) {
            Some(state) => (state.clone(), id, false),
            None if matches!(command, Command::CreateThread { .. }) => {
                (ThreadState::new(), id, true)
            }
            None => return Err(OrchestratorError::ThreadNotFound(id)),
        },
        None => {
            let probe = CommandContext::new(now);
            (ThreadState::new(), probe.thread_id, true)
        }
    };

    let mut ctx = CommandContext::new(now);
    if is_new {
        ctx.thread_id = resolved_id;
    }
    let queued = matches!(command, Command::SendMessage { .. }) && base_state.has_active_run();

    let events = decide(&base_state, command, &ctx)?;
    if events.is_empty() {
        return Ok(SubmitOutcome {
            thread_id: resolved_id,
            queued,
            events,
        });
    }

    let effects = effects_for(&events);
    let batch = CommitBatch::new(resolved_id, now)
        .with_events(events.clone())
        .with_effects(effects);
    store.commit(batch).await?;

    let state = states.entry(resolved_id).or_default();
    state.apply_all(&events);
    if let Err(err) = state.check_invariants() {
        error!(%resolved_id, error = %err, "domain invariants broken after commit");
        debug_assert!(false, "domain invariants broken: {err}");
    }

    publish_for_events(store, notifications, resolved_id, &events).await;
    Ok(SubmitOutcome {
        thread_id: resolved_id,
        queued,
        events,
    })
}

async fn publish_for_events(
    store: &Store,
    notifications: &broadcast::Sender<Notification>,
    thread_id: ThreadId,
    events: &[Event],
) {
    let detail = match store.load_thread_detail(thread_id).await {
        Ok(detail) => detail,
        Err(err) => {
            error!(%thread_id, error = %err, "failed to load thread detail for notifications");
            None
        }
    };
    let summary = detail.as_ref().map(|detail| detail.summary.clone());

    for event in events {
        match event {
            Event::RunStarted { run_id, .. } => {
                publish_run_started(notifications, detail.as_ref(), *run_id);
            }
            Event::PermissionRequested { permission } => {
                publish(
                    notifications,
                    NotificationMethod::PermissionRequested,
                    permission,
                );
            }
            Event::PermissionResolved {
                thread_id,
                permission_id,
                decision,
                ..
            } => {
                publish(
                    notifications,
                    NotificationMethod::PermissionResolved,
                    &PermissionResolved {
                        thread_id: *thread_id,
                        permission_id: *permission_id,
                        decision: *decision,
                    },
                );
            }
            Event::RunCompleted {
                run_id, message, ..
            } => {
                publish_run_completed(notifications, detail.as_ref(), *run_id, message.clone());
            }
            Event::RunFailed { run_id, .. }
            | Event::RunCancelled { run_id, .. }
            | Event::RunInterrupted { run_id, .. } => {
                publish_run_completed(notifications, detail.as_ref(), *run_id, None);
                if let Ok(subagents) = store.cancel_subagents(thread_id, *run_id).await {
                    for subagent in subagents {
                        publish(
                            notifications,
                            NotificationMethod::SubagentUpdated,
                            &SubagentUpdated {
                                thread_id,
                                subagent,
                            },
                        );
                    }
                }
            }
            Event::CheckpointRecorded { checkpoint } => {
                let entry = NewActivity {
                    thread_id: Some(thread_id),
                    run_id: Some(checkpoint.run_id),
                    kind: ActivityKind::Checkpoint,
                    message: format!(
                        "Checkpoint enregistré ({})",
                        short_commit(&checkpoint.commit)
                    ),
                    created_at: checkpoint.created_at,
                };
                append_and_publish(store, notifications, entry).await;
            }
            Event::RollbackRequested {
                checkpoint_id,
                run_id,
                at,
                ..
            } => {
                let entry = NewActivity {
                    thread_id: Some(thread_id),
                    run_id: Some(*run_id),
                    kind: ActivityKind::Effect,
                    message: format!("Rollback demandé vers le checkpoint {checkpoint_id}"),
                    created_at: *at,
                };
                append_and_publish(store, notifications, entry).await;
            }
            Event::ThreadUpdated { .. } | Event::ThreadOrganized { .. } => {}
            Event::ThreadCreated { .. }
            | Event::ThreadArchived { .. }
            | Event::ThreadUnarchived { .. }
            | Event::MessageAdded { .. }
            | Event::TurnQueued { .. }
            | Event::QueuedTurnEdited { .. }
            | Event::QueuedTurnRemoved { .. }
            | Event::RunPromoted { .. }
            | Event::QueuedTurnPromoted { .. }
            | Event::ThreadRewound { .. } => {}
        }
    }

    if events.iter().any(|event| {
        matches!(
            event,
            Event::TurnQueued { .. }
                | Event::QueuedTurnEdited { .. }
                | Event::QueuedTurnRemoved { .. }
                | Event::RunPromoted { .. }
                | Event::QueuedTurnPromoted { .. }
                | Event::RunCompleted { .. }
                | Event::RunFailed { .. }
                | Event::RunCancelled { .. }
                | Event::RunInterrupted { .. }
        )
    }) && let Some(detail) = detail.as_ref()
    {
        publish(
            notifications,
            NotificationMethod::QueueUpdated,
            &QueueUpdated {
                thread_id,
                turns: detail.queue.clone(),
            },
        );
    }

    if let Some(summary) = summary {
        publish(notifications, NotificationMethod::ThreadUpdated, &summary);
    }
}

fn publish_run_started(
    notifications: &broadcast::Sender<Notification>,
    detail: Option<&ThreadDetail>,
    run_id: RunId,
) {
    let Some(detail) = detail else { return };
    let Some(run) = detail.runs.iter().find(|run| run.id == run_id) else {
        return;
    };
    publish(
        notifications,
        NotificationMethod::RunStarted,
        &RunStarted {
            thread: detail.summary.clone(),
            run: run.clone(),
        },
    );
}

fn publish_run_completed(
    notifications: &broadcast::Sender<Notification>,
    detail: Option<&ThreadDetail>,
    run_id: RunId,
    message: Option<Message>,
) {
    let Some(detail) = detail else { return };
    let Some(run) = detail.runs.iter().find(|run| run.id == run_id) else {
        return;
    };
    publish(
        notifications,
        NotificationMethod::RunCompleted,
        &RunCompleted {
            thread: detail.summary.clone(),
            run: run.clone(),
            message,
        },
    );
}

async fn append_and_publish(
    store: &Store,
    notifications: &broadcast::Sender<Notification>,
    entry: NewActivity,
) {
    match store.append_activity(entry).await {
        Ok(entry) => publish(notifications, NotificationMethod::ActivityAppended, &entry),
        Err(err) => error!(error = %err, "failed to append activity entry"),
    }
}

fn publish<P: Serialize>(
    notifications: &broadcast::Sender<Notification>,
    method: NotificationMethod,
    params: &P,
) {
    match Notification::new(method, params) {
        Ok(notification) => {
            let _ = notifications.send(notification);
        }
        Err(err) => error!(error = %err, "failed to serialize notification"),
    }
}

fn short_commit(commit: &str) -> &str {
    commit.get(..8).unwrap_or(commit)
}
