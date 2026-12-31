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
    Claude,
    DeepSeek,
    Grok,
    Kimi,
    Muse,
    Copilot,
    Zcode,
}

impl AcpFlavor {
    /// L'agent annonce-t-il l'extension non standard
    /// `clientCapabilities.subagents` ? Omise pour les agents stricts
    /// (Antigravity, DeepSeek Harness, Grok Build, Kimi Code, Muse Code,
    /// GitHub Copilot, ZCode).
    pub(crate) fn announces_subagents(self) -> bool {
        !matches!(
            self,
            AcpFlavor::Antigravity
                | AcpFlavor::DeepSeek
                | AcpFlavor::Grok
                | AcpFlavor::Kimi
                | AcpFlavor::Muse
                | AcpFlavor::Copilot
                | AcpFlavor::Zcode
        )
    }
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
const CLAUDE_PERMISSION_MODES: &[RuntimeMode] = &[
    RuntimeMode::ReadOnly,
    RuntimeMode::AutoAcceptEdits,
    RuntimeMode::Auto,
];
const CLAUDE_BYPASS_PERMISSION_MODES: &[RuntimeMode] = &[
    RuntimeMode::ReadOnly,
    RuntimeMode::AutoAcceptEdits,
    RuntimeMode::Auto,
    RuntimeMode::FullAccess,
];
/// DeepSeek Harness n'expose aucun mode ACP : seul `Auto` est annoncé
/// (approbations par outil via `session/request_permission`).
const DEEPSEEK_PERMISSION_MODES: &[RuntimeMode] = &[RuntimeMode::Auto];
/// Grok Build expose des modes de session (`plan`, `acceptEdits`, `default`,
/// `bypassPermissions`…) : `FullAccess` est un opt-in explicite via les args
/// de démarrage (`--always-approve`/`--yolo`/`--permission-mode …`).
const GROK_PERMISSION_MODES: &[RuntimeMode] = &[
    RuntimeMode::ReadOnly,
    RuntimeMode::AutoAcceptEdits,
    RuntimeMode::Auto,
];
const GROK_BYPASS_PERMISSION_MODES: &[RuntimeMode] = &[
    RuntimeMode::ReadOnly,
    RuntimeMode::AutoAcceptEdits,
    RuntimeMode::Auto,
    RuntimeMode::FullAccess,
];
/// Kimi Code expose ses quatre modes ACP (`plan`, `yolo`, `default`, `auto`).
const KIMI_PERMISSION_MODES: &[RuntimeMode] = &[
    RuntimeMode::ReadOnly,
    RuntimeMode::AutoAcceptEdits,
    RuntimeMode::Auto,
    RuntimeMode::FullAccess,
];
/// Muse Code (Meta) n'a ni mode lecture seule/plan ni mode édition
/// spécifique : seuls `Auto` (`onRequest`) et `FullAccess` (`allowAll`)
/// sont exposés.
const MUSE_PERMISSION_MODES: &[RuntimeMode] = &[RuntimeMode::Auto, RuntimeMode::FullAccess];
/// GitHub Copilot : pas de mode édition spécifique ; `ReadOnly` via le mode
/// `plan` + `allow_all = off`, `FullAccess` via `allow_all = on`.
const COPILOT_PERMISSION_MODES: &[RuntimeMode] = &[
    RuntimeMode::ReadOnly,
    RuntimeMode::Auto,
    RuntimeMode::FullAccess,
];
/// ZCode (pont `zcode-acp-server`) expose ses modes d'approbation
/// (`plan`, `build`, `edit`, `guarded`, `yolo`) : les quatre modes Rucher
/// sont mappables (`auto` reste un mode interne réservé, jamais choisi).
const ZCODE_PERMISSION_MODES: &[RuntimeMode] = &[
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
