use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use rucher_core::{
    Command, CommandContext, Event, RestoreStrategy, ThreadConfig, ThreadState, decide, effects_for,
};
use rucher_protocol::{
    ActivityKind, CheckpointId, Message, MessageAttachment, MessageId, Notification,
    NotificationMethod, PermissionDecision, PermissionId, PermissionResolved, QueueUpdated,
    RestoreId, Run, RunCompleted, RunId, RunStarted, RuntimeMode, SendMode, SubagentUpdated,
    ThreadId, ThreadSummary,
};
use rucher_store::{CommitBatch, NewActivity, Store};
use serde::Serialize;
use tokio::sync::{broadcast, mpsc, oneshot};
use tracing::{error, warn};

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
/// Délai maximal d'attente d'une restauration par les handlers RPC.
pub const RESTORE_TIMEOUT: Duration = Duration::from_secs(60);

/// Nombre d'entrées d'activité conservées par thread après purge au démarrage.
const ACTIVITY_RETENTION_PER_THREAD: usize = 2_000;

/// Attenteurs de fin de restauration, par `restore_id` (notifiés par l'acteur
/// sur `RestoreCompleted`/`RestoreFailed` ; l'acteur n'attend jamais).
type RestoreWaiters =
    Arc<std::sync::Mutex<HashMap<RestoreId, oneshot::Sender<Result<(), String>>>>>;

#[derive(Debug, Clone)]
pub struct Orchestrator {
    tx: mpsc::Sender<ActorMessage>,
    notifications: broadcast::Sender<Notification>,
    /// Trames JSON pré-sérialisées (une sérialisation par notification au
    /// moment de la publication, partagées `Arc<str>` entre connexions WS).
    notification_frames: broadcast::Sender<Arc<str>>,
    restore_waiters: RestoreWaiters,
}

/// Paramètres de [`Orchestrator::update_thread_with_agent`].
pub struct UpdateThreadParams {
    pub thread_id: ThreadId,
    pub title: Option<String>,
    pub provider_id: Option<String>,
    pub model_id: Option<String>,
    pub model_variant: Option<Option<String>>,
    pub runtime_mode: Option<RuntimeMode>,
    pub agent_id: Option<String>,
}

/// Paramètres de [`Orchestrator::restore_to_message_wait`].
pub struct RestoreToMessageWaitParams {
    pub thread_id: ThreadId,
    pub from_message_id: MessageId,
    pub conversation_rollback: bool,
    pub agent_delegates: bool,
    pub restore_files: bool,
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
        let (notification_frames, _) = broadcast::channel(4096);
        let (tx, rx) = mpsc::channel(256);
        let restore_waiters: RestoreWaiters = Arc::new(std::sync::Mutex::new(HashMap::new()));
        let actor_store = store.clone();
        let actor_channels = NotificationChannels {
            notifications: notifications.clone(),
            frames: notification_frames.clone(),
        };
        let actor_waiters = Arc::clone(&restore_waiters);
        tokio::spawn(async move {
            run_actor(actor_store, states, actor_channels, actor_waiters, rx).await;
        });
        Ok(Self {
            tx,
            notifications,
            notification_frames,
            restore_waiters,
        })
    }

    /// Abonnement aux notifications JSON-RPC poussées aux clients
    /// (webhooks, tests) ; inchangé, objets `Notification` typés.
    pub fn subscribe(&self) -> broadcast::Receiver<Notification> {
        self.notifications.subscribe()
    }

    /// Abonnement aux trames JSON pré-sérialisées destinées aux connexions
    /// WS : chaque notification est sérialisée au plus une fois (à la
    /// publication, seulement si au moins un abonné trame existe) et la
    /// même `Arc<str>` est diffusée à tous les clients.
    pub fn subscribe_frames(&self) -> broadcast::Receiver<Arc<str>> {
        self.notification_frames.subscribe()
    }

    /// Publie une notification arbitraire (ex. `run.delta` émis par un provider)
    /// sur les deux canaux : objets (webhooks/tests) et trames WS pré-sérialisées.
    pub fn publish(&self, notification: Notification) {
        publish_both(&self.notifications, &self.notification_frames, notification);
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
        self.update_thread_with_agent(UpdateThreadParams {
            thread_id,
            title,
            provider_id,
            model_id,
            model_variant,
            runtime_mode,
            agent_id: None,
        })
        .await
    }

    pub async fn update_thread_with_agent(
        &self,
        params: UpdateThreadParams,
    ) -> Result<SubmitOutcome, OrchestratorError> {
        let UpdateThreadParams {
            thread_id,
            title,
            provider_id,
            model_id,
            model_variant,
            runtime_mode,
            agent_id,
        } = params;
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
        from_message_id: MessageId,
        restore_files: bool,
    ) -> Result<SubmitOutcome, OrchestratorError> {
        self.submit(
            Some(thread_id),
            Command::RestoreToMessage {
                restore_id: RestoreId::new(),
                from_message_id,
                conversation_rollback: false,
                agent_delegates: false,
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

    /// Restauration unifiée par checkpoint : soumet la demande, puis attend
    /// sa fin (borne `RESTORE_TIMEOUT`) sans jamais bloquer l'acteur.
    pub async fn restore_checkpoint_wait(
        &self,
        thread_id: ThreadId,
        checkpoint_id: CheckpointId,
        conversation_rollback: bool,
        agent_delegates: bool,
    ) -> Result<RestoreId, OrchestratorError> {
        let restore_id = RestoreId::new();
        let rx = self.register_restore_waiter(restore_id);
        if let Err(err) = self
            .submit(
                Some(thread_id),
                Command::RestoreCheckpoint {
                    restore_id,
                    checkpoint_id,
                    conversation_rollback,
                    agent_delegates,
                },
            )
            .await
        {
            self.drop_restore_waiter(restore_id);
            return Err(err);
        }
        self.await_restore(restore_id, rx).await?;
        Ok(restore_id)
    }

    /// Variante « rewind » de `restore_checkpoint_wait`.
    pub async fn restore_to_message_wait(
        &self,
        params: RestoreToMessageWaitParams,
    ) -> Result<RestoreId, OrchestratorError> {
        let RestoreToMessageWaitParams {
            thread_id,
            from_message_id,
            conversation_rollback,
            agent_delegates,
            restore_files,
        } = params;
        let restore_id = RestoreId::new();
        let rx = self.register_restore_waiter(restore_id);
        if let Err(err) = self
            .submit(
                Some(thread_id),
                Command::RestoreToMessage {
                    restore_id,
                    from_message_id,
                    conversation_rollback,
                    agent_delegates,
                    restore_files,
                },
            )
            .await
        {
            self.drop_restore_waiter(restore_id);
            return Err(err);
        }
        self.await_restore(restore_id, rx).await?;
        Ok(restore_id)
    }

    fn register_restore_waiter(
        &self,
        restore_id: RestoreId,
    ) -> oneshot::Receiver<Result<(), String>> {
        let (tx, rx) = oneshot::channel();
        crate::lock_mutex(&self.restore_waiters).insert(restore_id, tx);
        rx
    }

    fn drop_restore_waiter(&self, restore_id: RestoreId) {
        crate::lock_mutex(&self.restore_waiters).remove(&restore_id);
    }

    async fn await_restore(
        &self,
        restore_id: RestoreId,
        rx: oneshot::Receiver<Result<(), String>>,
    ) -> Result<(), OrchestratorError> {
        match tokio::time::timeout(RESTORE_TIMEOUT, rx).await {
            Ok(Ok(Ok(()))) => Ok(()),
            Ok(Ok(Err(message))) => Err(OrchestratorError::RestoreFailed(message)),
            Ok(Err(_)) => Err(OrchestratorError::RestoreFailed(
                "restauration interrompue".to_owned(),
            )),
            Err(_) => {
                self.drop_restore_waiter(restore_id);
                Err(OrchestratorError::RestoreTimeout)
            }
        }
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

/// Canaux de publication des notifications : objets typés (webhooks/tests via
/// `Orchestrator::subscribe`) et trames JSON pré-sérialisées (`subscribe_frames`,
/// connexions WS). Une notification publiée alimente les deux canaux de façon
/// cohérente.
#[derive(Debug, Clone)]
struct NotificationChannels {
    notifications: broadcast::Sender<Notification>,
    frames: broadcast::Sender<Arc<str>>,
}

impl NotificationChannels {
    fn has_receivers(&self) -> bool {
        self.notifications.receiver_count() > 0 || self.frames.receiver_count() > 0
    }

    fn send(&self, notification: Notification) {
        publish_both(&self.notifications, &self.frames, notification);
    }

    fn publish<P: Serialize>(&self, method: NotificationMethod, params: &P) {
        match Notification::new(method, params) {
            Ok(notification) => self.send(notification),
            Err(err) => error!(error = %err, "failed to serialize notification"),
        }
    }
}

/// Publie sur les deux canaux. La trame WS n'est sérialisée qu'une fois, et
/// seulement si au moins un abonné trame existe ; les abonnés objets
/// reçoivent la notification inchangée (comportement octet-identique).
fn publish_both(
    notifications: &broadcast::Sender<Notification>,
    frames: &broadcast::Sender<Arc<str>>,
    notification: Notification,
) {
    let frame: Option<Arc<str>> = if frames.receiver_count() > 0 {
        match serde_json::to_string(&notification) {
            Ok(text) => Some(Arc::from(text)),
            Err(err) => {
                error!(error = %err, "failed to serialize notification frame");
                None
            }
        }
    } else {
        None
    };
    let _ = notifications.send(notification);
    if let Some(frame) = frame {
        let _ = frames.send(frame);
    }
}

async fn run_actor(
    store: Store,
    mut states: HashMap<ThreadId, ThreadState>,
    notifications: NotificationChannels,
    restore_waiters: RestoreWaiters,
    mut rx: mpsc::Receiver<ActorMessage>,
) {
    while let Some(message) = rx.recv().await {
        match message {
            ActorMessage::Submit {
                thread_id,
                command,
                reply,
            } => {
                let result = handle_submit(
                    &store,
                    &mut states,
                    &notifications,
                    &restore_waiters,
                    thread_id,
                    *command,
                )
                .await;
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
    // Borne le journal d'activité : dernières entrées par thread conservées.
    let _ = store.purge_activity(ACTIVITY_RETENTION_PER_THREAD).await?;

    let loaded = store.load_thread_states().await?;
    let mut states = HashMap::with_capacity(loaded.len());
    for mut state in loaded {
        let Some(thread_id) = state.id else {
            continue;
        };
        // Restauration interrompue par l'arrêt : la troncature n'a pas été
        // commitée, le domaine est intact. On retire l'effet en attente,
        // on restaure le snapshot de sécurité s'il existe (le disque a pu
        // être restauré, voire le rollback natif déjà appliqué : remettre
        // le disque cohérent avec le domaine intact et invalider la
        // session provider), puis on lève `pending_restore`.
        if let Some(pending) = state.pending_restore.clone() {
            if let Err(err) = store
                .discard_restore_effects(thread_id, pending.restore_id)
                .await
            {
                error!(%thread_id, restore_id = %pending.restore_id, error = %err, "recovery: cannot discard pending restore effects");
            }
            let mut safety_restored = false;
            if pending.restore_files {
                // Dépôt Git : worktree du thread, sinon dépôt projet
                // (thread sans worktree d'un projet Git).
                let mut git_path: Option<PathBuf> = state
                    .config
                    .as_ref()
                    .and_then(|config| config.worktree.clone())
                    .map(|worktree| PathBuf::from(worktree.path));
                if git_path.is_none()
                    && let Some(project_id) = state.config.as_ref().map(|config| config.project_id)
                {
                    match store.get_project(project_id).await {
                        Ok(Some(project)) if project.is_git => {
                            git_path = Some(PathBuf::from(project.path));
                        }
                        Ok(_) => {}
                        Err(err) => {
                            error!(%thread_id, restore_id = %pending.restore_id, error = %err, "recovery: cannot load project for safety restore")
                        }
                    }
                }
                if let Some(path_buf) = git_path
                    && let path = path_buf.as_path()
                    && path.exists()
                {
                    // `Vcs::new` : seul le chemin du dépôt compte pour
                    // resolve/restore (la racine des worktrees est inutilisée).
                    let vcs = rucher_vcs::Vcs::new(std::path::PathBuf::new());
                    let safety_ref = rucher_vcs::Vcs::safety_ref(thread_id, pending.restore_id);
                    match vcs.resolve_ref(path, &safety_ref).await {
                        Ok(Some(safety_commit)) => {
                            match vcs
                                .restore_checkpoint_exact(path, &safety_commit, None)
                                .await
                            {
                                Ok(()) => safety_restored = true,
                                Err(err) => {
                                    error!(%thread_id, restore_id = %pending.restore_id, error = %err, "recovery: failed to restore safety snapshot")
                                }
                            }
                        }
                        Ok(None) => {}
                        Err(err) => {
                            error!(%thread_id, restore_id = %pending.restore_id, error = %err, "recovery: cannot resolve safety ref")
                        }
                    }
                }
            }
            if safety_restored
                && let Err(err) = store
                    .delete_meta(format!("provider_session:{thread_id}"))
                    .await
            {
                error!(%thread_id, error = %err, "recovery: cannot invalidate provider session after safety restore");
            }
            for key in [
                format!("restore_native_done:{}", pending.restore_id),
                format!("restore_git_done:{}", pending.restore_id),
            ] {
                if let Err(err) = store.delete_meta(key.clone()).await {
                    warn!(%thread_id, key, error = %err, "recovery: cannot clear restore marker");
                }
            }
            let now = now_ms();
            let ctx = CommandContext::new(now);
            match decide(
                &state,
                Command::RestoreFailed {
                    restore_id: pending.restore_id,
                    error: "restauration interrompue par redémarrage".to_owned(),
                },
                &ctx,
            ) {
                Ok(events) if !events.is_empty() => {
                    let batch = CommitBatch::new(thread_id, now)
                        .with_events(events.clone())
                        .with_effects(effects_for(&events));
                    if let Err(err) = store.commit(batch).await {
                        error!(%thread_id, error = %err, "recovery: cannot commit restore failure");
                    } else {
                        state.apply_all(&events);
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    error!(%thread_id, error = %err, "recovery: cannot clear pending restore");
                }
            }
            warn!(
                %thread_id,
                restore_id = %pending.restore_id,
                safety_ref = %format!("refs/rucher/safety/{thread_id}/{}", pending.restore_id),
                safety_restored,
                "pending restore cleared after restart; disk restored from the safety snapshot when one existed, domain left intact"
            );
        }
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
                    #[cfg(debug_assertions)]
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
    notifications: &NotificationChannels,
    restore_waiters: &RestoreWaiters,
    thread_id: Option<ThreadId>,
    command: Command,
) -> Result<SubmitOutcome, OrchestratorError> {
    let now = now_ms();
    // Pas de clone profond : on emprunte le `ThreadState` existant pour
    // `decide`, et on ne construit un état neuf que pour une création.
    let (resolved_id, is_new) = match thread_id {
        Some(id) => {
            if states.contains_key(&id) {
                (id, false)
            } else if matches!(command, Command::CreateThread { .. }) {
                (id, true)
            } else {
                return Err(OrchestratorError::ThreadNotFound(id));
            }
        }
        None => (CommandContext::new(now).thread_id, true),
    };

    let mut ctx = CommandContext::new(now);
    if is_new {
        ctx.thread_id = resolved_id;
    }
    let (queued, events) = {
        let new_state;
        let base_state: &ThreadState = if is_new {
            new_state = ThreadState::new();
            &new_state
        } else {
            match states.get(&resolved_id) {
                Some(state) => state,
                None => return Err(OrchestratorError::ThreadNotFound(resolved_id)),
            }
        };
        let queued = matches!(command, Command::SendMessage { .. }) && base_state.has_active_run();
        let events = decide(base_state, command, &ctx)?;
        (queued, events)
    };
    if events.is_empty() {
        return Ok(SubmitOutcome {
            thread_id: resolved_id,
            queued,
            events,
        });
    }

    let effects = effects_for(&events);
    let mut batch = CommitBatch::new(resolved_id, now)
        .with_events(events.clone())
        .with_effects(effects);
    // Troncature + invalidation de session dans la même transaction (Handoff).
    if events.iter().any(|event| {
        matches!(
            event,
            Event::RestoreCompleted {
                strategy: RestoreStrategy::Handoff,
                ..
            }
        )
    }) {
        batch.meta_deletes = vec![format!("provider_session:{resolved_id}")];
    }
    store.commit(batch).await?;

    let state = states.entry(resolved_id).or_default();
    state.apply_all(&events);
    notify_restore_waiters(restore_waiters, &events);
    #[cfg(debug_assertions)]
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

/// Notifie les handlers RPC attendant la fin d'une restauration.
fn notify_restore_waiters(waiters: &RestoreWaiters, events: &[Event]) {
    for event in events {
        let (restore_id, outcome) = match event {
            Event::RestoreCompleted { restore_id, .. } => (*restore_id, Ok(())),
            Event::RestoreFailed {
                restore_id, error, ..
            } => (*restore_id, Err(error.clone())),
            _ => continue,
        };
        if let Some(sender) = crate::lock_mutex(waiters).remove(&restore_id) {
            let _ = sender.send(outcome);
        }
    }
}

async fn publish_for_events(
    store: &Store,
    notifications: &NotificationChannels,
    thread_id: ThreadId,
    events: &[Event],
) {
    // Requêtes ciblées uniquement : aucun abonné (objets ou trames WS) ⇒
    // aucun fetch notification, mais les appends d'activité et annulations
    // de sous-agents ci-dessous restent effectués.
    let has_receivers = notifications.has_receivers();
    let summary: Option<ThreadSummary> = if has_receivers {
        match store.get_thread_summary(thread_id).await {
            Ok(summary) => summary,
            Err(err) => {
                error!(%thread_id, error = %err, "failed to load thread summary for notifications");
                None
            }
        }
    } else {
        None
    };

    for event in events {
        match event {
            Event::RunStarted { run_id, .. } => {
                if has_receivers && let Some(summary) = summary.as_ref() {
                    match store.get_run(thread_id, *run_id).await {
                        Ok(Some(run)) => {
                            publish_run_started(notifications, summary, run);
                        }
                        Ok(None) => {}
                        Err(err) => {
                            error!(%thread_id, %run_id, error = %err, "failed to load run for notifications");
                        }
                    }
                }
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
                if has_receivers && let Some(summary) = summary.as_ref() {
                    match store.get_run(thread_id, *run_id).await {
                        Ok(Some(run)) => {
                            publish_run_completed(notifications, summary, run, message.clone());
                        }
                        Ok(None) => {}
                        Err(err) => {
                            error!(%thread_id, %run_id, error = %err, "failed to load run for notifications");
                        }
                    }
                }
            }
            Event::RunFailed { run_id, .. }
            | Event::RunCancelled { run_id, .. }
            | Event::RunInterrupted { run_id, .. } => {
                if has_receivers && let Some(summary) = summary.as_ref() {
                    match store.get_run(thread_id, *run_id).await {
                        Ok(Some(run)) => {
                            publish_run_completed(notifications, summary, run, None);
                        }
                        Ok(None) => {}
                        Err(err) => {
                            error!(%thread_id, %run_id, error = %err, "failed to load run for notifications");
                        }
                    }
                }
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
            Event::RestoreRequested {
                checkpoint_id,
                run_ids,
                at,
                ..
            } => {
                let entry = NewActivity {
                    thread_id: Some(thread_id),
                    run_id: run_ids.first().copied(),
                    kind: ActivityKind::Effect,
                    message: match checkpoint_id {
                        Some(checkpoint_id) => {
                            format!("Restauration demandée vers le checkpoint {checkpoint_id}")
                        }
                        None => "Rewind demandé".to_owned(),
                    },
                    created_at: *at,
                };
                append_and_publish(store, notifications, entry).await;
            }
            Event::RestoreCompleted { at, run_ids, .. } => {
                let entry = NewActivity {
                    thread_id: Some(thread_id),
                    run_id: run_ids.first().copied(),
                    kind: ActivityKind::Checkpoint,
                    message: "Restauration terminée".to_owned(),
                    created_at: *at,
                };
                append_and_publish(store, notifications, entry).await;
            }
            Event::RestoreFailed { error, at, .. } => {
                let entry = NewActivity {
                    thread_id: Some(thread_id),
                    run_id: None,
                    kind: ActivityKind::Error,
                    message: format!("Restauration échouée: {error}"),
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

    if has_receivers
        && events.iter().any(|event| {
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
        })
    {
        match store.load_queue(thread_id).await {
            Ok(Some(turns)) => {
                publish(
                    notifications,
                    NotificationMethod::QueueUpdated,
                    &QueueUpdated { thread_id, turns },
                );
            }
            Ok(None) => {}
            Err(err) => {
                error!(%thread_id, error = %err, "failed to load queue for notifications");
            }
        }
    }

    if let Some(summary) = summary {
        publish(notifications, NotificationMethod::ThreadUpdated, &summary);
    }
}

fn publish_run_started(notifications: &NotificationChannels, summary: &ThreadSummary, run: Run) {
    publish(
        notifications,
        NotificationMethod::RunStarted,
        &RunStarted {
            thread: summary.clone(),
            run,
        },
    );
}

fn publish_run_completed(
    notifications: &NotificationChannels,
    summary: &ThreadSummary,
    run: Run,
    message: Option<Message>,
) {
    publish(
        notifications,
        NotificationMethod::RunCompleted,
        &RunCompleted {
            thread: summary.clone(),
            run,
            message,
        },
    );
}

async fn append_and_publish(
    store: &Store,
    notifications: &NotificationChannels,
    entry: NewActivity,
) {
    match store.append_activity(entry).await {
        Ok(entry) => publish(notifications, NotificationMethod::ActivityAppended, &entry),
        Err(err) => error!(error = %err, "failed to append activity entry"),
    }
}

fn publish<P: Serialize>(
    notifications: &NotificationChannels,
    method: NotificationMethod,
    params: &P,
) {
    notifications.publish(method, params);
}

fn short_commit(commit: &str) -> &str {
    commit.get(..8).unwrap_or(commit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rucher_protocol::{DeltaKind, MessageId, RunDelta};

    fn delta_notification() -> Notification {
        Notification::new(
            NotificationMethod::RunDelta,
            &RunDelta {
                thread_id: ThreadId::new(),
                run_id: RunId::new(),
                message_id: MessageId::new(),
                kind: DeltaKind::Text,
                delta: "bonjour".repeat(100),
            },
        )
        .unwrap()
    }

    #[tokio::test]
    async fn publish_both_feeds_object_and_identical_frame_channels() {
        let (notifications, _) = broadcast::channel(16);
        let (frames, _) = broadcast::channel(16);
        let mut objects = notifications.subscribe();
        let mut frame_a = frames.subscribe();
        let mut frame_b = frames.subscribe();
        let notification = delta_notification();
        publish_both(&notifications, &frames, notification.clone());
        assert_eq!(objects.recv().await.unwrap(), notification);
        let expected = serde_json::to_string(&notification).unwrap();
        let fa = frame_a.recv().await.unwrap();
        let fb = frame_b.recv().await.unwrap();
        assert_eq!(&*fa, expected);
        assert_eq!(&*fb, expected);
        let parsed: Notification = serde_json::from_str(&fa).unwrap();
        assert_eq!(parsed, notification);
        let payload: RunDelta = parsed.params_as().unwrap();
        assert_eq!(payload.delta.len(), 700);
    }

    #[tokio::test]
    async fn publish_both_without_frame_subscribers_skips_serialization() {
        let (notifications, _) = broadcast::channel(16);
        let (frames, _) = broadcast::channel(16);
        let mut objects = notifications.subscribe();
        publish_both(&notifications, &frames, delta_notification());
        assert!(objects.recv().await.is_ok());
        // Aucun abonné trame au moment de la publication : rien n'est mis en
        // attente pour un futur abonné.
        let mut late = frames.subscribe();
        assert!(matches!(
            late.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
    }
}
