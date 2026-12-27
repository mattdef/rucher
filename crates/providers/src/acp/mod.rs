//! Adaptateur ACP (Agent Client Protocol) : JSON-RPC 2.0 sur stdio de l'agent.

pub mod wire;

#[cfg(test)]
mod tests;

/// Particularités protocolaires d'un agent ACP donné.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AcpFlavor {
    Generic,
    Vibe,
    OpenCode,
    Antigravity,
}

const CATALOG_TTL: Duration = Duration::from_secs(60);
const CATALOG_PROBE_TIMEOUT: Duration = Duration::from_secs(30);
const ANTIGRAVITY_CATALOG_PROBE_TIMEOUT: Duration = Duration::from_secs(60);
const VARIANT_PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const AUTH_BROWSER_TIMEOUT: Duration = Duration::from_secs(120);
/// Variable d'env lue par Antigravity CLI pour désactiver son auto-update.
const AGY_DISABLE_AUTO_UPDATE_ENV: &str = "AGY_CLI_DISABLE_AUTO_UPDATE";

const DEFAULT_ACP_PERMISSION_MODES: &[RuntimeMode] = &[
    RuntimeMode::ReadOnly,
    RuntimeMode::Auto,
    RuntimeMode::FullAccess,
];
const ANTIGRAVITY_PERMISSION_MODES: &[RuntimeMode] = &[
    RuntimeMode::ReadOnly,
    RuntimeMode::AutoAcceptEdits,
    RuntimeMode::Auto,
];
const ANTIGRAVITY_BYPASS_PERMISSION_MODES: &[RuntimeMode] = &[
    RuntimeMode::ReadOnly,
    RuntimeMode::AutoAcceptEdits,
    RuntimeMode::Auto,
    RuntimeMode::FullAccess,
];

mod catalog;
mod config;
mod provider;
mod session;
mod support;

pub use provider::AcpProvider;

use std::time::Duration;

use rucher_protocol::RuntimeMode;
