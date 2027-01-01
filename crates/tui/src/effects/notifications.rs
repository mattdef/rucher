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
                    spawn_load_thread(app, client, payload.thread.id).await;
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
                app.clear_streaming_run(payload.run.id);
                if app
                    .detail
                    .as_ref()
                    .is_some_and(|detail| detail.summary.id == payload.thread.id)
                {
                    spawn_load_thread(app, client, payload.thread.id).await;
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
                    app.set_overlay(Overlay::Permission);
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
                        app.close_overlay();
                    }
                }
                if app
                    .detail
                    .as_ref()
                    .is_some_and(|detail| detail.summary.id == payload.thread_id)
                {
                    spawn_load_thread(app, client, payload.thread_id).await;
                }
            }
        }
        NotificationMethod::ActivityAppended => {
            if let Ok(entry) = notification.params_as::<ActivityEntry>()
                && entry.thread_id == app.selected_thread().map(|thread| thread.id)
            {
                app.push_activity(entry);
            }
        }
        NotificationMethod::QueueUpdated => {
            if let Ok(payload) = notification.params_as::<QueueUpdated>()
                && app
                    .selected_thread()
                    .is_some_and(|thread| thread.id == payload.thread_id)
            {
                app.apply_queue_turns(payload.turns);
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
            if let Ok(payload) = notification.params_as::<TerminalExited>() {
                on_terminal_exited(app, &payload);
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

/// Applique la sortie d'un terminal du thread courant : la liste garde une
/// trace inerte (`alive = false`) mais le parser vt100 et son scrollback
/// (2 000 lignes) sont libérés immédiatement.
pub(super) fn on_terminal_exited(app: &mut App, payload: &TerminalExited) {
    if !app
        .selected_thread()
        .is_some_and(|thread| thread.id == payload.thread_id)
    {
        return;
    }
    if let Some(terminal) = app
        .terminals
        .terminals
        .iter_mut()
        .find(|terminal| terminal.id == payload.terminal_id)
    {
        terminal.alive = false;
    }
    app.terminals.parsers.remove(&payload.terminal_id);
    app.info("Terminal terminé");
}

pub(super) fn upsert_thread(app: &mut App, summary: ThreadSummary) {
    app.upsert_thread(summary);
}

fn notify_bell() {
    if std::env::var_os("RUCHER_TUI_BELL").is_some_and(|value| value == "1") {
        use std::io::Write;
        let _ = std::io::stdout().write_all(b"\x07");
        let _ = std::io::stdout().flush();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use rucher_protocol::{
        ActivityKind, ActivityListResult, DeltaKind, MessageId, PermissionDecision, PlanEntry,
        PlanEntryStatus, ProviderCommand, RunId, RunStatus, SubagentInfo, SubagentStatus,
        TerminalInfo,
    };

    use super::*;
    use crate::effects::test_support::{
        activity_entry, app_with_threads, detail_for, permission_for, queued_turn, run_for,
        start_mock,
    };

    fn notif<P: serde::Serialize>(method: NotificationMethod, params: &P) -> Notification {
        Notification::new(method, params).unwrap()
    }

    /// Client factice + canal applicatif déjà branché sur `app`.
    async fn with_channel(
        app: &mut App,
        detail: ThreadDetail,
    ) -> (
        Client,
        tokio::sync::mpsc::UnboundedReceiver<BackgroundFetch>,
    ) {
        let (client, _server) = start_mock(Arc::new(move |method, _params| match method {
            "thread.get" => Ok(serde_json::to_value(&detail).unwrap()),
            "activity.list" => Ok(serde_json::to_value(ActivityListResult {
                entries: Vec::new(),
            })
            .unwrap()),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<BackgroundFetch>();
        app.background_tx = Some(tx);
        (client, rx)
    }

    async fn recv_fetch(
        rx: &mut tokio::sync::mpsc::UnboundedReceiver<BackgroundFetch>,
    ) -> ThreadId {
        let fetch = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("délai dépassé")
            .expect("chargement en arrière-plan");
        match fetch {
            BackgroundFetch::Thread { thread_id, .. } => thread_id,
            BackgroundFetch::Activity { thread_id, .. } => thread_id,
        }
    }

    async fn assert_no_fetch(rx: &mut tokio::sync::mpsc::UnboundedReceiver<BackgroundFetch>) {
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(
            matches!(
                rx.try_recv(),
                Err(tokio::sync::mpsc::error::TryRecvError::Empty)
            ),
            "aucun rechargement ne devait être programmé"
        );
    }

    #[tokio::test]
    async fn thread_updated_upserts_and_syncs_detail_and_ignores_other_project() {
        let (mut app, _alpha, first, _second) = app_with_threads();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;

        let mut renamed = first.clone();
        renamed.title = "Renommé".to_owned();
        handle_notification(
            &mut app,
            &client,
            notif(NotificationMethod::ThreadUpdated, &renamed),
        )
        .await;
        assert_eq!(app.threads[0].title, "Renommé");
        assert_eq!(app.detail.as_ref().unwrap().summary.title, "Renommé");

        // Thread d'un autre projet : ignoré (projet courant différent).
        let mut foreign = renamed.clone();
        foreign.project_id = ProjectId::new();
        foreign.title = "Étranger".to_owned();
        handle_notification(
            &mut app,
            &client,
            notif(NotificationMethod::ThreadUpdated, &foreign),
        )
        .await;
        assert_eq!(app.threads.len(), 2);
        assert!(app.threads.iter().all(|t| t.title != "Étranger"));
    }

    #[tokio::test]
    async fn run_started_reloads_only_when_detail_is_the_thread() {
        let (mut app, _alpha, first, second) = app_with_threads();
        let detail = detail_for(&first);
        let (client, mut rx) = with_channel(&mut app, detail).await;

        let run = run_for(first.id, RunStatus::Running);
        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::RunStarted,
                &RunStarted {
                    thread: first.clone(),
                    run: run.clone(),
                },
            ),
        )
        .await;
        assert_eq!(recv_fetch(&mut rx).await, first.id);

        // Thread non chargé (détail = premier) : pas de rechargement, mais
        // le résumé est bien mis à jour dans la liste.
        let mut second_updated = second.clone();
        second_updated.title = "Second mis à jour".to_owned();
        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::RunStarted,
                &RunStarted {
                    thread: second_updated,
                    run: run_for(second.id, RunStatus::Running),
                },
            ),
        )
        .await;
        assert_no_fetch(&mut rx).await;
        assert_eq!(app.threads[1].title, "Second mis à jour");
    }

    #[tokio::test]
    async fn run_delta_buffers_text_and_thinking_without_applying() {
        let (mut app, _alpha, first, _second) = app_with_threads();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        let run_id = RunId::new();

        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::RunDelta,
                &RunDelta {
                    thread_id: first.id,
                    run_id,
                    message_id: MessageId::new(),
                    kind: DeltaKind::Text,
                    delta: "abc".to_owned(),
                },
            ),
        )
        .await;
        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::RunDelta,
                &RunDelta {
                    thread_id: first.id,
                    run_id,
                    message_id: MessageId::new(),
                    kind: DeltaKind::Thinking,
                    delta: "réflexion".to_owned(),
                },
            ),
        )
        .await;
        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::RunDelta,
                &RunDelta {
                    thread_id: first.id,
                    run_id,
                    message_id: MessageId::new(),
                    kind: DeltaKind::Text,
                    delta: String::new(),
                },
            ),
        )
        .await;

        assert_eq!(
            app.pending_streaming.get(&run_id).map(String::as_str),
            Some("abc")
        );
        assert_eq!(
            app.pending_thinking.get(&run_id).map(String::as_str),
            Some("réflexion")
        );
        assert!(!app.streaming.contains_key(&run_id));
        app.flush_pending_deltas();
        assert_eq!(app.streaming.get(&run_id).map(String::as_str), Some("abc"));
    }

    #[tokio::test]
    async fn run_completed_clears_streaming_reloads_selected_and_toasts_other() {
        let (mut app, _alpha, first, second) = app_with_threads();
        let detail = detail_for(&first);
        let (client, mut rx) = with_channel(&mut app, detail).await;
        let run = run_for(first.id, RunStatus::Completed);
        app.streaming.insert(run.id, "texte".to_owned());
        app.thinking.insert(run.id, "pensée".to_owned());
        app.pending_streaming
            .insert(run.id, "en attente".to_owned());

        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::RunCompleted,
                &RunCompleted {
                    thread: first.clone(),
                    run: run.clone(),
                    message: None,
                },
            ),
        )
        .await;
        assert!(!app.streaming.contains_key(&run.id));
        assert!(!app.thinking.contains_key(&run.id));
        assert!(!app.pending_streaming.contains_key(&run.id));
        assert_eq!(recv_fetch(&mut rx).await, first.id);

        // Thread non chargé : toast « Thread terminé », aucun rechargement.
        let other_run = run_for(second.id, RunStatus::Completed);
        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::RunCompleted,
                &RunCompleted {
                    thread: second.clone(),
                    run: other_run,
                    message: None,
                },
            ),
        )
        .await;
        assert!(app.status.contains("Thread terminé"), "{}", app.status);
        assert_no_fetch(&mut rx).await;
    }

    #[tokio::test]
    async fn permission_requested_selected_opens_overlay_other_thread_toasts() {
        let (mut app, _alpha, first, second) = app_with_threads();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;

        let permission = permission_for(first.id);
        handle_notification(
            &mut app,
            &client,
            notif(NotificationMethod::PermissionRequested, &permission),
        )
        .await;
        assert_eq!(
            app.pending_permission.as_ref().map(|p| p.id),
            Some(permission.id)
        );
        assert_eq!(app.overlay, Overlay::Permission);

        app.pending_permission = None;
        app.overlay = Overlay::None;
        let other = permission_for(second.id);
        handle_notification(
            &mut app,
            &client,
            notif(NotificationMethod::PermissionRequested, &other),
        )
        .await;
        assert!(app.pending_permission.is_none());
        assert_eq!(app.overlay, Overlay::None);
        assert!(
            app.status
                .contains("Permission demandée dans un autre thread"),
            "{}",
            app.status
        );
    }

    #[tokio::test]
    async fn permission_resolved_matching_id_clears_and_reloads() {
        let (mut app, _alpha, first, _second) = app_with_threads();
        let detail = detail_for(&first);
        let (client, mut rx) = with_channel(&mut app, detail).await;
        let permission = permission_for(first.id);
        app.pending_permission = Some(permission.clone());
        app.overlay = Overlay::Permission;

        // Id différent : la permission en attente reste affichée.
        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::PermissionResolved,
                &PermissionResolved {
                    thread_id: first.id,
                    permission_id: rucher_protocol::PermissionId::new(),
                    decision: PermissionDecision::Deny,
                },
            ),
        )
        .await;
        assert!(app.pending_permission.is_some());
        assert_eq!(app.overlay, Overlay::Permission);
        // Le détail correspond toujours au thread : rechargement programmé.
        assert_eq!(recv_fetch(&mut rx).await, first.id);

        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::PermissionResolved,
                &PermissionResolved {
                    thread_id: first.id,
                    permission_id: permission.id,
                    decision: PermissionDecision::AllowOnce,
                },
            ),
        )
        .await;
        assert!(app.pending_permission.is_none());
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(recv_fetch(&mut rx).await, first.id);
    }

    #[tokio::test]
    async fn activity_queue_terminal_and_subagent_notifications_filter_by_thread() {
        let (mut app, _alpha, first, second) = app_with_threads();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;

        // ActivityAppended : seul le thread sélectionné alimente le panneau.
        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::ActivityAppended,
                &activity_entry(first.id, ActivityKind::Tool, "pour le premier"),
            ),
        )
        .await;
        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::ActivityAppended,
                &activity_entry(second.id, ActivityKind::Tool, "pour le second"),
            ),
        )
        .await;
        assert_eq!(app.activity.entries.len(), 1);
        assert_eq!(app.activity.entries[0].message, "pour le premier");

        // QueueUpdated : sélection recalée ; autre thread ignoré.
        app.queue_state.selected = 4;
        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::QueueUpdated,
                &QueueUpdated {
                    thread_id: first.id,
                    turns: vec![queued_turn(first.id, "tour")],
                },
            ),
        )
        .await;
        assert_eq!(app.queue_state.turns.len(), 1);
        assert_eq!(app.queue_state.selected, 0);
        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::QueueUpdated,
                &QueueUpdated {
                    thread_id: second.id,
                    turns: vec![queued_turn(second.id, "a"), queued_turn(second.id, "b")],
                },
            ),
        )
        .await;
        assert_eq!(app.queue_state.turns.len(), 1);

        // TerminalOutput : parser créé uniquement pour le thread sélectionné.
        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::TerminalOutput,
                &TerminalOutput {
                    thread_id: second.id,
                    terminal_id: "t-second".to_owned(),
                    data: "ignoré".to_owned(),
                },
            ),
        )
        .await;
        assert!(!app.terminals.parsers.contains_key("t-second"));
        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::TerminalOutput,
                &TerminalOutput {
                    thread_id: first.id,
                    terminal_id: "t-first".to_owned(),
                    data: "hello terminal".to_owned(),
                },
            ),
        )
        .await;
        assert!(app.terminals.parsers.contains_key("t-first"));

        // SubagentUpdated : insertion puis remplacement dans le détail courant.
        let subagent = SubagentInfo {
            id: "sub-1".to_owned(),
            parent_run_id: None,
            name: "explorer".to_owned(),
            status: SubagentStatus::Running,
            summary: None,
        };
        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::SubagentUpdated,
                &SubagentUpdated {
                    thread_id: second.id,
                    subagent: subagent.clone(),
                },
            ),
        )
        .await;
        assert!(app.detail.as_ref().unwrap().subagents.is_empty());
        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::SubagentUpdated,
                &SubagentUpdated {
                    thread_id: first.id,
                    subagent: subagent.clone(),
                },
            ),
        )
        .await;
        assert_eq!(app.detail.as_ref().unwrap().subagents.len(), 1);
        let mut updated = subagent;
        updated.status = SubagentStatus::Completed;
        updated.summary = Some("terminé".to_owned());
        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::SubagentUpdated,
                &SubagentUpdated {
                    thread_id: first.id,
                    subagent: updated,
                },
            ),
        )
        .await;
        let subagents = &app.detail.as_ref().unwrap().subagents;
        assert_eq!(subagents.len(), 1);
        assert_eq!(subagents[0].status, SubagentStatus::Completed);
    }

    #[tokio::test]
    async fn terminal_exited_other_thread_is_ignored_selected_frees_parser() {
        let (mut app, _alpha, first, second) = app_with_threads();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        app.terminals.terminals = vec![TerminalInfo {
            id: "t1".to_owned(),
            thread_id: first.id,
            title: "shell".to_owned(),
            cols: 80,
            rows: 24,
            alive: true,
        }];
        let mut parser = vt100::Parser::new(
            std::num::NonZeroU16::new(24).unwrap(),
            std::num::NonZeroU16::new(80).unwrap(),
            2000,
        );
        parser.process(b"sortie");
        app.terminals.parsers.insert("t1".to_owned(), parser);

        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::TerminalExited,
                &TerminalExited {
                    thread_id: second.id,
                    terminal_id: "t1".to_owned(),
                    code: Some(1),
                },
            ),
        )
        .await;
        assert!(app.terminals.parsers.contains_key("t1"));
        assert!(app.terminals.terminals[0].alive);

        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::TerminalExited,
                &TerminalExited {
                    thread_id: first.id,
                    terminal_id: "t1".to_owned(),
                    code: Some(0),
                },
            ),
        )
        .await;
        assert!(!app.terminals.parsers.contains_key("t1"));
        assert!(!app.terminals.terminals[0].alive);
    }

    #[tokio::test]
    async fn plan_and_commands_updates_apply_to_selected_or_detail_thread_only() {
        let (mut app, _alpha, first, second) = app_with_threads();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        let plan = vec![PlanEntry {
            content: "étape 1".to_owned(),
            status: PlanEntryStatus::InProgress,
            priority: None,
        }];
        let commands = vec![ProviderCommand {
            name: "review".to_owned(),
            description: "Relire".to_owned(),
            input_hint: None,
        }];

        // Thread ni sélectionné ni chargé : ignoré.
        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::PlanUpdated,
                &PlanUpdated {
                    thread_id: second.id,
                    entries: plan.clone(),
                },
            ),
        )
        .await;
        assert!(app.plan.is_empty());

        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::PlanUpdated,
                &PlanUpdated {
                    thread_id: first.id,
                    entries: plan,
                },
            ),
        )
        .await;
        assert_eq!(app.plan.len(), 1);
        assert_eq!(app.detail.as_ref().unwrap().plan.len(), 1);

        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::AvailableCommandsUpdated,
                &AvailableCommandsUpdated {
                    thread_id: second.id,
                    commands: commands.clone(),
                },
            ),
        )
        .await;
        assert!(app.provider_commands.is_empty());

        handle_notification(
            &mut app,
            &client,
            notif(
                NotificationMethod::AvailableCommandsUpdated,
                &AvailableCommandsUpdated {
                    thread_id: first.id,
                    commands,
                },
            ),
        )
        .await;
        assert_eq!(app.provider_commands.len(), 1);
        assert_eq!(app.detail.as_ref().unwrap().available_commands.len(), 1);
        assert_eq!(app.provider_commands[0].name, "review");
    }

    #[tokio::test]
    async fn server_stopping_and_malformed_notifications_are_safe() {
        let (mut app, _alpha, first, _second) = app_with_threads();
        let (client, _server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;

        handle_notification(
            &mut app,
            &client,
            Notification::empty(NotificationMethod::ServerStopping),
        )
        .await;
        assert!(
            app.status.contains("Serveur en cours d'arrêt"),
            "{}",
            app.status
        );

        // Paramètres indécodables : ignorés silencieusement, aucun panic.
        let malformed = Notification {
            jsonrpc: rucher_protocol::JsonRpcVersion,
            method: NotificationMethod::ThreadUpdated,
            params: Some(json!({ "pas": "un résumé" })),
        };
        handle_notification(&mut app, &client, malformed).await;
        assert_eq!(app.threads[0].id, first.id);
        assert_eq!(app.threads[0].title, "Premier");

        handle_notification(
            &mut app,
            &client,
            Notification::empty(NotificationMethod::Unknown("inconnue".to_owned())),
        )
        .await;
        assert_eq!(app.threads.len(), 2);
    }
}
