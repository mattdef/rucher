use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use rucher_protocol::ProviderInfo;
use serde::{Deserialize, Serialize};

use crate::acp::AcpProvider;
use crate::agents::AgentCatalog;
use crate::codex::CodexProvider;
use crate::error::ProviderError;
use crate::fake::{FakeProvider, FakeScenario};
use crate::traits::Provider;

/// Configuration d'un provider dans `config.toml` (`[providers.<id>]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderConfig {
    /// Activé explicitement (`enabled = true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Exécutable du provider (ACP, Codex).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Arguments de l'exécutable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// Scénario du provider `fake` (chemin JSON ou TOML).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scenario: Option<String>,
}

/// Section `[providers]` de la configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProvidersConfig {
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderConfig>,
}

impl ProvidersConfig {
    /// Parse la section providers depuis un document TOML (les autres clés sont ignorées).
    pub fn from_toml_str(source: &str) -> Result<Self, ProviderError> {
        toml::from_str(source).map_err(|err| ProviderError::Config(format!("TOML: {err}")))
    }

    /// Parse depuis un document JSON.
    pub fn from_json_str(source: &str) -> Result<Self, ProviderError> {
        serde_json::from_str(source).map_err(|err| ProviderError::Config(format!("JSON: {err}")))
    }
}

/// Registre des providers disponibles, construit depuis la configuration.
#[derive(Default, Clone)]
pub struct ProviderRegistry {
    providers: BTreeMap<String, Arc<dyn Provider>>,
    agents: AgentCatalog,
}

impl ProviderRegistry {
    pub fn new() -> Self {
        Self {
            providers: BTreeMap::new(),
            agents: AgentCatalog::builtin(),
        }
    }

    /// Catalogue d'agents spécialisés associé au registre.
    pub fn agents(&self) -> &AgentCatalog {
        &self.agents
    }

    /// Remplace le catalogue d'agents spécialisés.
    pub fn set_agents(&mut self, catalog: AgentCatalog) {
        self.agents = catalog;
    }

    /// Registre avec le catalogue d'agents spécialisés fourni.
    pub fn with_agents(mut self, catalog: AgentCatalog) -> Self {
        self.agents = catalog;
        self
    }

    /// Enregistre un provider sous son identifiant (`info().id`).
    pub fn register(&mut self, provider: Arc<dyn Provider>) {
        let id = provider.info().id;
        self.providers.insert(id, provider);
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn Provider>> {
        self.providers.get(id).cloned()
    }

    /// Liste des providers (triés par identifiant) pour `provider.list`.
    pub fn list(&self) -> Vec<ProviderInfo> {
        self.providers
            .values()
            .map(|provider| provider.info())
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.providers.is_empty()
    }

    /// Registre avec un provider fake scripté.
    pub fn with_fake(scenario: FakeScenario) -> Self {
        let mut registry = Self::new();
        registry.register(Arc::new(FakeProvider::new(scenario)));
        registry
    }

    /// Registre avec le provider fake en mode écho.
    pub fn with_fake_echo() -> Self {
        let mut registry = Self::new();
        registry.register(Arc::new(FakeProvider::echo()));
        registry
    }

    /// Construit le registre depuis `[providers.*]` et l'environnement.
    ///
    /// Le provider `fake` est enregistré si `[providers.fake].enabled = true` ou
    /// si `RUCHER_FAKE_PROVIDER=1`.
    pub fn from_config(config: &ProvidersConfig) -> Result<Self, ProviderError> {
        let mut registry = Self::new();
        let fake_config = config.providers.get("fake");
        let fake_enabled =
            fake_config.and_then(|cfg| cfg.enabled).unwrap_or(false) || fake_enabled_from_env();
        if fake_enabled {
            let provider = match fake_config.and_then(|cfg| cfg.scenario.as_deref()) {
                Some(path) => FakeProvider::from_scenario_file(Path::new(path))?,
                None => FakeProvider::echo(),
            };
            registry.register(Arc::new(provider));
        }
        if let Some(acp_config) = config.providers.get("acp")
            && acp_config.enabled.unwrap_or(true)
            && let Some(provider) = AcpProvider::from_config(acp_config)
        {
            registry.register(Arc::new(provider));
        }
        if let Some(codex_config) = config.providers.get("codex")
            && codex_config.enabled.unwrap_or(true)
        {
            registry.register(Arc::new(CodexProvider::from_config(codex_config)));
        }
        if let Some(vibe_config) = config.providers.get("vibe")
            && vibe_config.enabled.unwrap_or(true)
        {
            let configured = vibe_config
                .command
                .as_deref()
                .map(str::trim)
                .filter(|command| !command.is_empty() && !command.eq_ignore_ascii_case("auto"));
            let program = match crate::binary::resolve_vibe_acp_command(configured) {
                Ok(resolved) => resolved.program,
                Err(_) => configured.unwrap_or("vibe-acp").to_owned(),
            };
            registry.register(Arc::new(AcpProvider::vibe(
                program,
                vibe_config.args.clone(),
            )));
        }
        if let Some(opencode_config) = config.providers.get("opencode")
            && opencode_config.enabled.unwrap_or(true)
        {
            let configured = opencode_config
                .command
                .as_deref()
                .map(str::trim)
                .filter(|command| !command.is_empty() && !command.eq_ignore_ascii_case("auto"));
            let program = match crate::binary::resolve_opencode_command(configured) {
                Ok(resolved) => resolved.program,
                Err(_) => configured.unwrap_or("opencode").to_owned(),
            };
            let args = if opencode_config.args.is_empty() {
                vec!["acp".to_owned()]
            } else {
                opencode_config.args.clone()
            };
            registry.register(Arc::new(AcpProvider::opencode(program, args)));
        }
        if let Some(antigravity_config) = config.providers.get("antigravity")
            && antigravity_config.enabled.unwrap_or(true)
        {
            let configured = antigravity_config
                .command
                .as_deref()
                .map(str::trim)
                .filter(|command| !command.is_empty() && !command.eq_ignore_ascii_case("auto"));
            let resolved = crate::binary::resolve_antigravity_command(configured);
            let program = match &resolved {
                Ok(resolved) => resolved.program.clone(),
                Err(_) => configured.unwrap_or("agy").to_owned(),
            };
            let args = if antigravity_config.args.is_empty() {
                vec!["acp".to_owned()]
            } else {
                antigravity_config.args.clone()
            };
            let auth_method = std::env::var("RUCHER_ANTIGRAVITY_AUTH_METHOD").ok();
            let mut provider =
                AcpProvider::antigravity(program, args).with_auth_method(auth_method);
            if let Ok(resolved) = resolved {
                provider = provider.with_source(resolved.source);
            }
            registry.register(Arc::new(provider));
        }
        if let Some(deepseek_config) = config.providers.get("deepseek")
            && deepseek_config.enabled.unwrap_or(true)
        {
            let configured = deepseek_config
                .command
                .as_deref()
                .map(str::trim)
                .filter(|command| !command.is_empty() && !command.eq_ignore_ascii_case("auto"));
            let resolved = crate::binary::resolve_deepseek_command(configured);
            let program = match &resolved {
                Ok(resolved) => resolved.program.clone(),
                Err(_) => configured.unwrap_or("dsh").to_owned(),
            };
            // Mode auto uniquement : normalisation tolérante du `--patch`
            // (compte Desktop connecté → overlay auto-patché sur
            // `deepseek-account` ; `--patch` nu/vide réparé ou retiré pour ne
            // pas planter `dsh`). Commande explicite : comportement inchangé
            // (args vides → défaut, sinon explicites tels quels).
            let auto_patch = if configured.is_none() {
                crate::binary::ensure_deepseek_account_patch()
            } else {
                None
            };
            let base_args = if deepseek_config.args.is_empty() {
                vec!["--profile".to_owned(), "acp".to_owned()]
            } else {
                deepseek_config.args.clone()
            };
            let args = if configured.is_none() {
                crate::binary::normalize_deepseek_args(base_args, auto_patch.as_deref())
            } else {
                base_args
            };
            let mut provider = AcpProvider::deepseek(program, args);
            if let Ok(resolved) = resolved {
                provider = provider.with_source(resolved.source);
            }
            registry.register(Arc::new(provider));
        }
        if let Some(grok_config) = config.providers.get("grok")
            && grok_config.enabled.unwrap_or(true)
        {
            let configured = grok_config
                .command
                .as_deref()
                .map(str::trim)
                .filter(|command| !command.is_empty() && !command.eq_ignore_ascii_case("auto"));
            let resolved = crate::binary::resolve_grok_command(configured);
            let program = match &resolved {
                Ok(resolved) => resolved.program.clone(),
                Err(_) => configured.unwrap_or("grok").to_owned(),
            };
            let args = if grok_config.args.is_empty() {
                vec!["agent".to_owned(), "stdio".to_owned()]
            } else {
                grok_config.args.clone()
            };
            let auth_method = std::env::var("RUCHER_GROK_AUTH_METHOD").ok();
            let mut provider = AcpProvider::grok(program, args).with_auth_method(auth_method);
            if let Ok(resolved) = resolved {
                provider = provider.with_source(resolved.source);
            }
            registry.register(Arc::new(provider));
        }
        if let Some(kimi_config) = config.providers.get("kimi")
            && kimi_config.enabled.unwrap_or(true)
        {
            let configured = kimi_config
                .command
                .as_deref()
                .map(str::trim)
                .filter(|command| !command.is_empty() && !command.eq_ignore_ascii_case("auto"));
            let resolved = crate::binary::resolve_kimi_command(configured);
            let program = match &resolved {
                Ok(resolved) => resolved.program.clone(),
                Err(_) => configured.unwrap_or("kimi").to_owned(),
            };
            let args = if kimi_config.args.is_empty() {
                vec!["acp".to_owned()]
            } else {
                kimi_config.args.clone()
            };
            let mut provider = AcpProvider::kimi(program, args);
            if let Ok(resolved) = resolved {
                provider = provider.with_source(resolved.source);
            }
            registry.register(Arc::new(provider));
        }
        if let Some(muse_config) = config.providers.get("muse")
            && muse_config.enabled.unwrap_or(true)
        {
            let configured = muse_config
                .command
                .as_deref()
                .map(str::trim)
                .filter(|command| !command.is_empty() && !command.eq_ignore_ascii_case("auto"));
            let resolved = crate::binary::resolve_muse_command(configured);
            let program = match &resolved {
                Ok(resolved) => resolved.program.clone(),
                Err(_) => configured.unwrap_or("muse").to_owned(),
            };
            let args = if muse_config.args.is_empty() {
                vec!["acp".to_owned()]
            } else {
                muse_config.args.clone()
            };
            let mut provider = AcpProvider::muse(program, args);
            if let Ok(resolved) = resolved {
                provider = provider.with_source(resolved.source);
            }
            registry.register(Arc::new(provider));
        }
        if let Some(copilot_config) = config.providers.get("copilot")
            && copilot_config.enabled.unwrap_or(true)
        {
            let configured = copilot_config
                .command
                .as_deref()
                .map(str::trim)
                .filter(|command| !command.is_empty() && !command.eq_ignore_ascii_case("auto"));
            let resolved = crate::binary::resolve_copilot_command(configured);
            let program = match &resolved {
                Ok(resolved) => resolved.program.clone(),
                Err(_) => configured.unwrap_or("copilot").to_owned(),
            };
            let args = if copilot_config.args.is_empty() {
                vec!["--acp".to_owned(), "--stdio".to_owned()]
            } else {
                copilot_config.args.clone()
            };
            let mut provider = AcpProvider::copilot(program, args);
            if let Ok(resolved) = resolved {
                provider = provider.with_source(resolved.source);
            }
            registry.register(Arc::new(provider));
        }
        if let Some(zcode_config) = config.providers.get("zcode")
            && zcode_config.enabled.unwrap_or(true)
        {
            let configured = zcode_config
                .command
                .as_deref()
                .map(str::trim)
                .filter(|command| !command.is_empty() && !command.eq_ignore_ascii_case("auto"));
            let resolved = crate::binary::resolve_zcode_command(configured);
            let program = match &resolved {
                Ok(resolved) => resolved.program.clone(),
                Err(_) => configured.unwrap_or("zcode-acp-server").to_owned(),
            };
            let auth_method = std::env::var("RUCHER_ZCODE_AUTH_METHOD").ok();
            let mut provider = AcpProvider::zcode(program, zcode_config.args.clone())
                .with_auth_method(auth_method);
            if let Ok(resolved) = resolved {
                provider = provider.with_source(resolved.source);
            }
            registry.register(Arc::new(provider));
        }
        if let Some(claude_config) = config.providers.get("claude")
            && claude_config.enabled.unwrap_or(true)
        {
            let configured = claude_config
                .command
                .as_deref()
                .map(str::trim)
                .filter(|command| !command.is_empty() && !command.eq_ignore_ascii_case("auto"));
            let resolved = crate::binary::resolve_claude_command(configured);
            let program = match &resolved {
                Ok(resolved) => resolved.program.clone(),
                Err(_) => configured.unwrap_or("claude-agent-acp").to_owned(),
            };
            let mut provider = AcpProvider::claude(program, claude_config.args.clone());
            if let Ok(resolved) = resolved {
                provider = provider.with_source(resolved.source);
            }
            registry.register(Arc::new(provider));
        }
        Ok(registry)
    }
}

/// Vrai si `RUCHER_FAKE_PROVIDER` active le provider fake.
pub fn fake_enabled_from_env() -> bool {
    matches!(
        std::env::var("RUCHER_FAKE_PROVIDER").as_deref(),
        Ok("1") | Ok("true") | Ok("TRUE") | Ok("yes")
    )
}
