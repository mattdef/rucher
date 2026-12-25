use super::*;

pub(super) async fn handle_overlay_key(app: &mut App, key: KeyEvent, client: &Client) {
    match app.overlay {
        Overlay::None => {}
        Overlay::Help => match key.code {
            KeyCode::Esc | KeyCode::Char('q') => app.overlay = Overlay::None,
            KeyCode::Up => app.overlay_scroll = app.overlay_scroll.saturating_sub(1),
            KeyCode::Down => app.overlay_scroll = app.overlay_scroll.saturating_add(1),
            KeyCode::PageUp => app.overlay_scroll = app.overlay_scroll.saturating_sub(10),
            KeyCode::PageDown => app.overlay_scroll = app.overlay_scroll.saturating_add(10),
            _ => {}
        },
        Overlay::AddProject => handle_add_project_key(app, key, client).await,
        Overlay::Permission => handle_permission_key(app, key, client).await,
        Overlay::Commit => handle_commit_key(app, key, client).await,
        Overlay::NewThread => handle_new_thread_key(app, key, client).await,
        Overlay::Palette => handle_palette_key(app, key, client).await,
        Overlay::Queue => handle_queue_key(app, key, client).await,
        Overlay::ThreadSettings => handle_thread_settings_key(app, key, client).await,
        Overlay::MessageActions => handle_message_actions_key(app, key, client).await,
        Overlay::Rename => handle_rename_key(app, key, client).await,
        Overlay::Confirm => handle_confirm_key(app, key, client).await,
        Overlay::ReviewComment => handle_review_comment_key(app, key, client).await,
        Overlay::DiffFind => handle_diff_find_key(app, key, client).await,
        Overlay::TranscriptSearch => handle_transcript_search_key(app, key, client).await,
    }
}

async fn handle_permission_key(app: &mut App, key: KeyEvent, client: &Client) {
    let Some(permission) = app.pending_permission.clone() else {
        app.overlay = Overlay::None;
        return;
    };
    let decision = match key.code {
        KeyCode::Char('o') | KeyCode::Enter => Some(PermissionDecision::AllowOnce),
        KeyCode::Char('s') => Some(PermissionDecision::AllowSession),
        KeyCode::Char('r') | KeyCode::Esc => Some(PermissionDecision::Deny),
        _ => None,
    };
    if let Some(decision) = decision {
        let params = PermissionRespondParams {
            thread_id: permission.thread_id,
            permission_id: permission.id,
            decision,
        };
        match client
            .call(Method::PermissionRespond, params_value(&params))
            .await
        {
            Ok(_) => {
                app.overlay = Overlay::None;
                app.pending_permission = None;
                load_thread(app, client, permission.thread_id).await;
            }
            Err(err) => app.error(format!("Réponse permission échouée: {err}")),
        }
    }
}

async fn handle_commit_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Backspace => {
            app.commit_message.pop();
        }
        KeyCode::Enter => {
            let message = app.commit_message.trim().to_owned();
            if message.is_empty() {
                app.error("Message de commit vide");
            } else if let Some(thread) = app.selected_thread() {
                match client
                    .call(
                        Method::ThreadCommit,
                        Some(json!({ "threadId": thread.id, "message": message })),
                    )
                    .await
                {
                    Ok(value) => {
                        app.success(format!(
                            "Commit {} sur {}",
                            value["commit"].as_str().unwrap_or("?"),
                            value["branch"].as_str().unwrap_or("?")
                        ));
                        app.commit_message.clear();
                        app.overlay = Overlay::None;
                    }
                    Err(err) => app.error(format!("Commit échoué: {err}")),
                }
            }
        }
        KeyCode::Char(ch) if is_text_input(key.modifiers) => app.commit_message.push(ch),
        _ => {}
    }
}

async fn handle_add_project_key(app: &mut App, key: KeyEvent, client: &Client) {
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

async fn handle_new_thread_key(app: &mut App, key: KeyEvent, client: &Client) {
    const FIELDS: usize = 6;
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
                2 => {
                    let count = app.models_for_provider().len().max(1) as isize;
                    let next = ((app.new_thread.model as isize + delta).rem_euclid(count)) as usize;
                    if next != app.new_thread.model {
                        app.new_thread.model = next;
                        app.new_thread.variant = 0;
                    }
                }
                3 => {
                    let count = app.variant_choices().len().max(1) as isize;
                    app.new_thread.variant =
                        ((app.new_thread.variant as isize + delta).rem_euclid(count)) as usize;
                }
                4 => {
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
                        app.threads.push(detail.summary.clone());
                        app.selected = app.threads.len() - 1;
                        app.detail = Some(detail);
                        app.queue.clear();
                        app.activity.entries.clear();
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

async fn handle_palette_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Tab => {
            app.palette.mode = match app.palette.mode {
                PaletteMode::Commands => PaletteMode::Search,
                PaletteMode::Search => PaletteMode::Commands,
            };
            app.palette.selected = 0;
            app.search_result = None;
        }
        KeyCode::Up => app.palette.selected = app.palette.selected.saturating_sub(1),
        KeyCode::Down => {
            let count = palette_items(app).len();
            if app.palette.selected + 1 < count {
                app.palette.selected += 1;
            }
        }
        KeyCode::Backspace => {
            app.palette.query.pop();
            app.palette.selected = 0;
            app.search_result = None;
        }
        KeyCode::Char(ch) if is_text_input(key.modifiers) => {
            app.palette.query.push(ch);
            app.palette.selected = 0;
            app.search_result = None;
        }
        KeyCode::Enter => {
            if app.palette.mode == PaletteMode::Search && app.search_result.is_none() {
                let query = app.palette.query.trim().to_owned();
                if query.is_empty() {
                    return;
                }
                let params = ThreadSearchParams {
                    query,
                    project_id: None,
                    include_archived: true,
                    limit: Some(50),
                };
                match client
                    .call(Method::ThreadSearch, params_value(&params))
                    .await
                {
                    Ok(value) => match serde_json::from_value::<ThreadSearchResult>(value) {
                        Ok(result) => {
                            app.search_result = Some(result);
                            app.palette.selected = 0;
                        }
                        Err(err) => app.error(format!("Recherche invalide: {err}")),
                    },
                    Err(err) => app.error(format!("Recherche échouée: {err}")),
                }
                return;
            }
            let items = palette_items(app);
            let Some(item) = items.get(app.palette.selected).cloned() else {
                return;
            };
            app.overlay = Overlay::None;
            match item.kind {
                PaletteItemKind::Command(id) => execute_command(app, id, client).await,
                PaletteItemKind::Thread(thread_id) => {
                    if let Some(index) =
                        app.threads.iter().position(|thread| thread.id == thread_id)
                    {
                        select_thread(app, client, index).await;
                    } else {
                        load_thread(app, client, thread_id).await;
                    }
                }
                PaletteItemKind::SearchHit(thread_id, _) => {
                    if let Some(index) =
                        app.threads.iter().position(|thread| thread.id == thread_id)
                    {
                        select_thread(app, client, index).await;
                    } else {
                        load_thread(app, client, thread_id).await;
                    }
                }
                PaletteItemKind::SearchAll(query) => {
                    app.overlay = Overlay::Palette;
                    app.palette.mode = PaletteMode::Search;
                    app.palette.query = query;
                    app.search_result = None;
                }
            }
        }
        _ => {}
    }
}

async fn handle_queue_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Up => app.queue_selected = app.queue_selected.saturating_sub(1),
        KeyCode::Down => {
            if app.queue_selected + 1 < app.queue.len() {
                app.queue_selected += 1;
            }
        }
        KeyCode::Char('e') | KeyCode::Enter => {
            if let Some(turn) = app.queue.get(app.queue_selected).cloned() {
                app.composer.set_text(turn.message.content);
                app.queue_edit_run = Some(turn.run.id);
                app.overlay = Overlay::None;
                app.focus = Focus::Composer;
                app.info("Édition du message en file — Entrée pour enregistrer");
            }
        }
        KeyCode::Char('x') | KeyCode::Delete => {
            if let Some(turn) = app.queue.get(app.queue_selected).cloned()
                && let Some(thread) = app.selected_thread()
            {
                let params = ThreadQueueRunParams {
                    thread_id: thread.id,
                    run_id: turn.run.id,
                };
                match client
                    .call(Method::ThreadQueueRemove, params_value(&params))
                    .await
                {
                    Ok(value) => {
                        if let Ok(result) = serde_json::from_value::<ThreadQueueResult>(value) {
                            app.queue = result.turns;
                        }
                        app.undo = Some(UndoAction::QueueRemove {
                            thread_id: thread.id,
                            content: turn.message.content,
                        });
                        app.success("Message retiré de la file");
                    }
                    Err(err) => app.error(format!("Suppression échouée: {err}")),
                }
            }
        }
        KeyCode::Char('p') => {
            if let Some(turn) = app.queue.get(app.queue_selected).cloned()
                && let Some(thread) = app.selected_thread()
            {
                let params = ThreadQueueRunParams {
                    thread_id: thread.id,
                    run_id: turn.run.id,
                };
                match client
                    .call(Method::ThreadQueuePromote, params_value(&params))
                    .await
                {
                    Ok(value) => {
                        if let Ok(result) = serde_json::from_value::<ThreadQueueResult>(value) {
                            app.queue = result.turns;
                        }
                        app.success("Message promu en tête de file");
                    }
                    Err(err) => app.error(format!("Promotion échouée: {err}")),
                }
            }
        }
        _ => {}
    }
}

async fn handle_thread_settings_key(app: &mut App, key: KeyEvent, client: &Client) {
    const FIELDS: usize = 4;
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
                1 => {
                    let count = app.settings_models().len().max(1) as isize;
                    let next =
                        ((app.thread_settings.model as isize + delta).rem_euclid(count)) as usize;
                    if next != app.thread_settings.model {
                        app.thread_settings.model = next;
                        app.thread_settings.variant = 0;
                    }
                }
                2 => {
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

async fn handle_message_actions_key(app: &mut App, key: KeyEvent, client: &Client) {
    let count = app
        .detail
        .as_ref()
        .map(|detail| detail.messages.len())
        .unwrap_or(0);
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Up => {
            app.message_actions.selected = app.message_actions.selected.saturating_sub(1)
        }
        KeyCode::Down => {
            if app.message_actions.selected + 1 < count {
                app.message_actions.selected += 1;
            }
        }
        KeyCode::Char('f') => {
            if let Some(message) = app
                .detail
                .as_ref()
                .and_then(|detail| detail.messages.get(app.message_actions.selected))
                .cloned()
            {
                let params = ThreadForkParams {
                    thread_id: message.thread_id,
                    from_message_id: Some(message.id),
                    title: None,
                    use_worktree: false,
                };
                app.overlay = Overlay::None;
                match client.call(Method::ThreadFork, params_value(&params)).await {
                    Ok(value) => match serde_json::from_value::<ThreadDetail>(value) {
                        Ok(detail) => {
                            app.threads.push(detail.summary.clone());
                            app.selected = app.threads.len() - 1;
                            app.detail = Some(detail);
                            app.success("Thread forké");
                        }
                        Err(err) => app.error(format!("Fork invalide: {err}")),
                    },
                    Err(err) => app.error(format!("Fork échoué: {err}")),
                }
            }
        }
        KeyCode::Char('r') | KeyCode::Char('R') => {
            if let Some(message) = app
                .detail
                .as_ref()
                .and_then(|detail| detail.messages.get(app.message_actions.selected))
                .cloned()
            {
                let restore_files = key.code == KeyCode::Char('R');
                app.overlay = Overlay::Confirm;
                app.confirm = Some(ConfirmState {
                    title: "Rewind".to_owned(),
                    message: format!(
                        "Tronquer la conversation à partir de ce message{} ?",
                        if restore_files {
                            " et restaurer les fichiers"
                        } else {
                            ""
                        }
                    ),
                    action: ConfirmAction::Rewind {
                        thread_id: message.thread_id,
                        message_id: message.id,
                        restore_files,
                    },
                });
            }
        }
        KeyCode::Char('c') => {
            if let Some(message) = app
                .detail
                .as_ref()
                .and_then(|detail| detail.messages.get(app.message_actions.selected))
                .cloned()
            {
                let snippet: String = message.content.chars().take(400).collect();
                app.composer.chips.push(MessageAttachment::Quote {
                    path: "message".to_owned(),
                    start_line: 0,
                    end_line: 0,
                    snippet,
                    comment: None,
                });
                app.overlay = Overlay::None;
                app.focus = Focus::Composer;
                app.success("Message cité dans le composer");
            }
        }
        _ => {}
    }
}

async fn handle_rename_key(app: &mut App, key: KeyEvent, client: &Client) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Backspace => {
            app.rename.input.pop();
        }
        KeyCode::Char('u') if ctrl => app.rename.input.clear(),
        KeyCode::Char(ch) if is_text_input(key.modifiers) => app.rename.input.push(ch),
        KeyCode::Enter => {
            let title = app.rename.input.trim().to_owned();
            if title.is_empty() {
                app.error("Titre vide");
                return;
            }
            if let Some(thread) = app.selected_thread() {
                let params = ThreadOrganizeParams {
                    thread_id: thread.id,
                    title: Some(title),
                    ..Default::default()
                };
                match client
                    .call(Method::ThreadOrganize, params_value(&params))
                    .await
                {
                    Ok(value) => {
                        if let Ok(summary) = serde_json::from_value::<ThreadSummary>(value) {
                            upsert_thread(app, summary);
                        }
                        app.overlay = Overlay::None;
                        app.success("Thread renommé");
                    }
                    Err(err) => app.error(format!("Renommage échoué: {err}")),
                }
            }
        }
        _ => {}
    }
}

async fn handle_confirm_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc | KeyCode::Char('n') => {
            app.overlay = Overlay::None;
            app.confirm = None;
        }
        KeyCode::Enter | KeyCode::Char('y') => {
            let Some(confirm) = app.confirm.take() else {
                app.overlay = Overlay::None;
                return;
            };
            app.overlay = Overlay::None;
            match confirm.action {
                ConfirmAction::Archive { thread_id, force } => {
                    let params = rucher_protocol::ThreadArchiveParams { thread_id, force };
                    match client
                        .call(Method::ThreadArchive, params_value(&params))
                        .await
                    {
                        Ok(_) => {
                            app.undo = Some(UndoAction::Archive(thread_id));
                            app.threads.retain(|thread| thread.id != thread_id);
                            app.selected = app.selected.min(app.threads.len().saturating_sub(1));
                            if app
                                .detail
                                .as_ref()
                                .is_some_and(|detail| detail.summary.id == thread_id)
                            {
                                app.detail = None;
                            }
                            app.success("Thread archivé (Ctrl+Z pour annuler)");
                        }
                        Err(err) => app.error(format!("Archivage échoué: {err}")),
                    }
                }
                ConfirmAction::ArchiveMany { thread_ids } => {
                    let mut archived = Vec::new();
                    for thread_id in thread_ids {
                        let params = rucher_protocol::ThreadArchiveParams {
                            thread_id,
                            force: false,
                        };
                        match client
                            .call(Method::ThreadArchive, params_value(&params))
                            .await
                        {
                            Ok(_) => archived.push(thread_id),
                            Err(err) => app.error(format!("Archivage échoué: {err}")),
                        }
                    }
                    if !archived.is_empty() {
                        app.undo = Some(UndoAction::ArchiveMany(archived.clone()));
                        app.threads.retain(|thread| !archived.contains(&thread.id));
                        app.marked.clear();
                        app.selected = app.selected.min(app.threads.len().saturating_sub(1));
                        if app
                            .detail
                            .as_ref()
                            .is_some_and(|detail| archived.contains(&detail.summary.id))
                        {
                            app.detail = None;
                        }
                        app.success(format!(
                            "{} thread(s) archivé(s) (Ctrl+Z pour annuler)",
                            archived.len()
                        ));
                    }
                }
                ConfirmAction::Rollback {
                    thread_id,
                    checkpoint_id,
                } => {
                    let params = rucher_protocol::ThreadRollbackParams {
                        thread_id,
                        checkpoint_id,
                    };
                    match client
                        .call(Method::ThreadRollback, params_value(&params))
                        .await
                    {
                        Ok(_) => {
                            load_thread(app, client, thread_id).await;
                            app.success("Rollback effectué");
                        }
                        Err(err) => app.error(format!("Rollback échoué: {err}")),
                    }
                }
                ConfirmAction::Rewind {
                    thread_id,
                    message_id,
                    restore_files,
                } => {
                    let params = ThreadRewindParams {
                        thread_id,
                        from_message_id: message_id,
                        restore_files,
                    };
                    match client
                        .call(Method::ThreadRewind, params_value(&params))
                        .await
                    {
                        Ok(value) => {
                            if let Ok(detail) = serde_json::from_value::<ThreadDetail>(value) {
                                upsert_thread(app, detail.summary.clone());
                                app.detail = Some(detail);
                            }
                            app.success("Rewind effectué");
                        }
                        Err(err) => app.error(format!("Rewind échoué: {err}")),
                    }
                }
                ConfirmAction::CloseTerminal {
                    thread_id,
                    terminal_id,
                } => {
                    let params = rucher_protocol::TerminalCloseParams {
                        thread_id,
                        terminal_id: terminal_id.clone(),
                    };
                    match client
                        .call(Method::TerminalClose, params_value(&params))
                        .await
                    {
                        Ok(_) => {
                            app.terminals
                                .terminals
                                .retain(|terminal| terminal.id != terminal_id);
                            app.terminals.parsers.remove(&terminal_id);
                            app.success("Terminal fermé");
                        }
                        Err(err) => app.error(format!("Fermeture échouée: {err}")),
                    }
                }
            }
        }
        _ => {}
    }
}

async fn handle_review_comment_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc => {
            app.overlay = Overlay::None;
            app.review_comment = None;
        }
        KeyCode::Tab => {
            if let Some(state) = app.review_comment.as_mut() {
                state.field = (state.field + 1) % 3;
            }
        }
        KeyCode::BackTab => {
            if let Some(state) = app.review_comment.as_mut() {
                state.field = (state.field + 2) % 3;
            }
        }
        KeyCode::Up | KeyCode::Left | KeyCode::Down | KeyCode::Right => {
            let delta: i64 = match key.code {
                KeyCode::Up | KeyCode::Left => -1,
                _ => 1,
            };
            if let Some(state) = app.review_comment.as_mut() {
                match state.field {
                    0 => {
                        let next = (i64::from(state.start_line) + delta).max(1) as u32;
                        state.start_line = next.min(state.end_line);
                    }
                    1 => {
                        state.end_line = (i64::from(state.end_line) + delta)
                            .max(i64::from(state.start_line))
                            as u32;
                    }
                    _ => {}
                }
            }
        }
        KeyCode::Backspace => {
            if let Some(state) = app.review_comment.as_mut()
                && state.field == 2
            {
                state.comment.pop();
            }
        }
        KeyCode::Char(ch) if is_text_input(key.modifiers) => {
            if let Some(state) = app.review_comment.as_mut()
                && state.field == 2
            {
                state.comment.push(ch);
            }
        }
        KeyCode::Enter => {
            if let Some(state) = app.review_comment.take() {
                app.composer.chips.push(MessageAttachment::Quote {
                    path: state.path,
                    start_line: state.start_line,
                    end_line: state.end_line,
                    snippet: state.snippet,
                    comment: if state.comment.trim().is_empty() {
                        None
                    } else {
                        Some(state.comment.trim().to_owned())
                    },
                });
                app.overlay = Overlay::None;
                app.focus = Focus::Composer;
                app.success("Commentaire ajouté au composer");
            }
        }
        _ => {}
    }
    let _ = client;
}

async fn handle_diff_find_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Backspace => {
            if let Some(find) = app.diff.find.as_mut() {
                find.pop();
            }
        }
        KeyCode::Char(ch) if is_text_input(key.modifiers) => {
            app.diff.find.get_or_insert_with(String::new).push(ch);
        }
        KeyCode::Enter => {
            app.overlay = Overlay::None;
        }
        _ => {}
    }
    let _ = client;
}

async fn handle_transcript_search_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Backspace => {
            app.transcript_search_input.pop();
        }
        KeyCode::Char(ch) if is_text_input(key.modifiers) => {
            app.transcript_search_input.push(ch);
        }
        KeyCode::Enter => {
            let query = app.transcript_search_input.trim().to_owned();
            if query.is_empty() {
                app.transcript.search = None;
            } else {
                app.transcript.search = Some(query);
                app.transcript.search_index = 0;
                app.transcript.follow = false;
            }
            app.overlay = Overlay::None;
        }
        _ => {}
    }
    let _ = client;
}
