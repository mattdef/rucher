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
            let Some(thread) = app.selected_thread() else {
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
                        thread_id: thread.id,
                        path: input.clone(),
                    };
                    client.call(Method::FsMkdir, params_value(&params)).await
                }
                FilePromptAction::Rename { from } => {
                    let params = FsRenameParams {
                        thread_id: thread.id,
                        path: from.clone(),
                        new_path: input.clone(),
                    };
                    client.call(Method::FsRename, params_value(&params)).await
                }
                FilePromptAction::Move { from } => {
                    let params = FsMoveParams {
                        thread_id: thread.id,
                        from: from.clone(),
                        to: input.clone(),
                    };
                    client.call(Method::FsMove, params_value(&params)).await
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
