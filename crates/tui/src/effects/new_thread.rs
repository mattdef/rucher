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
    apply_new_thread_agent_overrides(app);
    app.normalize_new_thread_worktree();
}

/// Applique les surcharges provider/mode de l'agent sélectionné dans le
/// brouillon de nouveau thread (changement de provider = modèle/variant
/// réinitialisés, catalogue à recharger). Le modèle/variant configurés de
/// l'agent sont appliqués séparément, à la réception du catalogue
/// (`apply_new_thread_catalog`).
pub(super) fn apply_new_thread_agent_overrides(app: &mut App) {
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
}

/// Sélectionne l'agent `agent_id` (id exact) dans le brouillon de nouveau
/// thread et applique ses surcharges provider/mode. Retourne `false` sans
/// rien changer si l'agent est inconnu.
pub(super) fn preselect_new_thread_agent(app: &mut App, agent_id: &str) -> bool {
    let Some(index) = app.agents.iter().position(|agent| agent.id == agent_id) else {
        return false;
    };
    app.new_thread.agent = index;
    apply_new_thread_agent_overrides(app);
    true
}

pub(super) fn open_new_thread_with_project(app: &mut App, client: &Client, project: Option<usize>) {
    open_new_thread_form_with_project(app, client, project, None);
}

/// Ouvre le formulaire de nouveau thread pour `project`, avec l'agent
/// `agent_id` présélectionné s'il est fourni et connu (sinon ignoré).
pub(super) fn open_new_thread_form_with_project(
    app: &mut App,
    client: &Client,
    project: Option<usize>,
    agent_id: Option<&str>,
) {
    reset_new_thread(app, project);
    if let Some(agent_id) = agent_id {
        preselect_new_thread_agent(app, agent_id);
    }
    app.overlay = Overlay::NewThread;
    request_catalog(app, client, CatalogTarget::NewThread);
}

/// Ouvre le formulaire de nouveau thread (création choisie via
/// `/new --choisir` ou la palette dédiée), avec l'agent éventuel présélectionné.
pub(super) fn open_new_thread_form(app: &mut App, client: &Client, agent_id: Option<&str>) {
    if app.providers.is_empty() {
        app.error("Aucun provider actif : lancez /setup pour configurer les providers");
    } else if app.projects.is_empty() {
        app.pending_new_thread = Some(PendingNewThread::Form(agent_id.map(str::to_owned)));
        app.new_project_path.clear();
        app.overlay = Overlay::AddProject;
        app.info("Aucun projet : ajoutez un répertoire local ou un dépôt Git");
    } else {
        open_new_thread_form_with_project(app, client, app.current_project_index(), agent_id);
    }
}

/// Ouvre le formulaire de nouveau thread sans agent imposé (comportement
/// historique d'`open_new_thread`).
pub(super) fn open_new_thread(app: &mut App, client: &Client) {
    open_new_thread_form(app, client, None);
}

/// Construit les paramètres `thread.create` depuis le brouillon de nouveau
/// thread courant, en validant projet et provider (messages identiques à
/// ceux du formulaire). En cas d'erreur, elle est affichée et `None` retourné.
pub(super) fn build_new_thread_params(app: &mut App) -> Option<ThreadCreateParams> {
    let Some(project) = app.projects.get(app.new_thread.project).cloned() else {
        app.error("Aucun projet");
        return None;
    };
    let Some(provider) = app.providers.get(app.new_thread.provider).cloned() else {
        app.error("Aucun provider");
        return None;
    };
    if !provider.available {
        app.error(format!("Provider {} indisponible", provider.id));
        return None;
    }
    let models = app.models_for_provider();
    let model_id = models
        .get(app.new_thread.model)
        .map(|model| model.id.clone())
        .unwrap_or_else(|| provider.id.clone());
    let model_variant = app.selected_model_variant();
    let reuse_worktree_path = if app.new_thread.reuse_worktree && project.is_git {
        app.detail
            .as_ref()
            .and_then(|detail| detail.summary.worktree.as_ref())
            .filter(|_| {
                app.detail
                    .as_ref()
                    .is_some_and(|detail| detail.summary.project_id == project.id)
            })
            .map(|worktree| worktree.path.clone())
    } else {
        None
    };
    Some(ThreadCreateParams {
        project_id: project.id,
        title: None,
        provider_id: provider.id,
        model_id,
        model_variant,
        agent_id: app
            .agents
            .get(app.new_thread.agent)
            .map(|agent| agent.id.clone()),
        runtime_mode: app.new_thread.runtime_mode,
        use_worktree: app.new_thread.worktree && project.is_git,
        reuse_worktree_path,
    })
}

/// Soumet le brouillon de nouveau thread (`thread.create`) et applique les
/// mêmes mises à jour d'état après création, que le brouillon vienne du
/// formulaire ou de la création directe.
pub(super) async fn submit_new_thread(app: &mut App, client: &Client) {
    if app.projects.get(app.new_thread.project).is_none() {
        app.error("Aucun projet");
        return;
    }
    let Some(params) = build_new_thread_params(app) else {
        return;
    };
    let project_id = params.project_id;
    match call_with_params(app, client, Method::ThreadCreate, &params).await {
        Ok(value) => match serde_json::from_value::<ThreadDetail>(value) {
            Ok(detail) => {
                if app.current_project_id == Some(project_id) {
                    app.threads.push(detail.summary.clone());
                    app.selected = app.threads.len() - 1;
                    app.detail = Some(detail);
                    app.queue_state.turns.clear();
                    app.activity.entries.clear();
                } else {
                    let threads = match fetch_project_threads(client, Some(project_id)).await {
                        Ok(mut threads) => {
                            if !threads.iter().any(|thread| thread.id == detail.summary.id) {
                                threads.insert(0, detail.summary.clone());
                            }
                            threads
                        }
                        Err(_) => vec![detail.summary.clone()],
                    };
                    adopt_project_threads(app, project_id, threads, Some(detail.summary.id));
                    app.detail = Some(detail);
                }
                app.overlay = Overlay::None;
                app.composer.clear();
                app.composer.chips.clear();
                app.focus = Focus::Composer;
                app.success("Thread créé");
            }
            Err(err) => app.error(format!("Réponse invalide: {err}")),
        },
        Err(err) => app.error(format!("Création échouée: {err}")),
    }
}

/// Message d'erreur pour un agent inconnu, avec les ids disponibles.
fn unknown_agent_message(app: &App, agent_id: &str) -> String {
    if app.agents.is_empty() {
        format!("Agent inconnu : {agent_id} (aucun agent disponible)")
    } else {
        let available: Vec<&str> = app.agents.iter().map(|agent| agent.id.as_str()).collect();
        format!(
            "Agent inconnu : {agent_id} (agents disponibles : {})",
            available.join(", ")
        )
    }
}

/// Résout le modèle/variant du brouillon via le catalogue dynamique
/// (`provider.models`, mêmes règles que le formulaire). En cas d'échec ou de
/// catalogue vide, on conserve les modèles statiques du provider et les
/// défauts déjà appliqués : la création n'est pas bloquée.
async fn resolve_new_thread_catalog_direct(app: &mut App, client: &Client) {
    let Some(provider) = app.providers.get(app.new_thread.provider).cloned() else {
        return;
    };
    if !provider.available {
        // `submit_new_thread` rapportera l'erreur « indisponible ».
        return;
    }
    let Some(project) = app.projects.get(app.new_thread.project).cloned() else {
        return;
    };
    let result = fetch_json::<ProviderModelsResult>(
        client,
        Method::ProviderModels,
        Some(json!({ "providerId": provider.id, "projectId": project.id })),
    )
    .await;
    if let Ok(result) = result
        && !result.models.is_empty()
    {
        apply_new_thread_catalog(app, result.models);
    }
}

/// Crée immédiatement un nouveau thread (`thread.create`) avec les défauts
/// (projet courant, agent orchestrator ou celui demandé, provider/modèle/
/// variant/mode/worktree des réglages et surcharges de l'agent), sans passer
/// par le formulaire.
pub(super) async fn create_new_thread_direct(
    app: &mut App,
    client: &Client,
    agent_id: Option<String>,
) {
    create_new_thread_direct_inner(app, client, agent_id, None).await;
}

/// Comme `create_new_thread_direct`, mais pour un projet explicite (utilisé
/// après l'ajout d'un premier projet via `Overlay::AddProject`).
pub(super) async fn create_new_thread_direct_for_project(
    app: &mut App,
    client: &Client,
    agent_id: Option<String>,
    project: Option<usize>,
) {
    create_new_thread_direct_inner(app, client, agent_id, project).await;
}

async fn create_new_thread_direct_inner(
    app: &mut App,
    client: &Client,
    agent_id: Option<String>,
    project: Option<usize>,
) {
    if let Some(agent_id) = agent_id.as_deref()
        && !app.agents.iter().any(|agent| agent.id == agent_id)
    {
        let message = unknown_agent_message(app, agent_id);
        app.error(message);
        return;
    }
    if app.providers.is_empty() {
        app.error("Aucun provider actif : lancez /setup pour configurer les providers");
        return;
    }
    if app.projects.is_empty() {
        app.pending_new_thread = Some(PendingNewThread::Direct(agent_id));
        app.new_project_path.clear();
        app.overlay = Overlay::AddProject;
        app.info("Aucun projet : ajoutez un répertoire local ou un dépôt Git");
        return;
    }
    reset_new_thread(app, project);
    if let Some(agent_id) = agent_id.as_deref() {
        preselect_new_thread_agent(app, agent_id);
    }
    resolve_new_thread_catalog_direct(app, client).await;
    submit_new_thread(app, client).await;
}

/// Cible résolue d'un changement d'agent sur le thread courant (Maj+Tab) :
/// provider/modèle/variant/mode à envoyer dans `thread.update`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CyclingAgentTarget {
    pub provider_id: String,
    pub model_id: String,
    pub model_variant: Option<String>,
    pub runtime_mode: RuntimeMode,
}

/// Provider cible pour `agent` : celui configuré dans l'agent s'il est
/// connu et disponible, sinon le provider courant du thread, sinon le
/// premier provider connu.
fn target_provider_for_agent(
    app: &App,
    summary: &ThreadSummary,
    agent: &AgentInfo,
) -> Option<ProviderInfo> {
    if let Some(provider_id) = agent.provider_id.as_deref()
        && let Some(provider) = app
            .providers
            .iter()
            .find(|provider| provider.id == provider_id && provider.available)
    {
        return Some(provider.clone());
    }
    app.providers
        .iter()
        .find(|provider| provider.id == summary.provider_id)
        .or_else(|| app.providers.first())
        .cloned()
}

/// Résout provider/modèle/variant/mode cibles pour passer le thread
/// `summary` à `agent`, à partir de la liste de modèles effective `models`
/// (catalogue dynamique `provider.models` si disponible et non vide, sinon
/// modèles statiques du provider cible). Fonction pure (aucun I/O) : les
/// règles de repli sont celles de la création directe, adaptées au thread
/// existant (conservation du modèle/variant courants quand l'agent ou le
/// provider ne les imposent pas, jamais de modèle absent de la liste).
pub(super) fn resolve_cycling_agent(
    app: &App,
    summary: &ThreadSummary,
    agent: &AgentInfo,
    models: &[ModelInfo],
) -> Option<CyclingAgentTarget> {
    let provider = target_provider_for_agent(app, summary, agent)?;
    let provider_changed = provider.id != summary.provider_id;
    let model = agent
        .model_id
        .as_deref()
        .and_then(|model_id| models.iter().find(|model| model.id == model_id))
        .or_else(|| {
            if provider_changed {
                models.first()
            } else {
                models
                    .iter()
                    .find(|model| model.id == summary.model_id)
                    .or_else(|| models.first())
            }
        });
    let model_id = model.map(|model| model.id.clone()).unwrap_or_else(|| {
        if provider_changed {
            provider.id.clone()
        } else {
            summary.model_id.clone()
        }
    });
    let model_changed = model_id != summary.model_id;
    let model_variant = model.and_then(|model| {
        if let Some(variant) = agent.model_variant.as_deref()
            && model
                .variants
                .iter()
                .any(|candidate| candidate.id == variant)
        {
            Some(variant.to_owned())
        } else if model_changed {
            None
        } else {
            summary.model_variant.as_ref().and_then(|variant| {
                model
                    .variants
                    .iter()
                    .find(|candidate| &candidate.id == variant)
                    .map(|_| variant.clone())
            })
        }
    });
    let provider_index = app
        .providers
        .iter()
        .position(|candidate| candidate.id == provider.id)
        .unwrap_or(0);
    let modes = app.provider_modes(provider_index);
    let runtime_mode = match agent.runtime_mode {
        Some(mode) if modes.contains(&mode) => mode,
        _ if modes.contains(&summary.runtime_mode) => summary.runtime_mode,
        _ => modes.first().copied().unwrap_or(RuntimeMode::Auto),
    };
    Some(CyclingAgentTarget {
        provider_id: provider.id,
        model_id,
        model_variant,
        runtime_mode,
    })
}

/// Passe le thread courant à l'agent suivant de `app.agents` (cyclique ;
/// premier agent si le thread n'en a pas ou un inconnu), en appliquant le
/// provider/modèle/variant/mode configurés pour cet agent (`thread.update`,
/// modèle/variant résolus via le catalogue dynamique du provider cible avec
/// repli sur ses modèles statiques).
pub(super) async fn cycle_thread_agent(app: &mut App, client: &Client) {
    let Some(summary) = app.detail.as_ref().map(|detail| detail.summary.clone()) else {
        app.error("Aucun thread sélectionné");
        return;
    };
    if app.agents.is_empty() {
        app.error("Aucun agent disponible");
        return;
    }
    let target_index = match summary
        .agent_id
        .as_ref()
        .and_then(|agent_id| app.agents.iter().position(|agent| agent.id == *agent_id))
    {
        Some(current) => (current + 1) % app.agents.len(),
        None => 0,
    };
    let Some(agent) = app.agents.get(target_index).cloned() else {
        app.error("Aucun agent disponible");
        return;
    };
    let Some(provider) = target_provider_for_agent(app, &summary, &agent) else {
        app.error("Aucun provider actif : lancez /setup pour configurer les providers");
        return;
    };
    // Catalogue dynamique du provider cible ; en échec ou vide (ou provider
    // indisponible), les modèles statiques du provider servent de repli.
    let models = if provider.available {
        match fetch_json::<ProviderModelsResult>(
            client,
            Method::ProviderModels,
            Some(json!({ "providerId": provider.id, "projectId": summary.project_id })),
        )
        .await
        {
            Ok(result) if !result.models.is_empty() => result.models,
            _ => provider.capabilities.models.clone(),
        }
    } else {
        provider.capabilities.models.clone()
    };
    let Some(target) = resolve_cycling_agent(app, &summary, &agent, &models) else {
        app.error("Aucun provider actif : lancez /setup pour configurer les providers");
        return;
    };
    let params = ThreadUpdateParams {
        thread_id: summary.id,
        title: None,
        provider_id: Some(target.provider_id),
        model_id: Some(target.model_id),
        model_variant: Some(target.model_variant.unwrap_or_else(|| "default".to_owned())),
        agent_id: Some(agent.id.clone()),
        runtime_mode: Some(target.runtime_mode),
    };
    match call_with_params(app, client, Method::ThreadUpdate, &params).await {
        Ok(value) => match serde_json::from_value::<ThreadDetail>(value) {
            Ok(detail) => {
                upsert_thread(app, detail.summary.clone());
                app.detail = Some(detail);
                let label = if agent.name.is_empty() || agent.name == agent.id {
                    agent.id.clone()
                } else {
                    format!("{} ({})", agent.name, agent.id)
                };
                app.success(format!("Agent changé : {label}"));
            }
            Err(err) => app.error(format!("Réponse invalide: {err}")),
        },
        Err(err) => app.error(format!("Changement d'agent échoué: {err}")),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::test_support::{project, provider, summary};

    fn agent(
        id: &str,
        provider_id: Option<&str>,
        model_id: Option<&str>,
        model_variant: Option<&str>,
        runtime_mode: Option<RuntimeMode>,
    ) -> AgentInfo {
        AgentInfo {
            id: id.to_owned(),
            name: id.to_owned(),
            description: String::new(),
            provider_id: provider_id.map(str::to_owned),
            model_id: model_id.map(str::to_owned),
            model_variant: model_variant.map(str::to_owned),
            runtime_mode,
            delegates: false,
        }
    }

    fn model(id: &str, variants: &[&str]) -> ModelInfo {
        ModelInfo::new(id, id).with_variants(
            variants
                .iter()
                .map(|variant| rucher_protocol::ModelVariant::new(*variant, *variant))
                .collect(),
        )
    }

    /// Providers `fake` (modes Auto/ReadOnly) et `codex` (modes
    /// ReadOnly/AutoAcceptEdits), et résumé de thread courant sur `fake`.
    fn resolve_app() -> (App, ThreadSummary) {
        let alpha = project("alpha", true);
        let mut fake = provider("fake", true);
        fake.capabilities.permission_modes = vec![RuntimeMode::Auto, RuntimeMode::ReadOnly];
        let mut codex = provider("codex", true);
        codex.capabilities.permission_modes =
            vec![RuntimeMode::ReadOnly, RuntimeMode::AutoAcceptEdits];
        let mut app = App::new();
        app.providers = vec![fake, codex];
        app.projects = vec![alpha.clone()];
        app.current_project_id = Some(alpha.id);
        let mut current = summary(alpha.id, "Thread");
        current.provider_id = "fake".to_owned();
        current.model_id = "fake-pro".to_owned();
        current.model_variant = Some("low".to_owned());
        current.agent_id = Some("orchestrator".to_owned());
        current.runtime_mode = RuntimeMode::Auto;
        (app, current)
    }

    #[test]
    fn cycling_agent_keeps_provider_model_variant_and_mode_without_overrides() {
        let (app, current) = resolve_app();
        let target_agent = agent("plain", None, None, None, None);
        let models = vec![
            model("fake-fast", &["low"]),
            model("fake-pro", &["low", "high"]),
        ];
        let resolved = resolve_cycling_agent(&app, &current, &target_agent, &models).unwrap();
        assert_eq!(resolved.provider_id, "fake", "provider courant conservé");
        assert_eq!(resolved.model_id, "fake-pro", "modèle courant conservé");
        assert_eq!(
            resolved.model_variant.as_deref(),
            Some("low"),
            "variant courant valide conservé"
        );
        assert_eq!(resolved.runtime_mode, RuntimeMode::Auto);
    }

    #[test]
    fn cycling_agent_applies_configured_provider_model_variant_and_mode() {
        let (app, current) = resolve_app();
        let explorer = agent(
            "explorer",
            Some("codex"),
            Some("codex-pro"),
            Some("high"),
            Some(RuntimeMode::ReadOnly),
        );
        let models = vec![
            model("codex-fast", &["low"]),
            model("codex-pro", &["low", "high"]),
        ];
        let resolved = resolve_cycling_agent(&app, &current, &explorer, &models).unwrap();
        assert_eq!(resolved.provider_id, "codex");
        assert_eq!(resolved.model_id, "codex-pro");
        assert_eq!(resolved.model_variant.as_deref(), Some("high"));
        assert_eq!(resolved.runtime_mode, RuntimeMode::ReadOnly);
    }

    #[test]
    fn cycling_agent_provider_change_without_model_takes_first_catalog_model() {
        let (app, current) = resolve_app();
        // Ni modèle ni variant configurés dans l'agent, provider changé :
        // premier modèle du catalogue, pas de variant, et le mode courant
        // (Auto) n'existe pas chez codex -> premier mode du provider.
        let other = agent("other", Some("codex"), None, None, None);
        let models = vec![
            model("codex-fast", &["low"]),
            model("codex-pro", &["low", "high"]),
        ];
        let resolved = resolve_cycling_agent(&app, &current, &other, &models).unwrap();
        assert_eq!(resolved.provider_id, "codex");
        assert_eq!(resolved.model_id, "codex-fast");
        assert_eq!(resolved.model_variant, None, "modèle changé -> default");
        assert_eq!(resolved.runtime_mode, RuntimeMode::ReadOnly);
    }

    #[test]
    fn cycling_agent_model_change_without_variant_drops_current_variant() {
        let (app, current) = resolve_app();
        let other = agent("other", None, Some("fake-fast"), None, None);
        let models = vec![
            model("fake-fast", &["low"]),
            model("fake-pro", &["low", "high"]),
        ];
        let resolved = resolve_cycling_agent(&app, &current, &other, &models).unwrap();
        assert_eq!(resolved.model_id, "fake-fast");
        assert_eq!(
            resolved.model_variant, None,
            "modèle changé sans variant d'agent -> default"
        );
    }

    #[test]
    fn cycling_agent_keeps_current_variant_when_model_unchanged() {
        let (app, current) = resolve_app();
        // L'agent configure le même modèle que le thread, sans variant.
        let other = agent("other", None, Some("fake-pro"), None, None);
        let models = vec![
            model("fake-fast", &["low"]),
            model("fake-pro", &["low", "high"]),
        ];
        let resolved = resolve_cycling_agent(&app, &current, &other, &models).unwrap();
        assert_eq!(resolved.model_id, "fake-pro");
        assert_eq!(resolved.model_variant.as_deref(), Some("low"));
    }

    #[test]
    fn cycling_agent_invalid_variant_is_ignored() {
        let (app, current) = resolve_app();
        let models = vec![
            model("fake-fast", &["low"]),
            model("fake-pro", &["low", "high"]),
        ];
        // Variant d'agent inexistant sur un modèle changé -> default.
        let other = agent("other", None, Some("fake-fast"), Some("inexistant"), None);
        let resolved = resolve_cycling_agent(&app, &current, &other, &models).unwrap();
        assert_eq!(resolved.model_variant, None);
        // Variant d'agent inexistant mais modèle inchangé -> variant courant conservé.
        let same = agent("same", None, Some("fake-pro"), Some("inexistant"), None);
        let resolved = resolve_cycling_agent(&app, &current, &same, &models).unwrap();
        assert_eq!(resolved.model_variant.as_deref(), Some("low"));
    }

    #[test]
    fn cycling_agent_unknown_configured_model_falls_back_to_current_or_first() {
        let (app, current) = resolve_app();
        let models = vec![
            model("fake-fast", &["low"]),
            model("fake-pro", &["low", "high"]),
        ];
        // L'agent configure un modèle absent du catalogue non vide : ne pas
        // l'envoyer (le serveur le rejetterait), conserver le modèle courant.
        let ghost = agent("ghost", None, Some("modele-fantome"), None, None);
        let resolved = resolve_cycling_agent(&app, &current, &ghost, &models).unwrap();
        assert_eq!(resolved.model_id, "fake-pro");
        assert_eq!(resolved.model_variant.as_deref(), Some("low"));
        // Provider changé + modèle d'agent absent -> premier modèle du catalogue.
        let ghost_codex = agent(
            "ghost-codex",
            Some("codex"),
            Some("modele-fantome"),
            None,
            None,
        );
        let codex_models = vec![model("codex-fast", &[]), model("codex-pro", &["high"])];
        let resolved = resolve_cycling_agent(&app, &current, &ghost_codex, &codex_models).unwrap();
        assert_eq!(resolved.provider_id, "codex");
        assert_eq!(resolved.model_id, "codex-fast");
    }

    #[test]
    fn cycling_agent_mode_fallbacks() {
        let (mut app, mut current) = resolve_app();
        app.providers[0].capabilities.permission_modes =
            vec![RuntimeMode::ReadOnly, RuntimeMode::Auto];
        let models = vec![model("fake-pro", &["low"])];
        // Mode d'agent non supporté par le provider cible -> mode courant
        // s'il est supporté.
        let full = agent("full", None, None, None, Some(RuntimeMode::FullAccess));
        let resolved = resolve_cycling_agent(&app, &current, &full, &models).unwrap();
        assert_eq!(resolved.runtime_mode, RuntimeMode::Auto);
        // Mode d'agent et mode courant tous deux non supportés -> premier
        // mode du provider.
        current.runtime_mode = RuntimeMode::FullAccess;
        let resolved = resolve_cycling_agent(&app, &current, &full, &models).unwrap();
        assert_eq!(
            resolved.runtime_mode,
            RuntimeMode::ReadOnly,
            "premier mode du provider en dernier repli"
        );
    }

    #[test]
    fn cycling_agent_unavailable_or_unknown_configured_provider_keeps_current() {
        let (mut app, current) = resolve_app();
        app.providers[1].available = false;
        let models = vec![model("fake-pro", &["low"])];
        let unavailable = agent("other", Some("codex"), None, None, None);
        let resolved = resolve_cycling_agent(&app, &current, &unavailable, &models).unwrap();
        assert_eq!(resolved.provider_id, "fake", "provider indisponible ignoré");
        let unknown = agent("other", Some("inconnu"), None, None, None);
        let resolved = resolve_cycling_agent(&app, &current, &unknown, &models).unwrap();
        assert_eq!(resolved.provider_id, "fake", "provider inconnu ignoré");
    }
}
