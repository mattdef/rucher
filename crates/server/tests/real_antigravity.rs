use std::sync::Arc;
use std::time::Duration;

use rucher_core::ThreadConfig;
use rucher_protocol::{
    Notification, NotificationMethod, PermissionDecision, PermissionRequest, Project, ProjectId,
    RunCompleted, RunStatus, RuntimeMode, ThreadId,
};
use rucher_providers::{AcpProvider, Provider as _, ProviderRegistry, resolve_antigravity_command};
use rucher_server::{EffectWorker, Orchestrator, ProviderRuntime, WorkerConfig};
use rucher_store::Store;
use tempfile::TempDir;

fn antigravity_program() -> String {
    match std::env::var("RUCHER_TEST_ANTIGRAVITY_COMMAND") {
        Ok(command) if !command.trim().is_empty() && !command.eq_ignore_ascii_case("auto") => {
            command
        }
        _ => {
            resolve_antigravity_command(None)
                .expect("agy introuvable")
                .program
        }
    }
}

fn build_provider() -> AcpProvider {
    let provider = AcpProvider::antigravity(antigravity_program(), Vec::new());
    assert!(
        provider.info().available,
        "agy indisponible: {:?}",
        provider.info().detail
    );
    provider
}

async fn run_turn_until_terminal(
    orchestrator: &Orchestrator,
    rx: &mut tokio::sync::broadcast::Receiver<Notification>,
    thread_id: ThreadId,
    timeout: Duration,
) -> RunCompleted {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remaining.is_zero(), "timeout run Antigravity réel");
        let notification = tokio::time::timeout(remaining, rx.recv())
            .await
            .expect("timeout notification")
            .expect("canal notifications fermé");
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
                    return payload;
                }
            }
            _ => {}
        }
    }
}

#[tokio::test]
#[ignore = "lance réellement Antigravity CLI via Rucher (agy installé/authentifié requis)"]
async fn real_antigravity_run_uses_selected_project_and_model() {
    let provider = build_provider();

    let project_dir = TempDir::new().unwrap();
    let data = TempDir::new().unwrap();
    let canonical_project = std::fs::canonicalize(project_dir.path()).unwrap();
    let project = Project {
        id: ProjectId::new(),
        name: "real-antigravity".to_owned(),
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
    assert_eq!(models[0].id, "antigravity-default");
    let selected = models
        .iter()
        .find(|model| model.id != "antigravity-default")
        .expect("aucun modèle Antigravity réel");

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
                title: "Test réel Antigravity".to_owned(),
                provider_id: "antigravity".to_owned(),
                model_id: selected.id.clone(),
                model_variant: selected.variants.first().map(|variant| variant.id.clone()),
                agent_id: None,
                runtime_mode: RuntimeMode::AutoAcceptEdits,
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

    let completed =
        run_turn_until_terminal(&orchestrator, &mut rx, thread_id, Duration::from_secs(180)).await;
    assert_eq!(
        completed.run.status,
        RunStatus::Completed,
        "run échoué: {:?}",
        completed.run.error
    );
    let message = completed.message.expect("message assistant");
    assert!(
        message.content.to_uppercase().contains("OK"),
        "réponse Antigravity: {}",
        message.content
    );

    provider_handles.shutdown().await;
    orchestrator.shutdown().await.unwrap();
}

#[tokio::test]
#[ignore = "lance réellement Antigravity CLI via Rucher (reprise multi-tours, 2 processus agy)"]
async fn real_antigravity_resumes_session_across_turns() {
    let provider = build_provider();

    let project_dir = TempDir::new().unwrap();
    let data = TempDir::new().unwrap();
    let canonical_project = std::fs::canonicalize(project_dir.path()).unwrap();
    let project = Project {
        id: ProjectId::new(),
        name: "real-antigravity-resume".to_owned(),
        path: canonical_project.to_string_lossy().into_owned(),
        created_at: 1,
        is_git: false,
    };
    let store = Store::open(data.path().join("rucher.db")).unwrap();
    store.insert_project(project.clone()).await.unwrap();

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
                title: "Test réel Antigravity reprise".to_owned(),
                provider_id: "antigravity".to_owned(),
                model_id: "antigravity-default".to_owned(),
                model_variant: None,
                agent_id: None,
                runtime_mode: RuntimeMode::AutoAcceptEdits,
                worktree: None,
                conversation_rollback: false,
            },
        )
        .await
        .unwrap();
    let meta_key = format!("provider_session:{thread_id}");
    orchestrator
        .send_message(
            thread_id,
            "Mémorise le mot ZEBRA7. Réponds uniquement par le mot OK.",
        )
        .await
        .unwrap();
    let first =
        run_turn_until_terminal(&orchestrator, &mut rx, thread_id, Duration::from_secs(180)).await;
    assert_eq!(
        first.run.status,
        RunStatus::Completed,
        "tour 1 échoué: {:?}",
        first.run.error
    );
    let first_meta = store
        .get_meta(meta_key.clone())
        .await
        .unwrap()
        .expect("meta provider_session après le tour 1");
    let first_resume_id =
        serde_json::from_str::<serde_json::Value>(&first_meta).unwrap()["resumeId"]
            .as_str()
            .expect("resumeId dans meta")
            .to_owned();

    // Le tour 2 relance un nouveau processus `agy` avec le même resumeId.
    orchestrator
        .send_message(
            thread_id,
            "Quel mot t'ai-je demandé de mémoriser ? Réponds uniquement par ce mot.",
        )
        .await
        .unwrap();
    let second =
        run_turn_until_terminal(&orchestrator, &mut rx, thread_id, Duration::from_secs(180)).await;
    assert_eq!(
        second.run.status,
        RunStatus::Completed,
        "tour 2 échoué: {:?}",
        second.run.error
    );
    let message = second.message.expect("message assistant tour 2");
    assert!(
        message.content.to_uppercase().contains("ZEBRA7"),
        "mémoire perdue entre deux processus agy: {}",
        message.content
    );
    let second_meta = store
        .get_meta(meta_key)
        .await
        .unwrap()
        .expect("meta provider_session après le tour 2");
    let second_resume_id =
        serde_json::from_str::<serde_json::Value>(&second_meta).unwrap()["resumeId"]
            .as_str()
            .expect("resumeId dans meta")
            .to_owned();
    assert_eq!(
        first_resume_id, second_resume_id,
        "la session provider doit être reprise, pas recréée"
    );

    provider_handles.shutdown().await;
    orchestrator.shutdown().await.unwrap();
}
