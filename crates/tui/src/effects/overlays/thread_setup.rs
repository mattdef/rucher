use super::*;

pub(super) async fn handle_add_project_key(app: &mut App, key: KeyEvent, client: &Client) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Esc => {
            app.new_project_path.clear();
            if app.open_new_thread_after_project
                && !app.projects.is_empty()
                && !app.providers.is_empty()
            {
                open_new_thread_with_project(app, client, None);
            } else {
                app.overlay = Overlay::None;
            }
            app.open_new_thread_after_project = false;
        }
        KeyCode::Enter => {
            let path = app.new_project_path.trim().to_owned();
            if path.is_empty() {
                app.error("Chemin vide");
                return;
            }
            match client
                .call(Method::ProjectAdd, Some(json!({ "path": path })))
                .await
            {
                Ok(value) => match serde_json::from_value::<Project>(value) {
                    Ok(project) => {
                        let index = apply_added_project(app, project.clone());
                        app.new_project_path.clear();
                        app.success(format!(
                            "Projet ajouté ({}) : {}",
                            App::project_kind(&project),
                            project.name
                        ));
                        if !app.providers.is_empty() {
                            open_new_thread_with_project(app, client, Some(index));
                        } else {
                            app.overlay = Overlay::None;
                            app.error(
                                "Aucun provider actif : lancez /setup pour configurer les providers",
                            );
                        }
                        app.open_new_thread_after_project = false;
                    }
                    Err(err) => app.error(format!("Réponse projet invalide: {err}")),
                },
                Err(err) => app.error(format!("Ajout de projet échoué: {err}")),
            }
        }
        KeyCode::Backspace => {
            app.new_project_path.pop();
        }
        KeyCode::Char('u') if ctrl => app.new_project_path.clear(),
        KeyCode::Char(ch) if is_text_input(key.modifiers) => app.new_project_path.push(ch),
        _ => {}
    }
}

pub(super) async fn handle_new_thread_key(app: &mut App, key: KeyEvent, client: &Client) {
    const FIELDS: usize = 7;
    match key.code {
        KeyCode::Esc => {
            app.new_thread.request_id = app.catalog_request_id.wrapping_add(1);
            app.catalog_loading = false;
            app.overlay = Overlay::None;
        }
        KeyCode::Tab => app.new_thread.field = (app.new_thread.field + 1) % FIELDS,
        KeyCode::BackTab => app.new_thread.field = (app.new_thread.field + FIELDS - 1) % FIELDS,
        KeyCode::Up => app.new_thread.field = (app.new_thread.field + FIELDS - 1) % FIELDS,
        KeyCode::Down => app.new_thread.field = (app.new_thread.field + 1) % FIELDS,
        KeyCode::Left | KeyCode::Right => {
            let delta: isize = if key.code == KeyCode::Right { 1 } else { -1 };
            match app.new_thread.field {
                0 => {
                    let count = app.projects.len().max(1) as isize;
                    let next =
                        ((app.new_thread.project as isize + delta).rem_euclid(count)) as usize;
                    if next != app.new_thread.project {
                        app.new_thread.project = next;
                        app.normalize_new_thread_worktree();
                        app.new_thread_models.clear();
                        app.new_thread.model = 0;
                        app.new_thread.variant = 0;
                        request_catalog(app, client, CatalogTarget::NewThread);
                    }
                }
                1 => {
                    let count = app.agents.len().max(1) as isize;
                    let next = ((app.new_thread.agent as isize + delta).rem_euclid(count)) as usize;
                    if next != app.new_thread.agent {
                        app.new_thread.agent = next;
                        if let Some(agent) = app.agents.get(next).cloned() {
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
                        // Toujours recharger le catalogue : `apply_catalog`
                        // appliquera modèle/variant configurés de l'agent.
                        request_catalog(app, client, CatalogTarget::NewThread);
                    }
                }
                2 => {
                    let count = app.providers.len().max(1) as isize;
                    let next =
                        ((app.new_thread.provider as isize + delta).rem_euclid(count)) as usize;
                    if next != app.new_thread.provider {
                        app.new_thread.provider = next;
                        app.new_thread_models.clear();
                        app.new_thread.model = 0;
                        app.new_thread.variant = 0;
                        request_catalog(app, client, CatalogTarget::NewThread);
                    }
                }
                3 => {
                    let count = app.models_for_provider().len().max(1) as isize;
                    let next = ((app.new_thread.model as isize + delta).rem_euclid(count)) as usize;
                    if next != app.new_thread.model {
                        app.new_thread.model = next;
                        app.new_thread.variant = 0;
                    }
                }
                4 => {
                    let count = app.variant_choices().len().max(1) as isize;
                    app.new_thread.variant =
                        ((app.new_thread.variant as isize + delta).rem_euclid(count)) as usize;
                }
                5 => {
                    let modes = app.provider_modes(app.new_thread.provider);
                    app.new_thread.runtime_mode =
                        cycle_runtime_mode_in(&modes, app.new_thread.runtime_mode, delta);
                }
                _ => {
                    if app.new_thread_project_is_git() {
                        app.new_thread.worktree = !app.new_thread.worktree;
                    } else {
                        app.new_thread.worktree = false;
                        app.error("Worktree indisponible pour un répertoire local sans Git");
                    }
                }
            }
        }
        KeyCode::Char('w') => {
            if app.new_thread_project_is_git() {
                app.new_thread.worktree = !app.new_thread.worktree;
            } else {
                app.new_thread.worktree = false;
                app.error("Worktree indisponible pour un répertoire local sans Git");
            }
        }
        KeyCode::Char('u') => {
            if app.new_thread_project_is_git() {
                app.new_thread.reuse_worktree = !app.new_thread.reuse_worktree;
            }
        }
        KeyCode::Enter => {
            let Some(project) = app.projects.get(app.new_thread.project).cloned() else {
                app.error("Aucun projet");
                return;
            };
            let Some(provider) = app.providers.get(app.new_thread.provider).cloned() else {
                app.error("Aucun provider");
                return;
            };
            if !provider.available {
                app.error(format!("Provider {} indisponible", provider.id));
                return;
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
            let params = ThreadCreateParams {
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
            };
            match call_with_params(app, client, Method::ThreadCreate, &params).await {
                Ok(value) => match serde_json::from_value::<ThreadDetail>(value) {
                    Ok(detail) => {
                        if app.current_project_id == Some(project.id) {
                            app.threads.push(detail.summary.clone());
                            app.selected = app.threads.len() - 1;
                            app.detail = Some(detail);
                            app.queue_state.turns.clear();
                            app.activity.entries.clear();
                        } else {
                            let threads = match fetch_project_threads(client, Some(project.id))
                                .await
                            {
                                Ok(mut threads) => {
                                    if !threads.iter().any(|thread| thread.id == detail.summary.id)
                                    {
                                        threads.insert(0, detail.summary.clone());
                                    }
                                    threads
                                }
                                Err(_) => vec![detail.summary.clone()],
                            };
                            adopt_project_threads(
                                app,
                                project.id,
                                threads,
                                Some(detail.summary.id),
                            );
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
        _ => {}
    }
}

pub(super) async fn handle_thread_settings_key(app: &mut App, key: KeyEvent, client: &Client) {
    const FIELDS: usize = 5;
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Tab | KeyCode::Down => {
            app.thread_settings.field = (app.thread_settings.field + 1) % FIELDS
        }
        KeyCode::BackTab | KeyCode::Up => {
            app.thread_settings.field = (app.thread_settings.field + FIELDS - 1) % FIELDS
        }
        KeyCode::Left | KeyCode::Right => {
            let delta: isize = if key.code == KeyCode::Right { 1 } else { -1 };
            match app.thread_settings.field {
                0 => {
                    // Agent seul : ne pas écraser provider/modèle/mode.
                    let count = app.agents.len().max(1) as isize;
                    app.thread_settings.agent =
                        ((app.thread_settings.agent as isize + delta).rem_euclid(count)) as usize;
                }
                1 => {
                    let count = app.providers.len().max(1) as isize;
                    let next = ((app.thread_settings.provider as isize + delta).rem_euclid(count))
                        as usize;
                    if next != app.thread_settings.provider {
                        app.thread_settings.provider = next;
                        app.thread_settings.models.clear();
                        app.thread_settings.model = 0;
                        app.thread_settings.variant = 0;
                        request_catalog(app, client, CatalogTarget::ThreadSettings);
                    }
                }
                2 => {
                    let count = app.settings_models().len().max(1) as isize;
                    let next =
                        ((app.thread_settings.model as isize + delta).rem_euclid(count)) as usize;
                    if next != app.thread_settings.model {
                        app.thread_settings.model = next;
                        app.thread_settings.variant = 0;
                    }
                }
                3 => {
                    let count = app.settings_variant_choices().len().max(1) as isize;
                    app.thread_settings.variant =
                        ((app.thread_settings.variant as isize + delta).rem_euclid(count)) as usize;
                }
                _ => {
                    let modes = app.provider_modes(app.thread_settings.provider);
                    app.thread_settings.runtime_mode =
                        cycle_runtime_mode_in(&modes, app.thread_settings.runtime_mode, delta);
                }
            }
        }
        KeyCode::Enter => {
            let Some(thread) = app.selected_thread() else {
                return;
            };
            let Some(provider) = app.providers.get(app.thread_settings.provider) else {
                return;
            };
            let models = app.settings_models();
            let model_id = models
                .get(app.thread_settings.model)
                .map(|model| model.id.clone())
                .unwrap_or_else(|| thread.model_id.clone());
            let choices = app.settings_variant_choices();
            let variant = choices
                .get(
                    app.thread_settings
                        .variant
                        .min(choices.len().saturating_sub(1)),
                )
                .and_then(|(id, _)| id.clone());
            let params = ThreadUpdateParams {
                thread_id: thread.id,
                title: None,
                provider_id: Some(provider.id.clone()),
                model_id: Some(model_id),
                model_variant: Some(variant.unwrap_or_else(|| "default".to_owned())),
                agent_id: app
                    .agents
                    .get(app.thread_settings.agent)
                    .map(|agent| agent.id.clone()),
                runtime_mode: Some(app.thread_settings.runtime_mode),
            };
            match call_with_params(app, client, Method::ThreadUpdate, &params).await {
                Ok(value) => {
                    if let Ok(detail) = serde_json::from_value::<ThreadDetail>(value) {
                        upsert_thread(app, detail.summary.clone());
                        app.detail = Some(detail);
                    }
                    app.overlay = Overlay::None;
                    app.success("Thread mis à jour");
                }
                Err(err) => app.error(format!("Mise à jour échouée: {err}")),
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use rucher_protocol::{ModelInfo, ProviderModelsResult, RuntimeMode};

    use super::*;
    use crate::effects::test_support::{
        app_with_threads, detail_for, project, provider, start_mock, summary,
    };

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::CONTROL)
    }

    fn catalog_mock(detail: ThreadDetail) -> crate::effects::test_support::MockHandler {
        Arc::new(move |method, _params| match method {
            "provider.models" => Ok(serde_json::to_value(ProviderModelsResult {
                models: vec![ModelInfo::new("fake-fast", "Fake Fast")],
            })
            .unwrap()),
            "thread.get" => Ok(serde_json::to_value(&detail).unwrap()),
            "activity.list" => Ok(serde_json::to_value(json!({ "entries": [] })).unwrap()),
            _ => Ok(Value::Null),
        })
    }

    // ---------- Ajout de projet ----------

    #[tokio::test]
    async fn add_project_editing_empty_validation_and_escape() {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        let (client, server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        app.overlay = Overlay::AddProject;
        app.new_project_path = "D:\\x".to_owned();
        app.open_new_thread_after_project = false;

        handle_add_project_key(&mut app, key(KeyCode::Backspace), &client).await;
        assert_eq!(app.new_project_path, "D:\\");
        handle_add_project_key(&mut app, ctrl(KeyCode::Char('u')), &client).await;
        assert!(app.new_project_path.is_empty());

        handle_add_project_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::AddProject);
        assert!(app.status.contains("Chemin vide"), "{}", app.status);
        assert_eq!(server.count("project.add"), 0);

        handle_add_project_key(&mut app, key(KeyCode::Char('a')), &client).await;
        assert_eq!(app.new_project_path, "a");
        handle_add_project_key(&mut app, key(KeyCode::Esc), &client).await;
        assert_eq!(app.overlay, Overlay::None);
        assert!(app.new_project_path.is_empty());
    }

    #[tokio::test]
    async fn add_project_escape_with_pending_new_thread_opens_form() {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        app.providers = vec![provider("fake", true)];
        app.overlay = Overlay::AddProject;
        app.open_new_thread_after_project = true;
        handle_add_project_key(&mut app, key(KeyCode::Esc), &client).await;
        assert_eq!(app.overlay, Overlay::NewThread);
        assert!(!app.open_new_thread_after_project);
    }

    #[tokio::test]
    async fn add_project_success_without_provider_reports_and_keeps_project() {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        let added = project("nouveau-projet", false);
        let added_for_mock = added.clone();
        let (client, _server) = start_mock(Arc::new(move |method, _p| match method {
            "project.add" => Ok(serde_json::to_value(&added_for_mock).unwrap()),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;
        app.overlay = Overlay::AddProject;
        app.providers.clear();
        app.new_project_path = added.path.clone();
        let before = app.projects.len();
        handle_add_project_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.projects.len(), before + 1);
        assert_eq!(app.overlay, Overlay::None);
        assert!(
            app.status.contains("Aucun provider actif"),
            "{}",
            app.status
        );
    }

    #[tokio::test]
    async fn add_project_success_with_provider_opens_new_thread() {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        let added = project("nouveau-projet", true);
        let added_for_mock = added.clone();
        let (client, _server) = start_mock(Arc::new(move |method, _p| match method {
            "project.add" => Ok(serde_json::to_value(&added_for_mock).unwrap()),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;
        app.providers = vec![provider("fake", true)];
        app.overlay = Overlay::AddProject;
        app.new_project_path = added.path.clone();
        handle_add_project_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::NewThread);
        assert_eq!(app.new_thread.project, app.projects.len() - 1);
    }

    // ---------- Nouveau thread ----------

    fn new_thread_app() -> (App, Project) {
        let (mut app, alpha, _first, _second) = app_with_threads();
        app.providers = vec![provider("fake", true), provider("codex", true)];
        app.overlay = Overlay::NewThread;
        app.new_thread = Default::default();
        (app, alpha)
    }

    #[tokio::test]
    async fn new_thread_field_navigation_cycles() {
        let (mut app, _alpha) = new_thread_app();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        app.new_thread.field = 0;
        handle_new_thread_key(&mut app, key(KeyCode::Tab), &client).await;
        assert_eq!(app.new_thread.field, 1);
        handle_new_thread_key(&mut app, key(KeyCode::Down), &client).await;
        assert_eq!(app.new_thread.field, 2);
        handle_new_thread_key(&mut app, key(KeyCode::BackTab), &client).await;
        assert_eq!(app.new_thread.field, 1);
        handle_new_thread_key(&mut app, key(KeyCode::Up), &client).await;
        assert_eq!(app.new_thread.field, 0);
        handle_new_thread_key(&mut app, key(KeyCode::Up), &client).await;
        assert_eq!(
            app.new_thread.field, 6,
            "boucle arrière sur le dernier champ"
        );
    }

    #[tokio::test]
    async fn new_thread_escape_invalidates_catalog() {
        let (mut app, _alpha) = new_thread_app();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        app.catalog_request_id = 41;
        app.catalog_loading = true;
        app.new_thread.request_id = 41;
        handle_new_thread_key(&mut app, key(KeyCode::Esc), &client).await;
        assert_eq!(app.overlay, Overlay::None);
        assert!(!app.catalog_loading);
        assert_eq!(app.new_thread.request_id, 42);
    }

    #[tokio::test]
    async fn new_thread_project_and_provider_cycles_request_catalog() {
        let (mut app, _alpha) = new_thread_app();
        app.projects.push(project("beta", false));
        let detail = detail_for(&app.threads[0].clone());
        let (client, _server) = start_mock(catalog_mock(detail)).await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<CatalogFetch>();
        app.catalog_tx = Some(tx);
        app.new_thread_models = vec![ModelInfo::new("ancien", "Ancien")];
        app.new_thread.model = 0;
        app.new_thread.variant = 0;

        // Champ projet (0) : Droite passe au projet suivant et recharge le
        // catalogue du provider courant pour ce projet.
        app.new_thread.field = 0;
        handle_new_thread_key(&mut app, key(KeyCode::Right), &client).await;
        assert_eq!(app.new_thread.project, 1);
        assert!(app.new_thread_models.is_empty());
        assert!(app.catalog_loading);
        let fetch = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("catalogue attendu")
            .expect("catalogue");
        assert_eq!(fetch.target, CatalogTarget::NewThread);
        assert!(fetch.result.is_ok());
        // Le projet beta n'est pas Git : le worktree est forcé à false.
        assert!(!app.new_thread.worktree);

        // Champ provider (2) : Droite change de provider et redemande.
        app.new_thread.field = 2;
        handle_new_thread_key(&mut app, key(KeyCode::Right), &client).await;
        assert_eq!(app.new_thread.provider, 1);
        let fetch = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("catalogue provider attendu")
            .expect("catalogue");
        assert_eq!(fetch.target, CatalogTarget::NewThread);
    }

    #[tokio::test]
    async fn new_thread_worktree_toggle_requires_git() {
        let (mut app, _alpha) = new_thread_app();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        // Projet courant Git (alpha).
        handle_new_thread_key(&mut app, key(KeyCode::Char('w')), &client).await;
        assert!(app.new_thread.worktree);
        handle_new_thread_key(&mut app, key(KeyCode::Char('u')), &client).await;
        assert!(app.new_thread.reuse_worktree);

        // Projet local non Git : refus avec erreur visible.
        app.projects[0].is_git = false;
        app.new_thread.worktree = true;
        handle_new_thread_key(&mut app, key(KeyCode::Char('w')), &client).await;
        assert!(!app.new_thread.worktree);
        assert!(
            app.status.contains("Worktree indisponible"),
            "{}",
            app.status
        );
    }

    #[tokio::test]
    async fn new_thread_runtime_mode_cycles_provider_modes() {
        let (mut app, _alpha) = new_thread_app();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        app.providers[0].capabilities.permission_modes =
            vec![RuntimeMode::ReadOnly, RuntimeMode::Auto];
        app.new_thread.provider = 0;
        app.new_thread.runtime_mode = RuntimeMode::ReadOnly;
        app.new_thread.field = 5;
        handle_new_thread_key(&mut app, key(KeyCode::Right), &client).await;
        assert_eq!(app.new_thread.runtime_mode, RuntimeMode::Auto);
        handle_new_thread_key(&mut app, key(KeyCode::Right), &client).await;
        assert_eq!(app.new_thread.runtime_mode, RuntimeMode::ReadOnly);
        handle_new_thread_key(&mut app, key(KeyCode::Left), &client).await;
        assert_eq!(app.new_thread.runtime_mode, RuntimeMode::Auto);
    }

    #[tokio::test]
    async fn new_thread_enter_validation_errors() {
        let (mut app, _alpha) = new_thread_app();
        let (client, server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;

        app.projects.clear();
        handle_new_thread_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::NewThread);
        assert!(app.status.contains("Aucun projet"), "{}", app.status);

        let (mut app2, _a2) = new_thread_app();
        app2.providers[0].available = false;
        handle_new_thread_key(&mut app2, key(KeyCode::Enter), &client).await;
        assert_eq!(app2.overlay, Overlay::NewThread);
        assert!(app2.status.contains("indisponible"), "{}", app2.status);
        assert_eq!(server.count("thread.create"), 0);
    }

    #[tokio::test]
    async fn new_thread_enter_success_creates_and_selects() {
        let (mut app, alpha) = new_thread_app();
        let created_summary = summary(alpha.id, "Créé");
        let created_detail = detail_for(&created_summary);
        let (client, server) = start_mock(Arc::new(move |method, _p| match method {
            "thread.create" => Ok(serde_json::to_value(&created_detail).unwrap()),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;
        app.composer.set_text("brouillon");
        app.new_thread.project = 0;
        app.new_thread.provider = 0;
        let before = app.threads.len();
        handle_new_thread_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.threads.len(), before + 1);
        assert_eq!(app.selected, app.threads.len() - 1);
        assert_eq!(app.detail.as_ref().unwrap().summary.id, created_summary.id);
        assert!(app.composer.text.is_empty());
        assert!(app.status.contains("Thread créé"), "{}", app.status);
        let params = server.last_params("thread.create").unwrap();
        assert_eq!(params["providerId"], "fake");
        assert_eq!(params["projectId"], serde_json::to_value(alpha.id).unwrap());
    }

    // ---------- Paramètres du thread ----------

    fn thread_settings_app() -> App {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        app.providers = vec![provider("fake", true), provider("codex", true)];
        app.agents = vec![
            rucher_protocol::AgentInfo {
                id: "agent-a".to_owned(),
                name: "Agent A".to_owned(),
                description: String::new(),
                provider_id: None,
                model_id: None,
                model_variant: None,
                runtime_mode: None,
                delegates: false,
            },
            rucher_protocol::AgentInfo {
                id: "agent-b".to_owned(),
                name: "Agent B".to_owned(),
                description: String::new(),
                provider_id: None,
                model_id: None,
                model_variant: None,
                runtime_mode: None,
                delegates: false,
            },
        ];
        app.overlay = Overlay::ThreadSettings;
        app.thread_settings = Default::default();
        app
    }

    #[tokio::test]
    async fn thread_settings_navigation_and_agent_cycle_preserves_provider() {
        let mut app = thread_settings_app();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        app.thread_settings.field = 0;
        handle_thread_settings_key(&mut app, key(KeyCode::Tab), &client).await;
        assert_eq!(app.thread_settings.field, 1);
        handle_thread_settings_key(&mut app, key(KeyCode::Down), &client).await;
        assert_eq!(app.thread_settings.field, 2);
        handle_thread_settings_key(&mut app, key(KeyCode::Up), &client).await;
        assert_eq!(app.thread_settings.field, 1);
        handle_thread_settings_key(&mut app, key(KeyCode::BackTab), &client).await;
        assert_eq!(app.thread_settings.field, 0);
        handle_thread_settings_key(&mut app, key(KeyCode::Esc), &client).await;
        assert_eq!(app.overlay, Overlay::None);

        app.overlay = Overlay::ThreadSettings;
        app.thread_settings.provider = 1;
        app.thread_settings.model = 2;
        app.thread_settings.field = 0;
        handle_thread_settings_key(&mut app, key(KeyCode::Right), &client).await;
        assert_eq!(app.thread_settings.agent, 1);
        assert_eq!(app.thread_settings.provider, 1, "provider préservé");
        assert_eq!(app.thread_settings.model, 2, "modèle préservé");
    }

    #[tokio::test]
    async fn thread_settings_provider_change_resets_model_and_requests_catalog() {
        let mut app = thread_settings_app();
        let detail = detail_for(&app.threads[0].clone());
        let (client, _server) = start_mock(catalog_mock(detail)).await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<CatalogFetch>();
        app.catalog_tx = Some(tx);
        app.thread_settings.models = vec![ModelInfo::new("ancien", "Ancien")];
        app.thread_settings.model = 0;
        app.thread_settings.variant = 0;
        app.thread_settings.field = 1;
        handle_thread_settings_key(&mut app, key(KeyCode::Right), &client).await;
        assert_eq!(app.thread_settings.provider, 1);
        assert!(app.thread_settings.models.is_empty());
        assert_eq!(app.thread_settings.model, 0);
        assert!(app.thread_settings.loading);
        let fetch = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("catalogue thread attendu")
            .expect("catalogue");
        assert_eq!(fetch.target, CatalogTarget::ThreadSettings);
    }

    #[tokio::test]
    async fn thread_settings_model_and_mode_cycles() {
        let mut app = thread_settings_app();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        app.thread_settings.models = vec![ModelInfo::new("m1", "M1"), ModelInfo::new("m2", "M2")];
        app.thread_settings.field = 2;
        handle_thread_settings_key(&mut app, key(KeyCode::Right), &client).await;
        assert_eq!(app.thread_settings.model, 1);
        handle_thread_settings_key(&mut app, key(KeyCode::Right), &client).await;
        assert_eq!(app.thread_settings.model, 0, "boucle sur les modèles");

        app.providers[0].capabilities.permission_modes =
            vec![RuntimeMode::ReadOnly, RuntimeMode::Auto];
        app.thread_settings.provider = 0;
        app.thread_settings.runtime_mode = RuntimeMode::ReadOnly;
        app.thread_settings.field = 4;
        handle_thread_settings_key(&mut app, key(KeyCode::Right), &client).await;
        assert_eq!(app.thread_settings.runtime_mode, RuntimeMode::Auto);
    }

    #[tokio::test]
    async fn thread_settings_enter_without_thread_is_noop() {
        let mut app = thread_settings_app();
        let (client, server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        app.threads.clear();
        app.selected = 0;
        handle_thread_settings_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::ThreadSettings);
        assert_eq!(server.count("thread.update"), 0);
    }

    #[tokio::test]
    async fn thread_settings_enter_success_updates_detail() {
        let mut app = thread_settings_app();
        let thread = app.threads[0].clone();
        let mut updated = detail_for(&thread);
        updated.summary.model_id = "codex-fast".to_owned();
        let (client, server) = start_mock(Arc::new(move |method, _p| match method {
            "thread.update" => Ok(serde_json::to_value(&updated).unwrap()),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;
        app.thread_settings.provider = 1;
        app.thread_settings.model = 0;
        handle_thread_settings_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.detail.as_ref().unwrap().summary.model_id, "codex-fast");
        assert!(app.status.contains("Thread mis à jour"), "{}", app.status);
        let params = server.last_params("thread.update").unwrap();
        assert_eq!(params["providerId"], "codex");
        assert_eq!(params["modelId"], "codex-fast");
    }
}
