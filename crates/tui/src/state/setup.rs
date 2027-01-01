use std::collections::HashMap;

use rucher_protocol::{ConfigSnapshot, ModelInfo};

/// Onglet de l'overlay de configuration (`/setup`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SetupTab {
    #[default]
    Providers,
    Agents,
}

/// Sous-éditeur ouvert dans l'overlay de configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupEditor {
    /// Édition de la CLI d'un provider du snapshot (champs 0 = Command, 1 = Args).
    ProviderCli {
        provider: usize,
        field: usize,
        input: Option<String>,
    },
    /// Édition provider/modèle/variant d'un agent (champs 0..=3, 3 = Valider).
    Agent {
        agent: usize,
        field: usize,
        input: Option<String>,
    },
}

/// État de l'overlay de configuration : le snapshot chargé est modifié en
/// mémoire (brouillon) jusqu'à l'enregistrement `config.update`.
#[derive(Debug, Clone, Default)]
pub struct SetupState {
    pub(crate) snapshot: Option<ConfigSnapshot>,
    pub(crate) tab: SetupTab,
    pub(crate) selected: usize,
    pub(crate) editor: Option<SetupEditor>,
    pub(crate) dirty: bool,
    pub(crate) first_run: bool,
    pub(crate) saving: bool,
    pub(crate) error: Option<String>,
    pub(crate) message: Option<String>,
    pub(crate) catalog_request_id: u64,
    pub(crate) catalog_loading_provider: Option<String>,
    pub(crate) catalog_error: Option<String>,
    pub(crate) models: HashMap<String, Vec<ModelInfo>>,
}
