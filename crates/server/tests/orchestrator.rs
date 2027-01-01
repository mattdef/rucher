use std::sync::{Arc, Mutex};
use std::time::Duration;

use rucher_core::{Command, Effect, ThreadConfig};
use rucher_protocol::{
    ActivityKind, Notification, NotificationMethod, PermissionDecision, Project, ProjectId,
    RunCompleted, RunStarted, RunStatus, RuntimeMode, ThreadDetail, ThreadId, ThreadStatus, Usage,
    WorktreeInfo,
};
use rucher_server::{EffectError, EffectExecutor, EffectWorker, Orchestrator, WorkerConfig};
use rucher_store::Store;
use tempfile::TempDir;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

fn temp_store() -> (TempDir, Store) {
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path().join("rucher.db")).unwrap();
    (dir, store)
}

async fn insert_project(store: &Store) -> Project {
    let project = Project {
        id: ProjectId::new(),
        name: "demo".to_owned(),
        path: "/repos/demo".to_owned(),
        created_at: 1_000,
        is_git: true,
    };
    store.insert_project(project.clone()).await.unwrap();
    project
}

fn config(project_id: ProjectId) -> ThreadConfig {
    ThreadConfig {
        project_id,
        title: "Test orchestrateur".to_owned(),
        provider_id: "fake".to_owned(),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SimMode {
    AutoComplete,
    Manual,
}

struct SimulatedExecutor {
    orchestrator: Orchestrator,
    mode: SimMode,
    calls: Mutex<Vec<Effect>>,
}

impl SimulatedExecutor {
    fn new(orchestrator: Orchestrator, mode: SimMode) -> Self {
        Self {
            orchestrator,
            mode,
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<Effect> {
        self.calls.lock().unwrap().clone()
    }
}

impl EffectExecutor for SimulatedExecutor {
    async fn execute(&self, effect: Effect) -> Result<(), EffectError> {
        self.calls.lock().unwrap().push(effect.clone());
        match effect {
            Effect::StartRun { thread_id, run_id } => {
                self.orchestrator
                    .submit_internal(thread_id, Command::RunStarted { run_id })
                    .await
                    .map_err(|err| EffectError::new(err.to_string()))?;
                if self.mode == SimMode::AutoComplete {
                    self.orchestrator
                        .submit_internal(
                            thread_id,
                            Command::ProviderTurnCompleted {
                                run_id,
                                content: format!("Réponse simulée pour {run_id}"),
                                usage: Some(Usage {
                                    input_tokens: 5,
                                    output_tokens: 3,
                                }),
                            },
                        )
                        .await
                        .map_err(|err| EffectError::new(err.to_string()))?;
                }
                Ok(())
            }
            Effect::CaptureCheckpoint { thread_id, run_id } => {
                self.orchestrator
                    .submit_internal(
                        thread_id,
                        Command::CheckpointCaptured {
                            run_id,
                            commit: "abcdef1234567890".to_owned(),
                            git_ref: format!("refs/rucher/checkpoints/{run_id}"),
                        },
                    )
                    .await
                    .map_err(|err| EffectError::new(err.to_string()))?;
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

fn spawn_simulated(
    store: &Store,
    orchestrator: &Orchestrator,
    mode: SimMode,
) -> (
    Arc<SimulatedExecutor>,
    rucher_server::WorkerHandles,
    CancellationToken,
) {
    let executor = Arc::new(SimulatedExecutor::new(orchestrator.clone(), mode));
    let worker = Arc::new(EffectWorker::new(
        store.clone(),
        Arc::clone(&executor),
        WorkerConfig {
            lease_ms: 5_000,
            poll_interval: Duration::from_millis(5),
        },
    ));
    let shutdown = CancellationToken::new();
    let handles = worker.spawn(shutdown.clone());
    (executor, handles, shutdown)
}

async fn wait_for<F>(rx: &mut broadcast::Receiver<Notification>, predicate: F) -> Notification
where
    F: Fn(&Notification) -> bool,
{
    let deadline = tokio::time::sleep(Duration::from_secs(30));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            () = &mut deadline => panic!("timeout en attente d'une notification"),
            result = rx.recv() => match result {
                Ok(notification) if predicate(&notification) => return notification,
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    eprintln!("notifications sautées: {skipped}");
                }
                Err(broadcast::error::RecvError::Closed) => panic!("bus de notifications fermé"),
            }
        }
    }
}

async fn wait_for_run_completed(
    rx: &mut broadcast::Receiver<Notification>,
    predicate: impl Fn(&RunCompleted) -> bool,
) -> RunCompleted {
    let notification = wait_for(rx, |notification| {
        notification.method == NotificationMethod::RunCompleted
            && notification
                .params_as::<RunCompleted>()
                .is_ok_and(|payload| predicate(&payload))
    })
    .await;
    notification.params_as::<RunCompleted>().unwrap()
}

async fn wait_for_run_started(
    rx: &mut broadcast::Receiver<Notification>,
    predicate: impl Fn(&RunStarted) -> bool,
) -> RunStarted {
    let notification = wait_for(rx, |notification| {
        notification.method == NotificationMethod::RunStarted
            && notification
                .params_as::<RunStarted>()
                .is_ok_and(|payload| predicate(&payload))
    })
    .await;
    notification.params_as::<RunStarted>().unwrap()
}

async fn wait_for_detail(
    store: &Store,
    thread_id: ThreadId,
    predicate: impl Fn(&ThreadDetail) -> bool,
) -> ThreadDetail {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let detail = store
            .load_thread_detail(thread_id)
            .await
            .unwrap()
            .expect("thread detail");
        if predicate(&detail) {
            return detail;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timeout en attente de la projection attendue: {detail:?}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn wait_until(deadline_secs: u64, mut predicate: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(deadline_secs);
    while !predicate() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timeout en attente de la condition"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn send_run_completion_and_settlement_flow_through_outbox() {
    let (_dir, store) = temp_store();
    let project = insert_project(&store).await;
    let orchestrator = Orchestrator::start(store.clone()).await.unwrap();
    let mut rx = orchestrator.subscribe();
    let (executor, workers, _shutdown) =
        spawn_simulated(&store, &orchestrator, SimMode::AutoComplete);

    // Création du thread : événement commité + notification thread.updated.
    let created = orchestrator
        .create_thread(config(project.id))
        .await
        .unwrap();
    let thread_id = created.thread_id;
    let updated = wait_for(&mut rx, |notification| {
        notification.method == NotificationMethod::ThreadUpdated
            && notification
                .params_as::<rucher_protocol::ThreadSummary>()
                .is_ok_and(|summary| summary.id == thread_id)
    })
    .await;
    let summary = updated
        .params_as::<rucher_protocol::ThreadSummary>()
        .unwrap();
    assert_eq!(summary.status, ThreadStatus::Idle);
    assert!(!created.queued);

    // Envoi : le worker réclame StartRun, le provider simulé démarre puis termine.
    let sent = orchestrator
        .send_message(thread_id, "Bonjour")
        .await
        .unwrap();
    assert!(!sent.queued);
    let started = wait_for_run_started(&mut rx, |payload| payload.thread.id == thread_id).await;
    let run_id = started.run.id;
    assert_eq!(started.run.status, RunStatus::Running);
    assert_eq!(started.thread.active_run.as_ref().unwrap().id, run_id);

    let completed = wait_for_run_completed(&mut rx, |payload| payload.run.id == run_id).await;
    assert_eq!(completed.run.status, RunStatus::Completed);
    assert!(completed.run.finished_at.is_some());
    assert_eq!(completed.run.usage.unwrap().output_tokens, 3);
    let message = completed.message.expect("message assistant final");
    assert_eq!(message.role, rucher_protocol::MessageRole::Assistant);
    assert!(message.content.starts_with("Réponse simulée"));
    assert_eq!(completed.thread.status, ThreadStatus::Idle);
    assert!(completed.thread.active_run.is_none());

    // Le settlement (checkpoint) est un effet ordonné distinct de la fin du tour.
    wait_for(&mut rx, |notification| {
        notification.method == NotificationMethod::ActivityAppended
            && notification
                .params_as::<rucher_protocol::ActivityEntry>()
                .is_ok_and(|entry| {
                    entry.thread_id == Some(thread_id) && entry.kind == ActivityKind::Checkpoint
                })
    })
    .await;
    let detail = wait_for_detail(&store, thread_id, |detail| {
        !detail.checkpoints.is_empty() && detail.messages.len() == 2
    })
    .await;
    assert_eq!(detail.summary.status, ThreadStatus::Idle);
    assert_eq!(detail.runs.len(), 1);
    assert_eq!(detail.runs[0].status, RunStatus::Completed);
    assert_eq!(detail.messages[0].role, rucher_protocol::MessageRole::User);
    assert_eq!(detail.messages[0].content, "Bonjour");
    assert_eq!(
        detail.messages[1].role,
        rucher_protocol::MessageRole::Assistant
    );
    assert_eq!(detail.checkpoints.len(), 1);
    assert_eq!(detail.checkpoints[0].run_id, run_id);
    assert!(detail.checkpoints[0].git_ref.contains(&run_id.to_string()));
    let calls = executor.calls();
    assert!(
        calls
            .iter()
            .any(|effect| matches!(effect, Effect::StartRun { run_id: id, .. } if *id == run_id))
    );
    assert!(calls.iter().any(
        |effect| matches!(effect, Effect::CaptureCheckpoint { run_id: id, .. } if *id == run_id)
    ));

    // Le run interrompu n'est pas concerné ici : le redémarrage de l'acteur suffit.
    workers.shutdown().await;
    orchestrator.shutdown().await.unwrap();
}

#[tokio::test]
async fn queued_turns_promote_after_completion_and_stop_cancels_everything() {
    let (_dir, store) = temp_store();
    let project = insert_project(&store).await;
    let orchestrator = Orchestrator::start(store.clone()).await.unwrap();
    let mut rx = orchestrator.subscribe();
    let (executor, workers, _shutdown) = spawn_simulated(&store, &orchestrator, SimMode::Manual);
    let thread_id = orchestrator
        .create_thread(config(project.id))
        .await
        .unwrap()
        .thread_id;

    // Premier message : le run démarre (mode manuel : pas de complétion automatique).
    let first = orchestrator
        .send_message(thread_id, "Premier")
        .await
        .unwrap();
    assert!(!first.queued);
    let started = wait_for_run_started(&mut rx, |payload| payload.thread.id == thread_id).await;
    let run1 = started.run.id;

    // Messages suivants pendant le run actif : mis en file, sans effet StartRun.
    let second = orchestrator
        .send_message(thread_id, "Deuxième")
        .await
        .unwrap();
    assert!(second.queued);
    let third = orchestrator
        .send_message(thread_id, "Troisième")
        .await
        .unwrap();
    assert!(third.queued);

    let detail = wait_for_detail(&store, thread_id, |detail| {
        detail.messages.len() == 3 && detail.runs.len() == 3
    })
    .await;
    assert_eq!(detail.summary.active_run.as_ref().unwrap().id, run1);
    assert_eq!(
        detail.runs.iter().map(|run| run.status).collect::<Vec<_>>(),
        vec![RunStatus::Running, RunStatus::Queued, RunStatus::Queued]
    );
    let run2 = detail.runs[1].id;
    let run3 = detail.runs[2].id;
    let states = store.load_thread_states().await.unwrap();
    assert_eq!(states[0].queue.len(), 2);

    // Fin du premier tour : le deuxième run est promu et démarre via l'outbox.
    orchestrator
        .submit_internal(
            thread_id,
            Command::ProviderTurnCompleted {
                run_id: run1,
                content: "Réponse 1".to_owned(),
                usage: None,
            },
        )
        .await
        .unwrap();
    let completed = wait_for_run_completed(&mut rx, |payload| payload.run.id == run1).await;
    assert_eq!(completed.run.status, RunStatus::Completed);
    let started2 = wait_for_run_started(&mut rx, |payload| payload.run.id == run2).await;
    assert_eq!(started2.run.status, RunStatus::Running);
    let detail = wait_for_detail(&store, thread_id, |detail| {
        detail
            .summary
            .active_run
            .as_ref()
            .is_some_and(|run| run.id == run2 && run.status == RunStatus::Running)
    })
    .await;
    assert_eq!(detail.summary.active_run.as_ref().unwrap().id, run2);
    assert_eq!(detail.runs[2].status, RunStatus::Queued);
    wait_until(5, || {
        executor.calls().iter().any(
            |effect| matches!(effect, Effect::CaptureCheckpoint { run_id, .. } if *run_id == run1),
        )
    })
    .await;

    // Stop pendant le run 2 : run 2 et tour en file (run 3) sont annulés.
    orchestrator.stop(thread_id).await.unwrap();
    let cancelled2 = wait_for_run_completed(&mut rx, |payload| payload.run.id == run2).await;
    assert_eq!(cancelled2.run.status, RunStatus::Cancelled);
    let cancelled3 = wait_for_run_completed(&mut rx, |payload| payload.run.id == run3).await;
    assert_eq!(cancelled3.run.status, RunStatus::Cancelled);
    let detail = wait_for_detail(&store, thread_id, |detail| {
        detail.summary.status == ThreadStatus::Idle
            && detail.runs.iter().all(|run| run.status.is_terminal())
    })
    .await;
    assert!(detail.summary.active_run.is_none());
    assert_eq!(
        detail.runs.iter().map(|run| run.status).collect::<Vec<_>>(),
        vec![
            RunStatus::Completed,
            RunStatus::Cancelled,
            RunStatus::Cancelled
        ]
    );
    wait_until(5, || {
        let calls = executor.calls();
        [run2, run3].iter().all(|run_id| {
            calls.iter().any(
                |effect| matches!(effect, Effect::CancelRun { run_id: id, .. } if id == run_id),
            )
        })
    })
    .await;

    // Un nouveau message après Stop redémarre proprement.
    let fourth = orchestrator
        .send_message(thread_id, "Reprise")
        .await
        .unwrap();
    assert!(!fourth.queued);
    let started4 = wait_for_run_started(&mut rx, |payload| {
        payload.thread.id == thread_id
            && payload.run.id != run1
            && payload.run.id != run2
            && payload.run.id != run3
    })
    .await;
    assert_eq!(
        started4.run.id,
        started4.thread.active_run.as_ref().unwrap().id
    );

    workers.shutdown().await;
    orchestrator.shutdown().await.unwrap();
}

#[tokio::test]
async fn restart_interrupts_orphan_run_and_purges_its_pending_effects() {
    let (_dir, store) = temp_store();
    let project = insert_project(&store).await;

    // Première vie : run1 démarre, un second tour est mis en file.
    let first_orchestrator = Orchestrator::start(store.clone()).await.unwrap();
    let thread_id = first_orchestrator
        .create_thread(config(project.id))
        .await
        .unwrap()
        .thread_id;
    let sent = first_orchestrator
        .send_message(thread_id, "Premier")
        .await
        .unwrap();
    assert!(!sent.queued);
    let detail = store.load_thread_detail(thread_id).await.unwrap().unwrap();
    let run1 = detail.summary.active_run.as_ref().unwrap().id;
    first_orchestrator
        .submit_internal(thread_id, Command::RunStarted { run_id: run1 })
        .await
        .unwrap();
    let queued = first_orchestrator
        .send_message(thread_id, "Deuxième")
        .await
        .unwrap();
    assert!(queued.queued);
    let detail = store.load_thread_detail(thread_id).await.unwrap().unwrap();
    let run2 = detail.runs[1].id;
    assert_eq!(detail.summary.active_run.as_ref().unwrap().id, run1);
    assert_eq!(
        detail.summary.active_run.as_ref().unwrap().status,
        RunStatus::Running
    );
    assert_eq!(detail.runs[1].status, RunStatus::Queued);
    first_orchestrator.shutdown().await.unwrap();

    // Redémarrage : run1 devient Interrupted, ses effets en attente sont retirés,
    // run2 est promu et démarre une seule fois.
    let second_orchestrator = Orchestrator::start(store.clone()).await.unwrap();
    let mut rx = second_orchestrator.subscribe();
    let (executor, workers, _shutdown) =
        spawn_simulated(&store, &second_orchestrator, SimMode::Manual);

    let started = wait_for_run_started(&mut rx, |payload| payload.thread.id == thread_id).await;
    assert_eq!(started.run.id, run2);
    assert_eq!(started.run.status, RunStatus::Running);

    let detail = wait_for_detail(&store, thread_id, |detail| {
        detail
            .summary
            .active_run
            .as_ref()
            .is_some_and(|run| run.id == run2 && run.status == RunStatus::Running)
    })
    .await;
    let interrupted = detail.runs.iter().find(|run| run.id == run1).unwrap();
    assert_eq!(interrupted.status, RunStatus::Interrupted);
    assert!(interrupted.finished_at.is_some());
    assert_eq!(
        detail
            .runs
            .iter()
            .find(|run| run.id == run2)
            .unwrap()
            .status,
        RunStatus::Running
    );

    // Une seule exécution de StartRun, et uniquement pour run2 : l'effet de run1
    // n'a pas été rejoué après le crash entre commit et effet.
    let start_calls: Vec<_> = executor
        .calls()
        .into_iter()
        .filter(|effect| matches!(effect, Effect::StartRun { .. }))
        .collect();
    assert_eq!(
        start_calls,
        vec![Effect::StartRun {
            thread_id,
            run_id: run2
        }]
    );

    // Aucun autre effet StartRun en attente.
    assert!(
        store
            .claim_outbox(
                rucher_store::Lane::Provider,
                rucher_server::now_ms() + 60_000,
                1_000
            )
            .await
            .unwrap()
            .is_none()
    );

    workers.shutdown().await;
    second_orchestrator.shutdown().await.unwrap();
}

#[tokio::test]
async fn permission_effect_and_rollback_are_forwarded_to_outbox() {
    let (_dir, store) = temp_store();
    let project = insert_project(&store).await;
    let orchestrator = Orchestrator::start(store.clone()).await.unwrap();
    let mut rx = orchestrator.subscribe();
    let (executor, workers, _shutdown) = spawn_simulated(&store, &orchestrator, SimMode::Manual);
    let thread_id = orchestrator
        .create_thread(config(project.id))
        .await
        .unwrap()
        .thread_id;
    orchestrator.send_message(thread_id, "Lance").await.unwrap();
    let started = wait_for_run_started(&mut rx, |payload| payload.thread.id == thread_id).await;
    let run_id = started.run.id;

    orchestrator
        .submit_internal(
            thread_id,
            Command::ProviderPermissionRequested {
                run_id,
                tool: "shell".to_owned(),
                detail: "cargo test".to_owned(),
                risk: Some("low".to_owned()),
            },
        )
        .await
        .unwrap();
    let notification = wait_for(&mut rx, |notification| {
        notification.method == NotificationMethod::PermissionRequested
    })
    .await;
    let permission = notification
        .params_as::<rucher_protocol::PermissionRequest>()
        .unwrap();
    assert_eq!(permission.thread_id, thread_id);

    orchestrator
        .respond_permission(thread_id, permission.id, PermissionDecision::AllowSession)
        .await
        .unwrap();
    wait_for(&mut rx, |notification| {
        notification.method == NotificationMethod::PermissionResolved
    })
    .await;
    wait_until(5, || {
        executor.calls().iter().any(|effect| matches!(effect, Effect::RespondPermission { permission_id, decision: PermissionDecision::AllowSession, .. } if *permission_id == permission.id))
    })
    .await;

    // Termine le run, capture le checkpoint, puis rollback.
    orchestrator
        .submit_internal(
            thread_id,
            Command::ProviderTurnCompleted {
                run_id,
                content: "Fini".to_owned(),
                usage: None,
            },
        )
        .await
        .unwrap();
    wait_for_run_completed(&mut rx, |payload| payload.run.id == run_id).await;
    let detail = wait_for_detail(&store, thread_id, |detail| {
        detail.summary.status == ThreadStatus::Idle && !detail.checkpoints.is_empty()
    })
    .await;
    let checkpoint_id = detail.checkpoints[0].id;
    orchestrator
        .rollback(thread_id, checkpoint_id, true)
        .await
        .unwrap();
    wait_until(5, || {
        executor.calls().iter().any(|effect| matches!(effect, Effect::Restore { checkpoint_id: Some(id), .. } if *id == checkpoint_id))
    })
    .await;
    wait_for(&mut rx, |notification| {
        notification.method == NotificationMethod::ActivityAppended
            && notification
                .params_as::<rucher_protocol::ActivityEntry>()
                .is_ok_and(|entry| entry.message.contains("Restauration demandée"))
    })
    .await;

    workers.shutdown().await;
    orchestrator.shutdown().await.unwrap();
}
