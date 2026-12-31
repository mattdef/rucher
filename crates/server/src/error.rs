use rucher_core::DomainError;
use rucher_protocol::ThreadId;
use rucher_store::StoreError;

/// Erreurs de l'orchestrateur.
#[derive(Debug, thiserror::Error)]
pub enum OrchestratorError {
    #[error(transparent)]
    Domain(#[from] DomainError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("thread {0} not found")]
    ThreadNotFound(ThreadId),
    #[error("orchestrator is closed")]
    Closed,
    #[error("restore failed: {0}")]
    RestoreFailed(String),
    #[error("restore timed out")]
    RestoreTimeout,
}
