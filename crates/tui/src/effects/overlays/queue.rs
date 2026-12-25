use super::*;

pub(super) async fn handle_queue_key(app: &mut App, key: KeyEvent, client: &Client) {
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
