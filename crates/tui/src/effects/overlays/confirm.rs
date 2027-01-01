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
        match call_with_params(app, client, Method::PermissionRespond, &params).await {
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
            } else if let Some(thread_id) = app.selected_thread().map(|thread| thread.id) {
                match client
                    .call(
                        Method::ThreadCommit,
                        Some(json!({ "threadId": thread_id, "message": message })),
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
                        load_thread(app, client, thread_id).await;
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
                    match call_with_params(app, client, Method::ThreadArchive, &params).await {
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
                        match call_with_params(app, client, Method::ThreadArchive, &params).await {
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
                    match call_with_params(app, client, Method::ThreadRollback, &params).await {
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
                    match call_with_params(app, client, Method::ThreadRewind, &params).await {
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
                    match call_with_params(app, client, Method::FsDelete, &params).await {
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
                    match call_with_params(app, client, Method::TerminalClose, &params).await {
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use rucher_protocol::{
        ActivityListResult, CheckpointId, FsListResult, MessageId, ThreadId as ProtoThreadId,
    };

    use super::*;
    use crate::effects::test_support::{
        app_with_threads, detail_for, permission_for, start_mock, summary,
    };

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ok_handler(detail: ThreadDetail) -> crate::effects::test_support::MockHandler {
        Arc::new(move |method, _params| match method {
            "thread.get" => Ok(serde_json::to_value(&detail).unwrap()),
            "activity.list" => Ok(serde_json::to_value(ActivityListResult {
                entries: Vec::new(),
            })
            .unwrap()),
            "fs.list" => Ok(serde_json::to_value(FsListResult {
                entries: Vec::new(),
            })
            .unwrap()),
            _ => Ok(Value::Null),
        })
    }

    #[tokio::test]
    async fn permission_without_pending_closes_overlay() {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        let (client, server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        app.overlay = Overlay::Permission;
        handle_permission_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(server.requests().len(), 0);
    }

    #[tokio::test]
    async fn permission_allow_and_deny_and_unknown_key() {
        for (code, _label) in [
            (KeyCode::Char('o'), "allow_once"),
            (KeyCode::Char('r'), "deny"),
        ] {
            let (mut app, _alpha, first, _second) = app_with_threads();
            let permission = permission_for(first.id);
            let detail = detail_for(&first);
            let (client, server) = start_mock(ok_handler(detail)).await;
            app.pending_permission = Some(permission.clone());
            app.overlay = Overlay::Permission;

            // Touche sans décision : aucun effet.
            handle_permission_key(&mut app, key(KeyCode::Char('z')), &client).await;
            assert_eq!(app.overlay, Overlay::Permission);
            assert!(app.pending_permission.is_some());
            assert_eq!(server.count("permission.respond"), 0);

            handle_permission_key(&mut app, key(code), &client).await;
            assert_eq!(app.overlay, Overlay::None);
            assert!(app.pending_permission.is_none());
            assert_eq!(server.count("permission.respond"), 1);
            let params = server.last_params("permission.respond").unwrap();
            assert_eq!(
                params["permissionId"],
                serde_json::to_value(permission.id).unwrap()
            );
        }
    }

    #[tokio::test]
    async fn permission_session_and_failure_keeps_pending() {
        let (mut app, _alpha, first, _second) = app_with_threads();
        let permission = permission_for(first.id);
        let (client, server) = start_mock(Arc::new(|_m, _p| Err("réseau coupé".to_owned()))).await;
        app.pending_permission = Some(permission);
        app.overlay = Overlay::Permission;
        handle_permission_key(&mut app, key(KeyCode::Char('s')), &client).await;
        assert_eq!(app.overlay, Overlay::Permission);
        assert!(app.pending_permission.is_some());
        assert!(
            app.status.contains("Réponse permission échouée"),
            "{}",
            app.status
        );
        assert_eq!(server.count("permission.respond"), 1);
    }

    #[tokio::test]
    async fn commit_editing_empty_validation_and_success() {
        let (mut app, _alpha, first, _second) = app_with_threads();
        let detail = detail_for(&first);
        let (client, server) = start_mock(Arc::new(move |method, _params| match method {
            "thread.commit" => Ok(json!({
                "commit": "abcdef1234567890",
                "branch": "main",
            })),
            "thread.get" => Ok(serde_json::to_value(&detail).unwrap()),
            "activity.list" => Ok(serde_json::to_value(ActivityListResult {
                entries: Vec::new(),
            })
            .unwrap()),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;
        app.overlay = Overlay::Commit;
        app.commit_message = "  correction  ".to_owned();

        // Message réduit au blanc : rejeté sans appel serveur.
        app.commit_message = "   ".to_owned();
        handle_commit_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::Commit);
        assert!(
            app.status.contains("Message de commit vide"),
            "{}",
            app.status
        );
        assert_eq!(server.count("thread.commit"), 0);

        // Saisie et correction au clavier.
        app.commit_message = "correct".to_owned();
        handle_commit_key(&mut app, key(KeyCode::Char('!')), &client).await;
        assert_eq!(app.commit_message, "correct!");
        handle_commit_key(&mut app, key(KeyCode::Backspace), &client).await;
        assert_eq!(app.commit_message, "correct");

        handle_commit_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::None);
        assert!(app.commit_message.is_empty());
        assert!(
            app.status.contains("Commit abcdef12 sur main"),
            "{}",
            app.status
        );
        let params = server.last_params("thread.commit").unwrap();
        assert_eq!(params["message"], "correct");
        assert_eq!(
            server.count("thread.get"),
            1,
            "détail rechargé après commit"
        );
    }

    #[tokio::test]
    async fn commit_escape_closes_keeping_text() {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        app.overlay = Overlay::Commit;
        app.commit_message = "brouillon".to_owned();
        handle_commit_key(&mut app, key(KeyCode::Esc), &client).await;
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.commit_message, "brouillon");
    }

    fn confirm_app(action: ConfirmAction) -> App {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        app.overlay = Overlay::Confirm;
        app.confirm = Some(ConfirmState {
            title: "Confirmer".to_owned(),
            message: "Sûr ?".to_owned(),
            action,
        });
        app
    }

    #[tokio::test]
    async fn confirm_cancel_paths_clear_state_without_request() {
        let (client, server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        for code in [KeyCode::Esc, KeyCode::Char('n')] {
            let (_a, _p, first, _s) = app_with_threads();
            let mut app = confirm_app(ConfirmAction::Archive {
                thread_id: first.id,
                force: false,
            });
            handle_confirm_key(&mut app, key(code), &client).await;
            assert_eq!(app.overlay, Overlay::None);
            assert!(app.confirm.is_none());
            assert_eq!(app.threads.len(), 2);
        }
        assert_eq!(server.requests().len(), 0);
    }

    #[tokio::test]
    async fn confirm_enter_without_state_just_closes() {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        app.overlay = Overlay::Confirm;
        app.confirm = None;
        handle_confirm_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::None);
    }

    #[tokio::test]
    async fn confirm_archive_success_removes_thread_and_sets_undo() {
        let (mut app, _p, first, second) = app_with_threads();
        app.overlay = Overlay::Confirm;
        app.confirm = Some(ConfirmState {
            title: "Confirmer".to_owned(),
            message: "Sûr ?".to_owned(),
            action: ConfirmAction::Archive {
                thread_id: first.id,
                force: true,
            },
        });
        app.selected = 1;
        let (client, server) = start_mock(Arc::new(|method, _p| match method {
            "thread.archive" => Ok(Value::Null),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;
        handle_confirm_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::None);
        assert!(app.confirm.is_none());
        assert_eq!(app.threads.len(), 1);
        assert_eq!(app.threads[0].id, second.id);
        assert_eq!(app.selected, 0, "sélection recalée dans les bornes");
        assert!(app.detail.is_none(), "le détail archivé est vidé");
        assert!(matches!(app.undo, Some(UndoAction::Archive(id)) if id == first.id));
        assert!(app.status.contains("Thread archivé"), "{}", app.status);
        let params = server.last_params("thread.archive").unwrap();
        assert_eq!(params["force"], true);
    }

    #[tokio::test]
    async fn confirm_archive_failure_keeps_thread() {
        let (mut app, _p, first, _second) = app_with_threads();
        app.overlay = Overlay::Confirm;
        app.confirm = Some(ConfirmState {
            title: "Confirmer".to_owned(),
            message: "Sûr ?".to_owned(),
            action: ConfirmAction::Archive {
                thread_id: first.id,
                force: false,
            },
        });
        let (client, _server) =
            start_mock(Arc::new(|_m, _p| Err("archive refusée".to_owned()))).await;
        handle_confirm_key(&mut app, key(KeyCode::Char('y')), &client).await;
        assert_eq!(app.threads.len(), 2);
        assert!(app.undo.is_none());
        assert!(app.status.contains("Archivage échoué"), "{}", app.status);
    }

    #[tokio::test]
    async fn confirm_archive_many_archives_each_and_clears_marks() {
        let (mut app, alpha, first, second) = app_with_threads();
        let third = summary(alpha.id, "Troisième");
        app.threads.push(third.clone());
        app.marked.insert(first.id);
        app.marked.insert(second.id);
        app.confirm = Some(ConfirmState {
            title: "Archiver".to_owned(),
            message: "Plusieurs threads".to_owned(),
            action: ConfirmAction::ArchiveMany {
                thread_ids: vec![first.id, second.id],
            },
        });
        app.overlay = Overlay::Confirm;
        let (client, server) = start_mock(Arc::new(|method, _p| match method {
            "thread.archive" => Ok(Value::Null),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;
        handle_confirm_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(server.count("thread.archive"), 2);
        assert_eq!(app.threads.len(), 1);
        assert_eq!(app.threads[0].id, third.id);
        assert!(app.marked.is_empty());
        assert!(matches!(&app.undo, Some(UndoAction::ArchiveMany(ids)) if ids.len() == 2));
        assert!(
            app.status.contains("2 thread(s) archivé(s)"),
            "{}",
            app.status
        );
    }

    #[tokio::test]
    async fn confirm_rollback_applies_returned_detail() {
        let (_a, _p, first, _second) = app_with_threads();
        let checkpoint_id = CheckpointId::new();
        let mut app = confirm_app(ConfirmAction::Rollback {
            thread_id: first.id,
            checkpoint_id,
        });
        let mut rolled = detail_for(&first);
        rolled.summary.title = "Après rollback".to_owned();
        let (client, _server) = start_mock(Arc::new(move |method, _p| match method {
            "thread.rollback" => Ok(serde_json::to_value(&rolled).unwrap()),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;
        handle_confirm_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.detail.as_ref().unwrap().summary.title, "Après rollback");
        assert!(app.status.contains("Rollback effectué"), "{}", app.status);
    }

    #[tokio::test]
    async fn confirm_rewind_applies_returned_detail() {
        let (_a, _p, first, _second) = app_with_threads();
        let mut app = confirm_app(ConfirmAction::Rewind {
            thread_id: first.id,
            message_id: MessageId::new(),
            restore_files: true,
        });
        let mut rewound = detail_for(&first);
        rewound.summary.title = "Après rewind".to_owned();
        let (client, server) = start_mock(Arc::new(move |method, _p| match method {
            "thread.rewind" => Ok(serde_json::to_value(&rewound).unwrap()),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;
        handle_confirm_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.detail.as_ref().unwrap().summary.title, "Après rewind");
        assert!(app.status.contains("Rewind effectué"), "{}", app.status);
        let params = server.last_params("thread.rewind").unwrap();
        assert_eq!(params["restoreFiles"], true);
    }

    #[tokio::test]
    async fn confirm_delete_file_clears_open_file_and_reloads() {
        let (_a, _p, first, _second) = app_with_threads();
        let mut app = confirm_app(ConfirmAction::DeleteFile {
            thread_id: first.id,
            path: "src/vieux.rs".to_owned(),
            recursive: false,
        });
        app.files.path = Some("src/vieux.rs".to_owned());
        app.files.content = Some(rucher_protocol::FileContent {
            path: "src/vieux.rs".to_owned(),
            content: "ancien".to_owned(),
            truncated: false,
            binary: false,
            hash: None,
        });
        app.files.edit = Some("ancien".to_owned());
        let detail = detail_for(&first);
        let (client, server) = start_mock(ok_handler(detail)).await;
        handle_confirm_key(&mut app, key(KeyCode::Enter), &client).await;
        assert!(
            app.files.path.is_none(),
            "le fichier supprimé n'est plus ouvert"
        );
        assert!(app.files.content.is_none());
        assert!(app.status.contains("Supprimé"), "{}", app.status);
        assert_eq!(server.count("fs.delete"), 1);
        assert_eq!(
            server.count("fs.list"),
            1,
            "liste rechargée après suppression"
        );
        let _ = ProtoThreadId::new();
    }

    #[tokio::test]
    async fn confirm_close_terminal_removes_terminal_and_parser() {
        let (_a, _p, first, _second) = app_with_threads();
        let mut app = confirm_app(ConfirmAction::CloseTerminal {
            thread_id: first.id,
            terminal_id: "t1".to_owned(),
        });
        app.terminals.terminals = vec![rucher_protocol::TerminalInfo {
            id: "t1".to_owned(),
            thread_id: first.id,
            title: "shell".to_owned(),
            cols: 80,
            rows: 24,
            alive: true,
        }];
        app.terminals.parsers.insert(
            "t1".to_owned(),
            vt100::Parser::new(
                std::num::NonZeroU16::new(24).unwrap(),
                std::num::NonZeroU16::new(80).unwrap(),
                100,
            ),
        );
        let detail = detail_for(&first);
        let (client, _server) = start_mock(ok_handler(detail)).await;
        handle_confirm_key(&mut app, key(KeyCode::Enter), &client).await;
        assert!(app.terminals.terminals.is_empty());
        assert!(!app.terminals.parsers.contains_key("t1"));
        assert!(app.status.contains("Terminal fermé"), "{}", app.status);
    }
}
