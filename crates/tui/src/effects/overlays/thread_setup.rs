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
                                "Aucun provider actif : configurez config.toml puis relancez rucher serve",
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
                title: Some(format!("Thread {}", app.threads.len() + 1)),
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
            match client
                .call(Method::ThreadCreate, params_value(&params))
                .await
            {
                Ok(value) => match serde_json::from_value::<ThreadDetail>(value) {
                    Ok(detail) => {
                        if app.current_project_id == Some(project.id) {
                            app.threads.push(detail.summary.clone());
                            app.selected = app.threads.len() - 1;
                            app.detail = Some(detail);
                            app.queue.clear();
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
            match client
                .call(Method::ThreadUpdate, params_value(&params))
                .await
            {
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
