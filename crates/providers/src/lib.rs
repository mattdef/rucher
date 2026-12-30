//! Providers d'agents de code : capacités, registre, fake, ACP, Codex et supervision.
//!
//! L'orchestration ne dépend que de [`ProviderCapabilities`] et [`ProviderEvent`] ;
//! les noms et particularités des providers restent confinés dans cette crate.

mod acp;
mod agents;
mod binary;
mod codex;
mod error;
mod fake;
mod jsonrpc_stdio;
mod registry;
mod supervise;
mod traits;
#[cfg(windows)]
mod win_job;

pub use acp::AcpProvider;
pub use agents::{
    AgentCatalog, AgentConfig, AgentDef, AgentsConfig, MAX_DELEGATION_TASK_BYTES,
    MAX_DELEGATIONS_PER_ROUND, MAX_SUBAGENT_CONTEXT_CHARS, ResolvedAgentExec,
};
pub use binary::{
    ResolvedCommand, antigravity_install_candidates, find_in_path, resolve_antigravity_command,
    resolve_codex_command, resolve_opencode_command, resolve_vibe_acp_command,
};
pub use codex::CodexProvider;
pub use error::ProviderError;
pub use fake::{FakeProvider, FakeScenario, FakeStep, FakeTurn, fake_provider_info};
pub use jsonrpc_stdio::{Incoming, JsonRpcError, RpcClient, RpcConnection, spawn_jsonrpc};
pub use registry::{ProviderConfig, ProviderRegistry, ProvidersConfig, fake_enabled_from_env};
pub use supervise::{
    ChildPipes, MAX_STDERR_LINE_CHARS, MAX_STDERR_LINES, ProcessTree, StderrBuffer, SupervisedChild,
};
pub use traits::{
    Provider, ProviderEvent, ProviderFuture, ProviderSession, StartSessionParams, TurnPart,
    TurnPrompt,
};

/// Verrouille un mutex en récupérant l'état même si un thread l'a empoisonné.
pub(crate) fn lock_mutex<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            tracing::error!("mutex empoisonné : récupération de l'état interne");
            poisoned.into_inner()
        }
    }
}
