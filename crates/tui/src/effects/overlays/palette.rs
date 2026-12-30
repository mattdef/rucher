use super::*;

pub(super) async fn handle_palette_key(app: &mut App, key: KeyEvent, client: &Client) {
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
                PaletteItemKind::Project(project_id) => {
                    switch_project(app, client, project_id).await;
                }
                PaletteItemKind::Thread(thread_id) => {
                    open_palette_thread(app, client, thread_id).await;
                }
                PaletteItemKind::SearchHit(thread_id, _) => {
                    open_palette_thread(app, client, thread_id).await;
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

/// Ouvre le thread choisi dans la palette (éventuellement d'un autre projet,
/// via la recherche globale) ; repli sur un chargement direct si le résumé
/// du thread est introuvable.
async fn open_palette_thread(app: &mut App, client: &Client, thread_id: ThreadId) {
    let project_id = app
        .search_result
        .as_ref()
        .and_then(|result| {
            result
                .threads
                .iter()
                .find(|thread| thread.id == thread_id)
                .map(|thread| thread.project_id)
        })
        .or_else(|| {
            app.threads
                .iter()
                .find(|thread| thread.id == thread_id)
                .map(|thread| thread.project_id)
        });
    match project_id {
        Some(project_id) => {
            open_thread_in_project(app, client, project_id, thread_id).await;
        }
        None => load_thread(app, client, thread_id).await,
    }
}
