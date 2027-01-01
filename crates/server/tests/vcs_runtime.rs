use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use rucher_core::ThreadConfig;
use rucher_protocol::{
    Notification, NotificationMethod, Project, ProjectId, RunCompleted, RunStatus, RuntimeMode,
    ThreadId, ThreadStatus,
};
use rucher_providers::{FakeScenario, FakeStep, FakeTurn, ProviderRegistry};
use rucher_server::{EffectWorker, Orchestrator, ProviderRuntime, VcsExecutor, WorkerConfig};
use rucher_store::Store;
use rucher_vcs::Vcs;
use tempfile::TempDir;
use tokio::sync::broadcast;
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

async fn wait_for<F>(rx: &mut broadcast::Receiver<Notification>, predicate: F) -> Notification
where
    F: Fn(&Notification) -> bool,
{
    let deadline = tokio::time::sleep(Duration::from_secs(30));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            () = &mut deadline => panic!("timeout notification"),
            result = rx.recv() => match result {
                Ok(notification) if predicate(&notification) => return notification,
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => panic!("bus fermé"),
            }
        }
    }
}

#[tokio::test]
async fn fake_run_captures_checkpoint_on_hidden_git_ref() {
    checkpoint_scenario(true).await;
}

#[tokio::test]
async fn fake_run_without_worktree_captures_checkpoint_on_project_repo() {
    checkpoint_scenario(false).await;
}

async fn checkpoint_scenario(use_worktree: bool) {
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
    // Sans worktree : l'arbre de travail est le dépôt projet lui-même, avec
    // une baseline capturée dessus (comme `thread.create` côté HTTP).
    let (worktree, wt) = if use_worktree {
        let created = vcs.create_worktree(&project, thread_id).await.unwrap();
        let wt = Path::new(&created.path).to_path_buf();
        (Some(created), wt)
    } else {
        vcs.capture_baseline(&root, thread_id).await.unwrap();
        (None, root.clone())
    };
    let head_before = git(&wt, &["rev-parse", "HEAD"]);

    let registry = Arc::new(ProviderRegistry::with_fake(FakeScenario {
        turns: vec![FakeTurn {
            steps: vec![
                FakeStep::TextDelta {
                    text: "modifié".to_owned(),
                    delay_ms: 0,
                },
                FakeStep::Complete {
                    usage: None,
                    delay_ms: 0,
                },
            ],
        }],
    }));
    let orchestrator = Orchestrator::start(store.clone()).await.unwrap();
    let mut rx = orchestrator.subscribe();
    let provider_runtime = Arc::new(ProviderRuntime::new(
        registry.clone(),
        orchestrator.clone(),
        store.clone(),
    ));
    let vcs_executor = Arc::new(
        VcsExecutor::new(Arc::clone(&vcs), orchestrator.clone(), store.clone())
            .with_registry(registry.clone()),
    );
    let shutdown = CancellationToken::new();
    let provider_worker = Arc::new(EffectWorker::new(
        store.clone(),
        provider_runtime,
        WorkerConfig {
            lease_ms: 5_000,
            poll_interval: Duration::from_millis(5),
        },
    ));
    let vcs_worker = Arc::new(EffectWorker::new(
        store.clone(),
        vcs_executor,
        WorkerConfig {
            lease_ms: 5_000,
            poll_interval: Duration::from_millis(5),
        },
    ));
    let provider_handles =
        provider_worker.spawn_for(&[rucher_store::Lane::Provider], shutdown.clone());
    let vcs_handles = vcs_worker.spawn_for(&[rucher_store::Lane::Vcs], shutdown.clone());

    orchestrator
        .create_thread_with_id(
            thread_id,
            ThreadConfig {
                project_id: project.id,
                title: "Checkpoint".to_owned(),
                provider_id: "fake".to_owned(),
                model_id: "fake-fast".to_owned(),
                model_variant: None,
                agent_id: None,
                runtime_mode: RuntimeMode::Auto,
                worktree: worktree.clone(),
                conversation_rollback: true,
            },
        )
        .await
        .unwrap();

    // Le provider fake ne touche pas aux fichiers : on modifie l'arbre de
    // travail nous-mêmes pour vérifier que le snapshot contient bien son état.
    std::fs::write(wt.join("README.md"), "modified before checkpoint\n").unwrap();
    orchestrator.send_message(thread_id, "Go").await.unwrap();
    wait_for(&mut rx, |notification| {
        notification.method == NotificationMethod::RunCompleted
            && notification
                .params_as::<RunCompleted>()
                .is_ok_and(|payload| payload.run.status == RunStatus::Completed)
    })
    .await;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let detail = loop {
        let detail = store.load_thread_detail(thread_id).await.unwrap().unwrap();
        if !detail.checkpoints.is_empty() {
            break detail;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "checkpoint non capturé"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    let checkpoint = &detail.checkpoints[0];
    let run_id = detail.runs[0].id;
    assert_eq!(
        checkpoint.git_ref,
        format!("refs/rucher/checkpoints/{thread_id}/{run_id}")
    );
    assert_eq!(
        git(&wt, &["rev-parse", "HEAD"]),
        head_before,
        "la branche ne bouge pas"
    );
    assert_eq!(
        git(&wt, &["rev-parse", &checkpoint.git_ref]),
        checkpoint.commit
    );
    let snapshot = git(&wt, &["show", &format!("{}:README.md", checkpoint.commit)]);
    assert_eq!(snapshot, "modified before checkpoint");
    assert_eq!(detail.summary.status, ThreadStatus::Idle);

    // Rollback : on modifie encore, puis on restaure le checkpoint.
    std::fs::write(wt.join("README.md"), "after\n").unwrap();
    let stored = store.load_thread_detail(thread_id).await.unwrap().unwrap();
    assert_eq!(stored.checkpoints[0].id, detail.checkpoints[0].id);
    // L'effet Rollback passe par la voie VCS.
    orchestrator
        .rollback(thread_id, checkpoint.id, true)
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        // `git restore` remplace le fichier : une lecture concurrente peut
        // brièvement renvoyer NotFound pendant la restauration.
        if std::fs::read_to_string(wt.join("README.md"))
            .map(|content| content.trim() == "modified before checkpoint")
            .unwrap_or(false)
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "rollback non appliqué"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    provider_handles.shutdown().await;
    vcs_handles.shutdown().await;
    orchestrator.shutdown().await.unwrap();
    if worktree.is_some() {
        vcs.remove_worktree(&project, thread_id, true)
            .await
            .unwrap();
    }
}
