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
