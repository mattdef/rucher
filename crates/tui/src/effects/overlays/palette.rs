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
                match call_with_params(app, client, Method::ThreadSearch, &params).await {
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
            let selected = app.palette.selected;
            let Some(item) = palette_items(app).get(selected).cloned() else {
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use rucher_protocol::{ActivityListResult, ThreadSearchResult};

    use super::*;
    use crate::effects::test_support::{app_with_threads, detail_for, provider, start_mock};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    async fn palette_app_with(
        details: Vec<ThreadDetail>,
    ) -> (App, crate::effects::test_support::MockServer, Client) {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        app.providers = vec![provider("fake", true)];
        app.overlay = Overlay::Palette;
        if !details.is_empty() {
            // Aligne l'app sur les threads factices fournis (mêmes ids/projet).
            let project_id = details[0].summary.project_id;
            app.projects = vec![crate::effects::test_support::project("alpha", true)];
            app.projects[0].id = project_id;
            app.current_project_id = Some(project_id);
            app.threads = details.iter().map(|d| d.summary.clone()).collect();
            app.selected = 0;
            app.detail = Some(details[0].clone());
        }
        let by_id: std::collections::HashMap<ThreadId, ThreadDetail> =
            details.iter().map(|d| (d.summary.id, d.clone())).collect();
        let fallback = details.first().cloned();
        let threads_for_search: Vec<ThreadSummary> =
            details.iter().map(|d| d.summary.clone()).collect();
        let (client, server) = start_mock(Arc::new(move |method, params| match method {
            "thread.get" => {
                let raw = params.get("threadId").and_then(Value::as_str).unwrap_or("");
                match by_id
                    .values()
                    .find(|d| d.summary.id.to_string() == raw)
                    .or(fallback.as_ref())
                {
                    Some(detail) => Ok(serde_json::to_value(detail).unwrap()),
                    None => Err("aucun thread factice".to_owned()),
                }
            }
            "activity.list" => Ok(serde_json::to_value(ActivityListResult {
                entries: Vec::new(),
            })
            .unwrap()),
            "thread.organize" | "thread.list" => Ok(Value::Null),
            "thread.search" => Ok(serde_json::to_value(ThreadSearchResult {
                threads: threads_for_search.clone(),
                hits: Vec::new(),
            })
            .unwrap()),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;
        (app, server, client)
    }

    fn item_index(app: &mut App, pred: impl Fn(&PaletteItemKind) -> bool) -> usize {
        palette_items(app)
            .iter()
            .position(|item| pred(&item.kind))
            .expect("élément de palette introuvable")
    }

    #[tokio::test]
    async fn palette_navigation_typing_and_mode_switch() {
        let (mut app, _server, client) = palette_app_with(Vec::new()).await;
        let second_id = app.threads[1].id;

        // Saisie : la requête s'allonge, la sélection repart en haut.
        app.palette.selected = 3;
        app.search_result = Some(ThreadSearchResult {
            threads: Vec::new(),
            hits: Vec::new(),
        });
        handle_palette_key(&mut app, key(KeyCode::Char('s')), &client).await;
        assert_eq!(app.palette.query, "s");
        assert_eq!(app.palette.selected, 0);
        assert!(app.search_result.is_none());
        handle_palette_key(&mut app, key(KeyCode::Char('e')), &client).await;
        assert_eq!(app.palette.query, "se");
        handle_palette_key(&mut app, key(KeyCode::Backspace), &client).await;
        assert_eq!(app.palette.query, "s");

        // Navigation bornée par le nombre d'éléments courant.
        let count = palette_items(&mut app).len();
        assert!(count > 1);
        app.palette.selected = count - 1;
        handle_palette_key(&mut app, key(KeyCode::Down), &client).await;
        assert_eq!(app.palette.selected, count - 1);
        handle_palette_key(&mut app, key(KeyCode::Up), &client).await;
        assert_eq!(app.palette.selected, count - 2);
        app.palette.selected = 0;
        handle_palette_key(&mut app, key(KeyCode::Up), &client).await;
        assert_eq!(app.palette.selected, 0);

        // Tab bascule le mode et réinitialise sélection/résultats.
        app.palette.selected = 2;
        app.search_result = Some(ThreadSearchResult {
            threads: Vec::new(),
            hits: Vec::new(),
        });
        handle_palette_key(&mut app, key(KeyCode::Tab), &client).await;
        assert_eq!(app.palette.mode, PaletteMode::Search);
        assert_eq!(app.palette.selected, 0);
        assert!(app.search_result.is_none());
        handle_palette_key(&mut app, key(KeyCode::Tab), &client).await;
        assert_eq!(app.palette.mode, PaletteMode::Commands);
        let _ = second_id;
    }

    #[tokio::test]
    async fn palette_escape_closes() {
        let (mut app, _server, client) = palette_app_with(Vec::new()).await;
        handle_palette_key(&mut app, key(KeyCode::Esc), &client).await;
        assert_eq!(app.overlay, Overlay::None);
    }

    #[tokio::test]
    async fn palette_enter_thread_item_opens_it() {
        let (_app0, _alpha, first, second) = app_with_threads();
        let (mut app, server, client) =
            palette_app_with(vec![detail_for(&first), detail_for(&second)]).await;
        let second_id = second.id;
        app.palette.selected = item_index(
            &mut app,
            |kind| matches!(kind, PaletteItemKind::Thread(id) if *id == second_id),
        );
        handle_palette_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.selected, 1);
        assert_eq!(app.detail.as_ref().unwrap().summary.id, second_id);
        assert_eq!(server.count("thread.get"), 1);
    }

    #[tokio::test]
    async fn palette_enter_current_project_closes_without_request() {
        let (mut app, server, client) = palette_app_with(Vec::new()).await;
        let current = app.current_project_id.expect("projet courant");
        app.palette.selected = item_index(
            &mut app,
            |kind| matches!(kind, PaletteItemKind::Project(id) if *id == current),
        );
        handle_palette_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(server.count("thread.list"), 0);
    }

    #[tokio::test]
    async fn palette_search_all_switches_to_search_mode() {
        let (mut app, _server, client) = palette_app_with(Vec::new()).await;
        app.palette.query = "second".to_owned();
        app.palette.selected = item_index(
            &mut app,
            |kind| matches!(kind, PaletteItemKind::SearchAll(q) if q == "second"),
        );
        handle_palette_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::Palette);
        assert_eq!(app.palette.mode, PaletteMode::Search);
        assert_eq!(app.palette.query, "second");
        assert!(app.search_result.is_none());
    }

    #[tokio::test]
    async fn palette_search_enter_queries_then_opens_hit() {
        let (_app0, _alpha, first, _second) = app_with_threads();
        let (mut app, server, client) = palette_app_with(vec![detail_for(&first)]).await;
        app.palette.mode = PaletteMode::Search;

        // Requête vide : aucun appel serveur, l'overlay reste ouvert.
        app.palette.query = "   ".to_owned();
        handle_palette_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::Palette);
        assert_eq!(server.count("thread.search"), 0);

        app.palette.query = "premier".to_owned();
        handle_palette_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(server.count("thread.search"), 1);
        let params = server.last_params("thread.search").unwrap();
        assert_eq!(params["query"], "premier");
        assert_eq!(params["limit"], 50);
        assert!(app.search_result.is_some());
        assert_eq!(app.palette.selected, 0);

        // Ouverture du résultat : le thread est chargé et la palette fermée.
        let first_id = first.id;
        app.palette.selected = item_index(
            &mut app,
            |kind| matches!(kind, PaletteItemKind::Thread(id) if *id == first_id),
        );
        handle_palette_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.detail.as_ref().unwrap().summary.id, first_id);
    }

    #[tokio::test]
    async fn palette_enter_without_items_is_noop() {
        let (mut app, server, client) = palette_app_with(Vec::new()).await;
        app.palette.query = "requête-sans-équivalent-qqq".to_owned();
        app.palette.selected = 0;
        // Seul l'élément « Rechercher dans tous les projets » peut exister ;
        // on force l'absence d'éléments via le mode Recherche sans résultat.
        app.palette.mode = PaletteMode::Search;
        app.search_result = Some(ThreadSearchResult {
            threads: Vec::new(),
            hits: Vec::new(),
        });
        handle_palette_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::Palette);
        assert_eq!(server.count("thread.search"), 0);
    }
}
