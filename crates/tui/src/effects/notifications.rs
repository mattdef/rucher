use super::*;

pub(super) async fn handle_notification(
    app: &mut App,
    client: &Client,
    notification: Notification,
) {
    match notification.method {
        NotificationMethod::ThreadUpdated => {
            if let Ok(summary) = notification.params_as::<ThreadSummary>() {
                upsert_thread(app, summary.clone());
                if let Some(detail) = &mut app.detail
                    && detail.summary.id == summary.id
                {
                    detail.summary = summary;
                }
            }
        }
        NotificationMethod::RunStarted => {
            if let Ok(payload) = notification.params_as::<RunStarted>() {
                upsert_thread(app, payload.thread.clone());
                if app
                    .detail
                    .as_ref()
                    .is_some_and(|detail| detail.summary.id == payload.thread.id)
                {
                    load_thread(app, client, payload.thread.id).await;
                }
            }
        }
        NotificationMethod::RunDelta => {
            if let Ok(delta) = notification.params_as::<RunDelta>() {
                app.push_delta(delta.run_id, delta.kind, &delta.delta);
            }
        }
        NotificationMethod::RunCompleted => {
            if let Ok(payload) = notification.params_as::<RunCompleted>() {
                let notifications = app.notifications;
                upsert_thread(app, payload.thread.clone());
                app.streaming.remove(&payload.run.id);
                app.thinking.remove(&payload.run.id);
                app.pending_streaming.remove(&payload.run.id);
                app.pending_thinking.remove(&payload.run.id);
                app.stream_render_cache.remove(&payload.run.id);
                if app
                    .detail
                    .as_ref()
                    .is_some_and(|detail| detail.summary.id == payload.thread.id)
                {
                    load_thread(app, client, payload.thread.id).await;
                } else {
                    notify_bell();
                    app.info(format!("Thread terminé : {}", payload.thread.title));
                }
                // Notification bureau des runs longs, même si le thread est
                // sélectionné (la modale/toast ne suffit pas à attirer l'œil).
                if crate::notify::should_notify_desktop_run(&notifications, &payload.run) {
                    let (title, body) =
                        crate::notify::format_run_notification(&payload.thread.title, &payload.run);
                    crate::notify::desktop_notification(&title, &body);
                }
            }
        }
        NotificationMethod::PermissionRequested => {
            if let Ok(permission) = notification.params_as::<PermissionRequest>() {
                if app
                    .selected_thread()
                    .is_some_and(|thread| thread.id == permission.thread_id)
                {
                    app.pending_permission = Some(permission);
                    app.overlay = Overlay::Permission;
                } else {
                    notify_bell();
                    app.info(format!(
                        "Permission demandée dans un autre thread ({})",
                        permission.tool
                    ));
                    if app.notifications.desktop && app.notifications.notify_permission {
                        let thread_title = app
                            .threads
                            .iter()
                            .find(|thread| thread.id == permission.thread_id)
                            .map(|thread| thread.title.clone())
                            .unwrap_or_else(|| permission.thread_id.to_string());
                        let (title, body) = crate::notify::format_permission_notification(
                            &thread_title,
                            &permission.tool,
                            &permission.detail,
                        );
                        crate::notify::desktop_notification(&title, &body);
                    }
                }
            }
        }
        NotificationMethod::PermissionResolved => {
            if let Ok(payload) = notification.params_as::<PermissionResolved>() {
                if app
                    .pending_permission
                    .as_ref()
                    .is_some_and(|permission| permission.id == payload.permission_id)
                {
                    app.pending_permission = None;
                    if app.overlay == Overlay::Permission {
                        app.overlay = Overlay::None;
                    }
                }
                if app
                    .detail
                    .as_ref()
                    .is_some_and(|detail| detail.summary.id == payload.thread_id)
                {
                    load_thread(app, client, payload.thread_id).await;
                }
            }
        }
        NotificationMethod::ActivityAppended => {
            if let Ok(entry) = notification.params_as::<ActivityEntry>()
                && entry.thread_id == app.selected_thread().map(|thread| thread.id)
            {
                app.activity.push(entry);
            }
        }
        NotificationMethod::QueueUpdated => {
            if let Ok(payload) = notification.params_as::<QueueUpdated>()
                && app
                    .selected_thread()
                    .is_some_and(|thread| thread.id == payload.thread_id)
            {
                app.queue = payload.turns;
                app.queue_selected = app.queue_selected.min(app.queue.len().saturating_sub(1));
            }
        }
        NotificationMethod::TerminalOutput => {
            if let Ok(payload) = notification.params_as::<TerminalOutput>()
                && app
                    .selected_thread()
                    .is_some_and(|thread| thread.id == payload.thread_id)
            {
                let parser = app
                    .terminals
                    .parsers
                    .entry(payload.terminal_id.clone())
                    .or_insert_with(|| {
                        vt100::Parser::new(
                            std::num::NonZeroU16::new(28).unwrap_or(std::num::NonZeroU16::MIN),
                            std::num::NonZeroU16::new(100).unwrap_or(std::num::NonZeroU16::MIN),
                            2000,
                        )
                    });
                parser.process(payload.data.as_bytes());
            }
        }
        NotificationMethod::TerminalExited => {
            if let Ok(payload) = notification.params_as::<TerminalExited>()
                && app
                    .selected_thread()
                    .is_some_and(|thread| thread.id == payload.thread_id)
            {
                if let Some(terminal) = app
                    .terminals
                    .terminals
                    .iter_mut()
                    .find(|terminal| terminal.id == payload.terminal_id)
                {
                    terminal.alive = false;
                }
                app.info("Terminal terminé");
            }
        }
        NotificationMethod::SubagentUpdated => {
            if let Ok(payload) = notification.params_as::<SubagentUpdated>()
                && let Some(detail) = app.detail.as_mut()
                && detail.summary.id == payload.thread_id
            {
                if let Some(existing) = detail
                    .subagents
                    .iter_mut()
                    .find(|subagent| subagent.id == payload.subagent.id)
                {
                    *existing = payload.subagent;
                } else {
                    detail.subagents.push(payload.subagent);
                }
            }
        }
        NotificationMethod::ServerStopping => {
            app.info("Serveur en cours d'arrêt.");
        }
        NotificationMethod::PlanUpdated => {
            if let Ok(payload) = notification.params_as::<PlanUpdated>()
                && (app
                    .selected_thread()
                    .is_some_and(|thread| thread.id == payload.thread_id)
                    || app
                        .detail
                        .as_ref()
                        .is_some_and(|detail| detail.summary.id == payload.thread_id))
            {
                app.plan = payload.entries.clone();
                if let Some(detail) = app.detail.as_mut()
                    && detail.summary.id == payload.thread_id
                {
                    detail.plan = payload.entries;
                }
            }
        }
        NotificationMethod::AvailableCommandsUpdated => {
            if let Ok(payload) = notification.params_as::<AvailableCommandsUpdated>()
                && (app
                    .selected_thread()
                    .is_some_and(|thread| thread.id == payload.thread_id)
                    || app
                        .detail
                        .as_ref()
                        .is_some_and(|detail| detail.summary.id == payload.thread_id))
            {
                app.provider_commands = payload.commands.clone();
                if let Some(detail) = app.detail.as_mut()
                    && detail.summary.id == payload.thread_id
                {
                    detail.available_commands = payload.commands;
                }
            }
        }
        NotificationMethod::Unknown(_) => {}
    }
}

pub(super) fn upsert_thread(app: &mut App, summary: ThreadSummary) {
    if app.current_project_id != Some(summary.project_id) {
        return;
    }
    if let Some(existing) = app
        .threads
        .iter_mut()
        .find(|thread| thread.id == summary.id)
    {
        *existing = summary;
    } else {
        app.threads.push(summary);
    }
}

fn notify_bell() {
    if std::env::var_os("RUCHER_TUI_BELL").is_some_and(|value| value == "1") {
        use std::io::Write;
        let _ = std::io::stdout().write_all(b"\x07");
        let _ = std::io::stdout().flush();
    }
}
