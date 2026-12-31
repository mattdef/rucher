use rucher_protocol::{
    CheckpointId, MessageAttachment, MessageId, PermissionDecision, PermissionId, RestoreId, RunId,
    RuntimeMode, SendMode, ThreadId, Usage,
};

use crate::ThreadConfig;

/// Commandes reçues par le domaine : intentions client ou retours internes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    // --- commandes client ---
    CreateThread {
        config: ThreadConfig,
    },
    ArchiveThread,
    UnarchiveThread,
    SendMessage {
        content: String,
        attachments: Vec<MessageAttachment>,
        mode: SendMode,
    },
    EditQueuedTurn {
        run_id: RunId,
        content: String,
    },
    RemoveQueuedTurn {
        run_id: RunId,
    },
    PromoteQueuedTurn {
        run_id: RunId,
    },
    UpdateThread {
        title: Option<String>,
        provider_id: Option<String>,
        model_id: Option<String>,
        model_variant: Option<Option<String>>,
        runtime_mode: Option<RuntimeMode>,
        /// `None` = inchangé.
        agent_id: Option<String>,
    },
    OrganizeThread {
        title: Option<String>,
        pinned: Option<bool>,
        settled: Option<bool>,
        snoozed_until: Option<Option<i64>>,
        mark_read: bool,
    },
    SeedMessages {
        messages: Vec<rucher_protocol::Message>,
    },
    RewindThread {
        from_message_id: MessageId,
        restore_files: bool,
    },
    Stop,
    RespondPermission {
        permission_id: PermissionId,
        decision: PermissionDecision,
    },
    Rollback {
        checkpoint_id: CheckpointId,
        /// Capacité `conversation_rollback` du provider courant (fournie par
        /// l'appelant qui interroge le registre : le domaine est pur).
        conversation_rollback: bool,
    },
    /// Restauration unifiée à la frontière d'un run (time travel) : le domaine
    /// calcule les runs/messages à retirer par position ; la stratégie est
    /// `Native` si le provider supporte le rollback conversationnel et que le
    /// thread n'est pas piloté par un agent délégant, sinon `Handoff`.
    RestoreCheckpoint {
        restore_id: RestoreId,
        checkpoint_id: CheckpointId,
        conversation_rollback: bool,
        agent_delegates: bool,
    },
    /// Variante « rewind » : tronque à partir d'un message (inclus).
    RestoreToMessage {
        restore_id: RestoreId,
        from_message_id: MessageId,
        conversation_rollback: bool,
        agent_delegates: bool,
        restore_files: bool,
    },
    /// Commande interne : restauration terminée avec succès (tronque l'état).
    RestoreCompleted {
        restore_id: RestoreId,
    },
    /// Commande interne : restauration échouée (aucune troncature).
    RestoreFailed {
        restore_id: RestoreId,
        error: String,
    },
    // --- commandes internes (workers / providers) ---
    RunStarted {
        run_id: RunId,
    },
    ProviderTurnCompleted {
        run_id: RunId,
        content: String,
        usage: Option<Usage>,
    },
    ProviderTurnFailed {
        run_id: RunId,
        message: String,
    },
    ProviderPermissionRequested {
        run_id: RunId,
        tool: String,
        detail: String,
        risk: Option<String>,
    },
    RunCancelled {
        run_id: RunId,
    },
    /// Au démarrage : un run actif sans process vivant devient `Interrupted`.
    InterruptRun {
        run_id: RunId,
    },
    CheckpointCaptured {
        run_id: RunId,
        commit: String,
        git_ref: String,
    },
}

/// Contexte fourni par l'appelant : horodatage et identifiants pré-générés.
///
/// `decide` ne lit jamais l'horloge et ne génère aucun UUID : tout vient d'ici,
/// ce qui rend les décisions déterministes et testables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandContext {
    pub now: i64,
    pub thread_id: ThreadId,
    pub run_id: RunId,
    pub user_message_id: MessageId,
    pub assistant_message_id: MessageId,
    pub permission_id: PermissionId,
    pub checkpoint_id: CheckpointId,
    pub restore_id: RestoreId,
}

impl CommandContext {
    /// Génère un contexte complet pour l'instant `now` (millisecondes UTC).
    pub fn new(now: i64) -> Self {
        Self {
            now,
            thread_id: ThreadId::new(),
            run_id: RunId::new(),
            user_message_id: MessageId::new(),
            assistant_message_id: MessageId::new(),
            permission_id: PermissionId::new(),
            checkpoint_id: CheckpointId::new(),
            restore_id: RestoreId::new(),
        }
    }
}
