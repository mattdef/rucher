use std::sync::Arc;
use std::time::Duration;

use rucher_core::ThreadConfig;
use rucher_protocol::{
    NotificationMethod, PermissionDecision, PermissionRequest, Project, ProjectId, RunCompleted,
    RunStatus, RuntimeMode, ThreadId,
};
use rucher_providers::{AcpProvider, Provider as _, ProviderRegistry, resolve_opencode_command};
use rucher_server::{EffectWorker, Orchestrator, ProviderRuntime, WorkerConfig};
use rucher_store::Store;
use tempfile::TempDir;

#[tokio::test]
#[ignore = "lance réellement OpenCode via Rucher (opencode installé/authentifié requis)"]
async fn real_opencode_run_uses_selected_project_and_model() {
    let program = match std::env::var("RUCHER_TEST_OPENCODE_COMMAND") {
        Ok(command) if !command.trim().is_empty() && !command.eq_ignore_ascii_case("auto") => {
            command
        }
        _ => {
            resolve_opencode_command(None)
                .expect("opencode introuvable")
                .program
        }
    };
    let provider = AcpProvider::opencode(program, vec!["acp".to_owned()]);
    assert!(
        provider.info().available,
        "opencode indisponible: {:?}",
        provider.info().detail
    );

    // Répertoire de projet local réel (non Git) : c'est lui qui doit être utilisé
    // comme cwd pour le catalogue puis pour la session OpenCode.
    let project_dir = TempDir::new().unwrap();
    let data = TempDir::new().unwrap();
    let canonical_project = std::fs::canonicalize(project_dir.path()).unwrap();
    let project = Project {
        id: ProjectId::new(),
        name: "real-opencode".to_owned(),
        path: canonical_project.to_string_lossy().into_owned(),
        created_at: 1,
        is_git: false,
    };
    let store = Store::open(data.path().join("rucher.db")).unwrap();
    store.insert_project(project.clone()).await.unwrap();

    let models = provider.list_models(&canonical_project).await.unwrap();
    assert!(
        models.len() > 1,
        "catalogue statique uniquement: {models:?}"
    );
    assert_eq!(models[0].id, "opencode-default");
    let selected = models
        .iter()
        .find(|model| model.id != "opencode-default" && !model.variants.is_empty())
        .expect("aucun modèle OpenCode avec variants");

    let mut registry = ProviderRegistry::new();
    registry.register(Arc::new(provider));
    let registry = Arc::new(registry);

    let orchestrator = Orchestrator::start(store.clone()).await.unwrap();
    let mut rx = orchestrator.subscribe();
    let provider_runtime = Arc::new(ProviderRuntime::new(
        registry.clone(),
        orchestrator.clone(),
        store.clone(),
    ));
    let provider_worker = Arc::new(EffectWorker::new(
        store.clone(),
        provider_runtime,
        WorkerConfig {
            lease_ms: 10_000,
            poll_interval: Duration::from_millis(10),
        },
    ));
    let provider_handles =
        provider_worker.spawn_for(&[rucher_store::Lane::Provider], Default::default());

    let thread_id = ThreadId::new();
    orchestrator
        .create_thread_with_id(
            thread_id,
            ThreadConfig {
                project_id: project.id,
                title: "Test réel OpenCode".to_owned(),
                provider_id: "opencode".to_owned(),
                model_id: selected.id.clone(),
                model_variant: Some(selected.variants[0].id.clone()),
                agent_id: None,
                runtime_mode: RuntimeMode::Auto,
                worktree: None,
                conversation_rollback: false,
            },
        )
        .await
        .unwrap();
    orchestrator
        .send_message(thread_id, "Réponds uniquement par le mot OK.")
        .await
        .unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
    let completed = loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remaining.is_zero(), "timeout run OpenCode réel");
        let notification = tokio::time::timeout(remaining, rx.recv())
            .await
            .expect("timeout notification")
            .unwrap();
        match notification.method {
            NotificationMethod::PermissionRequested => {
                let permission = notification.params_as::<PermissionRequest>().unwrap();
                orchestrator
                    .respond_permission(thread_id, permission.id, PermissionDecision::AllowOnce)
                    .await
                    .unwrap();
            }
            NotificationMethod::RunCompleted => {
                let payload: RunCompleted = notification.params_as().unwrap();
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
    assert!(
        message.content.to_uppercase().contains("OK"),
        "réponse OpenCode: {}",
        message.content
    );

    provider_handles.shutdown().await;
    orchestrator.shutdown().await.unwrap();
}
