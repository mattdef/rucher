use rucher_protocol::{CheckpointId, PermissionId, RunId};

/// Erreur de domaine : commande invalide pour l'état courant du thread.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DomainError {
    #[error("thread already exists")]
    ThreadAlreadyExists,
    #[error("thread is not created")]
    ThreadNotCreated,
    #[error("thread is archived")]
    ThreadArchived,
    #[error("thread is busy")]
    ThreadBusy,
    #[error("invalid thread configuration: {0}")]
    InvalidConfig(String),
    #[error("message is empty")]
    EmptyMessage,
    #[error("no active run")]
    NoActiveRun,
    #[error("run {0} not found")]
    RunNotFound(RunId),
    #[error("run {0} is not active")]
    RunNotActive(RunId),
    #[error("run {0} is not completed")]
    RunNotCompleted(RunId),
    #[error("permission {0} is not pending")]
    PermissionNotPending(PermissionId),
    #[error("checkpoint {0} not found")]
    CheckpointNotFound(CheckpointId),
    #[error("rollback is not supported by this thread's provider")]
    RollbackUnsupported,
}
