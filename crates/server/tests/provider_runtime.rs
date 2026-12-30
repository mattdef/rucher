use std::sync::Arc;
use std::time::Duration;

use rucher_core::ThreadConfig;
use rucher_protocol::{
    ActivityKind, DeltaKind, Notification, NotificationMethod, PermissionDecision,
    PermissionRequest, Project, ProjectId, RunCompleted, RunDelta, RunStatus, RuntimeMode,
    ThreadDetail, ThreadId, ThreadStatus, Usage, WorktreeInfo,
};
use rucher_providers::{FakeScenario, FakeStep, FakeTurn, ProviderRegistry};
use rucher_server::{EffectWorker, Orchestrator, ProviderRuntime, WorkerConfig};
use rucher_store::Store;
use tempfile::TempDir;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

fn temp_store() -> (TempDir, Store, Project) {
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path().join("rucher.db")).unwrap();
    (
        dir,
        store,
        Project {
            id: ProjectId::new(),
            name: "demo".to_owned(),
            path: "/repos/demo".to_owned(),
            created_at: 1_000,
            is_git: true,
        },
    )
}

fn config(project_id: ProjectId, provider_id: &str) -> ThreadConfig {
    ThreadConfig {
        project_id,
        title: "Test provider".to_owned(),
        provider_id: provider_id.to_owned(),
        model_id: "fake-fast".to_owned(),
        model_variant: None,
        agent_id: None,
        runtime_mode: RuntimeMode::Auto,
        worktree: Some(WorktreeInfo {
            path: "/worktrees/demo".to_owned(),
            branch: "rucher/demo".to_owned(),
        }),
        conversation_rollback: true,
    }
}

struct TestRuntime {
    orchestrator: Orchestrator,
    runtime: Arc<ProviderRuntime>,
    workers: rucher_server::WorkerHandles,
    store: Store,
    dir: TempDir,
}

impl TestRuntime {
    async fn start(scenario: FakeScenario) -> Self {
        let (dir, store, project) = temp_store();
        store.insert_project(project).await.unwrap();
        let registry = Arc::new(ProviderRegistry::with_fake(scenario));
        let orchestrator = Orchestrator::start(store.clone()).await.unwrap();
        let runtime = Arc::new(ProviderRuntime::new(
            registry,
            orchestrator.clone(),
            store.clone(),
        ));
        let worker = Arc::new(EffectWorker::new(
            store.clone(),
            Arc::clone(&runtime),
            WorkerConfig {
                lease_ms: 5_000,
                poll_interval: Duration::from_millis(5),
            },
        ));
        let shutdown = CancellationToken::new();
        let workers = worker.spawn(shutdown);
        Self {
            orchestrator,
            runtime,
            workers,
            store,
            dir,
        }
    }

    async fn create_thread(&self, project_id: ProjectId, provider_id: &str) -> ThreadId {
        self.orchestrator
            .create_thread(config(project_id, provider_id))
            .await
            .unwrap()
            .thread_id
    }

    async fn create_thread_with_agent(
        &self,
        project_id: ProjectId,
        provider_id: &str,
        agent_id: Option<&str>,
    ) -> ThreadId {
        let mut thread_config = config(project_id, provider_id);
        thread_config.agent_id = agent_id.map(str::to_owned);
        self.orchestrator
            .create_thread(thread_config)
            .await
            .unwrap()
            .thread_id
    }

    async fn stop_all(self) {
        self.workers.shutdown().await;
        let _ = self.orchestrator.shutdown().await;
        drop(self.runtime);
        drop(self.store);
        drop(self.dir);
    }
}

fn spawn_provider_workers(
    store: &Store,
    runtime: Arc<ProviderRuntime>,
) -> rucher_server::WorkerHandles {
    let worker = Arc::new(EffectWorker::new(
        store.clone(),
        runtime,
        WorkerConfig {
            lease_ms: 5_000,
            poll_interval: Duration::from_millis(5),
        },
    ));
    worker.spawn(CancellationToken::new())
}

async fn wait_for<F>(rx: &mut broadcast::Receiver<Notification>, predicate: F) -> Notification
where
    F: Fn(&Notification) -> bool,
{
    let deadline = tokio::time::sleep(Duration::from_secs(5));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            () = &mut deadline => panic!("timeout en attente de notification"),
            result = rx.recv() => match result {
                Ok(notification) if predicate(&notification) => return notification,
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    eprintln!("notifications sautées: {skipped}");
                }
                Err(broadcast::error::RecvError::Closed) => panic!("bus fermé"),
            }
        }
    }
}

async fn wait_detail(
    store: &Store,
    thread_id: ThreadId,
    predicate: impl Fn(&ThreadDetail) -> bool,
) -> ThreadDetail {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let detail = store.load_thread_detail(thread_id).await.unwrap().unwrap();
        if predicate(&detail) {
            return detail;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timeout en attente de la projection: {detail:?}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn fake_provider_streams_deltas_tools_and_persists_final_message() {
    let scenario = FakeScenario {
        turns: vec![FakeTurn {
            steps: vec![
                FakeStep::ThinkingDelta {
                    text: "Réfléchit".to_owned(),
                    delay_ms: 0,
                },
                FakeStep::TextDelta {
                    text: "Bonjour ".to_owned(),
                    delay_ms: 0,
                },
                FakeStep::ToolCallStarted {
                    id: "t1".to_owned(),
                    name: "read".to_owned(),
                    summary: "lire README".to_owned(),
                    delay_ms: 0,
                },
                FakeStep::ToolCallFinished {
                    id: "t1".to_owned(),
                    ok: true,
                    summary: "lu".to_owned(),
                    delay_ms: 0,
                },
                FakeStep::TextDelta {
                    text: "monde".to_owned(),
                    delay_ms: 5,
                },
                FakeStep::Complete {
                    usage: Some(Usage {
                        input_tokens: 10,
                        output_tokens: 4,
                    }),
                    delay_ms: 0,
                },
            ],
        }],
    };
    let test = TestRuntime::start(scenario).await;
    let mut rx = test.orchestrator.subscribe();
    let project_id = test.store.load_projections().await.unwrap().projects[0].id;
    let thread_id = test.create_thread(project_id, "fake").await;

    let sent = test
        .orchestrator
        .send_message(thread_id, "Salut")
        .await
        .unwrap();
    assert!(!sent.queued);

    let mut started_run = None;
    let mut deltas = Vec::new();
    let mut completed = None;
    let mut tool_activities = 0usize;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while completed.is_none() {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let notification = tokio::time::timeout(remaining, rx.recv())
            .await
            .expect("timeout en collectant les notifications")
            .unwrap();
        match notification.method {
            NotificationMethod::RunStarted => {
                let payload = notification
                    .params_as::<rucher_protocol::RunStarted>()
                    .unwrap();
                started_run = Some(payload.run.id);
            }
            NotificationMethod::RunDelta => {
                deltas.push(notification.params_as::<RunDelta>().unwrap());
            }
            NotificationMethod::ActivityAppended => {
                let entry = notification
                    .params_as::<rucher_protocol::ActivityEntry>()
                    .unwrap();
                if entry.kind == ActivityKind::Tool && entry.message.contains("outil") {
                    tool_activities += 1;
                }
            }
            NotificationMethod::RunCompleted => {
                let payload = notification.params_as::<RunCompleted>().unwrap();
                if payload.run.status == RunStatus::Completed {
                    completed = Some(payload);
                }
            }
            _ => {}
        }
    }
    let completed = completed.unwrap();
    let run_id = completed.run.id;
    assert_eq!(started_run, Some(run_id));
    assert_eq!(completed.thread.status, ThreadStatus::Idle);

    let thinking: String = deltas
        .iter()
        .filter(|delta| delta.kind == DeltaKind::Thinking)
        .map(|delta| delta.delta.as_str())
        .collect();
    assert_eq!(thinking, "Réfléchit");
    let text: String = deltas
        .iter()
        .filter(|delta| delta.kind == DeltaKind::Text)
        .map(|delta| delta.delta.as_str())
        .collect();
    assert_eq!(text, "Bonjour monde");
    assert!(deltas.iter().all(|delta| delta.thread_id == thread_id
        && delta.run_id == run_id
        && delta.message_id == deltas[0].message_id));
    assert_eq!(tool_activities, 2, "début et fin d'appel d'outil notifiés");

    let final_message = completed.message.as_ref().unwrap();
    assert_eq!(final_message.content, "Bonjour monde");
    assert_eq!(final_message.usage.unwrap().output_tokens, 4);

    let detail = wait_detail(&test.store, thread_id, |detail| {
        detail.messages.len() == 2 && detail.runs.iter().all(|run| run.status.is_terminal())
    })
    .await;
    assert_eq!(detail.messages[0].content, "Salut");
    assert_eq!(detail.messages[1].content, "Bonjour monde");
    let stored_resume = test
        .store
        .get_meta(format!("provider_session:{thread_id}"))
        .await
        .unwrap()
        .expect("identifiant de conversation provider persisté");
    assert!(stored_resume.contains(&format!("fake-{thread_id}")));
    assert_eq!(detail.runs[0].status, RunStatus::Completed);
    assert_eq!(detail.runs[0].usage.unwrap().input_tokens, 10);
    let activity = test
        .store
        .list_activity(Some(thread_id), None)
        .await
        .unwrap();
    assert!(
        activity
            .iter()
            .filter(|entry| entry.message.contains("outil"))
            .count()
            >= 2
    );

    // La session provider est nettoyée à la fin du tour.
    let cleanup_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while test.runtime.active_sessions() != 0 {
        assert!(
            tokio::time::Instant::now() < cleanup_deadline,
            "session non nettoyée"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    test.stop_all().await;
}

#[tokio::test]
async fn fake_permission_round_trip_allows_then_denies() {
    let scenario = FakeScenario {
        turns: vec![
            FakeTurn {
                steps: vec![
                    FakeStep::PermissionRequest {
                        id: "p-allow".to_owned(),
                        tool: "shell".to_owned(),
                        detail: "cargo test".to_owned(),
                        delay_ms: 0,
                    },
                    FakeStep::TextDelta {
                        text: "accordé".to_owned(),
                        delay_ms: 0,
                    },
                    FakeStep::Complete {
                        usage: None,
                        delay_ms: 0,
                    },
                ],
            },
            FakeTurn {
                steps: vec![
                    FakeStep::PermissionRequest {
                        id: "p-deny".to_owned(),
                        tool: "shell".to_owned(),
                        detail: "rm -rf".to_owned(),
                        delay_ms: 0,
                    },
                    FakeStep::TextDelta {
                        text: "jamais".to_owned(),
                        delay_ms: 0,
                    },
                    FakeStep::Complete {
                        usage: None,
                        delay_ms: 0,
                    },
                ],
            },
        ],
    };
    let test = TestRuntime::start(scenario).await;
    let mut rx = test.orchestrator.subscribe();
    let project_id = test.store.load_projections().await.unwrap().projects[0].id;
    let thread_id = test.create_thread(project_id, "fake").await;

    // Tour 1 : autorisation.
    test.orchestrator
        .send_message(thread_id, "A")
        .await
        .unwrap();
    let notification = wait_for(&mut rx, |notification| {
        notification.method == NotificationMethod::PermissionRequested
    })
    .await;
    let permission = notification.params_as::<PermissionRequest>().unwrap();
    assert_eq!(permission.tool, "shell");
    assert_eq!(permission.detail, "cargo test");
    let waiting = wait_detail(&test.store, thread_id, |detail| {
        detail.summary.status == ThreadStatus::WaitingPermission
    })
    .await;
    assert_eq!(waiting.pending_permissions.len(), 1);

    test.orchestrator
        .respond_permission(thread_id, permission.id, PermissionDecision::AllowOnce)
        .await
        .unwrap();
    let notification = wait_for(&mut rx, |notification| {
        notification.method == NotificationMethod::RunCompleted
            && notification
                .params_as::<RunCompleted>()
                .is_ok_and(|payload| payload.run.status == RunStatus::Completed)
    })
    .await;
    let completed = notification.params_as::<RunCompleted>().unwrap();
    assert_eq!(completed.message.unwrap().content, "accordé");

    // Tour 2 : refus → le tour échoue sans texte final.
    test.orchestrator
        .send_message(thread_id, "B")
        .await
        .unwrap();
    let notification = wait_for(&mut rx, |notification| {
        notification.method == NotificationMethod::PermissionRequested
    })
    .await;
    let permission = notification.params_as::<PermissionRequest>().unwrap();
    assert_eq!(permission.detail, "rm -rf");
    test.orchestrator
        .respond_permission(thread_id, permission.id, PermissionDecision::Deny)
        .await
        .unwrap();
    let notification = wait_for(&mut rx, |notification| {
        notification.method == NotificationMethod::RunCompleted
            && notification
                .params_as::<RunCompleted>()
                .is_ok_and(|payload| payload.run.status == RunStatus::Failed)
    })
    .await;
    let failed = notification.params_as::<RunCompleted>().unwrap();
    assert!(failed.message.is_none());
    assert_eq!(
        failed.run.error.as_deref(),
        Some("permission denied by user")
    );

    let detail = wait_detail(&test.store, thread_id, |detail| {
        detail.summary.status == ThreadStatus::Idle && detail.runs.len() == 2
    })
    .await;
    assert_eq!(
        detail.runs.iter().map(|run| run.status).collect::<Vec<_>>(),
        vec![RunStatus::Completed, RunStatus::Failed]
    );
    assert!(detail.pending_permissions.is_empty());
    let contents: Vec<_> = detail.messages.iter().map(|m| m.content.as_str()).collect();
    assert_eq!(contents, vec!["A", "accordé", "B"]);
    test.stop_all().await;
}

#[tokio::test]
async fn stop_cancels_streaming_then_new_message_uses_fallback_response() {
    let scenario = FakeScenario {
        turns: vec![FakeTurn {
            steps: vec![
                FakeStep::TextDelta {
                    text: "début".to_owned(),
                    delay_ms: 0,
                },
                FakeStep::TextDelta {
                    text: "milieu".to_owned(),
                    delay_ms: 60,
                },
                FakeStep::TextDelta {
                    text: "fin".to_owned(),
                    delay_ms: 60,
                },
                FakeStep::Complete {
                    usage: None,
                    delay_ms: 0,
                },
            ],
        }],
    };
    let test = TestRuntime::start(scenario).await;
    let mut rx = test.orchestrator.subscribe();
    let project_id = test.store.load_projections().await.unwrap().projects[0].id;
    let thread_id = test.create_thread(project_id, "fake").await;

    test.orchestrator
        .send_message(thread_id, "Long")
        .await
        .unwrap();
    wait_for(&mut rx, |notification| {
        notification.method == NotificationMethod::RunDelta
            && notification
                .params_as::<RunDelta>()
                .is_ok_and(|payload| payload.delta == "début")
    })
    .await;
    let detail = test
        .store
        .load_thread_detail(thread_id)
        .await
        .unwrap()
        .unwrap();
    let run_id = detail.summary.active_run.unwrap().id;

    test.orchestrator.stop(thread_id).await.unwrap();
    let notification = wait_for(&mut rx, |notification| {
        notification.method == NotificationMethod::RunCompleted
            && notification
                .params_as::<RunCompleted>()
                .is_ok_and(|payload| {
                    payload.run.id == run_id && payload.run.status == RunStatus::Cancelled
                })
    })
    .await;
    assert!(
        notification
            .params_as::<RunCompleted>()
            .unwrap()
            .message
            .is_none()
    );

    // Laisse le temps aux événements tardifs éventuels : rien ne doit compléter le run annulé.
    tokio::time::sleep(Duration::from_millis(180)).await;
    let detail = test
        .store
        .load_thread_detail(thread_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        detail
            .runs
            .iter()
            .find(|run| run.id == run_id)
            .unwrap()
            .status,
        RunStatus::Cancelled
    );
    assert_eq!(
        detail.messages.len(),
        1,
        "aucun message assistant pour un run annulé"
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while test.runtime.active_sessions() != 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "session non nettoyée après Stop"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    // Le scénario est épuisé : le tour suivant reçoit la réponse d'écho par défaut.
    test.orchestrator
        .send_message(thread_id, "Reprise")
        .await
        .unwrap();
    let notification = wait_for(&mut rx, |notification| {
        notification.method == NotificationMethod::RunCompleted
            && notification
                .params_as::<RunCompleted>()
                .is_ok_and(|payload| payload.run.status == RunStatus::Completed)
    })
    .await;
    let completed = notification.params_as::<RunCompleted>().unwrap();
    assert_eq!(completed.message.unwrap().content, "Fake response: Reprise");
    test.stop_all().await;
}

#[tokio::test]
async fn fake_provider_stderr_is_recorded_in_activity() {
    let scenario = FakeScenario {
        turns: vec![FakeTurn {
            steps: vec![
                FakeStep::Stderr {
                    text: "avertissement provider".to_owned(),
                    delay_ms: 0,
                },
                FakeStep::Stderr {
                    text: "deuxième ligne stderr".to_owned(),
                    delay_ms: 0,
                },
                FakeStep::Complete {
                    usage: None,
                    delay_ms: 0,
                },
            ],
        }],
    };
    let test = TestRuntime::start(scenario).await;
    let mut rx = test.orchestrator.subscribe();
    let project_id = test.store.load_projections().await.unwrap().projects[0].id;
    let thread_id = test.create_thread(project_id, "fake").await;
    test.orchestrator
        .send_message(thread_id, "Salut")
        .await
        .unwrap();
    let mut stderr_activities = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let notification = tokio::time::timeout(remaining, rx.recv())
            .await
            .expect("timeout notifications stderr")
            .unwrap();
        match notification.method {
            NotificationMethod::ActivityAppended => {
                let entry = notification
                    .params_as::<rucher_protocol::ActivityEntry>()
                    .unwrap();
                if entry.kind == ActivityKind::ProviderStderr {
                    stderr_activities.push(entry.message);
                }
            }
            NotificationMethod::RunCompleted => break,
            _ => {}
        }
    }
    assert_eq!(
        stderr_activities,
        vec![
            "avertissement provider".to_owned(),
            "deuxième ligne stderr".to_owned(),
        ]
    );
    let stored = test
        .store
        .list_activity(Some(thread_id), None)
        .await
        .unwrap();
    assert_eq!(
        stored
            .iter()
            .filter(|entry| entry.kind == ActivityKind::ProviderStderr)
            .count(),
        2
    );
    test.stop_all().await;
}

#[tokio::test]
async fn running_subagents_are_completed_when_turn_completes() {
    use rucher_protocol::SubagentStatus;

    let scenario = FakeScenario {
        turns: vec![FakeTurn {
            steps: vec![
                FakeStep::Subagent {
                    id: "sub-1".to_owned(),
                    name: "explorer".to_owned(),
                    status: SubagentStatus::Running,
                    summary: Some("en cours".to_owned()),
                    delay_ms: 0,
                },
                FakeStep::Complete {
                    usage: None,
                    delay_ms: 0,
                },
            ],
        }],
    };
    let test = TestRuntime::start(scenario).await;
    let project_id = test.store.load_projections().await.unwrap().projects[0].id;
    let thread_id = test.create_thread(project_id, "fake").await;
    test.orchestrator
        .send_message(thread_id, "Salut")
        .await
        .unwrap();
    let detail = wait_detail(&test.store, thread_id, |detail| {
        detail.summary.status == ThreadStatus::Idle
            && detail.runs.iter().all(|run| run.status.is_terminal())
    })
    .await;
    assert_eq!(detail.subagents.len(), 1);
    assert_eq!(detail.subagents[0].status, SubagentStatus::Completed);
    assert_eq!(detail.subagents[0].name, "explorer");
    test.stop_all().await;
}

#[tokio::test]
async fn unknown_or_unavailable_provider_fails_run_cleanly() {
    let test = TestRuntime::start(FakeScenario::default()).await;
    let mut rx = test.orchestrator.subscribe();
    let project_id = test.store.load_projections().await.unwrap().projects[0].id;
    let thread_id = test.create_thread(project_id, "provider-inexistant").await;

    test.orchestrator
        .send_message(thread_id, "Bonjour")
        .await
        .unwrap();
    let notification = wait_for(&mut rx, |notification| {
        notification.method == NotificationMethod::RunCompleted
    })
    .await;
    let completed = notification.params_as::<RunCompleted>().unwrap();
    assert_eq!(completed.run.status, RunStatus::Failed);
    assert!(
        completed
            .run
            .error
            .as_deref()
            .is_some_and(|error| error.contains("provider inconnu"))
    );
    assert!(completed.message.is_none());
    let detail = wait_detail(&test.store, thread_id, |detail| {
        detail.summary.status == ThreadStatus::Idle && detail.runs[0].status == RunStatus::Failed
    })
    .await;
    assert_eq!(detail.messages.len(), 1);
    test.stop_all().await;
}

#[tokio::test]
async fn provider_exit_mid_run_fails_run_and_next_turn_recovers() {
    let scenario = FakeScenario {
        turns: vec![
            FakeTurn {
                steps: vec![
                    FakeStep::TextDelta {
                        text: "partiel".to_owned(),
                        delay_ms: 0,
                    },
                    FakeStep::Exit {
                        code: Some(1),
                        delay_ms: 0,
                    },
                ],
            },
            FakeTurn {
                steps: vec![
                    FakeStep::TextDelta {
                        text: "récupéré".to_owned(),
                        delay_ms: 0,
                    },
                    FakeStep::Complete {
                        usage: None,
                        delay_ms: 0,
                    },
                ],
            },
        ],
    };
    let test = TestRuntime::start(scenario).await;
    let mut rx = test.orchestrator.subscribe();
    let project_id = test.store.load_projections().await.unwrap().projects[0].id;
    let thread_id = test.create_thread(project_id, "fake").await;

    test.orchestrator
        .send_message(thread_id, "Crash")
        .await
        .unwrap();
    let notification = wait_for(&mut rx, |notification| {
        notification.method == NotificationMethod::RunCompleted
            && notification
                .params_as::<RunCompleted>()
                .is_ok_and(|payload| payload.run.status == RunStatus::Failed)
    })
    .await;
    let failed = notification.params_as::<RunCompleted>().unwrap();
    assert!(failed.message.is_none());
    assert_eq!(
        failed.run.error.as_deref(),
        Some("provider exited (Some(1))")
    );
    let detail = wait_detail(&test.store, thread_id, |detail| {
        detail.summary.status == ThreadStatus::Idle
            && detail.runs.len() == 1
            && detail.runs[0].status == RunStatus::Failed
    })
    .await;
    assert!(detail.summary.active_run.is_none());
    assert_eq!(detail.messages.len(), 1);

    // La session provider est nettoyée après la sortie du process.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while test.runtime.active_sessions() != 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "session non nettoyée après sortie provider"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    // Le thread reste utilisable et le tour suivant consomme le scénario suivant.
    test.orchestrator
        .send_message(thread_id, "Reprise")
        .await
        .unwrap();
    let notification = wait_for(&mut rx, |notification| {
        notification.method == NotificationMethod::RunCompleted
            && notification
                .params_as::<RunCompleted>()
                .is_ok_and(|payload| payload.run.status == RunStatus::Completed)
    })
    .await;
    let completed = notification.params_as::<RunCompleted>().unwrap();
    assert_eq!(completed.message.unwrap().content, "récupéré");
    let detail = wait_detail(&test.store, thread_id, |detail| {
        detail.summary.status == ThreadStatus::Idle
            && detail.runs.len() == 2
            && detail.runs.iter().all(|run| run.status.is_terminal())
    })
    .await;
    assert_eq!(
        detail.runs.iter().map(|run| run.status).collect::<Vec<_>>(),
        vec![RunStatus::Failed, RunStatus::Completed]
    );
    test.stop_all().await;
}

#[tokio::test]
async fn restart_recovers_inflight_provider_run_and_runs_queued_turn() {
    let (dir, store, project) = temp_store();
    store.insert_project(project.clone()).await.unwrap();
    let registry = Arc::new(ProviderRegistry::with_fake(FakeScenario {
        turns: vec![
            FakeTurn {
                steps: vec![
                    FakeStep::PermissionRequest {
                        id: "p-bloque".to_owned(),
                        tool: "shell".to_owned(),
                        detail: "attend une décision".to_owned(),
                        delay_ms: 0,
                    },
                    FakeStep::Complete {
                        usage: None,
                        delay_ms: 0,
                    },
                ],
            },
            FakeTurn {
                steps: vec![
                    FakeStep::TextDelta {
                        text: "après redémarrage".to_owned(),
                        delay_ms: 0,
                    },
                    FakeStep::Complete {
                        usage: None,
                        delay_ms: 0,
                    },
                ],
            },
        ],
    }));

    // Première vie : un run attend une permission, un second tour est mis en file.
    let orchestrator1 = Orchestrator::start(store.clone()).await.unwrap();
    let runtime1 = Arc::new(ProviderRuntime::new(
        Arc::clone(&registry),
        orchestrator1.clone(),
        store.clone(),
    ));
    let workers1 = spawn_provider_workers(&store, Arc::clone(&runtime1));
    let mut rx1 = orchestrator1.subscribe();
    let thread_id = orchestrator1
        .create_thread(config(project.id, "fake"))
        .await
        .unwrap()
        .thread_id;
    orchestrator1
        .send_message(thread_id, "Tour interrompu")
        .await
        .unwrap();
    wait_for(&mut rx1, |notification| {
        notification.method == NotificationMethod::PermissionRequested
    })
    .await;
    let waiting = wait_detail(&store, thread_id, |detail| {
        detail.summary.status == ThreadStatus::WaitingPermission
    })
    .await;
    let run1 = waiting.summary.active_run.unwrap().id;
    assert_eq!(waiting.pending_permissions.len(), 1);

    let queued = orchestrator1
        .send_message(thread_id, "Tour après redémarrage")
        .await
        .unwrap();
    assert!(queued.queued);
    let detail = store.load_thread_detail(thread_id).await.unwrap().unwrap();
    assert_eq!(detail.runs.len(), 2);
    let run2 = detail.runs[1].id;

    // Crash simulé : on arrête workers et acteur sans annuler le run ni fermer
    // proprement la session provider (le process mourrait sur un vrai crash).
    workers1.shutdown().await;
    orchestrator1.shutdown().await.unwrap();
    drop(runtime1);

    // Redémarrage sur la même base : run1 devient Interrupted, run2 est promu et
    // démarre une nouvelle session provider qui consomme le tour suivant du scénario.
    let orchestrator2 = Orchestrator::start(store.clone()).await.unwrap();
    let mut rx2 = orchestrator2.subscribe();
    let runtime2 = Arc::new(ProviderRuntime::new(
        Arc::clone(&registry),
        orchestrator2.clone(),
        store.clone(),
    ));
    let workers2 = spawn_provider_workers(&store, Arc::clone(&runtime2));

    let notification = wait_for(&mut rx2, |notification| {
        notification.method == NotificationMethod::RunCompleted
            && notification
                .params_as::<RunCompleted>()
                .is_ok_and(|payload| payload.run.id == run2)
    })
    .await;
    let completed = notification.params_as::<RunCompleted>().unwrap();
    assert_eq!(completed.run.status, RunStatus::Completed);
    assert_eq!(completed.message.unwrap().content, "après redémarrage");

    let detail = wait_detail(&store, thread_id, |detail| {
        detail.summary.status == ThreadStatus::Idle
            && detail.runs.iter().all(|run| run.status.is_terminal())
    })
    .await;
    assert!(detail.summary.active_run.is_none());
    assert!(detail.pending_permissions.is_empty());
    assert_eq!(
        detail
            .runs
            .iter()
            .map(|run| (run.id, run.status))
            .collect::<Vec<_>>(),
        vec![(run1, RunStatus::Interrupted), (run2, RunStatus::Completed)]
    );
    let contents: Vec<_> = detail
        .messages
        .iter()
        .map(|message| message.content.as_str())
        .collect();
    assert_eq!(
        contents,
        vec![
            "Tour interrompu",
            "Tour après redémarrage",
            "après redémarrage"
        ]
    );
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while runtime2.active_sessions() != 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "session provider non nettoyée après le tour"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    workers2.shutdown().await;
    orchestrator2.shutdown().await.unwrap();
    drop(dir);
}

fn delegation_block(agent: &str, task: &str) -> String {
    format!("<rucher-delegation>{{\"agent\":\"{agent}\",\"task\":\"{task}\"}}</rucher-delegation>")
}

async fn wait_sessions_drained(test: &TestRuntime) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while test.runtime.active_sessions() != 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "sessions non nettoyées"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn orchestrator_delegates_then_synthesizes() {
    use rucher_protocol::SubagentStatus;

    let scenario = FakeScenario {
        turns: vec![
            FakeTurn {
                steps: vec![
                    FakeStep::TextDelta {
                        text: delegation_block("explorer", "Lister les fichiers"),
                        delay_ms: 0,
                    },
                    FakeStep::Complete {
                        usage: Some(Usage {
                            input_tokens: 10,
                            output_tokens: 4,
                        }),
                        delay_ms: 0,
                    },
                ],
            },
            FakeTurn {
                steps: vec![
                    FakeStep::TextDelta {
                        text: "README.md\nsrc/lib.rs".to_owned(),
                        delay_ms: 0,
                    },
                    FakeStep::Complete {
                        usage: Some(Usage {
                            input_tokens: 20,
                            output_tokens: 5,
                        }),
                        delay_ms: 0,
                    },
                ],
            },
            FakeTurn {
                steps: vec![
                    FakeStep::TextDelta {
                        text: "Synthèse finale".to_owned(),
                        delay_ms: 0,
                    },
                    FakeStep::Complete {
                        usage: Some(Usage {
                            input_tokens: 7,
                            output_tokens: 3,
                        }),
                        delay_ms: 0,
                    },
                ],
            },
        ],
    };
    let test = TestRuntime::start(scenario).await;
    let project_id = test.store.load_projections().await.unwrap().projects[0].id;
    let thread_id = test
        .create_thread_with_agent(project_id, "fake", Some("orchestrator"))
        .await;
    test.orchestrator
        .send_message(thread_id, "Quels fichiers existent ?")
        .await
        .unwrap();

    let detail = wait_detail(&test.store, thread_id, |detail| {
        detail.summary.status == ThreadStatus::Idle
            && detail.runs.len() == 1
            && detail.runs[0].status == RunStatus::Completed
            && detail.messages.len() == 2
    })
    .await;

    // Un seul run domaine, un seul message assistant final, sans balise brute.
    assert_eq!(detail.runs.len(), 1);
    assert_eq!(detail.messages[1].content, "Synthèse finale");
    assert!(!detail.messages[1].content.contains("<rucher-delegation>"));
    // Usage agrégé des trois tours (orchestrateur + sous-agent + synthèse).
    assert_eq!(
        detail.runs[0].usage,
        Some(Usage {
            input_tokens: 37,
            output_tokens: 12,
        })
    );

    assert_eq!(detail.subagents.len(), 1);
    let subagent = &detail.subagents[0];
    assert_eq!(subagent.name, "explorer");
    assert_eq!(subagent.status, SubagentStatus::Completed);
    assert!(
        subagent.summary.as_deref().is_some_and(|s| !s.is_empty()),
        "résumé du sous-agent attendu: {subagent:?}"
    );
    assert_eq!(subagent.transcript.len(), 2);
    assert!(
        subagent.transcript[0]
            .content
            .contains("Lister les fichiers")
    );
    assert!(subagent.transcript[1].content.contains("README.md"));

    let stored = test
        .store
        .get_meta(format!("provider_session:{thread_id}"))
        .await
        .unwrap()
        .expect("meta provider_session persistée");
    let stored_value: serde_json::Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(stored_value["providerId"], "fake");
    assert_eq!(stored_value["agentId"], "orchestrator");

    wait_sessions_drained(&test).await;
    test.stop_all().await;
}

#[tokio::test]
async fn subagent_permission_is_routed_to_the_parent_run() {
    use rucher_protocol::SubagentStatus;

    let scenario = FakeScenario {
        turns: vec![
            FakeTurn {
                steps: vec![
                    FakeStep::TextDelta {
                        text: delegation_block("coder", "Écrire le code"),
                        delay_ms: 0,
                    },
                    FakeStep::Complete {
                        usage: None,
                        delay_ms: 0,
                    },
                ],
            },
            FakeTurn {
                steps: vec![
                    FakeStep::PermissionRequest {
                        id: "p-coder".to_owned(),
                        tool: "shell".to_owned(),
                        detail: "cargo test".to_owned(),
                        delay_ms: 0,
                    },
                    FakeStep::TextDelta {
                        text: "code écrit".to_owned(),
                        delay_ms: 0,
                    },
                    FakeStep::Complete {
                        usage: None,
                        delay_ms: 0,
                    },
                ],
            },
            FakeTurn {
                steps: vec![
                    FakeStep::TextDelta {
                        text: "Synthèse après code".to_owned(),
                        delay_ms: 0,
                    },
                    FakeStep::Complete {
                        usage: None,
                        delay_ms: 0,
                    },
                ],
            },
        ],
    };
    let test = TestRuntime::start(scenario).await;
    let project_id = test.store.load_projections().await.unwrap().projects[0].id;
    let thread_id = test
        .create_thread_with_agent(project_id, "fake", Some("orchestrator"))
        .await;
    test.orchestrator
        .send_message(thread_id, "Fais le code puis vérifie")
        .await
        .unwrap();

    let waiting = wait_detail(&test.store, thread_id, |detail| {
        detail.summary.status == ThreadStatus::WaitingPermission
            && detail.pending_permissions.len() == 1
    })
    .await;
    let permission = waiting.pending_permissions[0].clone();
    assert!(
        permission.detail.starts_with("[coder]"),
        "détail préfixé attendu: {}",
        permission.detail
    );

    test.orchestrator
        .respond_permission(thread_id, permission.id, PermissionDecision::AllowOnce)
        .await
        .unwrap();

    let detail = wait_detail(&test.store, thread_id, |detail| {
        detail.summary.status == ThreadStatus::Idle
            && detail.runs.iter().all(|run| run.status.is_terminal())
            && detail.messages.len() == 2
    })
    .await;
    assert_eq!(detail.runs.len(), 1);
    assert_eq!(detail.runs[0].status, RunStatus::Completed);
    assert_eq!(detail.messages[1].content, "Synthèse après code");
    assert!(detail.pending_permissions.is_empty());
    assert_eq!(detail.subagents.len(), 1);
    assert_eq!(detail.subagents[0].name, "coder");
    assert_eq!(detail.subagents[0].status, SubagentStatus::Completed);

    wait_sessions_drained(&test).await;
    test.stop_all().await;
}

#[tokio::test]
async fn non_delegating_agent_output_is_not_parsed() {
    let block = delegation_block("explorer", "Ne doit pas être exécuté");
    let scenario = FakeScenario {
        turns: vec![FakeTurn {
            steps: vec![
                FakeStep::TextDelta {
                    text: block.clone(),
                    delay_ms: 0,
                },
                FakeStep::Complete {
                    usage: None,
                    delay_ms: 0,
                },
            ],
        }],
    };
    let test = TestRuntime::start(scenario).await;
    let project_id = test.store.load_projections().await.unwrap().projects[0].id;
    let thread_id = test
        .create_thread_with_agent(project_id, "fake", Some("coder"))
        .await;
    test.orchestrator
        .send_message(thread_id, "Montre un exemple")
        .await
        .unwrap();

    let detail = wait_detail(&test.store, thread_id, |detail| {
        detail.summary.status == ThreadStatus::Idle
            && detail.runs.iter().all(|run| run.status.is_terminal())
            && detail.messages.len() == 2
    })
    .await;
    assert!(detail.subagents.is_empty());
    assert_eq!(detail.messages[1].content, block);
    test.stop_all().await;
}

#[tokio::test]
async fn plan_and_available_commands_are_persisted_and_notified() {
    use rucher_protocol::{PlanEntry, PlanEntryStatus, ProviderCommand};

    let plan = vec![
        PlanEntry {
            content: "Analyser le code".to_owned(),
            status: PlanEntryStatus::Completed,
            priority: None,
        },
        PlanEntry {
            content: "Corriger le bug".to_owned(),
            status: PlanEntryStatus::InProgress,
            priority: Some("high".to_owned()),
        },
    ];
    let commands = vec![
        ProviderCommand {
            name: "compact".to_owned(),
            description: "Résumer la conversation".to_owned(),
            input_hint: Some("<instructions>".to_owned()),
        },
        ProviderCommand {
            name: "help".to_owned(),
            description: "Afficher l'aide".to_owned(),
            input_hint: None,
        },
    ];
    let scenario = FakeScenario {
        turns: vec![FakeTurn {
            steps: vec![
                FakeStep::Plan {
                    entries: plan.clone(),
                    delay_ms: 0,
                },
                FakeStep::AvailableCommands {
                    commands: commands.clone(),
                    delay_ms: 0,
                },
                FakeStep::TextDelta {
                    text: "fait".to_owned(),
                    delay_ms: 0,
                },
                FakeStep::Complete {
                    usage: None,
                    delay_ms: 0,
                },
            ],
        }],
    };
    let test = TestRuntime::start(scenario).await;
    let mut rx = test.orchestrator.subscribe();
    let project_id = test.store.load_projections().await.unwrap().projects[0].id;
    let thread_id = test.create_thread(project_id, "fake").await;
    test.orchestrator
        .send_message(thread_id, "Va")
        .await
        .unwrap();

    let plan_note = wait_for(&mut rx, |notification| {
        notification.method == NotificationMethod::PlanUpdated
    })
    .await;
    let plan_payload = plan_note
        .params_as::<rucher_protocol::PlanUpdated>()
        .unwrap();
    assert_eq!(plan_payload.thread_id, thread_id);
    assert_eq!(plan_payload.entries, plan);

    let commands_note = wait_for(&mut rx, |notification| {
        notification.method == NotificationMethod::AvailableCommandsUpdated
    })
    .await;
    let commands_payload = commands_note
        .params_as::<rucher_protocol::AvailableCommandsUpdated>()
        .unwrap();
    assert_eq!(commands_payload.thread_id, thread_id);
    assert_eq!(commands_payload.commands, commands);

    // Persistés : relus via meta et via le détail du thread.
    let detail = wait_detail(&test.store, thread_id, |detail| {
        detail.summary.status == ThreadStatus::Idle && detail.plan == plan
    })
    .await;
    assert_eq!(detail.available_commands, commands);
    let stored_plan = test
        .store
        .get_meta(format!("thread_plan:{thread_id}"))
        .await
        .unwrap()
        .expect("meta thread_plan persistée");
    let parsed_plan: Vec<PlanEntry> = serde_json::from_str(&stored_plan).unwrap();
    assert_eq!(parsed_plan, plan);
    let stored_commands = test
        .store
        .get_meta(format!("thread_commands:{thread_id}"))
        .await
        .unwrap()
        .expect("meta thread_commands persistée");
    let parsed_commands: Vec<ProviderCommand> = serde_json::from_str(&stored_commands).unwrap();
    assert_eq!(parsed_commands, commands);
    test.stop_all().await;
}
