use rucher_protocol::{
    Checkpoint, CheckpointId, Message, MessageId, PermissionDecision, PermissionId,
    PermissionRequest, RestoreId, Run, RunId, RuntimeMode, ThreadId, Usage,
};
use serde::{Deserialize, Serialize};

use crate::ThreadConfig;

/// Événements de domaine, persistés dans le log et appliqués aux projections.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Event {
    ThreadCreated {
        thread_id: ThreadId,
        config: ThreadConfig,
        created_at: i64,
    },
    ThreadUpdated {
        title: String,
        provider_id: String,
        model_id: String,
        model_variant: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
        runtime_mode: RuntimeMode,
        at: i64,
    },
    ThreadOrganized {
        title: Option<String>,
        pinned: Option<bool>,
        settled: Option<bool>,
        snoozed_until: Option<i64>,
        clear_snooze: bool,
        last_read_at: Option<i64>,
        at: i64,
    },
    ThreadArchived {
        at: i64,
    },
    ThreadUnarchived {
        at: i64,
    },
    MessageAdded {
        message: Message,
    },
    TurnQueued {
        run: Run,
    },
    QueuedTurnEdited {
        run_id: RunId,
        content: String,
        at: i64,
    },
    QueuedTurnRemoved {
        thread_id: ThreadId,
        run_id: RunId,
        at: i64,
    },
    /// Un run en file devient le run actif (déclenche l'effet `StartRun`).
    RunPromoted {
        thread_id: ThreadId,
        run_id: RunId,
        at: i64,
    },
    QueuedTurnPromoted {
        thread_id: ThreadId,
        run_id: RunId,
        at: i64,
    },
    ThreadRewound {
        thread_id: ThreadId,
        from_message_id: rucher_protocol::MessageId,
        at: i64,
    },
    RunStarted {
        run_id: RunId,
        started_at: i64,
    },
    PermissionRequested {
        permission: PermissionRequest,
    },
    PermissionResolved {
        thread_id: ThreadId,
        run_id: RunId,
        permission_id: PermissionId,
        decision: PermissionDecision,
        resolved_at: i64,
    },
    RunCompleted {
        thread_id: ThreadId,
        run_id: RunId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<Message>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
        finished_at: i64,
    },
    RunFailed {
        /// Défaut pour les événements persistés avant cette unification du
        /// time travel (rejeu uniquement ; `decide` le renseigne toujours).
        /// Défaut nil explicite et déterministe : `ThreadId::default()`
        /// génèrerait un nouvel UUID à chaque désérialisation.
        #[serde(default = "ThreadId::nil")]
        thread_id: ThreadId,
        run_id: RunId,
        error: String,
        finished_at: i64,
    },
    RunCancelled {
        thread_id: ThreadId,
        run_id: RunId,
        finished_at: i64,
    },
    RunInterrupted {
        thread_id: ThreadId,
        run_id: RunId,
        finished_at: i64,
    },
    CheckpointRecorded {
        checkpoint: Checkpoint,
    },
    RollbackRequested {
        thread_id: ThreadId,
        checkpoint_id: CheckpointId,
        run_id: RunId,
        at: i64,
    },
    /// Restauration demandée (time travel) : les runs/messages à retirer sont
    /// calculés par position par `decide` et portés explicitement par
    /// l'événement ; la troncature n'a lieu qu'à `RestoreCompleted`.
    RestoreRequested {
        thread_id: ThreadId,
        restore_id: RestoreId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checkpoint_id: Option<CheckpointId>,
        run_ids: Vec<RunId>,
        message_ids: Vec<MessageId>,
        strategy: RestoreStrategy,
        #[serde(default)]
        restore_files: bool,
        at: i64,
    },
    RestoreCompleted {
        thread_id: ThreadId,
        restore_id: RestoreId,
        run_ids: Vec<RunId>,
        message_ids: Vec<MessageId>,
        strategy: RestoreStrategy,
        at: i64,
    },
    RestoreFailed {
        thread_id: ThreadId,
        restore_id: RestoreId,
        error: String,
        at: i64,
    },
}

/// Stratégie de restauration conversationnelle résolue par `decide`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum RestoreStrategy {
    /// Rollback conversationnel natif du provider avant la restauration Git.
    Native,
    /// Reconstruction de contexte : session provider invalidée, les messages
    /// restants sont réinjectés bornés au run suivant.
    #[default]
    Handoff,
}

impl Event {
    /// Nom stable du type d'événement (colonne `kind` du log).
    pub fn kind(&self) -> &'static str {
        match self {
            Self::ThreadCreated { .. } => "threadCreated",
            Self::ThreadUpdated { .. } => "threadUpdated",
            Self::ThreadOrganized { .. } => "threadOrganized",
            Self::ThreadArchived { .. } => "threadArchived",
            Self::ThreadUnarchived { .. } => "threadUnarchived",
            Self::MessageAdded { .. } => "messageAdded",
            Self::TurnQueued { .. } => "turnQueued",
            Self::QueuedTurnEdited { .. } => "queuedTurnEdited",
            Self::QueuedTurnRemoved { .. } => "queuedTurnRemoved",
            Self::RunPromoted { .. } => "runPromoted",
            Self::QueuedTurnPromoted { .. } => "queuedTurnPromoted",
            Self::ThreadRewound { .. } => "threadRewound",
            Self::RunStarted { .. } => "runStarted",
            Self::PermissionRequested { .. } => "permissionRequested",
            Self::PermissionResolved { .. } => "permissionResolved",
            Self::RunCompleted { .. } => "runCompleted",
            Self::RunFailed { .. } => "runFailed",
            Self::RunCancelled { .. } => "runCancelled",
            Self::RunInterrupted { .. } => "runInterrupted",
            Self::CheckpointRecorded { .. } => "checkpointRecorded",
            Self::RollbackRequested { .. } => "rollbackRequested",
            Self::RestoreRequested { .. } => "restoreRequested",
            Self::RestoreCompleted { .. } => "restoreCompleted",
            Self::RestoreFailed { .. } => "restoreFailed",
        }
    }

    /// Date de l'événement (colonne `at` du log).
    pub fn at(&self) -> i64 {
        match self {
            Self::ThreadCreated { created_at, .. } => *created_at,
            Self::ThreadUpdated { at, .. }
            | Self::ThreadOrganized { at, .. }
            | Self::ThreadArchived { at }
            | Self::ThreadUnarchived { at }
            | Self::QueuedTurnEdited { at, .. }
            | Self::QueuedTurnRemoved { at, .. }
            | Self::RunPromoted { at, .. }
            | Self::QueuedTurnPromoted { at, .. }
            | Self::ThreadRewound { at, .. }
            | Self::RestoreRequested { at, .. }
            | Self::RestoreCompleted { at, .. }
            | Self::RestoreFailed { at, .. }
            | Self::RollbackRequested { at, .. } => *at,
            Self::MessageAdded { message } => message.created_at,
            Self::TurnQueued { run } => run.created_at,
            Self::RunStarted { started_at, .. } => *started_at,
            Self::PermissionRequested { permission } => permission.created_at,
            Self::PermissionResolved { resolved_at, .. } => *resolved_at,
            Self::RunCompleted { finished_at, .. } => *finished_at,
            Self::RunFailed { finished_at, .. } => *finished_at,
            Self::RunCancelled { finished_at, .. } => *finished_at,
            Self::RunInterrupted { finished_at, .. } => *finished_at,
            Self::CheckpointRecorded { checkpoint } => checkpoint.created_at,
        }
    }
}

/// Effets ordonnés dérivés des événements commités (exécutés par les workers).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Effect {
    StartRun {
        thread_id: ThreadId,
        run_id: RunId,
    },
    CancelRun {
        thread_id: ThreadId,
        run_id: RunId,
    },
    RespondPermission {
        thread_id: ThreadId,
        run_id: RunId,
        permission_id: PermissionId,
        decision: PermissionDecision,
    },
    CaptureCheckpoint {
        thread_id: ThreadId,
        run_id: RunId,
    },
    Rollback {
        thread_id: ThreadId,
        checkpoint_id: CheckpointId,
        run_id: RunId,
    },
    /// Exécuteur unique de restauration (time travel), voie VCS.
    Restore {
        thread_id: ThreadId,
        restore_id: RestoreId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checkpoint_id: Option<CheckpointId>,
        run_ids: Vec<RunId>,
        strategy: RestoreStrategy,
        #[serde(default)]
        restore_files: bool,
    },
}

impl Effect {
    /// Nom stable du type d'effet (colonne `kind` de l'outbox).
    pub fn kind(&self) -> &'static str {
        match self {
            Self::StartRun { .. } => "startRun",
            Self::CancelRun { .. } => "cancelRun",
            Self::RespondPermission { .. } => "respondPermission",
            Self::CaptureCheckpoint { .. } => "captureCheckpoint",
            Self::Rollback { .. } => "rollback",
            Self::Restore { .. } => "restore",
        }
    }

    /// Thread auquel l'effet se rattache (ordonnancement par thread).
    pub fn thread_id(&self) -> ThreadId {
        match self {
            Self::StartRun { thread_id, .. }
            | Self::CancelRun { thread_id, .. }
            | Self::RespondPermission { thread_id, .. }
            | Self::CaptureCheckpoint { thread_id, .. }
            | Self::Rollback { thread_id, .. }
            | Self::Restore { thread_id, .. } => *thread_id,
        }
    }

    /// Run ciblé par l'effet.
    pub fn run_id(&self) -> RunId {
        match self {
            Self::StartRun { run_id, .. }
            | Self::CancelRun { run_id, .. }
            | Self::RespondPermission { run_id, .. }
            | Self::CaptureCheckpoint { run_id, .. }
            | Self::Rollback { run_id, .. } => *run_id,
            // Une restauration cible plusieurs runs : on retient le premier
            // (ou l'identifiant nil s'il n'y en a aucun) pour l'ordonnancement.
            Self::Restore { run_ids, .. } => run_ids.first().copied().unwrap_or_else(RunId::nil),
        }
    }
}

/// Dérive les effets à exécuter après commit, dans l'ordre des événements.
pub fn effects_for(events: &[Event]) -> Vec<Effect> {
    let mut effects = Vec::new();
    for event in events {
        match event {
            Event::RunPromoted {
                thread_id, run_id, ..
            } => effects.push(Effect::StartRun {
                thread_id: *thread_id,
                run_id: *run_id,
            }),
            Event::RunCancelled {
                thread_id, run_id, ..
            } => {
                effects.push(Effect::CancelRun {
                    thread_id: *thread_id,
                    run_id: *run_id,
                });
                effects.push(Effect::CaptureCheckpoint {
                    thread_id: *thread_id,
                    run_id: *run_id,
                });
            }
            Event::RunCompleted {
                thread_id, run_id, ..
            }
            | Event::RunFailed {
                thread_id, run_id, ..
            } => effects.push(Effect::CaptureCheckpoint {
                thread_id: *thread_id,
                run_id: *run_id,
            }),
            Event::RunInterrupted {
                thread_id, run_id, ..
            } => effects.push(Effect::CaptureCheckpoint {
                thread_id: *thread_id,
                run_id: *run_id,
            }),
            Event::PermissionResolved {
                thread_id,
                run_id,
                permission_id,
                decision,
                ..
            } => effects.push(Effect::RespondPermission {
                thread_id: *thread_id,
                run_id: *run_id,
                permission_id: *permission_id,
                decision: *decision,
            }),
            Event::RollbackRequested {
                thread_id,
                checkpoint_id,
                run_id,
                ..
            } => effects.push(Effect::Rollback {
                thread_id: *thread_id,
                checkpoint_id: *checkpoint_id,
                run_id: *run_id,
            }),
            Event::RestoreRequested {
                thread_id,
                restore_id,
                checkpoint_id,
                run_ids,
                strategy,
                restore_files,
                ..
            } => effects.push(Effect::Restore {
                thread_id: *thread_id,
                restore_id: *restore_id,
                checkpoint_id: *checkpoint_id,
                run_ids: run_ids.clone(),
                strategy: *strategy,
                restore_files: *restore_files,
            }),
            Event::ThreadCreated { .. }
            | Event::ThreadUpdated { .. }
            | Event::ThreadOrganized { .. }
            | Event::ThreadArchived { .. }
            | Event::ThreadUnarchived { .. }
            | Event::MessageAdded { .. }
            | Event::TurnQueued { .. }
            | Event::QueuedTurnEdited { .. }
            | Event::QueuedTurnRemoved { .. }
            | Event::QueuedTurnPromoted { .. }
            | Event::ThreadRewound { .. }
            | Event::RunStarted { .. }
            | Event::PermissionRequested { .. }
            | Event::RestoreCompleted { .. }
            | Event::RestoreFailed { .. }
            | Event::CheckpointRecorded { .. } => {}
        }
    }
    effects
}
