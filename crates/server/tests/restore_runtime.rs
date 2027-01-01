use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use rucher_core::{Command as DomainCommand, DomainError, Effect, RestoreStrategy, ThreadConfig};
use rucher_protocol::{
    MessageRole, Notification, NotificationMethod, Project, ProjectId, ProviderInfo, RestoreId,
    RunCompleted, RunStatus, RuntimeMode, ThreadId,
};
use rucher_providers::{
    FakeProvider, Provider, ProviderError, ProviderFuture, ProviderRegistry, ProviderSession,
    StartSessionParams,
};
use rucher_server::{
    EffectExecutor, EffectWorker, Orchestrator, OrchestratorError, ProviderRuntime, VcsExecutor,
    WorkerConfig, WorkerHandles,
};
use rucher_store::Store;
use rucher_vcs::Vcs;
use tempfile::TempDir;
use tokio::sync::broadcast;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git spawn");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// Provider fake dont le rollback conversationnel échoue toujours.
struct FailingRollbackProvider {
    inner: Arc<FakeProvider>,
}

impl Provider for FailingRollbackProvider {
    fn info(&self) -> ProviderInfo {
        self.inner.info()
    }

    fn start_session(
        &self,
        params: StartSessionParams,
        events: mpsc::UnboundedSender<rucher_providers::ProviderEvent>,
    ) -> ProviderFuture<'_, Result<Box<dyn ProviderSession>, ProviderError>> {
        self.inner.start_session(params, events)
    }

    fn rollback_conversation(
        &self,
        _thread_id: ThreadId,
        _resume_id: Option<String>,
        _turns: usize,
    ) -> ProviderFuture<'_, Result<(), ProviderError>> {
        Box::pin(async {
            Err(ProviderError::Unavailable(
                "rollback refusé (test)".to_owned(),
            ))
        })
    }
}

/// Provider fake comptant ses rollbacks conversationnels (tests d'idempotence).
struct CountingRollbackProvider {
    inner: Arc<FakeProvider>,
    calls: Arc<AtomicUsize>,
}

impl Provider for CountingRollbackProvider {
    fn info(&self) -> ProviderInfo {
        self.inner.info()
    }

    fn start_session(
        &self,
        params: StartSessionParams,
        events: mpsc::UnboundedSender<rucher_providers::ProviderEvent>,
    ) -> ProviderFuture<'_, Result<Box<dyn ProviderSession>, ProviderError>> {
        self.inner.start_session(params, events)
    }

    fn rollback_conversation(
        &self,
        _thread_id: ThreadId,
        _resume_id: Option<String>,
        _turns: usize,
    ) -> ProviderFuture<'_, Result<(), ProviderError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
}

struct Harness {
    _repo: TempDir,
    _data: TempDir,
    store: Store,
    orchestrator: Orchestrator,
    _vcs: Arc<Vcs>,
    _project: Project,
    thread_id: ThreadId,
    wt: PathBuf,
    vcs_executor: Arc<VcsExecutor>,
    _shutdown: CancellationToken,
    handles: Vec<WorkerHandles>,
}

async fn wait_completed(rx: &mut broadcast::Receiver<Notification>) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let timeout = tokio::time::sleep_until(deadline);
        tokio::select! {
            () = timeout => panic!("timeout run.completed"),
            result = rx.recv() => match result {
                Ok(notification)
                    if notification.method == NotificationMethod::RunCompleted
                        && notification.params_as::<RunCompleted>().is_ok_and(|p| p.run.status == RunStatus::Completed) =>
                {
                    return;
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => panic!("bus fermé"),
            },
        }
    }
}

async fn wait_checkpoints(store: &Store, thread_id: ThreadId, count: usize) -> Vec<String> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let detail = store.load_thread_detail(thread_id).await.unwrap().unwrap();
        if detail.checkpoints.len() >= count {
            return detail
                .checkpoints
                .iter()
                .map(|checkpoint| checkpoint.id.to_string())
                .collect();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "checkpoints insuffisants: {}",
            detail.checkpoints.len()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn setup(registry: Arc<ProviderRegistry>) -> (Harness, broadcast::Receiver<Notification>) {
    let repo = TempDir::new().unwrap();
    let data = TempDir::new().unwrap();
    git(repo.path(), &["init", "-q"]);
    git(
        repo.path(),
        &["config", "user.email", "rucher@example.test"],
    );
    git(repo.path(), &["config", "user.name", "Rucher Test"]);
    git(repo.path(), &["config", "core.autocrlf", "false"]);
    std::fs::write(repo.path().join("README.md"), "initial\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-q", "-m", "init"]);

    let vcs = Arc::new(Vcs::new(data.path().join("worktrees")));
    let root = vcs.resolve_project_root(repo.path()).await.unwrap();
    let project = Project {
        id: ProjectId::new(),
        name: "demo".to_owned(),
        path: root.to_string_lossy().into_owned(),
        created_at: 1,
        is_git: true,
    };
    let store = Store::open(data.path().join("rucher.db")).unwrap();
    store.insert_project(project.clone()).await.unwrap();

    let thread_id = ThreadId::new();
    let worktree = vcs.create_worktree(&project, thread_id).await.unwrap();
    let wt = Path::new(&worktree.path).to_path_buf();
    vcs.capture_baseline(&wt, thread_id).await.unwrap();

    let orchestrator = Orchestrator::start(store.clone()).await.unwrap();
    let mut rx = orchestrator.subscribe();
    orchestrator
        .create_thread_with_id(
            thread_id,
            ThreadConfig {
                project_id: project.id,
                title: "Restore".to_owned(),
                provider_id: "fake".to_owned(),
                model_id: "fake-fast".to_owned(),
                model_variant: None,
                agent_id: None,
                runtime_mode: RuntimeMode::Auto,
                worktree: Some(worktree),
                conversation_rollback: true,
            },
        )
        .await
        .unwrap();

    let provider_runtime = Arc::new(ProviderRuntime::new(
        registry.clone(),
        orchestrator.clone(),
        store.clone(),
    ));
    let vcs_executor = Arc::new(
        VcsExecutor::new(Arc::clone(&vcs), orchestrator.clone(), store.clone())
            .with_registry(registry),
    );
    let shutdown = CancellationToken::new();
    let config = WorkerConfig {
        lease_ms: 5_000,
        poll_interval: Duration::from_millis(5),
    };
    let provider_worker = Arc::new(EffectWorker::new(
        store.clone(),
        provider_runtime,
        config.clone(),
    ));
    let vcs_worker = Arc::new(EffectWorker::new(
        store.clone(),
        vcs_executor.clone(),
        config,
    ));
    let handles = vec![
        provider_worker.spawn_for(&[rucher_store::Lane::Provider], shutdown.clone()),
        vcs_worker.spawn_for(&[rucher_store::Lane::Vcs], shutdown.clone()),
    ];
    // Purge les notifications de création éventuelles.
    let _ = rx.try_recv();

    (
        Harness {
            _repo: repo,
            _data: data,
            store,
            orchestrator,
            _vcs: vcs,
            _project: project,
            thread_id,
            wt,
            vcs_executor,
            _shutdown: shutdown,
            handles,
        },
        rx,
    )
}

async fn run_turn(h: &Harness, rx: &mut broadcast::Receiver<Notification>, file: &str, msg: &str) {
    std::fs::write(h.wt.join("README.md"), file).unwrap();
    h.orchestrator.send_message(h.thread_id, msg).await.unwrap();
    wait_completed(rx).await;
}

#[tokio::test]
async fn provider_failure_leaves_files_and_messages_intact() {
    let mut registry = ProviderRegistry::new();
    registry.register(Arc::new(FailingRollbackProvider {
        inner: Arc::new(FakeProvider::echo()),
    }));
    let (h, mut rx) = setup(Arc::new(registry)).await;
    run_turn(&h, &mut rx, "version 1\n", "premier").await;
    let checkpoints = wait_checkpoints(&h.store, h.thread_id, 1).await;
    run_turn(&h, &mut rx, "version 2\n", "second").await;
    wait_checkpoints(&h.store, h.thread_id, 2).await;
    let checkpoint1: rucher_protocol::CheckpointId = checkpoints[0].parse().unwrap();

    std::fs::write(h.wt.join("README.md"), "hors tour\n").unwrap();
    let err = h
        .orchestrator
        .restore_checkpoint_wait(h.thread_id, checkpoint1, true, false)
        .await
        .unwrap_err();
    assert!(
        matches!(err, OrchestratorError::RestoreFailed(_)),
        "échec provider attendu: {err:?}"
    );
    // Fichiers et messages intacts, état domaine soldé sans troncature.
    assert_eq!(
        std::fs::read_to_string(h.wt.join("README.md")).unwrap(),
        "hors tour\n"
    );
    let detail = h
        .store
        .load_thread_detail(h.thread_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(detail.messages.len(), 4);
    assert_eq!(detail.runs.len(), 2);
    assert_eq!(detail.checkpoints.len(), 2);
    // Un snapshot de sécurité a été pris avant l'échec provider.
    let safety_refs = git(
        &h.wt,
        &[
            "for-each-ref",
            "--format=%(refname)",
            &format!("refs/rucher/safety/{}/", h.thread_id),
        ],
    );
    assert!(!safety_refs.is_empty(), "ref safety attendue");

    for handle in h.handles {
        handle.shutdown().await;
    }
    h.orchestrator.shutdown().await.unwrap();
}

#[tokio::test]
async fn send_during_pending_restore_is_refused_then_handoff_truncates() {
    let registry = Arc::new(ProviderRegistry::with_fake_echo());
    let (mut h, mut rx) = setup(registry).await;
    run_turn(&h, &mut rx, "version 1\n", "premier").await;
    let checkpoints = wait_checkpoints(&h.store, h.thread_id, 1).await;
    run_turn(&h, &mut rx, "version 2\n", "second").await;
    wait_checkpoints(&h.store, h.thread_id, 2).await;
    let checkpoint1: rucher_protocol::CheckpointId = checkpoints[0].parse().unwrap();

    // Session provider à invalider par le Handoff.
    let session_key = format!("provider_session:{}", h.thread_id);
    h.store
        .set_meta(session_key.clone(), "{}".to_owned())
        .await
        .unwrap();

    // Arrêt des workers VCS : la restauration soumise reste pending.
    let handles = std::mem::take(&mut h.handles);
    for handle in handles {
        handle.shutdown().await;
    }
    h.orchestrator
        .submit(
            Some(h.thread_id),
            DomainCommand::RestoreCheckpoint {
                restore_id: RestoreId::new(),
                checkpoint_id: checkpoint1,
                conversation_rollback: false,
                agent_delegates: false,
            },
        )
        .await
        .unwrap();

    // Envoi pendant la restauration : refusé.
    let err = h
        .orchestrator
        .send_message(h.thread_id, "pendant restore")
        .await
        .unwrap_err();
    assert!(
        matches!(err, OrchestratorError::Domain(DomainError::ThreadBusy)),
        "ThreadBusy attendu: {err:?}"
    );
    let detail = h
        .store
        .load_thread_detail(h.thread_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        detail.messages.len(),
        4,
        "rien n'est tronqué avant exécution"
    );

    // Reprise du worker VCS : exécution jusqu'à troncature.
    std::fs::write(h.wt.join("README.md"), "version 2\n").unwrap();
    let worker = Arc::new(EffectWorker::new(
        h.store.clone(),
        h.vcs_executor.clone(),
        WorkerConfig {
            lease_ms: 5_000,
            poll_interval: Duration::from_millis(5),
        },
    ));
    let provider_worker = Arc::new(EffectWorker::new(
        h.store.clone(),
        Arc::new(ProviderRuntime::new(
            Arc::new(ProviderRegistry::with_fake_echo()),
            h.orchestrator.clone(),
            h.store.clone(),
        )),
        WorkerConfig {
            lease_ms: 5_000,
            poll_interval: Duration::from_millis(5),
        },
    ));
    let handles = vec![
        provider_worker.spawn_for(&[rucher_store::Lane::Provider], CancellationToken::new()),
        worker.spawn_for(&[rucher_store::Lane::Vcs], CancellationToken::new()),
    ];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let detail = h
            .store
            .load_thread_detail(h.thread_id)
            .await
            .unwrap()
            .unwrap();
        if detail.messages.len() == 2 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "troncature non appliquée"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let detail = h
        .store
        .load_thread_detail(h.thread_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(detail.runs.len(), 1);
    assert_eq!(
        std::fs::read_to_string(h.wt.join("README.md")).unwrap(),
        "version 1\n",
        "fichiers restaurés au checkpoint 1"
    );
    assert!(
        h.store.get_meta(session_key).await.unwrap().is_none(),
        "session provider invalidée (Handoff) dans la transaction de troncature"
    );

    for handle in handles {
        handle.shutdown().await;
    }
    h.orchestrator.shutdown().await.unwrap();
}

fn counting_registry(calls: Arc<AtomicUsize>) -> Arc<ProviderRegistry> {
    let mut registry = ProviderRegistry::new();
    registry.register(Arc::new(CountingRollbackProvider {
        inner: Arc::new(FakeProvider::echo()),
        calls,
    }));
    Arc::new(registry)
}

#[tokio::test]
async fn restore_retry_after_completion_is_noop_and_rolls_back_once() {
    let calls = Arc::new(AtomicUsize::new(0));
    let (h, mut rx) = setup(counting_registry(Arc::clone(&calls))).await;
    run_turn(&h, &mut rx, "version 1\n", "premier").await;
    let checkpoints = wait_checkpoints(&h.store, h.thread_id, 1).await;
    run_turn(&h, &mut rx, "version 2\n", "second").await;
    wait_checkpoints(&h.store, h.thread_id, 2).await;
    let checkpoint1: rucher_protocol::CheckpointId = checkpoints[0].parse().unwrap();
    let detail = h
        .store
        .load_thread_detail(h.thread_id)
        .await
        .unwrap()
        .unwrap();
    let run2 = detail.runs[1].id;

    let restore_id = RestoreId::new();
    h.orchestrator
        .submit(
            Some(h.thread_id),
            DomainCommand::RestoreCheckpoint {
                restore_id,
                checkpoint_id: checkpoint1,
                conversation_rollback: true,
                agent_delegates: false,
            },
        )
        .await
        .unwrap();
    // Attendre la troncature par le worker.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let detail = h
            .store
            .load_thread_detail(h.thread_id)
            .await
            .unwrap()
            .unwrap();
        if detail.messages.len() == 2 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "troncature non appliquée"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "rollback natif appliqué une fois"
    );

    // Retry outbox simulé : la ré-exécution du même effet est acquittée
    // sans mutation (pas de second rollback, fichiers intacts).
    h.vcs_executor
        .execute(Effect::Restore {
            thread_id: h.thread_id,
            restore_id,
            checkpoint_id: Some(checkpoint1),
            run_ids: vec![run2],
            strategy: RestoreStrategy::Native,
            restore_files: true,
        })
        .await
        .unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "pas de double rollback au retry"
    );
    assert_eq!(
        std::fs::read_to_string(h.wt.join("README.md")).unwrap(),
        "version 1\n"
    );
    let detail = h
        .store
        .load_thread_detail(h.thread_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(detail.messages.len(), 2);
    assert!(detail.summary.pending_restore.is_none());

    for handle in h.handles {
        handle.shutdown().await;
    }
    h.orchestrator.shutdown().await.unwrap();
}

#[tokio::test]
async fn git_failure_after_native_rollback_restores_safety_and_invalidates_session() {
    let calls = Arc::new(AtomicUsize::new(0));
    let (h, mut rx) = setup(counting_registry(Arc::clone(&calls))).await;
    run_turn(&h, &mut rx, "version 1\n", "premier").await;
    let checkpoints = wait_checkpoints(&h.store, h.thread_id, 1).await;
    run_turn(&h, &mut rx, "version 2\n", "second").await;
    wait_checkpoints(&h.store, h.thread_id, 2).await;
    let checkpoint1: rucher_protocol::CheckpointId = checkpoints[0].parse().unwrap();
    let detail = h
        .store
        .load_thread_detail(h.thread_id)
        .await
        .unwrap()
        .unwrap();
    let target_commit = detail.checkpoints[0].commit.clone();

    std::fs::write(h.wt.join("README.md"), "avant-restore\n").unwrap();
    let session_key = format!("provider_session:{}", h.thread_id);
    h.store
        .set_meta(session_key.clone(), "{}".to_owned())
        .await
        .unwrap();

    // Rendre le commit cible illisible pour la restauration Git (objet
    // loose supprimé), APRÈS le rollback natif dans le flux de l'exécuteur.
    let common = git(&h.wt, &["rev-parse", "--git-common-dir"]);
    let common_path = Path::new(&common);
    let common_abs = if common_path.is_absolute() {
        common_path.to_path_buf()
    } else {
        h.wt.join(common_path)
    };
    let object = common_abs
        .join("objects")
        .join(&target_commit[..2])
        .join(&target_commit[2..]);
    assert!(
        object.exists(),
        "objet loose du checkpoint introuvable: {object:?}"
    );
    std::fs::remove_file(&object).unwrap();

    let err = h
        .orchestrator
        .restore_checkpoint_wait(h.thread_id, checkpoint1, true, false)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, OrchestratorError::RestoreFailed(msg) if msg.contains("restauration Git")),
        "échec Git attendu: {err:?}"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "rollback natif appliqué avant l'échec Git"
    );
    // Compensation : arbre de sécurité restauré, session invalidée, domaine intact.
    assert_eq!(
        std::fs::read_to_string(h.wt.join("README.md")).unwrap(),
        "avant-restore\n",
        "la safety est restaurée après l'échec Git"
    );
    assert!(
        h.store.get_meta(session_key).await.unwrap().is_none(),
        "session provider invalidée (le rollback natif a déjà tronqué la conversation)"
    );
    let detail = h
        .store
        .load_thread_detail(h.thread_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(detail.messages.len(), 4);
    assert_eq!(detail.runs.len(), 2);
    assert!(detail.summary.pending_restore.is_none());

    for handle in h.handles {
        handle.shutdown().await;
    }
    h.orchestrator.shutdown().await.unwrap();
}

#[tokio::test]
async fn conversation_only_rewind_succeeds_without_worktree() {
    let registry = Arc::new(ProviderRegistry::with_fake_echo());
    let (h, mut rx) = setup(registry).await;
    run_turn(&h, &mut rx, "version 1\n", "premier").await;
    run_turn(&h, &mut rx, "version 2\n", "second").await;
    wait_checkpoints(&h.store, h.thread_id, 2).await;
    let detail = h
        .store
        .load_thread_detail(h.thread_id)
        .await
        .unwrap()
        .unwrap();
    let second_user = detail
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::User)
        .nth(1)
        .unwrap()
        .id;

    // Worktree absent pendant le rewind purement conversationnel.
    let moved = h.wt.parent().unwrap().join("moved-away");
    std::fs::rename(&h.wt, &moved).unwrap();
    let result = h
        .orchestrator
        .restore_to_message_wait(rucher_server::RestoreToMessageWaitParams {
            thread_id: h.thread_id,
            from_message_id: second_user,
            conversation_rollback: false,
            agent_delegates: false,
            restore_files: false,
        })
        .await;
    std::fs::rename(&moved, &h.wt).unwrap();
    result.unwrap();

    let detail = h
        .store
        .load_thread_detail(h.thread_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(detail.messages.len(), 2);
    assert_eq!(detail.runs.len(), 1);

    for handle in h.handles {
        handle.shutdown().await;
    }
    h.orchestrator.shutdown().await.unwrap();
}

#[tokio::test]
async fn restart_recovers_pending_restore_from_safety_snapshot() {
    let registry = Arc::new(ProviderRegistry::with_fake_echo());
    let (mut h, mut rx) = setup(registry).await;
    run_turn(&h, &mut rx, "version 1\n", "premier").await;
    let checkpoints = wait_checkpoints(&h.store, h.thread_id, 1).await;
    run_turn(&h, &mut rx, "version 2\n", "second").await;
    wait_checkpoints(&h.store, h.thread_id, 2).await;
    let checkpoint1: rucher_protocol::CheckpointId = checkpoints[0].parse().unwrap();

    // Workers arrêtés : la restauration soumise reste pending.
    let handles = std::mem::take(&mut h.handles);
    for handle in handles {
        handle.shutdown().await;
    }
    let restore_id = RestoreId::new();
    h.orchestrator
        .submit(
            Some(h.thread_id),
            DomainCommand::RestoreCheckpoint {
                restore_id,
                checkpoint_id: checkpoint1,
                conversation_rollback: false,
                agent_delegates: false,
            },
        )
        .await
        .unwrap();
    let detail = h
        .store
        .load_thread_detail(h.thread_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(detail.summary.pending_restore, Some(restore_id));

    // Crash simulé après capture de la safety et restauration Git du disque,
    // avant le commit de la troncature.
    std::fs::write(h.wt.join("README.md"), "avant-restore\n").unwrap();
    let _safety = h
        ._vcs
        .capture_safety(&h.wt, h.thread_id, restore_id)
        .await
        .unwrap();
    std::fs::write(h.wt.join("README.md"), "version 1\n").unwrap();
    let session_key = format!("provider_session:{}", h.thread_id);
    h.store
        .set_meta(session_key.clone(), "{}".to_owned())
        .await
        .unwrap();
    h.orchestrator.shutdown().await.unwrap();

    // Redémarrage : recovery restaure la safety, invalide la session, lève
    // le pending et laisse le domaine intact.
    let restarted = Orchestrator::start(h.store.clone()).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(h.wt.join("README.md")).unwrap(),
        "avant-restore\n",
        "le disque est remis cohérent avec le domaine intact"
    );
    assert!(h.store.get_meta(session_key).await.unwrap().is_none());
    let detail = h
        .store
        .load_thread_detail(h.thread_id)
        .await
        .unwrap()
        .unwrap();
    assert!(detail.summary.pending_restore.is_none());
    assert_eq!(detail.messages.len(), 4);
    assert_eq!(detail.runs.len(), 2);

    // Le thread n'est plus bloqué.
    restarted
        .send_message(h.thread_id, "après crash")
        .await
        .unwrap();
    restarted.shutdown().await.unwrap();
}
