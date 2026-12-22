use rucher_protocol::{
    Checkpoint, CheckpointId, Message, PermissionDecision, PermissionId, PermissionRequest, Run,
    RunId, ThreadId, Usage,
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
    ThreadArchived {
        at: i64,
    },
    MessageAdded {
        message: Message,
    },
    TurnQueued {
        run: Run,
    },
    /// Un run en file devient le run actif (déclenche l'effet `StartRun`).
    RunPromoted {
        thread_id: ThreadId,
        run_id: RunId,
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
}

impl Event {
    /// Nom stable du type d'événement (colonne `kind` du log).
    pub fn kind(&self) -> &'static str {
        match self {
            Self::ThreadCreated { .. } => "threadCreated",
            Self::ThreadArchived { .. } => "threadArchived",
            Self::MessageAdded { .. } => "messageAdded",
            Self::TurnQueued { .. } => "turnQueued",
            Self::RunPromoted { .. } => "runPromoted",
            Self::RunStarted { .. } => "runStarted",
            Self::PermissionRequested { .. } => "permissionRequested",
            Self::PermissionResolved { .. } => "permissionResolved",
            Self::RunCompleted { .. } => "runCompleted",
            Self::RunFailed { .. } => "runFailed",
            Self::RunCancelled { .. } => "runCancelled",
            Self::RunInterrupted { .. } => "runInterrupted",
            Self::CheckpointRecorded { .. } => "checkpointRecorded",
            Self::RollbackRequested { .. } => "rollbackRequested",
        }
    }

    /// Date de l'événement (colonne `at` du log).
    pub fn at(&self) -> i64 {
        match self {
            Self::ThreadCreated { created_at, .. } => *created_at,
            Self::ThreadArchived { at } => *at,
            Self::MessageAdded { message } => message.created_at,
            Self::TurnQueued { run } => run.created_at,
            Self::RunPromoted { at, .. } => *at,
            Self::RunStarted { started_at, .. } => *started_at,
            Self::PermissionRequested { permission } => permission.created_at,
            Self::PermissionResolved { resolved_at, .. } => *resolved_at,
            Self::RunCompleted { finished_at, .. } => *finished_at,
            Self::RunFailed { finished_at, .. } => *finished_at,
            Self::RunCancelled { finished_at, .. } => *finished_at,
            Self::RunInterrupted { finished_at, .. } => *finished_at,
            Self::CheckpointRecorded { checkpoint } => checkpoint.created_at,
            Self::RollbackRequested { at, .. } => *at,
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
        }
    }

    /// Thread auquel l'effet se rattache (ordonnancement par thread).
    pub fn thread_id(&self) -> ThreadId {
        match self {
            Self::StartRun { thread_id, .. }
            | Self::CancelRun { thread_id, .. }
            | Self::RespondPermission { thread_id, .. }
            | Self::CaptureCheckpoint { thread_id, .. }
            | Self::Rollback { thread_id, .. } => *thread_id,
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
        }
    }
}

/// Dérive les effets à exécuter après commit, dans l'ordre des événements.
///
/// L'ordre est significatif : pour un tour terminé suivi d'un tour en file,
/// `CaptureCheckpoint` précède `StartRun` du tour suivant.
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
            } => effects.push(Effect::CancelRun {
                thread_id: *thread_id,
                run_id: *run_id,
            }),
            Event::RunCompleted {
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
            Event::ThreadCreated { .. }
            | Event::ThreadArchived { .. }
            | Event::MessageAdded { .. }
            | Event::TurnQueued { .. }
            | Event::RunStarted { .. }
            | Event::PermissionRequested { .. }
            | Event::RunFailed { .. }
            | Event::RunInterrupted { .. }
            | Event::CheckpointRecorded { .. } => {}
        }
    }
    effects
}
