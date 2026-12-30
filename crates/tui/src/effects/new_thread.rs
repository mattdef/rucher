use super::*;

/// Ajoute le projet s'il est absent et retourne son index dans la liste.
pub(super) fn apply_added_project(app: &mut App, project: Project) -> usize {
    if !app
        .projects
        .iter()
        .any(|existing| existing.id == project.id)
    {
        app.projects.push(project.clone());
    }
    app.projects
        .iter()
        .position(|existing| existing.id == project.id)
        .unwrap_or_else(|| app.projects.len().saturating_sub(1))
}

pub(super) fn open_project_picker(app: &mut App) {
    if app.projects.is_empty() {
        app.error("Aucun projet : Ctrl+P pour ajouter");
        return;
    }
    app.project_selection = app.current_project_index().unwrap_or(0);
    app.overlay = Overlay::Projects;
}

/// Réinitialise le formulaire de nouveau thread pour un projet donné (ou le
/// projet courant par défaut) et applique les paramètres par défaut.
pub(super) fn reset_new_thread(app: &mut App, project: Option<usize>) {
    app.new_thread = Default::default();
    app.new_thread.project = project.unwrap_or_else(|| {
        app.current_project_index()
            .unwrap_or_else(|| app.projects.len().saturating_sub(1))
    });
    app.new_thread_models.clear();
    app.new_thread.request_id = app.catalog_request_id.wrapping_add(1);
    if let Some(result) = app.settings.result.clone() {
        let defaults = result.defaults;
        if let Some(provider_id) = defaults.provider_id.as_deref()
            && let Some(index) = app
                .providers
                .iter()
                .position(|provider| provider.id == provider_id)
        {
            app.new_thread.provider = index;
        }
        if let Some(model_id) = defaults.model_id.as_deref() {
            let models = app.models_for_provider();
            if let Some(index) = models.iter().position(|model| model.id == model_id) {
                app.new_thread.model = index;
            }
        }
        let modes = app.provider_modes(app.new_thread.provider);
        app.new_thread.runtime_mode = if modes.contains(&defaults.runtime_mode) {
            defaults.runtime_mode
        } else {
            modes.first().copied().unwrap_or(RuntimeMode::Auto)
        };
        app.new_thread.worktree = defaults.use_worktree;
    }
    // Sélection de l'agent par défaut (orchestrateur si présent), puis
    // application de ses défauts provider/mode par-dessus les réglages.
    app.new_thread.agent = app
        .agents
        .iter()
        .position(|agent| agent.id == ORCHESTRATOR_AGENT_ID)
        .unwrap_or(0);
    if let Some(agent) = app.agents.get(app.new_thread.agent).cloned() {
        if let Some(provider_id) = agent.provider_id.as_deref()
            && let Some(index) = app
                .providers
                .iter()
                .position(|provider| provider.id == provider_id)
        {
            app.new_thread.provider = index;
            app.new_thread_models.clear();
            app.new_thread.model = 0;
            app.new_thread.variant = 0;
        }
        if let Some(mode) = agent.runtime_mode {
            let modes = app.provider_modes(app.new_thread.provider);
            if modes.contains(&mode) {
                app.new_thread.runtime_mode = mode;
            }
        }
    }
    app.normalize_new_thread_worktree();
}

pub(super) fn open_new_thread_with_project(app: &mut App, client: &Client, project: Option<usize>) {
    reset_new_thread(app, project);
    app.overlay = Overlay::NewThread;
    request_catalog(app, client, CatalogTarget::NewThread);
}

pub(super) fn open_new_thread(app: &mut App, client: &Client) {
    if app.providers.is_empty() {
        app.error("Aucun provider actif : configurez config.toml puis relancez rucher serve");
    } else if app.projects.is_empty() {
        app.open_new_thread_after_project = true;
        app.new_project_path.clear();
        app.overlay = Overlay::AddProject;
        app.info("Aucun projet : ajoutez un répertoire local ou un dépôt Git");
    } else {
        open_new_thread_with_project(app, client, app.current_project_index());
    }
}

pub(super) fn open_thread_settings(app: &mut App, client: &Client) {
    let Some(detail) = app.detail.as_ref() else {
        app.error("Aucun thread sélectionné");
        return;
    };
    let provider_index = app
        .providers
        .iter()
        .position(|provider| provider.id == detail.summary.provider_id)
        .unwrap_or(0);
    let models = app
        .providers
        .get(provider_index)
        .map(|provider| provider.capabilities.models.clone())
        .unwrap_or_default();
    let model_index = models
        .iter()
        .position(|model| model.id == detail.summary.model_id)
        .unwrap_or(0);
    let variant_index = models
        .get(model_index)
        .and_then(|model| {
            detail.summary.model_variant.as_ref().and_then(|variant| {
                model
                    .variants
                    .iter()
                    .position(|candidate| &candidate.id == variant)
                    .map(|index| index + 1)
            })
        })
        .unwrap_or(0);
    let agent_index = detail
        .summary
        .agent_id
        .as_ref()
        .and_then(|agent_id| app.agents.iter().position(|agent| agent.id == *agent_id))
        .unwrap_or(0);
    app.thread_settings = ThreadSettingsState {
        field: 0,
        agent: agent_index,
        provider: provider_index,
        model: model_index,
        variant: variant_index,
        runtime_mode: detail.summary.runtime_mode,
        models,
        loading: false,
        request_id: app.catalog_request_id.wrapping_add(1),
        catalog_error: None,
    };
    app.overlay = Overlay::ThreadSettings;
    request_catalog(app, client, CatalogTarget::ThreadSettings);
}
