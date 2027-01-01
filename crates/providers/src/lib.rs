//! Providers d'agents de code : capacités, registre, fake, ACP, Codex et supervision.
//!
//! L'orchestration ne dépend que de [`ProviderCapabilities`] et [`ProviderEvent`] ;
//! les noms et particularités des providers restent confinés dans cette crate.

mod acp;
mod agents;
mod binary;
pub(crate) mod catalog_cache;
mod codex;
mod descriptor;
mod error;
mod fake;
pub(crate) mod jsonrpc_session;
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
    ResolvedCommand, antigravity_install_candidates, copilot_install_candidates,
    deepseek_install_candidates, find_in_path, grok_install_candidates, kimi_install_candidates,
    muse_install_candidates, resolve_antigravity_command, resolve_claude_command,
    resolve_codex_command, resolve_copilot_command, resolve_deepseek_command, resolve_grok_command,
    resolve_kimi_command, resolve_muse_command, resolve_opencode_command, resolve_vibe_acp_command,
    resolve_zcode_command, zcode_bridge_candidates,
};
pub use codex::CodexProvider;
pub use descriptor::{PROVIDER_DESCRIPTORS, ProviderDescriptor, provider_descriptor};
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
