use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use rucher_protocol::ProviderInfo;
use serde::{Deserialize, Serialize};

use crate::acp::AcpProvider;
use crate::agents::AgentCatalog;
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
        for descriptor in crate::descriptor::PROVIDER_DESCRIPTORS {
            if let Some(provider_config) = config.providers.get(descriptor.id)
                && provider_config.enabled.unwrap_or(true)
            {
                registry.register((descriptor.build)(descriptor, provider_config));
            }
        }
        Ok(registry)
    }
}

/// Commande explicite normalisée d'une configuration provider : `None` si
/// absente, vide ou `"auto"` (insensible à la casse, espaces ignorés).
pub(crate) fn configured_command(config: &ProviderConfig) -> Option<&str> {
    config
        .command
        .as_deref()
        .map(str::trim)
        .filter(|command| !command.is_empty() && !command.eq_ignore_ascii_case("auto"))
}

/// Vrai si `RUCHER_FAKE_PROVIDER` active le provider fake.
pub fn fake_enabled_from_env() -> bool {
    matches!(
        std::env::var("RUCHER_FAKE_PROVIDER").as_deref(),
        Ok("1") | Ok("true") | Ok("TRUE") | Ok("yes")
    )
}
