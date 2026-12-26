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
                    project_id: app.current_project_id,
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
