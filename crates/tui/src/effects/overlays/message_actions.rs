use super::*;

pub(super) async fn handle_message_actions_key(app: &mut App, key: KeyEvent, client: &Client) {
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
                match call_with_params(app, client, Method::ThreadFork, &params).await {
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
        KeyCode::Char('y') => {
            if let Some(message) = app
                .detail
                .as_ref()
                .and_then(|detail| detail.messages.get(app.message_actions.selected))
                .cloned()
            {
                app.overlay = Overlay::None;
                crate::effects::copy_to_clipboard(app, &message.content, "Message copié");
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use rucher_protocol::{MessageAttachment, MessageRole};

    use super::*;
    use crate::effects::test_support::{
        app_with_threads, detail_for, message, start_mock, summary,
    };

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn actions_app() -> (App, rucher_protocol::ThreadId) {
        let (mut app, _alpha, first, _second) = app_with_threads();
        app.overlay = Overlay::MessageActions;
        let mut detail = detail_for(&first);
        detail.messages = vec![
            message(first.id, MessageRole::User, "premier message"),
            message(first.id, MessageRole::Assistant, "second message"),
        ];
        app.detail = Some(detail);
        (app, first.id)
    }

    #[tokio::test]
    async fn message_actions_navigation_bounded_by_message_count() {
        let (mut app, _tid) = actions_app();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        app.message_actions.selected = 0;
        handle_message_actions_key(&mut app, key(KeyCode::Up), &client).await;
        assert_eq!(app.message_actions.selected, 0);
        handle_message_actions_key(&mut app, key(KeyCode::Down), &client).await;
        assert_eq!(app.message_actions.selected, 1);
        handle_message_actions_key(&mut app, key(KeyCode::Down), &client).await;
        assert_eq!(app.message_actions.selected, 1, "borné au dernier message");
        handle_message_actions_key(&mut app, key(KeyCode::Esc), &client).await;
        assert_eq!(app.overlay, Overlay::None);
    }

    #[tokio::test]
    async fn message_actions_without_detail_is_safe() {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        app.detail = None;
        app.overlay = Overlay::MessageActions;
        handle_message_actions_key(&mut app, key(KeyCode::Down), &client).await;
        assert_eq!(app.message_actions.selected, 0);
        handle_message_actions_key(&mut app, key(KeyCode::Char('c')), &client).await;
        assert!(app.composer.chips.is_empty());
        assert_eq!(app.overlay, Overlay::MessageActions);
    }

    #[tokio::test]
    async fn message_actions_quote_adds_chip_and_focuses_composer() {
        let (mut app, _tid) = actions_app();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        app.message_actions.selected = 1;
        handle_message_actions_key(&mut app, key(KeyCode::Char('c')), &client).await;
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.focus, Focus::Composer);
        assert_eq!(app.composer.chips.len(), 1);
        match &app.composer.chips[0] {
            MessageAttachment::Quote { snippet, .. } => {
                assert_eq!(snippet, "second message");
            }
            other => panic!("pièce jointe inattendue: {other:?}"),
        }
        assert!(app.status.contains("Message cité"), "{}", app.status);
    }

    #[tokio::test]
    async fn message_actions_rewind_keys_build_confirm_without_files() {
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        for (code, restore_files) in [(KeyCode::Char('r'), false), (KeyCode::Char('R'), true)] {
            let (mut app, thread_id) = actions_app();
            app.message_actions.selected = 0;
            let message_id = app.detail.as_ref().unwrap().messages[0].id;
            handle_message_actions_key(&mut app, key(code), &client).await;
            assert_eq!(app.overlay, Overlay::Confirm);
            let confirm = app.confirm.as_ref().expect("confirmation préparée");
            assert_eq!(confirm.title, "Rewind");
            match &confirm.action {
                ConfirmAction::Rewind {
                    thread_id: tid,
                    message_id: mid,
                    restore_files: restore,
                } => {
                    assert_eq!(*tid, thread_id);
                    assert_eq!(*mid, message_id);
                    assert_eq!(*restore, restore_files);
                }
                other => panic!("confirmation inattendue: {other:?}"),
            }
            if restore_files {
                assert!(
                    confirm.message.contains("restaurer les fichiers"),
                    "{}",
                    confirm.message
                );
            } else {
                assert!(
                    !confirm.message.contains("restaurer"),
                    "{}",
                    confirm.message
                );
            }
        }
    }

    #[tokio::test]
    async fn message_actions_copy_closes_overlay() {
        let (mut app, _tid) = actions_app();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        handle_message_actions_key(&mut app, key(KeyCode::Char('y')), &client).await;
        assert_eq!(app.overlay, Overlay::None);
        // Succès ou échec du presse-papiers selon l'environnement, toujours
        // un retour visible.
        assert!(
            app.status.contains("Message copié") || app.status.contains("Copie impossible"),
            "{}",
            app.status
        );
    }

    #[tokio::test]
    async fn message_actions_fork_success_selects_new_thread() {
        let (mut app, _tid) = actions_app();
        let project_id = app.detail.as_ref().unwrap().summary.project_id;
        let fork_summary = summary(project_id, "Fork");
        let fork_detail = detail_for(&fork_summary);
        let (client, server) = start_mock(Arc::new(move |method, _p| match method {
            "thread.fork" => Ok(serde_json::to_value(&fork_detail).unwrap()),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;
        app.message_actions.selected = 0;
        let before = app.threads.len();
        handle_message_actions_key(&mut app, key(KeyCode::Char('f')), &client).await;
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.threads.len(), before + 1);
        assert_eq!(app.selected, app.threads.len() - 1);
        assert_eq!(app.detail.as_ref().unwrap().summary.id, fork_summary.id);
        assert!(app.status.contains("Thread forké"), "{}", app.status);
        let params = server.last_params("thread.fork").unwrap();
        assert!(params.get("fromMessageId").is_some());
    }

    #[tokio::test]
    async fn message_actions_fork_failure_closes_and_reports() {
        let (mut app, _tid) = actions_app();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Err("fork refusé".to_owned()))).await;
        let before = app.threads.len();
        handle_message_actions_key(&mut app, key(KeyCode::Char('f')), &client).await;
        assert_eq!(
            app.overlay,
            Overlay::None,
            "l'overlay est fermé avant l'appel"
        );
        assert_eq!(app.threads.len(), before);
        assert!(app.status.contains("Fork échoué"), "{}", app.status);
    }
}
