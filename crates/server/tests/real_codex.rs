use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use rucher_core::ThreadConfig;
use rucher_protocol::{
    NotificationMethod, PermissionDecision, PermissionRequest, Project, ProjectId, RunCompleted,
    RunStatus, RuntimeMode, ThreadDetail, ThreadId,
};
use rucher_providers::{CodexProvider, Provider as _, ProviderRegistry};
use rucher_server::{EffectWorker, Orchestrator, ProviderRuntime, VcsExecutor, WorkerConfig};
use rucher_store::Store;
use rucher_vcs::Vcs;
use tempfile::TempDir;

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

#[tokio::test]
#[ignore = "lance réellement Codex via Rucher (ChatGPT connecté requis)"]
async fn real_codex_run_creates_file_captures_checkpoint_and_commits() {
    let Ok(command) = std::env::var("RUCHER_TEST_CODEX_COMMAND") else {
        eprintln!("RUCHER_TEST_CODEX_COMMAND non défini : test ignoré");
        return;
    };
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
        name: "real".to_owned(),
        path: root.to_string_lossy().into_owned(),
        created_at: 1,
        is_git: true,
    };
    let store = Store::open(data.path().join("rucher.db")).unwrap();
    store.insert_project(project.clone()).await.unwrap();

    let provider = CodexProvider::new(command, vec!["app-server".to_owned()]);
    assert!(provider.info().available, "{:?}", provider.info().detail);
    let mut registry = ProviderRegistry::new();
    registry.register(Arc::new(provider));
    let registry = Arc::new(registry);

    let thread_id = ThreadId::new();
    let worktree = vcs.create_worktree(&project, thread_id).await.unwrap();
    let wt = Path::new(&worktree.path).to_path_buf();
    let head_before = git(&wt, &["rev-parse", "HEAD"]);

    let orchestrator = Orchestrator::start(store.clone()).await.unwrap();
    let mut rx = orchestrator.subscribe();
    let provider_runtime = Arc::new(ProviderRuntime::new(
        registry.clone(),
        orchestrator.clone(),
        store.clone(),
    ));
    let vcs_executor = Arc::new(
        VcsExecutor::new(vcs.clone(), orchestrator.clone(), store.clone())
            .with_registry(registry.clone()),
    );
    let provider_worker = Arc::new(EffectWorker::new(
        store.clone(),
        provider_runtime,
        WorkerConfig {
            lease_ms: 10_000,
            poll_interval: Duration::from_millis(10),
        },
    ));
    let vcs_worker = Arc::new(EffectWorker::new(
        store.clone(),
        vcs_executor,
        WorkerConfig {
            lease_ms: 10_000,
            poll_interval: Duration::from_millis(10),
        },
    ));
    let provider_handles =
        provider_worker.spawn_for(&[rucher_store::Lane::Provider], Default::default());
    let vcs_handles = vcs_worker.spawn_for(&[rucher_store::Lane::Vcs], Default::default());

    orchestrator
        .create_thread_with_id(
            thread_id,
            ThreadConfig {
                project_id: project.id,
                title: "Test réel Codex".to_owned(),
                provider_id: "codex".to_owned(),
                model_id: "codex-default".to_owned(),
                model_variant: None,
                agent_id: None,
                runtime_mode: RuntimeMode::FullAccess,
                worktree: Some(worktree.clone()),
                conversation_rollback: true,
            },
        )
        .await
        .unwrap();
    orchestrator
        .send_message(
            thread_id,
            "Dans le répertoire courant, crée le fichier real_rucher.txt contenant exactement OK \
             avec une commande PowerShell, puis réponds DONE.",
        )
        .await
        .unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(240);
    let completed = loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remaining.is_zero(), "timeout run Codex réel");
        let notification = tokio::time::timeout(remaining, rx.recv())
            .await
            .expect("timeout notification")
            .unwrap();
        match notification.method {
            NotificationMethod::PermissionRequested => {
                let permission = notification.params_as::<PermissionRequest>().unwrap();
                eprintln!(
                    "permission demandée: {} {}",
                    permission.tool, permission.detail
                );
                orchestrator
                    .respond_permission(thread_id, permission.id, PermissionDecision::AllowOnce)
                    .await
                    .unwrap();
            }
            NotificationMethod::RunCompleted => {
                let payload: RunCompleted = notification.params_as().unwrap();
                eprintln!(
                    "run completed: {:?} {:?}",
                    payload.run.status, payload.run.error
                );
                if payload.run.status.is_terminal() {
                    break payload;
                }
            }
            _ => {}
        }
    };
    assert_eq!(
        completed.run.status,
        RunStatus::Completed,
        "run échoué: {:?}",
        completed.run.error
    );
    let message = completed.message.expect("message assistant");
    eprintln!("réponse Codex: {}", message.content);
    assert!(message.content.to_uppercase().contains("DONE"));

    // Le fichier a réellement été créé sur le PC dans le worktree.
    let created = wt.join("real_rucher.txt");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if created.exists() {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "fichier non créé");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(std::fs::read_to_string(&created).unwrap().trim(), "OK");

    // Le checkpoint est capturé par l'effet VCS ordonné après le run.
    let detail: ThreadDetail = loop {
        let detail = store.load_thread_detail(thread_id).await.unwrap().unwrap();
        if !detail.checkpoints.is_empty() {
            break detail;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "checkpoint non capturé"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let checkpoint = &detail.checkpoints[0];
    assert_eq!(git(&wt, &["rev-parse", "HEAD"]), head_before);
    assert_eq!(
        git(
            &wt,
            &["show", &format!("{}:real_rucher.txt", checkpoint.commit)]
        ),
        "OK"
    );
    assert_eq!(
        git(&wt, &["rev-parse", &checkpoint.git_ref]),
        checkpoint.commit
    );

    // Commit via la couche VCS (comme le ferait thread.commit).
    let committed = vcs
        .commit_all(&wt, "test: sortie réelle Codex")
        .await
        .unwrap();
    assert_eq!(committed.commit.len(), 40);
    assert!(vcs.diff(&wt).await.unwrap().files.is_empty());

    provider_handles.shutdown().await;
    vcs_handles.shutdown().await;
    orchestrator.shutdown().await.unwrap();
    vcs.remove_worktree(&project, thread_id, true)
        .await
        .unwrap();
}
