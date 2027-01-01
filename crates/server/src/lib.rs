//! Serveur : orchestrateur event-sourced de l'état des threads, workers
//! d'effets à voies (provider/VCS), runtime des providers et du VCS, RPC
//! WebSocket/HTTP, authentification et pairing, terminaux PTY.

pub mod attachments;
mod auth;
pub mod delegation;
mod error;
mod export;
mod fs_ops;
mod http;
mod notifications;
mod orchestrator;
mod private_fs;
mod provider_runtime;
pub mod registry;
mod server_info;
mod terminal;
mod title;
mod vcs_runtime;
mod worker;

pub use auth::{AuthError, AuthState, Scopes};
pub use delegation::{Delegation, ParsedDelegations, parse_delegations};
pub use error::OrchestratorError;
pub use http::{AppState, publish_stopping, router, serve, serve_with_shutdown};
pub use notifications::spawn_webhook_dispatcher;
pub use orchestrator::{
    Orchestrator, RestoreToMessageWaitParams, SubmitOutcome, UpdateThreadParams,
};
pub use private_fs::write_private_file;
pub use provider_runtime::ProviderRuntime;
pub use registry::SharedRegistry;
pub use rucher_protocol::NotificationsConfig;
pub use server_info::{
    InstanceLock, ServerInfo, read_server_info, server_json_path, write_server_info,
};
pub use terminal::TerminalManager;
pub use vcs_runtime::VcsExecutor;
pub use worker::{EffectError, EffectExecutor, EffectWorker, WorkerConfig, WorkerHandles};

/// Erreur de démarrage/serveur HTTP.
#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("another server instance is already running for this data directory")]
    AlreadyRunning,
}

impl From<ServerError> for rucher_protocol::RucherError {
    fn from(err: ServerError) -> Self {
        Self::Message(err.to_string())
    }
}

use std::time::{SystemTime, UNIX_EPOCH};

/// Verrouille un mutex en récupérant l'état même si un thread l'a empoisonné :
/// un panic dans une tâche ne doit pas faire échouer toutes les requêtes suivantes.
pub(crate) fn lock_mutex<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            tracing::error!("mutex empoisonné : récupération de l'état interne");
            poisoned.into_inner()
        }
    }
}

/// Horodatage courant en millisecondes UTC (seule lecture d'horloge du serveur).
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}
