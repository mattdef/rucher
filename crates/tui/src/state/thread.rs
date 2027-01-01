use rucher_protocol::{ModelInfo, QueuedTurn, RunId, RuntimeMode};

/// File d'attente du thread courant : tours en attente, sélection dans
/// l'overlay Queue et tour en cours d'édition dans le composer.
#[derive(Debug, Clone, Default)]
pub struct QueueState {
    pub(crate) turns: Vec<QueuedTurn>,
    pub(crate) selected: usize,
    /// Run en cours d'édition (le composer rejoue son contenu à l'envoi).
    pub(crate) edit_run: Option<RunId>,
}

impl QueueState {
    /// Remplace les tours et recale la sélection dans les bornes.
    pub(crate) fn set_turns(&mut self, turns: Vec<QueuedTurn>) {
        self.turns = turns;
        self.selected = self.selected.min(self.turns.len().saturating_sub(1));
    }

    pub(crate) fn clear(&mut self) {
        self.turns.clear();
        self.selected = 0;
        self.edit_run = None;
    }

    pub(crate) fn selected_turn(&self) -> Option<&QueuedTurn> {
        self.turns.get(self.selected)
    }
}

#[derive(Debug, Clone, Default)]
pub struct ThreadSettingsState {
    pub(crate) field: usize,
    pub(crate) agent: usize,
    pub(crate) provider: usize,
    pub(crate) model: usize,
    pub(crate) variant: usize,
    pub(crate) runtime_mode: RuntimeMode,
    pub(crate) models: Vec<ModelInfo>,
    pub(crate) loading: bool,
    pub(crate) request_id: u64,
    pub(crate) catalog_error: Option<String>,
}

/// Création de nouveau thread en attente de l'ajout d'un premier projet
/// (`Overlay::AddProject`) : le mode demandé (direct ou formulaire) et
/// l'agent éventuellement choisi sont mémorisés jusque-là.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingNewThread {
    /// Création directe (`Ctrl+N`, `/new [agent]`, palette « Nouveau thread »).
    Direct(Option<String>),
    /// Formulaire de nouveau thread (`/new --choisir`, palette dédiée).
    Form(Option<String>),
}

#[derive(Debug, Clone)]
pub struct NewThreadState {
    pub(crate) project: usize,
    pub(crate) agent: usize,
    pub(crate) provider: usize,
    pub(crate) model: usize,
    pub(crate) variant: usize,
    pub(crate) runtime_mode: RuntimeMode,
    pub(crate) worktree: bool,
    pub(crate) reuse_worktree: bool,
    pub(crate) field: usize,
    pub(crate) request_id: u64,
    pub(crate) catalog_error: Option<String>,
}

impl Default for NewThreadState {
    fn default() -> Self {
        Self {
            project: 0,
            agent: 0,
            provider: 0,
            model: 0,
            variant: 0,
            runtime_mode: RuntimeMode::Auto,
            worktree: false,
            reuse_worktree: false,
            field: 0,
            request_id: 0,
            catalog_error: None,
        }
    }
}
