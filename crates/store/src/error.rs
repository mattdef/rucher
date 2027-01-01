use rucher_protocol::{RucherError, ThreadId};

/// Erreurs de la couche de persistance.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("store writer is closed")]
    Closed,
    #[error("home directory unavailable")]
    HomeDirUnavailable,
    #[error("unsupported database schema version {0}")]
    UnsupportedSchema(i64),
    #[error("invalid stored value: {0}")]
    InvalidStoredValue(String),
    #[error("thread {0} not found")]
    ThreadNotFound(ThreadId),
    #[error("run {0} not found")]
    RunNotFound(rucher_protocol::RunId),
    #[error("project already exists at {0}")]
    ProjectAlreadyExists(String),
    #[error("outbox item {0} not found")]
    OutboxItemNotFound(i64),
    #[error("outbox item {0} is not leased")]
    OutboxItemNotLeased(i64),
    #[error("injected commit failure")]
    InjectedFailure,
}

impl From<StoreError> for RucherError {
    fn from(err: StoreError) -> Self {
        Self::Message(err.to_string())
    }
}
