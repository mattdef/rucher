use super::*;

pub(super) async fn handle_permission_key(app: &mut App, key: KeyEvent, client: &Client) {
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

pub(super) async fn handle_commit_key(app: &mut App, key: KeyEvent, client: &Client) {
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
                        let commit = value["commit"].as_str().unwrap_or("?");
                        let branch = value["branch"].as_str().unwrap_or("?");
                        app.commit_message.clear();
                        app.overlay = Overlay::None;
                        // Le commit change le worktree : le détail (checkpoints) et
                        // le diff affiché sont rafraîchis avant le message de succès.
                        load_thread(app, client, thread.id).await;
                        if app.diff.summary.is_some() {
                            reload_diff(app, client).await;
                        }
                        app.success(format!("Commit {} sur {}", short_sha(commit), branch));
                    }
                    Err(err) => app.error(format!("Commit échoué: {err}")),
                }
            }
        }
        KeyCode::Char(ch) if is_text_input(key.modifiers) => app.commit_message.push(ch),
        _ => {}
    }
}

pub(super) async fn handle_confirm_key(app: &mut App, key: KeyEvent, client: &Client) {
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
                        // Le serveur ne répond qu'après la restauration
                        // complète : le succès affiché est donc réel, et le
                        // détail retourné est appliqué comme pour `rewind`.
                        Ok(value) => {
                            if let Ok(detail) = serde_json::from_value::<ThreadDetail>(value) {
                                upsert_thread(app, detail.summary.clone());
                                app.detail = Some(detail);
                            } else {
                                load_thread(app, client, thread_id).await;
                            }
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
                ConfirmAction::DeleteFile {
                    thread_id,
                    path,
                    recursive,
                } => {
                    let params = FsDeleteParams {
                        thread_id,
                        path: path.clone(),
                        recursive,
                    };
                    match client.call(Method::FsDelete, params_value(&params)).await {
                        Ok(_) => {
                            clear_open_file_under(app, &path);
                            load_files(app, client, app.files.dir.clone()).await;
                            app.success("Supprimé");
                        }
                        Err(err) => app.error(format!("Suppression échouée: {err}")),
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
