//! Providers d'agents de code : capacités, registre, fake, ACP, Codex et supervision.
//!
//! L'orchestration ne dépend que de [`ProviderCapabilities`] et [`ProviderEvent`] ;
//! les noms et particularités des providers restent confinés dans cette crate.

mod acp;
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
pub use binary::{
    ResolvedCommand, find_in_path, resolve_codex_command, resolve_opencode_command,
    resolve_vibe_acp_command,
};
pub use codex::CodexProvider;
pub use error::ProviderError;
pub use fake::{FakeProvider, FakeScenario, FakeStep, FakeTurn, fake_provider_info};
pub use jsonrpc_stdio::{Incoming, JsonRpcError, RpcClient, RpcConnection, spawn_jsonrpc};
pub use registry::{ProviderConfig, ProviderRegistry, ProvidersConfig, fake_enabled_from_env};
pub use supervise::{
    ChildPipes, MAX_STDERR_LINE_CHARS, MAX_STDERR_LINES, ProcessTree, StderrBuffer, SupervisedChild,
};
pub use traits::{Provider, ProviderEvent, ProviderFuture, ProviderSession, StartSessionParams};
