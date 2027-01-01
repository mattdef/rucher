use std::fmt::Debug;

use rucher_protocol::{
    ActivityEntry, ActivityKind, ActivityListParams, ActivityListResult, AgentConfigSnapshot,
    AgentConfigUpdate, Checkpoint, CheckpointId, ConfigGetParams, ConfigSnapshot,
    ConfigUpdateParams, DeltaKind, DiffScope, DiffSummary, ErrorCode, FileDiff, FileStatus,
    InitializeParams, InitializeResult, Message, MessageId, MessageRole, Method, ModelInfo,
    ModelVariant, Notification, NotificationMethod, NotificationsConfig, PermissionDecision,
    PermissionId, PermissionRequest, PermissionResolved, PermissionRespondParams,
    PermissionRespondResult, Project, ProjectAddParams, ProjectId, ProjectListResult,
    ProviderCapabilities, ProviderConfigSnapshot, ProviderConfigUpdate, ProviderInfo,
    ProviderListResult, ProviderModelsParams, ProviderModelsResult, Request, RequestId, Response,
    Run, RunCompleted, RunDelta, RunId, RunStarted, RunStatus, RuntimeMode, SendMode,
    ServerStopping, ThreadCommitParams, ThreadCommitResult, ThreadCreateParams, ThreadDetail,
    ThreadDiffParams, ThreadGetParams, ThreadId, ThreadListParams, ThreadListResult,
    ThreadPrParams, ThreadPrResult, ThreadPushParams, ThreadPushResult, ThreadRollbackParams,
    ThreadSendParams, ThreadSendResult, ThreadStatus, ThreadStopParams, ThreadSummary, Usage,
    WorktreeInfo,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use uuid::Uuid;

const TS: i64 = 1_780_000_000_000;

fn uuid(s: &str) -> Uuid {
    Uuid::parse_str(s).unwrap()
}

fn project_id() -> ProjectId {
    ProjectId::from_uuid(uuid("0190a5c0-0000-7000-8000-000000000001"))
}

fn thread_id() -> ThreadId {
    ThreadId::from_uuid(uuid("0190a5c0-0000-7000-8000-000000000002"))
}

fn run_id() -> RunId {
    RunId::from_uuid(uuid("0190a5c0-0000-7000-8000-000000000003"))
}

fn user_message_id() -> MessageId {
    MessageId::from_uuid(uuid("0190a5c0-0000-7000-8000-000000000004"))
}

fn assistant_message_id() -> MessageId {
    MessageId::from_uuid(uuid("0190a5c0-0000-7000-8000-000000000005"))
}

fn permission_id() -> PermissionId {
    PermissionId::from_uuid(uuid("0190a5c0-0000-7000-8000-000000000006"))
}

fn checkpoint_id() -> CheckpointId {
    CheckpointId::from_uuid(uuid("0190a5c0-0000-7000-8000-000000000007"))
}

fn usage() -> Usage {
    Usage {
        input_tokens: 120,
        output_tokens: 48,
    }
}

fn project() -> Project {
    Project {
        id: project_id(),
        name: "rucher".to_owned(),
        path: "/home/dev/src/rucher".to_owned(),
        created_at: TS,
        is_git: true,
    }
}

fn provider_info() -> ProviderInfo {
    ProviderInfo {
        id: "fake".to_owned(),
        name: "Fake provider".to_owned(),
        available: true,
        detail: None,
        capabilities: ProviderCapabilities {
            models: vec![ModelInfo::new("fake-fast", "Fake Fast")],
            resume: true,
            permission_modes: vec![RuntimeMode::ReadOnly, RuntimeMode::Auto],
            steering: true,
            conversation_rollback: true,
            subagents: false,
        },
    }
}

fn user_message() -> Message {
    Message {
        id: user_message_id(),
        thread_id: thread_id(),
        run_id: Some(run_id()),
        role: MessageRole::User,
        content: "Ajoute un test pour le parseur".to_owned(),
        usage: None,
        attachments: Vec::new(),
        created_at: TS + 1_000,
    }
}

fn assistant_message() -> Message {
    Message {
        id: assistant_message_id(),
        thread_id: thread_id(),
        run_id: Some(run_id()),
        role: MessageRole::Assistant,
        content: "J'ai ajouté le test et vérifié le diff.".to_owned(),
        usage: Some(usage()),
        attachments: Vec::new(),
        created_at: TS + 5_000,
    }
}

fn run(status: RunStatus) -> Run {
    Run {
        id: run_id(),
        thread_id: thread_id(),
        status,
        error: None,
        usage: Some(usage()),
        diff_stats: None,
        created_at: TS + 900,
        started_at: Some(TS + 1_000),
        finished_at: Some(TS + 5_000),
    }
}

fn thread_summary() -> ThreadSummary {
    ThreadSummary {
        id: thread_id(),
        project_id: project_id(),
        title: "Test du parseur".to_owned(),
        provider_id: "fake".to_owned(),
        model_id: "fake-fast".to_owned(),
        model_variant: None,
        agent_id: None,
        runtime_mode: RuntimeMode::Auto,
        status: ThreadStatus::Running,
        worktree: Some(WorktreeInfo {
            path: "/home/dev/.rucher/worktrees/rucher/0190a5c0-0000-7000-8000-000000000002"
                .to_owned(),
            branch: "rucher/0190a5c0".to_owned(),
        }),
        active_run: Some(run(RunStatus::Running)),
        pinned: false,
        settled: false,
        snoozed_until: None,
        unread: false,
        archived: false,
        last_read_at: None,
        total_usage: None,
        pending_restore: None,
        created_at: TS,
        updated_at: TS + 5_000,
    }
}

fn permission_request() -> PermissionRequest {
    PermissionRequest {
        id: permission_id(),
        thread_id: thread_id(),
        run_id: run_id(),
        tool: "shell".to_owned(),
        detail: "cargo test -p rucher-protocol".to_owned(),
        risk: Some("low".to_owned()),
        created_at: TS + 2_000,
    }
}

fn checkpoint() -> Checkpoint {
    Checkpoint {
        id: checkpoint_id(),
        thread_id: thread_id(),
        run_id: run_id(),
        git_ref: "refs/rucher/checkpoints/0190a5c0-0000-7000-8000-000000000002/0190a5c0-0000-7000-8000-000000000003".to_owned(),
        commit: "4f2c1d9a8b7e6f5a4c3b2a190807f6e5d4c3b2a1".to_owned(),
        created_at: TS + 5_000,
    }
}

fn thread_detail() -> ThreadDetail {
    ThreadDetail {
        summary: thread_summary(),
        messages: vec![user_message(), assistant_message()],
        runs: vec![run(RunStatus::Running)],
        pending_permissions: vec![permission_request()],
        checkpoints: vec![checkpoint()],
        queue: Vec::new(),
        subagents: Vec::new(),
        plan: Vec::new(),
        available_commands: Vec::new(),
    }
}

fn activity_entry() -> ActivityEntry {
    ActivityEntry {
        id: 42,
        thread_id: Some(thread_id()),
        run_id: Some(run_id()),
        kind: ActivityKind::ProviderStderr,
        message: "warning: unused import".to_owned(),
        created_at: TS + 3_000,
    }
}

fn diff_summary() -> DiffSummary {
    DiffSummary {
        files: vec![
            FileDiff {
                path: "crates/protocol/src/lib.rs".to_owned(),
                old_path: None,
                status: FileStatus::Modified,
                additions: 3,
                deletions: 1,
                binary: false,
                patch: Some("@@ -1,2 +1,4 @@\n+pub mod wire;".to_owned()),
                truncated: false,
            },
            FileDiff {
                path: "assets/logo.png".to_owned(),
                old_path: None,
                status: FileStatus::Added,
                additions: 0,
                deletions: 0,
                binary: true,
                patch: None,
                truncated: false,
            },
        ],
        total_additions: 3,
        total_deletions: 1,
    }
}

fn assert_round_trip<T>(value: &T)
where
    T: Serialize + DeserializeOwned + PartialEq + Debug,
{
    let json = serde_json::to_string(value).unwrap();
    let back: T = serde_json::from_str(&json).unwrap();
    assert_eq!(&back, value);
}

#[test]
fn all_protocol_types_round_trip() {
    assert_round_trip(&project());
    assert_round_trip(&provider_info());
    assert_round_trip(&thread_summary());
    assert_round_trip(&thread_detail());
    assert_round_trip(&user_message());
    assert_round_trip(&assistant_message());
    assert_round_trip(&run(RunStatus::Running));
    assert_round_trip(&permission_request());
    assert_round_trip(&PermissionDecision::AllowSession);
    assert_round_trip(&RuntimeMode::FullAccess);
    assert_round_trip(&activity_entry());
    assert_round_trip(&checkpoint());
    assert_round_trip(&diff_summary());

    assert_round_trip(&ProjectAddParams {
        path: project().path,
    });
    assert_round_trip(&ProjectListResult {
        projects: vec![project()],
    });
    assert_round_trip(&ProviderListResult {
        providers: vec![provider_info()],
    });
    assert_round_trip(&ThreadCreateParams {
        project_id: project_id(),
        title: Some("Test du parseur".to_owned()),
        provider_id: "fake".to_owned(),
        model_id: "fake-fast".to_owned(),
        model_variant: None,
        agent_id: None,
        runtime_mode: RuntimeMode::Auto,
        use_worktree: true,
        reuse_worktree_path: None,
    });
    assert_round_trip(&ThreadListParams {
        project_id: Some(project_id()),
        include_archived: false,
    });
    assert_round_trip(&ThreadListResult {
        threads: vec![thread_summary()],
    });
    assert_round_trip(&ThreadGetParams {
        thread_id: thread_id(),
    });
    assert_round_trip(&ThreadSendParams {
        thread_id: thread_id(),
        content: "Bonjour".to_owned(),
        mode: SendMode::Queue,
        attachments: Vec::new(),
    });
    assert_round_trip(&ThreadSendResult {
        thread_id: thread_id(),
        queued: false,
    });
    assert_round_trip(&ThreadStopParams {
        thread_id: thread_id(),
    });
    assert_round_trip(&ThreadRollbackParams {
        thread_id: thread_id(),
        checkpoint_id: checkpoint_id(),
    });
    assert_round_trip(&PermissionRespondParams {
        thread_id: thread_id(),
        permission_id: permission_id(),
        decision: PermissionDecision::AllowOnce,
    });
    assert_round_trip(&PermissionRespondResult {
        permission_id: permission_id(),
        decision: PermissionDecision::Deny,
    });
    assert_round_trip(&ThreadDiffParams {
        thread_id: thread_id(),
        scope: DiffScope::Uncommitted,
        run_id: None,
        commit: None,
        base: None,
    });
    assert_round_trip(&ThreadCommitParams {
        thread_id: thread_id(),
        message: "feat: protocole".to_owned(),
    });
    assert_round_trip(&ThreadCommitResult {
        commit: "4f2c1d9a".to_owned(),
        branch: "rucher/0190a5c0".to_owned(),
    });
    assert_round_trip(&ThreadPushParams {
        thread_id: thread_id(),
    });
    assert_round_trip(&ThreadPushResult {
        branch: "rucher/0190a5c0".to_owned(),
        remote: "origin".to_owned(),
    });
    assert_round_trip(&ThreadPrParams {
        thread_id: thread_id(),
        title: Some("Protocole wire".to_owned()),
        body: None,
        draft: true,
    });
    assert_round_trip(&ThreadPrResult {
        url: "https://example.test/pr/1".to_owned(),
    });
    assert_round_trip(&ActivityListParams {
        thread_id: Some(thread_id()),
        limit: Some(50),
    });
    assert_round_trip(&ActivityListResult {
        entries: vec![activity_entry()],
    });

    assert_round_trip(&RunStarted {
        thread: thread_summary(),
        run: run(RunStatus::Running),
    });
    assert_round_trip(&RunDelta {
        thread_id: thread_id(),
        run_id: run_id(),
        message_id: assistant_message_id(),
        kind: DeltaKind::Thinking,
        delta: "Je réfléchis".to_owned(),
    });
    assert_round_trip(&RunCompleted {
        thread: thread_summary(),
        run: run(RunStatus::Completed),
        message: Some(assistant_message()),
    });
    assert_round_trip(&PermissionResolved {
        thread_id: thread_id(),
        permission_id: permission_id(),
        decision: PermissionDecision::AllowOnce,
    });
    assert_round_trip(&ServerStopping {
        reason: Some("signal".to_owned()),
    });
}

#[test]
fn unknown_fields_and_unknown_methods_are_tolerated() {
    let raw = json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "future.method",
        "params": { "protocolVersion": 1, "extra": true }
    });
    let request: Request = serde_json::from_value(raw).unwrap();
    assert_eq!(request.method, Method::Unknown("future.method".to_owned()));
    assert_eq!(
        serde_json::to_value(&request).unwrap()["method"],
        json!("future.method")
    );

    let note: Notification = serde_json::from_value(json!({
        "jsonrpc": "2.0",
        "method": "future.event",
        "params": {}
    }))
    .unwrap();
    assert_eq!(
        note.method,
        NotificationMethod::Unknown("future.event".to_owned())
    );

    let init: InitializeParams = serde_json::from_value(json!({
        "protocolVersion": 1,
        "futureField": "ignored"
    }))
    .unwrap();
    assert_eq!(init.protocol_version, 1);
}

#[test]
fn invalid_envelopes_are_rejected() {
    let bad_version =
        r#"{"jsonrpc":"1.0","id":1,"method":"initialize","params":{"protocolVersion":1}}"#;
    assert!(serde_json::from_str::<Request>(bad_version).is_err());

    let missing_version = r#"{"id":1,"method":"initialize"}"#;
    assert!(serde_json::from_str::<Request>(missing_version).is_err());

    let both = Response {
        jsonrpc: Default::default(),
        id: RequestId::new(1),
        result: Some(json!({})),
        error: Some(rucher_protocol::RpcError::new(
            ErrorCode::InternalError,
            "boom",
        )),
    };
    assert_eq!(both.validate().unwrap_err().code, ErrorCode::InvalidRequest);

    let neither = Response {
        jsonrpc: Default::default(),
        id: RequestId::new(1),
        result: None,
        error: None,
    };
    assert_eq!(
        neither.validate().unwrap_err().code,
        ErrorCode::InvalidRequest
    );
}

#[test]
fn typed_envelope_helpers_work() {
    let params = ThreadSendParams {
        thread_id: thread_id(),
        content: "Bonjour".to_owned(),
        mode: SendMode::Queue,
        attachments: Vec::new(),
    };
    let request = Request::new(RequestId::new(3), Method::ThreadSend, &params).unwrap();
    assert_eq!(request.params_as::<ThreadSendParams>().unwrap(), params);
    assert!(
        request
            .params_as_optional::<ThreadSendParams>()
            .unwrap()
            .is_some()
    );

    let empty = Request::empty(RequestId::new(4), Method::ProjectList);
    assert!(
        empty
            .params_as_optional::<ThreadListParams>()
            .unwrap()
            .is_none()
    );

    let ok = Response::ok(RequestId::new(3), &project()).unwrap();
    assert_eq!(ok.result_as::<Project>().unwrap(), project());

    let err = Response::err(
        RequestId::new(3),
        rucher_protocol::RpcError::new(ErrorCode::NotFound, "thread inconnu"),
    );
    assert_eq!(
        err.result_as::<Project>().unwrap_err().code,
        ErrorCode::NotFound
    );
}

// --- Snapshots JSON représentatifs -----------------------------------------

#[test]
fn snapshot_initialize_request() {
    let request = Request::new(
        RequestId::new(1),
        Method::Initialize,
        &InitializeParams {
            protocol_version: 1,
            client_name: Some("rucher-tui".to_owned()),
            client_version: Some("0.1.0".to_owned()),
        },
    )
    .unwrap();
    insta::assert_json_snapshot!("initialize_request", request);
}

#[test]
fn snapshot_initialize_response() {
    let response = Response::ok(
        RequestId::new(1),
        &InitializeResult {
            protocol_version: 1,
            server_name: "rucher".to_owned(),
            server_version: "0.1.0".to_owned(),
        },
    )
    .unwrap();
    insta::assert_json_snapshot!("initialize_response", response);
}

#[test]
fn snapshot_initialize_unsupported_version() {
    let error = InitializeParams::new(99).validate().unwrap_err();
    let response = Response::err(RequestId::new(2), error);
    insta::assert_json_snapshot!("initialize_unsupported_version", response);
}

#[test]
fn snapshot_provider_list_response() {
    let response = Response::ok(
        RequestId::new(3),
        &ProviderListResult {
            providers: vec![provider_info()],
        },
    )
    .unwrap();
    insta::assert_json_snapshot!("provider_list_response", response);
}

#[test]
fn snapshot_project_list_response() {
    let response = Response::ok(
        RequestId::new(4),
        &ProjectListResult {
            projects: vec![project()],
        },
    )
    .unwrap();
    insta::assert_json_snapshot!("project_list_response", response);
}

#[test]
fn snapshot_thread_get_response() {
    let response = Response::ok(RequestId::new(5), &thread_detail()).unwrap();
    insta::assert_json_snapshot!("thread_get_response", response);
}

#[test]
fn snapshot_run_delta_notification() {
    let notification = Notification::new(
        NotificationMethod::RunDelta,
        &RunDelta {
            thread_id: thread_id(),
            run_id: run_id(),
            message_id: assistant_message_id(),
            kind: DeltaKind::Text,
            delta: "Bonjour".to_owned(),
        },
    )
    .unwrap();
    insta::assert_json_snapshot!("run_delta_notification", notification);
}

#[test]
fn snapshot_permission_requested_notification() {
    let notification = Notification::new(
        NotificationMethod::PermissionRequested,
        &permission_request(),
    )
    .unwrap();
    insta::assert_json_snapshot!("permission_requested_notification", notification);
}

#[test]
fn snapshot_run_completed_notification() {
    let mut finished_run = run(RunStatus::Completed);
    finished_run.status = RunStatus::Completed;
    let notification = Notification::new(
        NotificationMethod::RunCompleted,
        &RunCompleted {
            thread: ThreadSummary {
                status: ThreadStatus::Idle,
                active_run: None,
                ..thread_summary()
            },
            run: finished_run,
            message: Some(assistant_message()),
        },
    )
    .unwrap();
    insta::assert_json_snapshot!("run_completed_notification", notification);
}

#[test]
fn models_and_variants_round_trip() {
    let model = ModelInfo::new("provider/model-a", "Provider / Model A").with_variants(vec![
        ModelVariant::new("low", "Low"),
        ModelVariant::new("high", "High"),
    ]);
    assert_round_trip(&model);
    assert_round_trip(&ProviderModelsParams {
        provider_id: "opencode".to_owned(),
        project_id: project_id(),
    });
    assert_round_trip(&ProviderModelsResult {
        models: vec![model],
    });
    assert_eq!(
        Method::from_name("provider.models").as_str(),
        "provider.models"
    );
}

#[test]
fn config_methods_and_dtos_round_trip() {
    assert_eq!(Method::ConfigGet.as_str(), "config.get");
    assert_eq!(Method::ConfigUpdate.as_str(), "config.update");
    assert_eq!(Method::from_name("config.get"), Method::ConfigGet);
    assert_eq!(Method::from_name("config.update"), Method::ConfigUpdate);
    assert!(
        rucher_protocol::method_names::ALL.contains(&rucher_protocol::method_names::CONFIG_GET)
    );
    assert!(
        rucher_protocol::method_names::ALL.contains(&rucher_protocol::method_names::CONFIG_UPDATE)
    );

    assert_round_trip(&ConfigGetParams {});
    assert_round_trip(&ConfigSnapshot {
        path: "/home/dev/.config/rucher/config.toml".to_owned(),
        exists: true,
        parse_error: None,
        providers: vec![ProviderConfigSnapshot {
            id: "codex".to_owned(),
            label: "Codex CLI".to_owned(),
            description: "Codex app-server".to_owned(),
            enabled: true,
            command: Some("/usr/local/bin/codex".to_owned()),
            args: vec!["app-server".to_owned()],
            default_args: vec!["app-server".to_owned()],
            detected_program: Some("/usr/local/bin/codex".to_owned()),
            detected_source: Some("config".to_owned()),
            available: true,
            models: vec![ModelInfo::new("codex-1", "Codex 1")],
        }],
        agents: vec![AgentConfigSnapshot {
            id: "coder".to_owned(),
            name: "Coder".to_owned(),
            built_in: true,
            enabled: true,
            provider_id: Some("fake".to_owned()),
            model_id: Some("fake-fast".to_owned()),
            model_variant: Some("high".to_owned()),
            runtime_mode: Some(RuntimeMode::Auto),
        }],
        notifications: NotificationsConfig {
            desktop: false,
            long_run_seconds: 7,
            slack_url: Some("https://slack.example/hook".to_owned()),
            ..NotificationsConfig::default()
        },
    });
    // Variantes vides/absentes tolerées à la désérialisation.
    let minimal: ConfigSnapshot = serde_json::from_value(json!({
        "path": "config.toml",
        "exists": false,
        "providers": [{ "id": "vibe", "label": "Mistral Vibe", "description": "", "enabled": false, "available": false }]
    }))
    .unwrap();
    assert_eq!(minimal.parse_error, None);
    // `notifications` absent du JSON → défauts du schéma partagé.
    assert_eq!(minimal.notifications, NotificationsConfig::default());
    assert!(minimal.providers[0].command.is_none());
    assert!(minimal.providers[0].args.is_empty());
    assert!(minimal.providers[0].models.is_empty());
    assert!(minimal.agents.is_empty());

    // Charge utile `notifications` explicite (camelCase du protocole).
    let with_notifications: ConfigSnapshot = serde_json::from_value(json!({
        "path": "config.toml",
        "exists": true,
        "notifications": { "desktop": false, "longRunSeconds": 120, "notifyPermission": false }
    }))
    .unwrap();
    assert!(!with_notifications.notifications.desktop);
    assert_eq!(with_notifications.notifications.long_run_seconds, 120);
    assert!(!with_notifications.notifications.notify_permission);

    assert_round_trip(&ConfigUpdateParams {
        providers: vec![ProviderConfigUpdate {
            id: "codex".to_owned(),
            enabled: false,
            command: None,
            args: Vec::new(),
        }],
        agents: vec![AgentConfigUpdate {
            id: "coder".to_owned(),
            provider_id: Some("fake".to_owned()),
            model_id: Some("fake-fast".to_owned()),
            model_variant: None,
        }],
    });
    let update: ConfigUpdateParams = serde_json::from_value(json!({
        "providers": [{ "id": "opencode", "enabled": true }],
        "agents": [{ "id": "explorer" }]
    }))
    .unwrap();
    assert!(update.providers[0].command.is_none());
    assert!(update.providers[0].args.is_empty());
    assert!(update.agents[0].provider_id.is_none());
}

#[test]
fn snapshot_thread_diff_response() {
    let response = Response::ok(RequestId::new(6), &diff_summary()).unwrap();
    insta::assert_json_snapshot!("thread_diff_response", response);
}

#[test]
fn v2_types_and_methods_round_trip() {
    use rucher_protocol::*;
    assert_eq!(PROTOCOL_VERSION, 3);
    for method in [
        Method::ThreadUpdate,
        Method::ThreadFork,
        Method::ThreadRewind,
        Method::ThreadSearch,
        Method::ThreadQueueList,
        Method::ThreadQueueEdit,
        Method::ThreadQueueRemove,
        Method::ThreadQueuePromote,
        Method::ThreadCommits,
        Method::ThreadCheckpointDiff,
        Method::FsList,
        Method::FsRead,
        Method::FsWrite,
        Method::TerminalList,
        Method::TerminalCreate,
        Method::TerminalInput,
        Method::TerminalResize,
        Method::TerminalClose,
        Method::SettingsGet,
        Method::SettingsUpdate,
        Method::AgentRestartSession,
        Method::AgentList,
    ] {
        assert_eq!(Method::from_name(method.as_str()), method);
    }
    assert_eq!(Method::AgentList.as_str(), "agent.list");
    assert_eq!(rucher_protocol::ORCHESTRATOR_AGENT_ID, "orchestrator");
    assert_round_trip(&rucher_protocol::AgentListResult {
        agents: vec![rucher_protocol::AgentInfo {
            id: "orchestrator".to_owned(),
            name: "Orchestrator".to_owned(),
            description: "Agent de base".to_owned(),
            provider_id: None,
            model_id: None,
            model_variant: None,
            runtime_mode: None,
            delegates: true,
        }],
    });
    assert!(method_names::ALL.contains(&method_names::THREAD_UPDATE));
    assert!(notification_names::ALL.contains(&notification_names::TERMINAL_OUTPUT));
    assert_round_trip(&RuntimeMode::AutoAcceptEdits);
    assert_round_trip(&ThreadUpdateParams {
        thread_id: thread_id(),
        title: Some("Nouveau".to_owned()),
        provider_id: Some("fake".to_owned()),
        model_id: Some("fake-fast".to_owned()),
        model_variant: Some("default".to_owned()),
        agent_id: None,
        runtime_mode: Some(RuntimeMode::FullAccess),
    });
    assert_round_trip(&ThreadOrganizeParams {
        thread_id: thread_id(),
        title: Some("Titre".to_owned()),
        pinned: Some(true),
        settled: Some(false),
        snoozed_until: Some(42),
        clear_snooze: false,
        mark_read: true,
    });
    assert_round_trip(&ThreadForkParams {
        thread_id: thread_id(),
        from_message_id: Some(user_message_id()),
        title: None,
        use_worktree: true,
    });
    assert_round_trip(&ThreadRewindParams {
        thread_id: thread_id(),
        from_message_id: user_message_id(),
        restore_files: true,
    });
    assert_round_trip(&ThreadSearchParams {
        query: "test".to_owned(),
        project_id: Some(project_id()),
        include_archived: true,
        limit: Some(20),
    });
    assert_round_trip(&ThreadQueueEditParams {
        thread_id: thread_id(),
        run_id: run_id(),
        content: "édité".to_owned(),
    });
    assert_round_trip(&FsWriteParams {
        thread_id: thread_id(),
        path: "README.md".to_owned(),
        content: "contenu".to_owned(),
        expected_hash: Some("abc".to_owned()),
    });
    assert_round_trip(&TerminalCreateParams {
        thread_id: thread_id(),
        shell: None,
        cols: 80,
        rows: 24,
    });
    assert_round_trip(&TerminalOutput {
        thread_id: thread_id(),
        terminal_id: "t1".to_owned(),
        data: "sortie".to_owned(),
    });
    assert_round_trip(&SettingsDefaults {
        provider_id: Some("fake".to_owned()),
        model_id: Some("fake-fast".to_owned()),
        model_variant: None,
        runtime_mode: RuntimeMode::Auto,
        use_worktree: true,
        follow_up_mode: FollowUpMode::Steer,
    });
    assert_round_trip(&MessageAttachment::File {
        path: "README.md".to_owned(),
        label: None,
    });
    assert_round_trip(&MessageAttachment::Quote {
        path: "src/lib.rs".to_owned(),
        start_line: 2,
        end_line: 4,
        snippet: "+ligne".to_owned(),
        comment: Some("ok".to_owned()),
    });
    assert_round_trip(&MessageAttachment::Thread {
        thread_id: thread_id(),
        title: "Contexte".to_owned(),
    });
    assert_round_trip(&MessageAttachment::Model {
        provider_id: "fake".to_owned(),
        model_id: "fake-fast".to_owned(),
    });
    assert_round_trip(&MessageAttachment::Project {
        project_id: project_id(),
        name: "rucher".to_owned(),
        path: "/tmp/rucher".to_owned(),
    });
    assert_round_trip(&MessageAttachment::PullRequest {
        reference: "#42".to_owned(),
    });
    assert_round_trip(&MessageAttachment::Image {
        blob: "a".repeat(64),
        mime_type: "image/png".to_owned(),
        label: Some("capture.png".to_owned()),
        size: 123,
    });
    assert_round_trip(&AttachmentUploadParams {
        data: "aGVsbG8=".to_owned(),
        label: Some("capture.png".to_owned()),
    });
    assert_round_trip(&AttachmentUploadParams {
        data: "aGVsbG8=".to_owned(),
        label: None,
    });
    assert_round_trip(&AttachmentUploadResult {
        blob: "b".repeat(64),
        mime_type: "image/jpeg".to_owned(),
        size: 456,
    });
    assert_eq!(
        Method::from_name(method_names::ATTACHMENT_UPLOAD),
        Method::AttachmentUpload
    );
    assert_eq!(Method::AttachmentUpload.as_str(), "attachment.upload");
    let model_with_images = ModelInfo::new("m", "M").with_images(true);
    assert!(model_with_images.supports_images);
    assert_round_trip(&model_with_images);
    let model_json = serde_json::to_value(&model_with_images).unwrap();
    assert_eq!(model_json["supportsImages"], true);
    let model_without: ModelInfo = serde_json::from_value(json!({"id": "m", "name": "M"})).unwrap();
    assert!(!model_without.supports_images);
    assert_round_trip(&SubagentInfo {
        id: "sub-1".to_owned(),
        parent_run_id: Some(run_id()),
        name: "explorer".to_owned(),
        status: SubagentStatus::Running,
        summary: Some("analyse".to_owned()),
    });
    // Nouveaux types : plan, commandes, export et opérations fs.
    assert_eq!(rucher_protocol::DEFAULT_THREAD_TITLE, "Nouveau thread");
    assert_round_trip(&PlanEntry {
        content: "Étape 1".to_owned(),
        status: PlanEntryStatus::Pending,
        priority: Some("high".to_owned()),
    });
    assert_round_trip(&PlanEntry {
        content: "Étape 2".to_owned(),
        status: PlanEntryStatus::InProgress,
        priority: None,
    });
    let plan_json = serde_json::to_value(PlanEntry {
        content: "x".to_owned(),
        status: PlanEntryStatus::Completed,
        priority: None,
    })
    .unwrap();
    assert_eq!(plan_json["status"], "completed");
    let default_entry: PlanEntry = serde_json::from_value(json!({"content": "x"})).unwrap();
    assert_eq!(default_entry.status, PlanEntryStatus::Pending);
    assert_round_trip(&ProviderCommand {
        name: "compact".to_owned(),
        description: "Résumer".to_owned(),
        input_hint: Some("<instructions>".to_owned()),
    });
    assert_round_trip(&ExportFormat::Markdown);
    assert_round_trip(&ExportFormat::Json);
    assert_eq!(
        serde_json::to_value(ExportFormat::Markdown).unwrap(),
        json!("markdown")
    );
    assert_round_trip(&FileSearchMatch {
        path: "src/lib.rs".to_owned(),
        line_number: 3,
        column: 5,
        line: "foo bar".to_owned(),
    });
    let mut detailed = thread_detail();
    detailed.plan = vec![PlanEntry {
        content: "Étape".to_owned(),
        status: PlanEntryStatus::Completed,
        priority: None,
    }];
    detailed.available_commands = vec![ProviderCommand {
        name: "help".to_owned(),
        description: String::new(),
        input_hint: None,
    }];
    assert_round_trip(&detailed);
    assert_round_trip(&ThreadExportParams {
        thread_id: thread_id(),
        format: ExportFormat::Json,
    });
    assert_round_trip(&ThreadExportResult {
        format: ExportFormat::Markdown,
        filename: "thread.md".to_owned(),
        content: "# Titre".to_owned(),
    });
    assert_round_trip(&FsMkdirParams {
        thread_id: thread_id(),
        path: "src/nouveau".to_owned(),
    });
    assert_round_trip(&FsMkdirResult {
        path: "src/nouveau".to_owned(),
    });
    assert_round_trip(&FsRenameParams {
        thread_id: thread_id(),
        path: "a.txt".to_owned(),
        new_path: "b.txt".to_owned(),
    });
    assert_round_trip(&FsRenameResult {
        from: "a.txt".to_owned(),
        to: "b.txt".to_owned(),
    });
    assert_round_trip(&FsMoveParams {
        thread_id: thread_id(),
        from: "a.txt".to_owned(),
        to: "dossier/b.txt".to_owned(),
    });
    assert_round_trip(&FsMoveResult {
        from: "a.txt".to_owned(),
        to: "dossier/b.txt".to_owned(),
    });
    assert_round_trip(&FsDeleteParams {
        thread_id: thread_id(),
        path: "a.txt".to_owned(),
        recursive: true,
    });
    assert_round_trip(&FsDeleteResult {
        path: "a.txt".to_owned(),
    });
    assert_round_trip(&FsSearchParams {
        thread_id: thread_id(),
        query: "foo".to_owned(),
        path: Some("src".to_owned()),
        case_sensitive: Some(false),
        regex: false,
        max_results: Some(10),
    });
    let search_defaults: FsSearchParams =
        serde_json::from_value(json!({"threadId": thread_id(), "query": "foo"})).unwrap();
    assert!(search_defaults.regex);
    assert_eq!(search_defaults.case_sensitive, None);
    assert_round_trip(&FsSearchResult {
        matches: vec![FileSearchMatch {
            path: "a.txt".to_owned(),
            line_number: 1,
            column: 1,
            line: "foo".to_owned(),
        }],
        truncated: true,
        files_scanned: 4,
    });
    assert_round_trip(&PlanUpdated {
        thread_id: thread_id(),
        entries: vec![PlanEntry {
            content: "Étape".to_owned(),
            status: PlanEntryStatus::Pending,
            priority: None,
        }],
    });
    assert_round_trip(&AvailableCommandsUpdated {
        thread_id: thread_id(),
        commands: vec![ProviderCommand {
            name: "help".to_owned(),
            description: "Aide".to_owned(),
            input_hint: None,
        }],
    });
    for method in [
        Method::ThreadExport,
        Method::FsMkdir,
        Method::FsRename,
        Method::FsMove,
        Method::FsDelete,
        Method::FsSearch,
    ] {
        assert_eq!(Method::from_name(method.as_str()), method);
        assert!(method_names::ALL.contains(&method.as_str()));
    }
    assert_eq!(Method::ThreadExport.as_str(), "thread.export");
    assert_eq!(Method::FsMkdir.as_str(), "fs.mkdir");
    assert_eq!(Method::FsRename.as_str(), "fs.rename");
    assert_eq!(Method::FsMove.as_str(), "fs.move");
    assert_eq!(Method::FsDelete.as_str(), "fs.delete");
    assert_eq!(Method::FsSearch.as_str(), "fs.search");
    for note in [
        NotificationMethod::PlanUpdated,
        NotificationMethod::AvailableCommandsUpdated,
    ] {
        assert_eq!(NotificationMethod::from_name(note.as_str()), note);
        assert!(notification_names::ALL.contains(&note.as_str()));
    }
    assert_eq!(NotificationMethod::PlanUpdated.as_str(), "plan.updated");
    assert_eq!(
        NotificationMethod::AvailableCommandsUpdated.as_str(),
        "available_commands.updated"
    );
}

/// Parseur d'enveloppes JSON-RPC : entrées aléatoires/mutées ne doivent jamais
/// paniquer, et les enveloppes valides restent stables après mutation.
#[test]
fn randomized_jsonrpc_envelopes_never_panic() {
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, limit: usize) -> usize {
            (self.next() % limit as u64) as usize
        }
    }

    const ALPHABET: &[u8] = b"{}[]\":,0123456789abcdefABCDEF \\nrtuon-";
    let valid = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":2}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"thread.send","params":{"threadId":"x","content":"ok"}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"future.method","params":null}"#,
        r#"{"jsonrpc":"2.0","id":4,"result":{"ok":true}}"#,
        r#"{"jsonrpc":"2.0","method":"run.delta","params":{"delta":"é"}}"#,
    ];
    let mut rng = Rng(0xC0FFEE_u64 | 1);
    for _ in 0..2_000 {
        let len = rng.below(128);
        let random: String = (0..len)
            .map(|_| ALPHABET[rng.below(ALPHABET.len())] as char)
            .collect();
        let _ = serde_json::from_str::<Request>(&random);
        let _ = serde_json::from_str::<Response>(&random);
        let _ = serde_json::from_str::<Notification>(&random);

        let mut bytes = valid[rng.below(valid.len())].as_bytes().to_vec();
        if !bytes.is_empty() {
            let pos = rng.below(bytes.len());
            bytes[pos] = ALPHABET[rng.below(ALPHABET.len())];
        }
        if rng.below(2) == 0 {
            let keep = rng.below(bytes.len().max(1));
            bytes.truncate(keep);
        }
        let mutated = String::from_utf8_lossy(&bytes);
        if let Ok(request) = serde_json::from_str::<Request>(&mutated) {
            // Toute requête acceptée doit rester sérialisable et stable en round-trip.
            let encoded = serde_json::to_string(&request).expect("sérialisation Request");
            let decoded: Request = serde_json::from_str(&encoded).expect("round-trip Request");
            assert_eq!(decoded, request);
        }
        if let Ok(response) = serde_json::from_str::<Response>(&mutated) {
            let _ = response.validate();
        }
        let _ = serde_json::from_str::<Notification>(&mutated);
    }

    // Cas limites structurés : jamais de panic, toujours une erreur propre.
    let malformed = [
        "",
        "null",
        "[]",
        "{}",
        r#"{"jsonrpc":"1.0","id":1,"method":"initialize"}"#,
        r#"{"jsonrpc":"2.0","id":-1,"method":"initialize"}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":123}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"deux"}}"#,
        r#"{"jsonrpc":"2.0","id":1,"result":1,"error":{"code":1,"message":"x"}}"#,
    ];
    for raw in malformed {
        let _ = serde_json::from_str::<Request>(raw);
        let _ = serde_json::from_str::<Response>(raw);
        let _ = serde_json::from_str::<Notification>(raw);
    }
}
