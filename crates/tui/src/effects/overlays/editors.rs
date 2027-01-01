use super::*;

pub(super) async fn handle_rename_key(app: &mut App, key: KeyEvent, client: &Client) {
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
                match call_with_params(app, client, Method::ThreadOrganize, &params).await {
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

pub(super) async fn handle_review_comment_key(app: &mut App, key: KeyEvent, client: &Client) {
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

pub(super) async fn handle_diff_find_key(app: &mut App, key: KeyEvent, client: &Client) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Esc => {
            app.overlay = Overlay::None;
            app.diff.set_find(app.diff.find.clone());
        }
        KeyCode::Backspace => {
            let mut find = app.diff.find.clone().unwrap_or_default();
            find.pop();
            app.diff.set_find(Some(find));
        }
        KeyCode::Char('u') if ctrl => app.diff.set_find(None),
        KeyCode::Char(ch) if is_text_input(key.modifiers) => {
            let mut find = app.diff.find.clone().unwrap_or_default();
            find.push(ch);
            app.diff.set_find(Some(find));
        }
        KeyCode::Enter => {
            app.overlay = Overlay::None;
            app.diff.set_find(app.diff.find.clone());
        }
        _ => {}
    }
    let _ = client;
}

pub(super) async fn handle_file_prompt_key(app: &mut App, key: KeyEvent, client: &Client) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Esc => {
            app.overlay = Overlay::None;
            app.file_prompt = None;
        }
        KeyCode::Backspace => {
            if let Some(prompt) = app.file_prompt.as_mut() {
                prompt.input.pop();
            }
        }
        KeyCode::Char('u') if ctrl => {
            if let Some(prompt) = app.file_prompt.as_mut() {
                prompt.input.clear();
            }
        }
        KeyCode::Char(ch) if is_text_input(key.modifiers) => {
            if let Some(prompt) = app.file_prompt.as_mut() {
                prompt.input.push(ch);
            }
        }
        KeyCode::Enter => {
            let input = match app.file_prompt.as_ref() {
                Some(prompt) => prompt.input.trim().to_owned(),
                None => {
                    app.overlay = Overlay::None;
                    return;
                }
            };
            if input.is_empty() {
                app.error("Chemin vide");
                return;
            }
            let Some(thread_id) = app.selected_thread().map(|thread| thread.id) else {
                app.error("Aucun thread sélectionné");
                return;
            };
            let Some(state) = app.file_prompt.take() else {
                app.overlay = Overlay::None;
                return;
            };
            let result = match &state.action {
                FilePromptAction::NewFolder => {
                    let params = FsMkdirParams {
                        thread_id,
                        path: input.clone(),
                    };
                    call_with_params(app, client, Method::FsMkdir, &params).await
                }
                FilePromptAction::Rename { from } => {
                    let params = FsRenameParams {
                        thread_id,
                        path: from.clone(),
                        new_path: input.clone(),
                    };
                    call_with_params(app, client, Method::FsRename, &params).await
                }
                FilePromptAction::Move { from } => {
                    let params = FsMoveParams {
                        thread_id,
                        from: from.clone(),
                        to: input.clone(),
                    };
                    call_with_params(app, client, Method::FsMove, &params).await
                }
            };
            match result {
                Ok(_) => {
                    app.overlay = Overlay::None;
                    match &state.action {
                        FilePromptAction::Rename { from } | FilePromptAction::Move { from } => {
                            adapt_open_file_after_move(app, from, &input);
                        }
                        FilePromptAction::NewFolder => {}
                    }
                    load_files(app, client, app.files.dir.clone()).await;
                    app.success(match state.action {
                        FilePromptAction::NewFolder => "Dossier créé",
                        FilePromptAction::Rename { .. } => "Renommé",
                        FilePromptAction::Move { .. } => "Déplacé",
                    });
                }
                Err(err) => {
                    app.error(format!("Opération fichier échouée: {err}"));
                    app.file_prompt = Some(state);
                }
            }
        }
        _ => {}
    }
}

pub(super) async fn handle_transcript_search_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Backspace => {
            app.transcript.search_input.pop();
        }
        KeyCode::Char(ch) if is_text_input(key.modifiers) => {
            app.transcript.search_input.push(ch);
        }
        KeyCode::Enter => {
            let query = app.transcript.search_input.trim().to_owned();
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use rucher_protocol::{FsListResult, MessageAttachment};

    use super::*;
    use crate::effects::test_support::{app_with_threads, start_mock};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::CONTROL)
    }

    async fn null_client() -> (Client, crate::effects::test_support::MockServer) {
        start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await
    }

    #[tokio::test]
    async fn rename_editing_and_validation() {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        let (client, server) = null_client().await;
        app.overlay = Overlay::Rename;
        app.rename.input = "abc".to_owned();

        handle_rename_key(&mut app, key(KeyCode::Backspace), &client).await;
        assert_eq!(app.rename.input, "ab");
        handle_rename_key(&mut app, ctrl(KeyCode::Char('u')), &client).await;
        assert!(app.rename.input.is_empty());
        handle_rename_key(&mut app, key(KeyCode::Char('x')), &client).await;
        assert_eq!(app.rename.input, "x");

        // Titre blanc : rejeté, aucun appel serveur.
        app.rename.input = "   ".to_owned();
        handle_rename_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::Rename);
        assert!(app.status.contains("Titre vide"), "{}", app.status);
        assert_eq!(server.count("thread.organize"), 0);

        handle_rename_key(&mut app, key(KeyCode::Esc), &client).await;
        assert_eq!(app.overlay, Overlay::None);
    }

    #[tokio::test]
    async fn rename_success_upserts_summary() {
        let (mut app, _alpha, first, _second) = app_with_threads();
        let mut renamed = first.clone();
        renamed.title = "Nouveau titre".to_owned();
        let (client, server) = start_mock(Arc::new(move |method, _p| match method {
            "thread.organize" => Ok(serde_json::to_value(&renamed).unwrap()),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;
        app.overlay = Overlay::Rename;
        app.rename.input = "  Nouveau titre  ".to_owned();
        handle_rename_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.threads[0].title, "Nouveau titre");
        assert!(app.status.contains("Thread renommé"), "{}", app.status);
        let params = server.last_params("thread.organize").unwrap();
        assert_eq!(params["title"], "Nouveau titre");
    }

    #[tokio::test]
    async fn rename_without_selected_thread_is_noop() {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        let (client, server) = null_client().await;
        app.threads.clear();
        app.selected = 0;
        app.overlay = Overlay::Rename;
        app.rename.input = "titre".to_owned();
        handle_rename_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::Rename);
        assert_eq!(server.requests().len(), 0);
    }

    fn review_app() -> App {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        app.overlay = Overlay::ReviewComment;
        app.review_comment = Some(ReviewCommentState {
            field: 0,
            path: "src/lib.rs".to_owned(),
            start_line: 10,
            end_line: 12,
            snippet: "extrait".to_owned(),
            comment: String::new(),
        });
        app
    }

    #[tokio::test]
    async fn review_comment_fields_cycle_and_clamp_lines() {
        let mut app = review_app();
        let (client, _server) = null_client().await;

        handle_review_comment_key(&mut app, key(KeyCode::Tab), &client).await;
        assert_eq!(app.review_comment.as_ref().unwrap().field, 1);
        handle_review_comment_key(&mut app, key(KeyCode::Tab), &client).await;
        assert_eq!(app.review_comment.as_ref().unwrap().field, 2);
        handle_review_comment_key(&mut app, key(KeyCode::Tab), &client).await;
        assert_eq!(app.review_comment.as_ref().unwrap().field, 0);
        handle_review_comment_key(&mut app, key(KeyCode::BackTab), &client).await;
        assert_eq!(app.review_comment.as_ref().unwrap().field, 2);
        handle_review_comment_key(&mut app, key(KeyCode::BackTab), &client).await;
        assert_eq!(app.review_comment.as_ref().unwrap().field, 1);

        // Champ 1 (fin) : ne descend pas sous le début.
        app.review_comment.as_mut().unwrap().field = 1;
        handle_review_comment_key(&mut app, key(KeyCode::Up), &client).await;
        handle_review_comment_key(&mut app, key(KeyCode::Up), &client).await;
        handle_review_comment_key(&mut app, key(KeyCode::Up), &client).await;
        assert_eq!(app.review_comment.as_ref().unwrap().end_line, 10);
        handle_review_comment_key(&mut app, key(KeyCode::Down), &client).await;
        assert_eq!(app.review_comment.as_ref().unwrap().end_line, 11);

        // Champ 0 (début) : ne dépasse pas la fin.
        app.review_comment.as_mut().unwrap().field = 0;
        for _ in 0..5 {
            handle_review_comment_key(&mut app, key(KeyCode::Right), &client).await;
        }
        assert_eq!(app.review_comment.as_ref().unwrap().start_line, 11);
    }

    #[tokio::test]
    async fn review_comment_typing_only_in_comment_field_and_enter_adds_chip() {
        let mut app = review_app();
        let (client, _server) = null_client().await;

        // Hors champ commentaire, la frappe est ignorée.
        handle_review_comment_key(&mut app, key(KeyCode::Char('x')), &client).await;
        assert!(app.review_comment.as_ref().unwrap().comment.is_empty());

        app.review_comment.as_mut().unwrap().field = 2;
        for ch in "  à revoir  ".chars() {
            handle_review_comment_key(&mut app, key(KeyCode::Char(ch)), &client).await;
        }
        assert_eq!(app.review_comment.as_ref().unwrap().comment, "  à revoir  ");
        handle_review_comment_key(&mut app, key(KeyCode::Backspace), &client).await;
        assert_eq!(app.review_comment.as_ref().unwrap().comment, "  à revoir ");

        handle_review_comment_key(&mut app, key(KeyCode::Enter), &client).await;
        assert!(app.review_comment.is_none());
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.focus, Focus::Composer);
        assert_eq!(app.composer.chips.len(), 1);
        match &app.composer.chips[0] {
            MessageAttachment::Quote {
                path,
                start_line,
                end_line,
                snippet,
                comment,
            } => {
                assert_eq!(path, "src/lib.rs");
                assert_eq!(*start_line, 10);
                assert_eq!(*end_line, 12);
                assert_eq!(snippet, "extrait");
                assert_eq!(comment.as_deref(), Some("à revoir"));
            }
            other => panic!("pièce jointe inattendue: {other:?}"),
        }

        // Commentaire blanc : `comment: None`.
        let mut app = review_app();
        app.review_comment.as_mut().unwrap().comment = "   ".to_owned();
        handle_review_comment_key(&mut app, key(KeyCode::Enter), &client).await;
        match &app.composer.chips[0] {
            MessageAttachment::Quote { comment, .. } => assert!(comment.is_none()),
            other => panic!("pièce jointe inattendue: {other:?}"),
        }
    }

    #[tokio::test]
    async fn review_comment_escape_discards_state() {
        let mut app = review_app();
        let (client, _server) = null_client().await;
        handle_review_comment_key(&mut app, key(KeyCode::Esc), &client).await;
        assert!(app.review_comment.is_none());
        assert_eq!(app.overlay, Overlay::None);
        assert!(app.composer.chips.is_empty());
    }

    #[tokio::test]
    async fn diff_find_editing_paths() {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        let (client, _server) = null_client().await;
        app.overlay = Overlay::DiffFind;
        app.diff.set_find(Some("ab".to_owned()));

        handle_diff_find_key(&mut app, key(KeyCode::Char('c')), &client).await;
        assert_eq!(app.diff.find.as_deref(), Some("abc"));
        handle_diff_find_key(&mut app, key(KeyCode::Backspace), &client).await;
        assert_eq!(app.diff.find.as_deref(), Some("ab"));
        handle_diff_find_key(&mut app, ctrl(KeyCode::Char('u')), &client).await;
        assert!(app.diff.find.is_none());

        handle_diff_find_key(&mut app, key(KeyCode::Char('z')), &client).await;
        assert_eq!(app.diff.find.as_deref(), Some("z"));
        // Échap ferme et conserve le filtre courant.
        handle_diff_find_key(&mut app, key(KeyCode::Esc), &client).await;
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.diff.find.as_deref(), Some("z"));

        app.overlay = Overlay::DiffFind;
        handle_diff_find_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.diff.find.as_deref(), Some("z"));
    }

    fn prompt_app(action: FilePromptAction) -> App {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        app.overlay = Overlay::FilePrompt;
        app.file_prompt = Some(FilePromptState {
            action,
            input: String::new(),
        });
        app
    }

    #[tokio::test]
    async fn file_prompt_editing_escape_and_empty_validation() {
        let mut app = prompt_app(FilePromptAction::NewFolder);
        let (client, server) = null_client().await;
        handle_file_prompt_key(&mut app, key(KeyCode::Char('d')), &client).await;
        handle_file_prompt_key(&mut app, key(KeyCode::Char('o')), &client).await;
        assert_eq!(app.file_prompt.as_ref().unwrap().input, "do");
        handle_file_prompt_key(&mut app, key(KeyCode::Backspace), &client).await;
        assert_eq!(app.file_prompt.as_ref().unwrap().input, "d");
        handle_file_prompt_key(&mut app, ctrl(KeyCode::Char('u')), &client).await;
        assert!(app.file_prompt.as_ref().unwrap().input.is_empty());

        handle_file_prompt_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::FilePrompt);
        assert!(app.file_prompt.is_some());
        assert!(app.status.contains("Chemin vide"), "{}", app.status);
        assert_eq!(server.requests().len(), 0);

        handle_file_prompt_key(&mut app, key(KeyCode::Esc), &client).await;
        assert!(app.file_prompt.is_none());
        assert_eq!(app.overlay, Overlay::None);
    }

    #[tokio::test]
    async fn file_prompt_new_folder_success_reloads_files() {
        let mut app = prompt_app(FilePromptAction::NewFolder);
        app.file_prompt.as_mut().unwrap().input = "  nouveau-dossier ".to_owned();
        let (client, server) = start_mock(Arc::new(|method, _p| match method {
            "fs.mkdir" => Ok(Value::Null),
            "fs.list" => Ok(serde_json::to_value(FsListResult {
                entries: Vec::new(),
            })
            .unwrap()),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;
        handle_file_prompt_key(&mut app, key(KeyCode::Enter), &client).await;
        assert!(app.file_prompt.is_none());
        assert_eq!(app.overlay, Overlay::None);
        assert!(app.status.contains("Dossier créé"), "{}", app.status);
        let params = server.last_params("fs.mkdir").unwrap();
        assert_eq!(params["path"], "nouveau-dossier", "chemin trimé");
        assert_eq!(server.count("fs.list"), 1);
    }

    #[tokio::test]
    async fn file_prompt_rename_failure_restores_prompt() {
        let mut app = prompt_app(FilePromptAction::Rename {
            from: "ancien.rs".to_owned(),
        });
        app.file_prompt.as_mut().unwrap().input = "nouveau.rs".to_owned();
        let (client, _server) =
            start_mock(Arc::new(|_m, _p| Err("renommage refusé".to_owned()))).await;
        handle_file_prompt_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::FilePrompt);
        let prompt = app.file_prompt.as_ref().expect("prompt restauré");
        assert_eq!(prompt.input, "nouveau.rs");
        assert_eq!(
            prompt.action,
            FilePromptAction::Rename {
                from: "ancien.rs".to_owned()
            }
        );
        assert!(
            app.status.contains("Opération fichier échouée"),
            "{}",
            app.status
        );
    }

    #[tokio::test]
    async fn transcript_search_apply_empty_and_escape() {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        let (client, _server) = null_client().await;
        app.overlay = Overlay::TranscriptSearch;
        app.transcript.search_input = "bonjour".to_owned();
        handle_transcript_search_key(&mut app, key(KeyCode::Char('!')), &client).await;
        assert_eq!(app.transcript.search_input, "bonjour!");
        handle_transcript_search_key(&mut app, key(KeyCode::Backspace), &client).await;
        assert_eq!(app.transcript.search_input, "bonjour");

        handle_transcript_search_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.transcript.search.as_deref(), Some("bonjour"));
        assert_eq!(app.transcript.search_index, 0);
        assert!(!app.transcript.follow);

        // Requête blanche : la recherche précédente est effacée.
        app.overlay = Overlay::TranscriptSearch;
        app.transcript.search_input = "   ".to_owned();
        handle_transcript_search_key(&mut app, key(KeyCode::Enter), &client).await;
        assert!(app.transcript.search.is_none());
        assert_eq!(app.overlay, Overlay::None);

        // Échap ferme sans appliquer le brouillon.
        app.transcript.search = Some("ancienne".to_owned());
        app.overlay = Overlay::TranscriptSearch;
        app.transcript.search_input = "nouveau brouillon".to_owned();
        handle_transcript_search_key(&mut app, key(KeyCode::Esc), &client).await;
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.transcript.search.as_deref(), Some("ancienne"));
    }
}
