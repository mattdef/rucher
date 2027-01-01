//! Persistance SQLite : événements, projections, outbox et migrations.
//!
//! Toutes les requêtes sont exécutées par un unique thread écrivain propriétaire
//! de la connexion ; l'API publique est asynchrone (canal + oneshot).

mod error;
mod outbox;
mod paths;
mod projections;
mod schema;
mod writer;

#[cfg(test)]
mod tests;

pub use error::StoreError;
pub use outbox::{
    Lane, MAX_OUTBOX_ATTEMPTS, OutboxItem, RetryOutcome, lane_for_effect, outbox_backoff_ms,
};
pub use paths::{DATABASE_FILE_NAME, database_path, resolve_config_path, resolve_data_dir};
pub use projections::{
    CommitBatch, NewActivity, Projections, ThreadGitInfo, ThreadSendInfo, ThreadWorkspaceInfo,
};
pub use writer::{DEFAULT_EVENT_RETENTION, Store, StoreOptions, commit_effects};
