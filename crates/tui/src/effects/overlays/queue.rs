use super::*;

pub(super) async fn handle_queue_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Up => app.queue_state.selected = app.queue_state.selected.saturating_sub(1),
        KeyCode::Down => {
            if app.queue_state.selected + 1 < app.queue_state.turns.len() {
                app.queue_state.selected += 1;
            }
        }
        KeyCode::Char('e') | KeyCode::Enter => {
            if let Some(turn) = app.queue_state.selected_turn().cloned() {
                app.composer.set_text(turn.message.content);
                app.queue_state.edit_run = Some(turn.run.id);
                app.overlay = Overlay::None;
                app.focus = Focus::Composer;
                app.info("Édition du message en file — Entrée pour enregistrer");
            }
        }
        KeyCode::Char('x') | KeyCode::Delete => {
            if let Some(turn) = app.queue_state.selected_turn().cloned()
                && let Some(thread_id) = app.selected_thread().map(|thread| thread.id)
            {
                let params = ThreadQueueRunParams {
                    thread_id,
                    run_id: turn.run.id,
                };
                match call_with_params(app, client, Method::ThreadQueueRemove, &params).await {
                    Ok(value) => {
                        if let Ok(result) = serde_json::from_value::<ThreadQueueResult>(value) {
                            app.queue_state.turns = result.turns;
                        }
                        app.undo = Some(UndoAction::QueueRemove {
                            thread_id,
                            content: turn.message.content,
                        });
                        app.success("Message retiré de la file");
                    }
                    Err(err) => app.error(format!("Suppression échouée: {err}")),
                }
            }
        }
        KeyCode::Char('p') => {
            if let Some(turn) = app.queue_state.selected_turn().cloned()
                && let Some(thread_id) = app.selected_thread().map(|thread| thread.id)
            {
                let params = ThreadQueueRunParams {
                    thread_id,
                    run_id: turn.run.id,
                };
                match call_with_params(app, client, Method::ThreadQueuePromote, &params).await {
                    Ok(value) => {
                        if let Ok(result) = serde_json::from_value::<ThreadQueueResult>(value) {
                            app.queue_state.turns = result.turns;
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use rucher_protocol::ThreadQueueResult;

    use super::*;
    use crate::effects::test_support::{app_with_threads, queued_turn, start_mock};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn queue_app() -> (App, rucher_protocol::ThreadId) {
        let (mut app, _alpha, first, _second) = app_with_threads();
        app.overlay = Overlay::Queue;
        app.queue_state.turns = vec![
            queued_turn(first.id, "premier tour"),
            queued_turn(first.id, "second tour"),
        ];
        (app, first.id)
    }

    fn queue_result(thread_id: ThreadId, turns: Vec<rucher_protocol::QueuedTurn>) -> Value {
        serde_json::to_value(ThreadQueueResult { thread_id, turns }).unwrap()
    }

    #[tokio::test]
    async fn queue_navigation_bounded_and_escape_closes() {
        let (mut app, _tid) = queue_app();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        app.queue_state.selected = 0;
        handle_queue_key(&mut app, key(KeyCode::Up), &client).await;
        assert_eq!(app.queue_state.selected, 0);
        handle_queue_key(&mut app, key(KeyCode::Down), &client).await;
        assert_eq!(app.queue_state.selected, 1);
        handle_queue_key(&mut app, key(KeyCode::Down), &client).await;
        assert_eq!(app.queue_state.selected, 1);
        handle_queue_key(&mut app, key(KeyCode::Esc), &client).await;
        assert_eq!(app.overlay, Overlay::None);
    }

    #[tokio::test]
    async fn queue_edit_loads_turn_into_composer() {
        let (mut app, _tid) = queue_app();
        let (client, server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        app.queue_state.selected = 1;
        let expected_run = app.queue_state.turns[1].run.id;
        handle_queue_key(&mut app, key(KeyCode::Char('e')), &client).await;
        assert_eq!(app.composer.text, "second tour");
        assert_eq!(app.queue_state.edit_run, Some(expected_run));
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.focus, Focus::Composer);
        assert!(
            app.status.contains("Édition du message en file"),
            "{}",
            app.status
        );
        assert_eq!(server.requests().len(), 0);
    }

    #[tokio::test]
    async fn queue_edit_enter_on_empty_queue_is_noop() {
        let (mut app, _alpha, first, _second) = app_with_threads();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        app.overlay = Overlay::Queue;
        app.queue_state.turns.clear();
        let _ = first;
        handle_queue_key(&mut app, key(KeyCode::Enter), &client).await;
        assert_eq!(app.overlay, Overlay::Queue);
        assert!(app.composer.text.is_empty());
        assert!(app.queue_state.edit_run.is_none());
    }

    #[tokio::test]
    async fn queue_remove_success_sets_undo_and_updates_turns() {
        let (mut app, thread_id) = queue_app();
        let remaining = vec![app.queue_state.turns[1].clone()];
        let remaining_for_mock = remaining.clone();
        let (client, server) = start_mock(Arc::new(move |method, _params| match method {
            "thread.queue.remove" => Ok(queue_result(thread_id, remaining_for_mock.clone())),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;
        app.queue_state.selected = 0;
        handle_queue_key(&mut app, key(KeyCode::Char('x')), &client).await;
        assert_eq!(app.queue_state.turns.len(), 1);
        assert_eq!(app.queue_state.turns[0].message.content, "second tour");
        assert!(matches!(
            &app.undo,
            Some(UndoAction::QueueRemove { thread_id: tid, content }) if *tid == thread_id && content == "premier tour"
        ));
        assert!(
            app.status.contains("Message retiré de la file"),
            "{}",
            app.status
        );
        let params = server.last_params("thread.queue.remove").unwrap();
        assert_eq!(params["threadId"], serde_json::to_value(thread_id).unwrap());
    }

    #[tokio::test]
    async fn queue_remove_failure_keeps_turns_and_no_undo() {
        let (mut app, _tid) = queue_app();
        let (client, _server) =
            start_mock(Arc::new(|_m, _p| Err("suppression impossible".to_owned()))).await;
        handle_queue_key(&mut app, key(KeyCode::Delete), &client).await;
        assert_eq!(app.queue_state.turns.len(), 2);
        assert!(app.undo.is_none());
        assert!(app.status.contains("Suppression échouée"), "{}", app.status);
    }

    #[tokio::test]
    async fn queue_promote_success_reorders_turns() {
        let (mut app, thread_id) = queue_app();
        let promoted = vec![
            app.queue_state.turns[1].clone(),
            app.queue_state.turns[0].clone(),
        ];
        let promoted_for_mock = promoted.clone();
        let (client, server) = start_mock(Arc::new(move |method, _params| match method {
            "thread.queue.promote" => Ok(queue_result(thread_id, promoted_for_mock.clone())),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;
        app.queue_state.selected = 1;
        handle_queue_key(&mut app, key(KeyCode::Char('p')), &client).await;
        assert_eq!(app.queue_state.turns[0].message.content, "second tour");
        assert!(
            app.status.contains("promu en tête de file"),
            "{}",
            app.status
        );
        assert_eq!(server.count("thread.queue.promote"), 1);
    }
}
