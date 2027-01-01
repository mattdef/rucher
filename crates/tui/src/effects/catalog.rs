use super::*;

pub(super) fn request_catalog(app: &mut App, client: &Client, target: CatalogTarget) {
    let Some(tx) = app.catalog_tx.as_ref().cloned() else {
        return;
    };
    let (provider_index, project_id) = match &target {
        CatalogTarget::NewThread => {
            if app.providers.get(app.new_thread.provider).is_none() {
                return;
            }
            let Some(project) = app.projects.get(app.new_thread.project) else {
                return;
            };
            (app.new_thread.provider, project.id)
        }
        CatalogTarget::ThreadSettings => {
            if app.providers.get(app.thread_settings.provider).is_none() {
                return;
            }
            let Some(detail) = app.detail.as_ref() else {
                return;
            };
            (app.thread_settings.provider, detail.summary.project_id)
        }
        CatalogTarget::Setup { provider_id } => {
            let Some(provider_index) = app
                .providers
                .iter()
                .position(|provider| &provider.id == provider_id)
            else {
                return;
            };
            if !app.providers[provider_index].available {
                return;
            }
            let project_id = app
                .current_project_id
                .filter(|id| app.projects.iter().any(|project| project.id == *id))
                .or_else(|| app.projects.first().map(|project| project.id));
            let Some(project_id) = project_id else {
                return;
            };
            (provider_index, project_id)
        }
    };
    let Some(provider) = app.providers.get(provider_index) else {
        return;
    };
    let provider_id = provider.id.clone();
    match &target {
        CatalogTarget::NewThread => {
            app.catalog_request_id = app.catalog_request_id.wrapping_add(1);
            app.new_thread.request_id = app.catalog_request_id;
            app.new_thread.catalog_error = None;
            app.catalog_loading = true;
        }
        CatalogTarget::ThreadSettings => {
            app.catalog_request_id = app.catalog_request_id.wrapping_add(1);
            app.thread_settings.request_id = app.catalog_request_id;
            app.thread_settings.catalog_error = None;
            app.thread_settings.loading = true;
        }
        CatalogTarget::Setup { provider_id } => {
            app.catalog_request_id = app.catalog_request_id.wrapping_add(1);
            app.setup.catalog_request_id = app.catalog_request_id;
            app.setup.catalog_error = None;
            app.setup.catalog_loading_provider = Some(provider_id.clone());
        }
    }
    let request_id = app.catalog_request_id;
    let client = client.clone();
    tokio::spawn(async move {
        let result = fetch_json::<ProviderModelsResult>(
            &client,
            Method::ProviderModels,
            Some(json!({ "providerId": provider_id, "projectId": project_id })),
        )
        .await
        .map(|result| result.models);
        let _ = tx.send(CatalogFetch {
            target,
            request_id,
            result,
        });
    });
}

pub(super) fn apply_catalog(app: &mut App, fetch: CatalogFetch) {
    // Cible `/setup` : résultat stocké dans l'état de l'overlay, sans toast
    // (la saisie libre reste possible en cas d'échec).
    if let CatalogTarget::Setup { provider_id } = &fetch.target {
        let provider_id = provider_id.clone();
        if fetch.request_id != app.setup.catalog_request_id {
            return;
        }
        app.setup.catalog_loading_provider = None;
        match fetch.result {
            Ok(models) if !models.is_empty() => {
                app.setup.catalog_error = None;
                app.setup.models.insert(provider_id, models);
            }
            Ok(_) => {
                app.setup.catalog_error =
                    Some("Catalogue de modèles vide : modèles statiques utilisés".to_owned());
            }
            Err(err) => {
                let text = err.to_string();
                let detail = text.strip_prefix("RPC error: ").unwrap_or(&text);
                app.setup.catalog_error =
                    Some(format!("Catalogue modèles indisponible : {detail}"));
            }
        }
        return;
    }
    match fetch.target {
        CatalogTarget::NewThread => {
            if fetch.request_id != app.new_thread.request_id {
                return;
            }
            app.catalog_loading = false;
            match fetch.result {
                Ok(models) if !models.is_empty() => {
                    app.new_thread.catalog_error = None;
                    let previous_model_id = app
                        .models_for_provider()
                        .get(app.new_thread.model)
                        .map(|model| model.id.clone());
                    let previous_variant_id = app.selected_model_variant();
                    app.new_thread_models = models;
                    let models = &app.new_thread_models;
                    app.new_thread.model = previous_model_id
                        .and_then(|id| models.iter().position(|model| model.id == id))
                        .unwrap_or(0);
                    let choices = app.variant_choices();
                    app.new_thread.variant = previous_variant_id
                        .and_then(|id| {
                            choices.iter().position(|(candidate, _)| {
                                candidate.as_deref() == Some(id.as_str())
                            })
                        })
                        .unwrap_or(0);
                    // Modèle/variant configurés de l'agent sélectionné (si
                    // présents dans le catalogue chargé) priment sur la
                    // préservation ci-dessus. Le mode n'est jamais touché ici.
                    if let Some(agent) = app.agents.get(app.new_thread.agent).cloned() {
                        let mut model_changed = false;
                        if let Some(model_id) = agent.model_id.as_deref()
                            && let Some(index) = app
                                .new_thread_models
                                .iter()
                                .position(|model| model.id == model_id)
                        {
                            model_changed = index != app.new_thread.model;
                            app.new_thread.model = index;
                        }
                        let agent_variant = agent.model_variant.as_deref().and_then(|variant| {
                            let choices = app.variant_choices();
                            choices
                                .iter()
                                .position(|(candidate, _)| candidate.as_deref() == Some(variant))
                        });
                        match agent_variant {
                            Some(index) => app.new_thread.variant = index,
                            None if model_changed => app.new_thread.variant = 0,
                            None => {}
                        }
                    }
                }
                Ok(_) => {
                    let message =
                        "Catalogue de modèles vide : modèles statiques utilisés".to_owned();
                    app.new_thread.catalog_error = Some(message.clone());
                    app.info(message);
                }
                Err(err) => {
                    let text = err.to_string();
                    let detail = text.strip_prefix("RPC error: ").unwrap_or(&text);
                    let message = format!("Catalogue modèles indisponible : {detail}");
                    app.new_thread.catalog_error = Some(message.clone());
                    app.error(message);
                }
            }
        }
        CatalogTarget::ThreadSettings => {
            if fetch.request_id != app.thread_settings.request_id {
                return;
            }
            app.thread_settings.loading = false;
            match fetch.result {
                Ok(models) if !models.is_empty() => {
                    app.thread_settings.catalog_error = None;
                    app.thread_settings.models = models;
                    app.thread_settings.model = app
                        .thread_settings
                        .model
                        .min(app.thread_settings.models.len().saturating_sub(1));
                    let choices = app.settings_variant_choices();
                    app.thread_settings.variant = app
                        .thread_settings
                        .variant
                        .min(choices.len().saturating_sub(1));
                }
                Ok(_) => {
                    let message =
                        "Catalogue de modèles vide : modèles statiques utilisés".to_owned();
                    app.thread_settings.catalog_error = Some(message.clone());
                    app.info(message);
                }
                Err(err) => {
                    let text = err.to_string();
                    let detail = text.strip_prefix("RPC error: ").unwrap_or(&text);
                    let message = format!("Catalogue modèles indisponible : {detail}");
                    app.thread_settings.catalog_error = Some(message.clone());
                    app.error(message);
                }
            }
        }
        CatalogTarget::Setup { .. } => {}
    }
}
