use std::path::{Path, PathBuf};

use rucher_core::{
    Command, CommandContext, Effect, Event, RestoreStrategy, ThreadConfig, ThreadState, decide,
    effects_for,
};
use rucher_protocol::{
    ActivityKind, Message, MessageId, MessageRole, PermissionDecision, Project, ProjectId,
    RestoreId, Run, RunId, RuntimeMode, ThreadId, WorktreeInfo,
};
use rusqlite::Connection;
use tempfile::TempDir;

use super::*;

const T0: i64 = 1_000_000;

fn db_path(dir: &TempDir) -> PathBuf {
    dir.path().join("rucher.db")
}

fn new_project(path: &str) -> Project {
    Project {
        id: ProjectId::new(),
        name: "demo".to_owned(),
        path: path.to_owned(),
        created_at: T0,
        is_git: true,
    }
}

fn config(project_id: ProjectId) -> ThreadConfig {
    ThreadConfig {
        project_id,
        title: "Thread de test".to_owned(),
        provider_id: "fake".to_owned(),
        model_id: "fake-fast".to_owned(),
        model_variant: Some("high".to_owned()),
        agent_id: None,
        runtime_mode: RuntimeMode::Auto,
        worktree: Some(WorktreeInfo {
            path: "/worktrees/demo".to_owned(),
            branch: "rucher/demo".to_owned(),
        }),
        conversation_rollback: true,
    }
}

fn raw_connection(path: &Path) -> Connection {
    Connection::open(path).unwrap()
}

fn raw_scalar_i64(path: &Path, sql: &str) -> i64 {
    raw_connection(path)
        .query_row(sql, [], |row| row.get(0))
        .unwrap()
}

/// Pilote un thread via les décisions pures de `rucher-core` et commit dans le store.
struct Harness {
    store: Store,
    state: ThreadState,
    thread_id: ThreadId,
    now: i64,
}

impl Harness {
    async fn create(store: Store, project_id: ProjectId) -> Self {
        let mut state = ThreadState::new();
        let ctx = CommandContext::new(T0);
        let events = decide(
            &state,
            Command::CreateThread {
                config: config(project_id),
            },
            &ctx,
        )
        .unwrap();
        let thread_id = match &events[0] {
            Event::ThreadCreated { thread_id, .. } => *thread_id,
            other => panic!("unexpected event: {other:?}"),
        };
        store
            .commit(
                CommitBatch::new(thread_id, T0)
                    .with_events(events.clone())
                    .with_effects(effects_for(&events)),
            )
            .await
            .unwrap();
        state.apply_all(&events);
        Self {
            store,
            state,
            thread_id,
            now: T0,
        }
    }

    async fn run(&mut self, command: Command) -> Vec<Event> {
        self.now += 100;
        let ctx = CommandContext::new(self.now);
        let events = decide(&self.state, command, &ctx).unwrap();
        let effects = effects_for(&events);
        self.store
            .commit(
                CommitBatch::new(self.thread_id, self.now)
                    .with_events(events.clone())
                    .with_effects(effects),
            )
            .await
            .unwrap();
        self.state.apply_all(&events);
        self.state.check_invariants().unwrap();
        events
    }
}

async fn complete_turn(harness: &mut Harness, content: &str) -> rucher_protocol::CheckpointId {
    let run = run_id_of(
        &harness
            .run(Command::SendMessage {
                content: content.to_owned(),
                attachments: Vec::new(),
                mode: rucher_protocol::SendMode::Queue,
            })
            .await,
    );
    harness.run(Command::RunStarted { run_id: run }).await;
    harness
        .run(Command::ProviderTurnCompleted {
            run_id: run,
            content: format!("réponse {content}"),
            usage: None,
        })
        .await;
    let events = harness
        .run(Command::CheckpointCaptured {
            run_id: run,
            commit: format!("commit-{content}"),
            git_ref: format!("refs/rucher/checkpoints/demo/{run}"),
        })
        .await;
    events
        .iter()
        .find_map(|event| match event {
            Event::CheckpointRecorded { checkpoint } => Some(checkpoint.id),
            _ => None,
        })
        .expect("checkpoint")
}

async fn send_message(harness: &mut Harness, content: &str) -> RunId {
    run_id_of(
        &harness
            .run(Command::SendMessage {
                content: content.to_owned(),
                attachments: Vec::new(),
                mode: rucher_protocol::SendMode::Queue,
            })
            .await,
    )
}

fn run_id_of(events: &[Event]) -> RunId {
    events
        .iter()
        .find_map(|event| match event {
            Event::TurnQueued { run } => Some(run.id),
            _ => None,
        })
        .expect("TurnQueued event")
}

#[tokio::test]
async fn migration_from_empty_database_sets_pragmas_and_schema() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    let store = Store::open(&path).unwrap();
    drop(store);

    let conn = raw_connection(&path);
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, schema::LATEST_SCHEMA_VERSION);
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    assert_eq!(mode.to_ascii_lowercase(), "wal");
    let integrity: String = conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");

    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .unwrap();
    let tables: Vec<String> = stmt
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for expected in [
        "activity",
        "checkpoints",
        "events",
        "messages",
        "meta",
        "outbox",
        "permissions",
        "projects",
        "runs",
        "threads",
    ] {
        assert!(
            tables.iter().any(|name| name == expected),
            "missing table {expected}"
        );
    }
    let mut columns_stmt = conn.prepare("PRAGMA table_info(threads)").unwrap();
    let columns: Vec<String> = columns_stmt
        .query_map([], |row| row.get(1))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(
        columns.iter().any(|name| name == "model_variant"),
        "missing threads.model_variant: {columns:?}"
    );

    // Une base plus récente que le binaire est refusée.
    let future = dir.path().join("future.db");
    let raw = raw_connection(&future);
    raw.execute_batch("PRAGMA user_version = 99;").unwrap();
    drop(raw);
    assert!(matches!(
        Store::open(&future),
        Err(StoreError::UnsupportedSchema(99))
    ));
}

#[tokio::test]
async fn migration_from_v2_adds_model_variant_without_losing_threads() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    {
        let conn = raw_connection(&path);
        conn.execute_batch(
            "CREATE TABLE threads (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL,
                title TEXT NOT NULL,
                provider_id TEXT NOT NULL,
                model_id TEXT NOT NULL,
                runtime_mode TEXT NOT NULL,
                worktree_path TEXT,
                branch TEXT,
                conversation_rollback INTEGER NOT NULL DEFAULT 0,
                active_run_id TEXT,
                archived INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            INSERT INTO threads VALUES
                ('t1', 'p1', 'ancien', 'opencode', 'opencode-default', 'auto', NULL, NULL, 0, NULL, 0, 1, 1);
            CREATE TABLE runs (
                id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                status TEXT NOT NULL,
                error TEXT,
                usage_input INTEGER,
                usage_output INTEGER,
                created_at INTEGER NOT NULL,
                started_at INTEGER,
                finished_at INTEGER
            );
            CREATE TABLE messages (
                id TEXT PRIMARY KEY,
                thread_id TEXT NOT NULL,
                run_id TEXT,
                role TEXT NOT NULL,
                content TEXT NOT NULL,
                usage_input INTEGER,
                usage_output INTEGER,
                created_at INTEGER NOT NULL
            );
            PRAGMA user_version = 2;",
        )
        .unwrap();
    }
    let store = Store::open(&path).unwrap();
    drop(store);
    let conn = raw_connection(&path);
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, schema::LATEST_SCHEMA_VERSION);
    let has_variant = conn
        .prepare("PRAGMA table_info(threads)")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(1))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
        .iter()
        .any(|name| name == "model_variant");
    assert!(has_variant);
    let (title, variant): (String, Option<String>) = conn
        .query_row(
            "SELECT title, model_variant FROM threads WHERE id = 't1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(title, "ancien");
    assert_eq!(variant, None);
}

#[tokio::test]
async fn migration_from_v5_adds_agent_id_without_losing_threads() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    let thread_id = ThreadId::new();
    let project_id = ProjectId::new();
    {
        let conn = raw_connection(&path);
        conn.execute_batch(&format!(
            "CREATE TABLE threads (
                id TEXT PRIMARY KEY,
                project_id TEXT NOT NULL,
                title TEXT NOT NULL,
                provider_id TEXT NOT NULL,
                model_id TEXT NOT NULL,
                runtime_mode TEXT NOT NULL,
                worktree_path TEXT,
                branch TEXT,
                conversation_rollback INTEGER NOT NULL DEFAULT 0,
                active_run_id TEXT,
                archived INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                model_variant TEXT,
                pinned INTEGER NOT NULL DEFAULT 0,
                settled INTEGER NOT NULL DEFAULT 0,
                snoozed_until INTEGER,
                last_read_at INTEGER,
                unread INTEGER NOT NULL DEFAULT 0
            );
            INSERT INTO threads
                (id, project_id, title, provider_id, model_id, runtime_mode, created_at, updated_at)
            VALUES ('{thread_id}', '{project_id}', 'ancien v5', 'fake', 'fake-fast', 'auto', 1, 1);
            CREATE TABLE runs (
                id TEXT PRIMARY KEY, thread_id TEXT NOT NULL, status TEXT NOT NULL, error TEXT,
                usage_input INTEGER, usage_output INTEGER, created_at INTEGER NOT NULL,
                started_at INTEGER, finished_at INTEGER, queue_position INTEGER
            );
            CREATE TABLE messages (
                id TEXT PRIMARY KEY, thread_id TEXT NOT NULL, run_id TEXT, role TEXT NOT NULL,
                content TEXT NOT NULL, usage_input INTEGER, usage_output INTEGER,
                created_at INTEGER NOT NULL, attachments TEXT NOT NULL DEFAULT '[]'
            );
            CREATE TABLE permissions (
                id TEXT PRIMARY KEY, thread_id TEXT NOT NULL, run_id TEXT NOT NULL,
                tool TEXT NOT NULL, detail TEXT NOT NULL, risk TEXT, created_at INTEGER NOT NULL
            );
            CREATE TABLE checkpoints (
                id TEXT PRIMARY KEY, thread_id TEXT NOT NULL, run_id TEXT NOT NULL,
                git_ref TEXT NOT NULL, commit_hash TEXT NOT NULL, created_at INTEGER NOT NULL
            );
            CREATE TABLE subagents (
                id TEXT PRIMARY KEY, thread_id TEXT NOT NULL, parent_run_id TEXT,
                name TEXT NOT NULL, status TEXT NOT NULL, summary TEXT,
                transcript TEXT NOT NULL DEFAULT '[]', updated_at INTEGER NOT NULL
            );
            CREATE TABLE projects (
                id TEXT PRIMARY KEY, name TEXT NOT NULL, path TEXT NOT NULL UNIQUE,
                created_at INTEGER NOT NULL, is_git INTEGER NOT NULL DEFAULT 1
            );
            PRAGMA user_version = 5;"
        ))
        .unwrap();
    }
    let store = Store::open(&path).unwrap();
    let conn = raw_connection(&path);
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, schema::LATEST_SCHEMA_VERSION);
    let agent_id: Option<String> = conn
        .query_row(
            "SELECT agent_id FROM threads WHERE id = ?1",
            [thread_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(agent_id, None);
    drop(conn);

    let detail = store
        .load_thread_detail(thread_id)
        .await
        .unwrap()
        .expect("thread migré");
    assert_eq!(detail.summary.title, "ancien v5");
    assert_eq!(detail.summary.agent_id, None);
    let states = store.load_thread_states().await.unwrap();
    assert_eq!(states.len(), 1);
    assert_eq!(states[0].config.as_ref().unwrap().agent_id, None);
}

#[tokio::test]
async fn thread_with_agent_id_persists_after_commit_and_reload() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    let store = Store::open(&path).unwrap();
    let project = new_project("/repos/agent");
    store.insert_project(project.clone()).await.unwrap();

    let mut thread_config = config(project.id);
    thread_config.agent_id = Some("orchestrator".to_owned());
    let ctx = CommandContext::new(T0);
    let events = decide(
        &ThreadState::new(),
        Command::CreateThread {
            config: thread_config,
        },
        &ctx,
    )
    .unwrap();
    let thread_id = match &events[0] {
        Event::ThreadCreated { thread_id, .. } => *thread_id,
        other => panic!("événement inattendu: {other:?}"),
    };
    store
        .commit(
            CommitBatch::new(thread_id, T0)
                .with_events(events.clone())
                .with_effects(effects_for(&events)),
        )
        .await
        .unwrap();
    let detail = store
        .load_thread_detail(thread_id)
        .await
        .unwrap()
        .expect("thread créé");
    assert_eq!(detail.summary.agent_id.as_deref(), Some("orchestrator"));
    assert_eq!(
        store.load_thread_states().await.unwrap()[0]
            .config
            .as_ref()
            .unwrap()
            .agent_id
            .as_deref(),
        Some("orchestrator")
    );
    drop(store);

    let reopened = Store::open(&path).unwrap();
    let detail = reopened
        .load_thread_detail(thread_id)
        .await
        .unwrap()
        .expect("thread relu après réouverture");
    assert_eq!(detail.summary.agent_id.as_deref(), Some("orchestrator"));
    let states = reopened.load_thread_states().await.unwrap();
    assert_eq!(
        states[0].config.as_ref().unwrap().agent_id.as_deref(),
        Some("orchestrator")
    );
}

#[tokio::test]
async fn upsert_subagent_ne_resurrecte_pas_un_statut_terminal() {
    use rucher_protocol::{SubagentInfo, SubagentStatus};

    let dir = TempDir::new().unwrap();
    let store = Store::open(db_path(&dir)).unwrap();
    let project = new_project("/repos/subagent-guard");
    store.insert_project(project.clone()).await.unwrap();
    let harness = Harness::create(store.clone(), project.id).await;
    let thread_id = harness.thread_id;
    let run_id = RunId::new();
    let base = SubagentInfo {
        id: "rucher-guard-1".to_owned(),
        parent_run_id: Some(run_id),
        name: "explorer".to_owned(),
        status: SubagentStatus::Running,
        summary: Some("en cours".to_owned()),
    };
    store
        .upsert_subagent(thread_id, base.clone(), T0)
        .await
        .unwrap();

    let mut completed = base.clone();
    completed.status = SubagentStatus::Completed;
    completed.summary = Some("terminé".to_owned());
    store
        .upsert_subagent(thread_id, completed, T0 + 1)
        .await
        .unwrap();

    // Une mise à jour tardive `running` ne doit pas ressusciter le sous-agent.
    let mut late_running = base;
    late_running.summary = Some("résurrection".to_owned());
    store
        .upsert_subagent(thread_id, late_running, T0 + 2)
        .await
        .unwrap();

    let detail = store
        .load_thread_detail(thread_id)
        .await
        .unwrap()
        .expect("thread");
    assert_eq!(detail.subagents.len(), 1);
    assert_eq!(detail.subagents[0].status, SubagentStatus::Completed);
    assert_eq!(detail.subagents[0].summary.as_deref(), Some("terminé"));

    // Terminal -> même terminal reste possible (mise à jour du résumé).
    let mut completed_again = detail.subagents[0].clone();
    completed_again.summary = Some("terminé (revu)".to_owned());
    store
        .upsert_subagent(thread_id, completed_again, T0 + 3)
        .await
        .unwrap();
    let detail = store
        .load_thread_detail(thread_id)
        .await
        .unwrap()
        .expect("thread");
    assert_eq!(detail.subagents[0].status, SubagentStatus::Completed);
    assert_eq!(
        detail.subagents[0].summary.as_deref(),
        Some("terminé (revu)")
    );

    // `complete_subagents` ne renvoie que les lignes effectivement modifiées.
    assert!(
        store
            .complete_subagents(thread_id, run_id)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn commit_persists_events_projections_and_reloads_identically() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    let store = Store::open(&path).unwrap();
    let project = new_project("/repos/demo");
    store.insert_project(project.clone()).await.unwrap();

    let mut harness = Harness::create(store.clone(), project.id).await;
    let run1 = run_id_of(
        &harness
            .run(Command::SendMessage {
                content: "Bonjour".to_owned(),
                attachments: Vec::new(),
                mode: rucher_protocol::SendMode::Queue,
            })
            .await,
    );
    harness.run(Command::RunStarted { run_id: run1 }).await;
    harness
        .run(Command::ProviderPermissionRequested {
            run_id: run1,
            tool: "shell".to_owned(),
            detail: "cargo test".to_owned(),
            risk: Some("low".to_owned()),
        })
        .await;
    let permission_id = harness.state.pending_permissions[0].id;
    harness
        .run(Command::RespondPermission {
            permission_id,
            decision: PermissionDecision::AllowOnce,
        })
        .await;
    harness
        .run(Command::ProviderTurnCompleted {
            run_id: run1,
            content: "Réponse au premier".to_owned(),
            usage: Some(rucher_protocol::Usage {
                input_tokens: 120,
                output_tokens: 48,
            }),
        })
        .await;
    harness
        .run(Command::CheckpointCaptured {
            run_id: run1,
            commit: "4f2c1d9a".to_owned(),
            git_ref: "refs/rucher/checkpoints/demo/run1".to_owned(),
        })
        .await;

    let run2 = run_id_of(
        &harness
            .run(Command::SendMessage {
                content: "Deuxième".to_owned(),
                attachments: Vec::new(),
                mode: rucher_protocol::SendMode::Queue,
            })
            .await,
    );
    let _run3 = run_id_of(
        &harness
            .run(Command::SendMessage {
                content: "Troisième".to_owned(),
                attachments: Vec::new(),
                mode: rucher_protocol::SendMode::Queue,
            })
            .await,
    );
    harness.run(Command::RunStarted { run_id: run2 }).await;
    harness
        .run(Command::ProviderPermissionRequested {
            run_id: run2,
            tool: "shell".to_owned(),
            detail: "git status".to_owned(),
            risk: None,
        })
        .await;

    let before_projections = harness.store.load_projections().await.unwrap();
    let before_states = harness.store.load_thread_states().await.unwrap();
    assert_eq!(before_states.len(), 1);
    assert_eq!(before_states[0], harness.state);

    // Vérifie la forme des projections avant redémarrage.
    assert_eq!(before_projections.projects, vec![project.clone()]);
    assert_eq!(before_projections.threads.len(), 1);
    let detail = &before_projections.threads[0];
    assert_eq!(detail.summary.id, harness.thread_id);
    assert_eq!(
        detail.summary.status,
        rucher_protocol::ThreadStatus::WaitingPermission
    );
    assert_eq!(detail.summary.active_run.as_ref().unwrap().id, run2);
    assert_eq!(detail.runs.len(), 3);
    assert_eq!(detail.pending_permissions.len(), 1);
    assert_eq!(detail.checkpoints.len(), 1);
    assert_eq!(detail.checkpoints[0].commit, "4f2c1d9a");
    let roles: Vec<_> = detail.messages.iter().map(|m| m.role).collect();
    assert_eq!(
        roles,
        vec![
            MessageRole::User,
            MessageRole::Assistant,
            MessageRole::User,
            MessageRole::User,
        ]
    );
    assert_eq!(detail.messages[1].content, "Réponse au premier");
    assert_eq!(detail.messages[1].usage.unwrap().output_tokens, 48);
    // L'ordre conversationnel place la réponse du run 1 avant les messages des runs suivants.
    assert_eq!(detail.messages[0].run_id, Some(run1));
    assert_eq!(detail.messages[1].run_id, Some(run1));

    let thread_id = harness.thread_id;
    drop(harness);
    drop(store);

    // Redémarrage sur la même base.
    let reopened = Store::open(&path).unwrap();
    let after_projections = reopened.load_projections().await.unwrap();
    let after_states = reopened.load_thread_states().await.unwrap();
    assert_eq!(before_projections, after_projections);
    assert_eq!(before_states, after_states);
    let detail = reopened
        .load_thread_detail(thread_id)
        .await
        .unwrap()
        .expect("thread detail");
    assert_eq!(detail.summary.title, "Thread de test");
    assert_eq!(detail.summary.model_variant.as_deref(), Some("high"));
    assert_eq!(
        detail.summary.worktree.as_ref().unwrap().branch,
        "rucher/demo"
    );
    drop(reopened);

    // Le log d'événements est contigu et versionné (kind + payload JSON).
    let conn = raw_connection(&path);
    let mut stmt = conn
        .prepare("SELECT seq, kind, payload FROM events WHERE thread_id = ?1 ORDER BY seq")
        .unwrap();
    let rows: Vec<(i64, String, String)> = stmt
        .query_map([thread_id.to_string()], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(!rows.is_empty());
    for (index, (seq, kind, payload)) in rows.iter().enumerate() {
        assert_eq!(*seq, index as i64 + 1);
        let value: serde_json::Value = serde_json::from_str(payload).unwrap();
        assert_eq!(value["type"], kind.as_str());
    }
}

#[tokio::test]
async fn restore_projections_match_domain_state_including_pending_and_meta_delete() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    let store = Store::open(&path).unwrap();
    let project = new_project("/repos/restore");
    store.insert_project(project.clone()).await.unwrap();
    let mut harness = Harness::create(store.clone(), project.id).await;
    let thread_id = harness.thread_id;

    // Message seedé façon fork (`run_id: None`) avant les tours.
    let seed = Message {
        id: MessageId::new(),
        thread_id,
        run_id: None,
        role: MessageRole::User,
        content: "graine".to_owned(),
        usage: None,
        attachments: Vec::new(),
        created_at: T0,
    };
    let seed_id = seed.id;
    harness
        .run(Command::SeedMessages {
            messages: vec![seed],
        })
        .await;

    let checkpoint1 = complete_turn(&mut harness, "un").await;
    let _checkpoint2 = complete_turn(&mut harness, "deux").await;

    let session_key = format!("provider_session:{thread_id}");
    harness
        .store
        .set_meta(session_key.clone(), "{}".to_owned())
        .await
        .unwrap();

    // Demande de restauration (Handoff) : `pending_restore` persisté, rien
    // n'est encore tronqué, et le store relit un état identique au domaine.
    let restore_id = RestoreId::new();
    harness
        .run(Command::RestoreCheckpoint {
            restore_id,
            checkpoint_id: checkpoint1,
            conversation_rollback: false,
            agent_delegates: false,
        })
        .await;
    let loaded = harness.store.load_thread_states().await.unwrap();
    assert_eq!(loaded[0], harness.state);
    assert!(loaded[0].pending_restore.is_some());

    // Achèvement : troncature par identifiants + suppression meta dans la
    // même transaction (commit manuel, comme l'orchestrateur).
    harness.now += 100;
    let ctx = CommandContext::new(harness.now);
    let events = decide(
        &harness.state,
        Command::RestoreCompleted { restore_id },
        &ctx,
    )
    .unwrap();
    harness
        .store
        .commit(
            CommitBatch::new(thread_id, harness.now)
                .with_events(events.clone())
                .with_effects(effects_for(&events))
                .with_meta_deletes(vec![session_key.clone()]),
        )
        .await
        .unwrap();
    harness.state.apply_all(&events);
    assert!(harness.store.get_meta(session_key).await.unwrap().is_none());

    let loaded = harness.store.load_thread_states().await.unwrap();
    assert_eq!(loaded[0], harness.state);
    assert_eq!(harness.state.messages.len(), 3, "seed + tour 1 conservés");
    assert_eq!(harness.state.runs.len(), 1);
    assert_eq!(harness.state.checkpoints.len(), 1);

    // Rewind positionnel jusqu'au message seedé : tout est retiré, parité
    // stricte après achèvement.
    let restore_id = RestoreId::new();
    harness
        .run(Command::RestoreToMessage {
            restore_id,
            from_message_id: seed_id,
            conversation_rollback: false,
            agent_delegates: false,
            restore_files: false,
        })
        .await;
    harness.run(Command::RestoreCompleted { restore_id }).await;
    let loaded = harness.store.load_thread_states().await.unwrap();
    assert_eq!(loaded[0], harness.state);
    assert!(harness.state.messages.is_empty());
    assert!(harness.state.runs.is_empty());
    assert!(harness.state.checkpoints.is_empty());
}

#[tokio::test]
async fn restore_with_queued_message_preserves_active_assistant_in_store() {
    // Parité apply/SQL avec message en file : le message utilisateur du run2
    // (inséré avant l'assistant du run1) est retiré, l'assistant du run1
    // conservé, et aucun message ne pointe vers un run supprimé.
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    let store = Store::open(&path).unwrap();
    let project = new_project("/repos/restore-queued");
    store.insert_project(project.clone()).await.unwrap();
    let mut harness = Harness::create(store.clone(), project.id).await;

    let send = |content: &str| Command::SendMessage {
        content: content.to_owned(),
        attachments: Vec::new(),
        mode: rucher_protocol::SendMode::Queue,
    };
    let run1 = run_id_of(&harness.run(send("un")).await);
    let run2 = run_id_of(&harness.run(send("deux")).await);
    harness.run(Command::RunStarted { run_id: run1 }).await;
    harness
        .run(Command::ProviderTurnCompleted {
            run_id: run1,
            content: "rep1".to_owned(),
            usage: None,
        })
        .await;
    harness
        .run(Command::CheckpointCaptured {
            run_id: run1,
            commit: "commit-un".to_owned(),
            git_ref: format!("refs/rucher/checkpoints/demo/{run1}"),
        })
        .await;
    harness.run(Command::RunStarted { run_id: run2 }).await;
    harness
        .run(Command::ProviderTurnCompleted {
            run_id: run2,
            content: "rep2".to_owned(),
            usage: None,
        })
        .await;
    let checkpoint1 = harness.state.checkpoints[0].id;

    let restore_id = RestoreId::new();
    harness
        .run(Command::RestoreCheckpoint {
            restore_id,
            checkpoint_id: checkpoint1,
            conversation_rollback: false,
            agent_delegates: false,
        })
        .await;
    harness.run(Command::RestoreCompleted { restore_id }).await;

    let loaded = harness.store.load_thread_states().await.unwrap();
    assert_eq!(loaded[0], harness.state, "parité stricte apply/SQL");
    // L'état RAM ne garde que les métadonnées ; les contenus restants sont
    // ceux du détail complet relu depuis SQLite.
    assert!(
        harness
            .state
            .messages
            .iter()
            .all(|message| message.content.is_empty())
    );
    let detail = harness
        .store
        .load_thread_detail(harness.thread_id)
        .await
        .unwrap()
        .expect("détail du thread");
    let contents: Vec<&str> = detail
        .messages
        .iter()
        .map(|message| message.content.as_str())
        .collect();
    assert_eq!(contents, vec!["un", "rep1"]);
    assert!(harness.state.messages.iter().all(|message| {
        message
            .run_id
            .is_none_or(|run_id| harness.state.run(run_id).is_some())
    }));
    assert!(harness.state.run(run2).is_none());
}

#[tokio::test]
async fn load_thread_states_drop_message_content_but_detail_keeps_it() {
    // `load_thread_states` (état RAM) ne garde que les métadonnées des
    // messages, en parité avec `ThreadState::apply` ; `load_thread_detail`
    // continue de servir contenu, pièces jointes et usage complets.
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    let store = Store::open(&path).unwrap();
    let project = new_project("/repos/states-lightweight");
    store.insert_project(project.clone()).await.unwrap();
    let mut harness = Harness::create(store.clone(), project.id).await;

    let run_id = run_id_of(
        &harness
            .run(Command::SendMessage {
                content: "Bonjour".to_owned(),
                attachments: vec![rucher_protocol::MessageAttachment::File {
                    path: "/tmp/piece.txt".to_owned(),
                    label: Some("piece.txt".to_owned()),
                }],
                mode: rucher_protocol::SendMode::Queue,
            })
            .await,
    );
    harness.run(Command::RunStarted { run_id }).await;
    harness
        .run(Command::ProviderTurnCompleted {
            run_id,
            content: "Réponse complète".to_owned(),
            usage: Some(rucher_protocol::Usage {
                input_tokens: 10,
                output_tokens: 5,
            }),
        })
        .await;

    let loaded = harness.store.load_thread_states().await.unwrap();
    assert_eq!(loaded[0], harness.state, "parité stricte apply/SQL");
    assert_eq!(loaded[0].messages.len(), 2);
    assert!(loaded[0].messages.iter().all(|message| {
        message.content.is_empty() && message.attachments.is_empty() && message.usage.is_none()
    }));

    let detail = harness
        .store
        .load_thread_detail(harness.thread_id)
        .await
        .unwrap()
        .expect("détail du thread");
    assert_eq!(detail.messages.len(), 2);
    assert_eq!(detail.messages[0].content, "Bonjour");
    assert_eq!(detail.messages[0].attachments.len(), 1);
    assert_eq!(detail.messages[1].content, "Réponse complète");
    assert!(detail.messages[1].usage.is_some());
    // Mêmes métadonnées, même ordre, dans les deux lectures.
    for (light, full) in loaded[0].messages.iter().zip(&detail.messages) {
        assert_eq!(light.id, full.id);
        assert_eq!(light.thread_id, full.thread_id);
        assert_eq!(light.run_id, full.run_id);
        assert_eq!(light.role, full.role);
        assert_eq!(light.created_at, full.created_at);
    }
}

#[tokio::test]
async fn stale_restore_completed_is_ignored_by_store_projection() {
    // Un `RestoreCompleted` périmé (restore_id différent de celui en
    // attente) ne tronque rien et ne lève pas le pending : parité avec
    // `ThreadState::apply`.
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    let store = Store::open(&path).unwrap();
    let project = new_project("/repos/restore-stale");
    store.insert_project(project.clone()).await.unwrap();
    let mut harness = Harness::create(store.clone(), project.id).await;
    let thread_id = harness.thread_id;

    let checkpoint1 = complete_turn(&mut harness, "un").await;
    let _checkpoint2 = complete_turn(&mut harness, "deux").await;

    let restore_id = RestoreId::new();
    let requested = harness
        .run(Command::RestoreCheckpoint {
            restore_id,
            checkpoint_id: checkpoint1,
            conversation_rollback: false,
            agent_delegates: false,
        })
        .await;
    let (run_ids, message_ids) = match &requested[0] {
        Event::RestoreRequested {
            run_ids,
            message_ids,
            ..
        } => (run_ids.clone(), message_ids.clone()),
        other => panic!("RestoreRequested attendu: {other:?}"),
    };

    harness.now += 100;
    let stale = Event::RestoreCompleted {
        thread_id,
        restore_id: RestoreId::new(),
        run_ids,
        message_ids,
        strategy: RestoreStrategy::Handoff,
        at: harness.now,
    };
    harness
        .store
        .commit(CommitBatch::new(thread_id, harness.now).with_events(vec![stale.clone()]))
        .await
        .unwrap();
    harness.state.apply_all(&[stale]);

    let loaded = harness.store.load_thread_states().await.unwrap();
    assert_eq!(loaded[0], harness.state, "le stale ne doit rien changer");
    assert!(
        loaded[0].pending_restore.is_some(),
        "pending toujours en attente"
    );
    assert_eq!(loaded[0].messages.len(), 4);

    // La vraie complétion tronque ensuite normalement.
    harness.run(Command::RestoreCompleted { restore_id }).await;
    let loaded = harness.store.load_thread_states().await.unwrap();
    assert_eq!(loaded[0], harness.state);
    assert_eq!(loaded[0].messages.len(), 2);
    assert!(loaded[0].pending_restore.is_none());
}

#[tokio::test]
async fn corrupt_pending_restore_payload_is_reported() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    let store = Store::open(&path).unwrap();
    let project = new_project("/repos/restore-corrupt");
    store.insert_project(project.clone()).await.unwrap();
    let mut harness = Harness::create(store.clone(), project.id).await;

    let checkpoint1 = complete_turn(&mut harness, "un").await;
    harness
        .run(Command::RestoreCheckpoint {
            restore_id: RestoreId::new(),
            checkpoint_id: checkpoint1,
            conversation_rollback: false,
            agent_delegates: false,
        })
        .await;

    raw_connection(&path)
        .execute(
            "UPDATE threads SET pending_restore = '{corrompu' WHERE id = ?1",
            rusqlite::params![harness.thread_id.to_string()],
        )
        .unwrap();
    let err = harness.store.load_thread_states().await.unwrap_err();
    assert!(
        matches!(
            err,
            StoreError::Serde(_) | StoreError::InvalidStoredValue(_)
        ),
        "erreur de désérialisation attendue: {err:?}"
    );
}

#[tokio::test]
async fn failed_commit_is_atomic_and_leaves_no_partial_write() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    let store = Store::open(&path).unwrap();
    let project = new_project("/repos/atomic");
    store.insert_project(project.clone()).await.unwrap();
    let mut harness = Harness::create(store.clone(), project.id).await;
    let before = store.load_projections().await.unwrap();

    // Construit un lot valide (send + effet StartRun) sans le committer.
    harness.now += 100;
    let ctx = CommandContext::new(harness.now);
    let events = decide(
        &harness.state,
        Command::SendMessage {
            content: "Ne doit pas être persisté".to_owned(),
            attachments: Vec::new(),
            mode: rucher_protocol::SendMode::Queue,
        },
        &ctx,
    )
    .unwrap();
    let effects = effects_for(&events);
    let batch = CommitBatch::new(harness.thread_id, harness.now)
        .with_events(events)
        .with_effects(effects);

    store.fail_next_commit().await;
    let err = store.commit(batch.clone()).await.unwrap_err();
    assert!(matches!(err, StoreError::InjectedFailure));

    assert_eq!(store.load_projections().await.unwrap(), before);
    assert_eq!(store.load_thread_states().await.unwrap()[0], harness.state);
    assert_eq!(
        raw_scalar_i64(&path, "SELECT COUNT(*) FROM events"),
        1,
        "seul ThreadCreated doit rester"
    );
    assert_eq!(raw_scalar_i64(&path, "SELECT COUNT(*) FROM outbox"), 0);

    // Le drapeau d'injection a été consommé : le même lot passe désormais.
    store.commit(batch).await.unwrap();
    let after = store.load_projections().await.unwrap();
    assert_eq!(after.threads[0].messages.len(), 1);
    assert_eq!(
        after.threads[0].messages[0].content,
        "Ne doit pas être persisté"
    );
    assert_eq!(raw_scalar_i64(&path, "SELECT COUNT(*) FROM outbox"), 1);
}

#[tokio::test]
async fn mid_transaction_error_rolls_back_events_projections_and_effects() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    let store = Store::open(&path).unwrap();
    let project = new_project("/repos/rollback");
    store.insert_project(project.clone()).await.unwrap();
    let harness = Harness::create(store.clone(), project.id).await;
    let before = store.load_projections().await.unwrap();

    // Thread inconnu : l'insertion de l'événement réussit, puis la projection
    // MessageAdded échoue sur la clé étrangère thread_id → tout est annulé.
    let unknown_thread = ThreadId::new();
    let ghost_run = RunId::new();
    let message = Message {
        id: MessageId::new(),
        thread_id: unknown_thread,
        run_id: None,
        role: MessageRole::User,
        content: "orphelin".to_owned(),
        usage: None,
        attachments: Vec::new(),
        created_at: T0 + 500,
    };
    let batch = CommitBatch::new(unknown_thread, T0 + 500)
        .with_events(vec![Event::MessageAdded { message }])
        .with_effects(vec![Effect::StartRun {
            thread_id: harness.thread_id,
            run_id: ghost_run,
        }]);
    assert!(matches!(
        store.commit(batch).await,
        Err(StoreError::Sqlite(_))
    ));

    assert_eq!(store.load_projections().await.unwrap(), before);
    assert_eq!(
        raw_scalar_i64(
            &path,
            &format!(
                "SELECT COUNT(*) FROM events WHERE thread_id = '{}'",
                unknown_thread
            )
        ),
        0
    );
    assert_eq!(raw_scalar_i64(&path, "SELECT COUNT(*) FROM outbox"), 0);
}

#[tokio::test]
async fn projects_are_unique_by_path() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(db_path(&dir)).unwrap();
    let project = new_project("/repos/unique");
    store.insert_project(project.clone()).await.unwrap();
    assert_eq!(
        store
            .find_project_by_path("/repos/unique".to_owned())
            .await
            .unwrap(),
        Some(project.clone())
    );
    assert_eq!(
        store
            .find_project_by_path("/repos/other".to_owned())
            .await
            .unwrap(),
        None
    );
    let duplicate = new_project("/repos/unique");
    assert!(matches!(
        store.insert_project(duplicate).await,
        Err(StoreError::ProjectAlreadyExists(path)) if path == "/repos/unique"
    ));

    let mut local = new_project("/local/notes");
    local.is_git = false;
    store.insert_project(local.clone()).await.unwrap();
    assert_eq!(
        store
            .find_project_by_path("/local/notes".to_owned())
            .await
            .unwrap(),
        Some(local.clone())
    );
    let projections = store.load_projections().await.unwrap();
    assert!(projections.projects.contains(&local));
}

#[tokio::test]
async fn projects_can_be_listed_and_fetched_by_id() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(db_path(&dir)).unwrap();
    let first = new_project("/repos/first");
    let second = new_project("/repos/second");
    store.insert_project(first.clone()).await.unwrap();
    store.insert_project(second.clone()).await.unwrap();

    let listed = store.list_projects().await.unwrap();
    assert_eq!(listed, vec![first.clone(), second.clone()]);
    assert_eq!(
        store.get_project(first.id).await.unwrap(),
        Some(first.clone())
    );
    assert_eq!(store.get_project(ProjectId::new()).await.unwrap(), None);
}

async fn setup_thread(store: &Store) -> ThreadId {
    let project = new_project("/repos/outbox");
    store.insert_project(project.clone()).await.unwrap();
    let harness = Harness::create(store.clone(), project.id).await;
    harness.thread_id
}

#[tokio::test]
async fn outbox_claim_ack_and_lane_isolation() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    let store = Store::open(&path).unwrap();
    let thread_id = setup_thread(&store).await;
    let run_a = RunId::new();
    let run_b = RunId::new();

    let effects = vec![
        Effect::StartRun {
            thread_id,
            run_id: run_a,
        },
        Effect::CaptureCheckpoint {
            thread_id,
            run_id: run_a,
        },
        Effect::CancelRun {
            thread_id,
            run_id: run_a,
        },
        Effect::Rollback {
            thread_id,
            checkpoint_id: rucher_protocol::CheckpointId::new(),
            run_id: run_b,
        },
        Effect::StartRun {
            thread_id,
            run_id: run_b,
        },
    ];
    let batch = CommitBatch::new(thread_id, T0 + 100).with_effects(effects.clone());
    store.commit(batch).await.unwrap();

    // Aucun effet disponible avant son available_at.
    assert_eq!(
        store
            .claim_outbox(Lane::Provider, T0 + 99, 5_000)
            .await
            .unwrap(),
        None
    );

    let first = store
        .claim_outbox(Lane::Provider, T0 + 200, 5_000)
        .await
        .unwrap()
        .expect("premier effet provider");
    assert_eq!(first.effect, effects[0]);
    assert_eq!(first.lane, Lane::Provider);
    assert_eq!(first.attempts, 1);
    assert_eq!(first.available_at, T0 + 100);
    assert_eq!(first.lease_until, T0 + 5_200);
    assert_eq!(first.created_at, T0 + 100);

    let vcs = store
        .claim_outbox(Lane::Vcs, T0 + 200, 5_000)
        .await
        .unwrap()
        .expect("premier effet vcs");
    assert_eq!(vcs.effect, effects[1]);
    assert_eq!(vcs.lane, Lane::Vcs);

    // Deuxième effet provider (CancelRun) avant le StartRun suivant (ordre par id).
    let second = store
        .claim_outbox(Lane::Provider, T0 + 200, 5_000)
        .await
        .unwrap()
        .expect("deuxième effet provider");
    assert_eq!(second.effect, effects[2]);

    // Acquittement puis nouvel acquittement refusé.
    store.ack_outbox(first.id).await.unwrap();
    assert!(matches!(
        store.ack_outbox(first.id).await,
        Err(StoreError::OutboxItemNotLeased(id)) if id == first.id
    ));
    assert!(matches!(
        store.ack_outbox(9_999).await,
        Err(StoreError::OutboxItemNotLeased(9_999))
    ));
    assert!(matches!(
        store
            .retry_outbox(second.id, T0 + 300, "boom".to_owned())
            .await,
        Ok(RetryOutcome::Requeued { .. })
    ));
    // Un effet remis en attente n'est plus loué.
    assert!(matches!(
        store.ack_outbox(second.id).await,
        Err(StoreError::OutboxItemNotLeased(_))
    ));
    assert!(matches!(
        store.retry_outbox(9_999, T0 + 300, "boom".to_owned()).await,
        Err(StoreError::OutboxItemNotFound(9_999))
    ));

    // Les autres effets sont toujours réclamables dans l'ordre de leur voie.
    let next_vcs = store
        .claim_outbox(Lane::Vcs, T0 + 200, 5_000)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next_vcs.effect, effects[3]);
    // À T0+1299, seul le StartRun suivant (disponible depuis T0+100) est réclamable ;
    // l'effet en échec n'est pas encore sorti de son backoff.
    let last_provider = store
        .claim_outbox(Lane::Provider, T0 + 1_299, 5_000)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(last_provider.effect, effects[4]);
    assert_eq!(last_provider.attempts, 1);
    store.ack_outbox(last_provider.id).await.unwrap();

    // À T0+1300, le backoff de 1 s est écoulé : CancelRun redevient réclamable.
    let retried = store
        .claim_outbox(Lane::Provider, T0 + 1_300, 5_000)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(retried.id, second.id);
    assert_eq!(retried.attempts, 2);
    assert_eq!(retried.effect, effects[2]);
    store.ack_outbox(retried.id).await.unwrap();
    assert!(
        store
            .claim_outbox(Lane::Provider, T0 + 1_301, 5_000)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn outbox_retry_backoff_lease_expiry_and_dead_state() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(db_path(&dir)).unwrap();
    let thread_id = setup_thread(&store).await;
    let run_id = RunId::new();
    store
        .commit(
            CommitBatch::new(thread_id, 10_000)
                .with_effects(vec![Effect::CaptureCheckpoint { thread_id, run_id }]),
        )
        .await
        .unwrap();

    // Échec 1 → backoff 1 s.
    let item = store
        .claim_outbox(Lane::Vcs, 10_000, 100)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(item.attempts, 1);
    assert_eq!(item.lease_until, 10_100);
    let outcome = store
        .retry_outbox(item.id, 10_000, "échec 1".to_owned())
        .await
        .unwrap();
    assert_eq!(
        outcome,
        RetryOutcome::Requeued {
            available_at: 11_000,
            attempts: 1
        }
    );
    assert!(
        store
            .claim_outbox(Lane::Vcs, 10_999, 100)
            .await
            .unwrap()
            .is_none()
    );

    // Échec 2 → backoff 2 s.
    let item = store
        .claim_outbox(Lane::Vcs, 11_000, 100)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(item.attempts, 2);
    assert_eq!(
        store
            .retry_outbox(item.id, 11_000, "échec 2".to_owned())
            .await
            .unwrap(),
        RetryOutcome::Requeued {
            available_at: 13_000,
            attempts: 2
        }
    );

    // Bail expiré (sans retry explicite) : l'effet est repris avec un essai de plus.
    let item = store
        .claim_outbox(Lane::Vcs, 13_000, 100)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(item.attempts, 3);
    assert_eq!(item.lease_until, 13_100);
    // Tant que le bail court, rien n'est repris.
    assert!(
        store
            .claim_outbox(Lane::Vcs, 13_050, 100)
            .await
            .unwrap()
            .is_none()
    );
    // Bail expiré : le claim suivant récupère l'effet avec un essai supplémentaire.
    let reclaimed = store
        .claim_outbox(Lane::Vcs, 13_150, 100)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reclaimed.id, item.id);
    assert_eq!(reclaimed.attempts, 4);
    assert_eq!(reclaimed.lease_until, 13_250);

    // 4e essai → backoff 8 s.
    assert_eq!(
        store
            .retry_outbox(reclaimed.id, 13_150, "échec 3".to_owned())
            .await
            .unwrap(),
        RetryOutcome::Requeued {
            available_at: 21_150,
            attempts: 4
        }
    );
    let fifth = store
        .claim_outbox(Lane::Vcs, 21_150, 100)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fifth.attempts, MAX_OUTBOX_ATTEMPTS);
    // Dernier échec → mort, jamais rejoué.
    assert_eq!(
        store
            .retry_outbox(fifth.id, 21_150, "échec final".to_owned())
            .await
            .unwrap(),
        RetryOutcome::Dead {
            attempts: MAX_OUTBOX_ATTEMPTS
        }
    );
    assert!(
        store
            .claim_outbox(Lane::Vcs, 1_000_000, 100)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn leased_effects_are_discarded_on_restart_and_never_replayed() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    let first_store = Store::open(&path).unwrap();
    let thread_id = setup_thread(&first_store).await;
    let run_a = RunId::new();
    let run_b = RunId::new();
    first_store
        .commit(CommitBatch::new(thread_id, 5_000).with_effects(vec![
            Effect::StartRun {
                thread_id,
                run_id: run_a,
            },
            Effect::StartRun {
                thread_id,
                run_id: run_b,
            },
        ]))
        .await
        .unwrap();

    // Simule un worker mort en pleine exécution : l'effet reste loué.
    let leased = first_store
        .claim_outbox(Lane::Provider, 5_000, 60_000)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(leased.attempts, 1);
    drop(first_store);

    let second_store = Store::open(&path).unwrap();
    // Le bail de run_a n'est pas expiré : il est ignoré, mais l'effet en attente
    // (run_b, jamais loué) survit au redémarrage et reste réclamable.
    let remaining = second_store
        .claim_outbox(Lane::Provider, 5_100, 60_000)
        .await
        .expect("claim après redémarrage")
        .expect("l'effet en attente doit survivre");
    assert_eq!(
        remaining.effect,
        Effect::StartRun {
            thread_id,
            run_id: run_b
        }
    );
    second_store.ack_outbox(remaining.id).await.unwrap();
    assert!(
        second_store
            .claim_outbox(Lane::Provider, 5_200, 60_000)
            .await
            .unwrap()
            .is_none()
    );

    // Seul l'effet loué par le worker mort est purgé.
    let discarded = second_store.discard_leased_outbox().await.unwrap();
    assert_eq!(discarded, 1);
    assert!(
        second_store
            .claim_outbox(Lane::Provider, 200_000, 60_000)
            .await
            .unwrap()
            .is_none()
    );
    drop(second_store);

    let conn = raw_connection(&path);
    let (state, last_error): (String, Option<String>) = conn
        .query_row(
            "SELECT state, last_error FROM outbox WHERE id = ?1",
            [leased.id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, "dead");
    assert_eq!(last_error.as_deref(), Some("discarded after restart"));
}

#[tokio::test]
async fn event_log_retention_is_bounded_per_thread() {
    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    let store = Store::open_with_options(&path, StoreOptions { event_retention: 5 }).unwrap();
    let project = new_project("/repos/retention");
    store.insert_project(project.clone()).await.unwrap();
    let harness = Harness::create(store.clone(), project.id).await;
    let thread_id = harness.thread_id;
    drop(harness);

    // 12 événements MessageAdded ⟹ 13 événements au total avec ThreadCreated.
    for index in 0..12i64 {
        let message = Message {
            id: MessageId::new(),
            thread_id,
            run_id: None,
            role: MessageRole::User,
            content: format!("message {index}"),
            usage: None,
            attachments: Vec::new(),
            created_at: T0 + 1_000 + index,
        };
        store
            .commit(
                CommitBatch::new(thread_id, T0 + 1_000 + index)
                    .with_events(vec![Event::MessageAdded { message }]),
            )
            .await
            .unwrap();
    }
    drop(store);

    let conn = raw_connection(&path);
    let mut stmt = conn
        .prepare("SELECT seq, kind FROM events WHERE thread_id = ?1 ORDER BY seq")
        .unwrap();
    let events: Vec<(i64, String)> = stmt
        .query_map([thread_id.to_string()], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        events.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
        vec![9, 10, 11, 12, 13]
    );
    assert!(events.iter().all(|(_, kind)| kind == "messageAdded"));

    // Les projections ne sont pas tronquées par la rétention du log.
    let reopened = Store::open(&path).unwrap();
    let detail = reopened
        .load_thread_detail(thread_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(detail.messages.len(), 12);
    assert_eq!(detail.messages[0].content, "message 0");
    assert_eq!(detail.messages[11].content, "message 11");
    assert_eq!(DEFAULT_EVENT_RETENTION, 500);
}

#[tokio::test]
async fn activity_entries_are_appended_and_filtered() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(db_path(&dir)).unwrap();
    let thread_a = ThreadId::new();
    let thread_b = ThreadId::new();
    let run_id = RunId::new();

    let first = store
        .append_activity(NewActivity {
            thread_id: Some(thread_a),
            run_id: Some(run_id),
            kind: ActivityKind::Info,
            message: "démarrage".to_owned(),
            created_at: T0,
        })
        .await
        .unwrap();
    let second = store
        .append_activity(NewActivity {
            thread_id: Some(thread_a),
            run_id: None,
            kind: ActivityKind::ProviderStderr,
            message: "warning: unused".to_owned(),
            created_at: T0 + 1,
        })
        .await
        .unwrap();
    let third = store
        .append_activity(NewActivity {
            thread_id: Some(thread_b),
            run_id: None,
            kind: ActivityKind::Checkpoint,
            message: "checkpoint capturé".to_owned(),
            created_at: T0 + 2,
        })
        .await
        .unwrap();
    assert!(first.id > 0 && second.id > first.id && third.id > second.id);
    assert_eq!(first.run_id, Some(run_id));

    let all_a = store.list_activity(Some(thread_a), None).await.unwrap();
    assert_eq!(all_a, vec![first.clone(), second.clone()]);
    let latest_a = store.list_activity(Some(thread_a), Some(1)).await.unwrap();
    assert_eq!(latest_a, vec![second.clone()]);
    let all = store.list_activity(None, None).await.unwrap();
    assert_eq!(all, vec![first, second, third]);
    let latest_two = store.list_activity(None, Some(2)).await.unwrap();
    assert_eq!(latest_two.len(), 2);
    assert_eq!(latest_two[1].kind, ActivityKind::Checkpoint);
}

#[tokio::test]
async fn archived_threads_are_kept_out_of_projections_but_reload_as_archived() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(db_path(&dir)).unwrap();
    let project = new_project("/repos/archive");
    store.insert_project(project.clone()).await.unwrap();
    let mut harness = Harness::create(store.clone(), project.id).await;
    let thread_id = harness.thread_id;

    harness.run(Command::ArchiveThread).await;

    let projections = store.load_projections().await.unwrap();
    assert!(projections.threads.is_empty());
    assert_eq!(projections.projects, vec![project]);
    let states = store.load_thread_states().await.unwrap();
    assert_eq!(states.len(), 1);
    assert_eq!(states[0].lifecycle, rucher_core::ThreadLifecycle::Archived);
    assert_eq!(states[0], harness.state);
    let detail = store
        .load_thread_detail(thread_id)
        .await
        .unwrap()
        .expect("thread archivé toujours lisible");
    assert_eq!(detail.summary.status, rucher_protocol::ThreadStatus::Idle);
}

#[tokio::test]
async fn raw_effect_helpers_remain_consistent() {
    // Vérifie que le raccourci `commit_effects` délègue bien à `rucher-core`.
    let thread_id = ThreadId::new();
    let run_id = RunId::new();
    let events = vec![
        Event::TurnQueued {
            run: Run {
                id: run_id,
                thread_id,
                status: rucher_protocol::RunStatus::Queued,
                error: None,
                usage: None,
                diff_stats: None,
                created_at: T0,
                started_at: None,
                finished_at: None,
            },
        },
        Event::RunPromoted {
            thread_id,
            run_id,
            at: T0,
        },
    ];
    assert_eq!(
        commit_effects(&events),
        vec![Effect::StartRun { thread_id, run_id }]
    );
    assert_eq!(
        lane_for_effect(&Effect::StartRun { thread_id, run_id }),
        Lane::Provider
    );
    assert_eq!(Lane::Provider.to_string(), "provider");
    assert_eq!(Lane::Vcs.to_string(), "vcs");
}

#[tokio::test]
async fn plan_and_commands_are_loaded_from_meta() {
    use rucher_protocol::{PlanEntry, PlanEntryStatus, ProviderCommand};

    let dir = TempDir::new().unwrap();
    let store = Store::open(db_path(&dir)).unwrap();
    let project = new_project("/repos/plan-commands");
    store.insert_project(project.clone()).await.unwrap();
    let harness = Harness::create(store.clone(), project.id).await;
    let thread_id = harness.thread_id;

    // Sans meta : listes vides par défaut.
    let detail = store
        .load_thread_detail(thread_id)
        .await
        .unwrap()
        .expect("thread");
    assert!(detail.plan.is_empty());
    assert!(detail.available_commands.is_empty());

    let plan = vec![
        PlanEntry {
            content: "Première étape".to_owned(),
            status: PlanEntryStatus::Completed,
            priority: None,
        },
        PlanEntry {
            content: "Deuxième étape".to_owned(),
            status: PlanEntryStatus::InProgress,
            priority: Some("high".to_owned()),
        },
    ];
    let commands = vec![ProviderCommand {
        name: "compact".to_owned(),
        description: "Résumer la conversation".to_owned(),
        input_hint: Some("<instructions>".to_owned()),
    }];
    store
        .set_meta(
            format!("thread_plan:{thread_id}"),
            serde_json::to_string(&plan).unwrap(),
        )
        .await
        .unwrap();
    store
        .set_meta(
            format!("thread_commands:{thread_id}"),
            serde_json::to_string(&commands).unwrap(),
        )
        .await
        .unwrap();

    let detail = store
        .load_thread_detail(thread_id)
        .await
        .unwrap()
        .expect("thread");
    assert_eq!(detail.plan, plan);
    assert_eq!(detail.available_commands, commands);

    // JSON invalide dans meta : repli silencieux sur les listes vides.
    store
        .set_meta(format!("thread_plan:{thread_id}"), "pas-du-json".to_owned())
        .await
        .unwrap();
    let detail = store
        .load_thread_detail(thread_id)
        .await
        .unwrap()
        .expect("thread");
    assert!(detail.plan.is_empty());
    assert_eq!(detail.available_commands, commands);
}

#[test]
fn enum_from_db_round_trips_all_stored_enums_without_value_string() {
    use rucher_protocol::{ActivityKind, MessageRole, RunStatus, SubagentStatus};

    use crate::projections::{enum_from_db, enum_to_db};

    fn round_trip<T>(value: T)
    where
        T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
    {
        let stored = enum_to_db(&value).unwrap();
        assert_eq!(enum_from_db::<T>(&stored).unwrap(), value);
    }

    for mode in RuntimeMode::ALL {
        round_trip(mode);
    }
    for status in [
        RunStatus::Queued,
        RunStatus::Running,
        RunStatus::WaitingPermission,
        RunStatus::Completed,
        RunStatus::Failed,
        RunStatus::Cancelled,
        RunStatus::Interrupted,
    ] {
        round_trip(status);
    }
    for role in [
        MessageRole::User,
        MessageRole::Assistant,
        MessageRole::System,
    ] {
        round_trip(role);
    }
    for kind in [
        ActivityKind::Info,
        ActivityKind::ProviderStderr,
        ActivityKind::Effect,
        ActivityKind::Checkpoint,
        ActivityKind::Git,
        ActivityKind::Permission,
        ActivityKind::Tool,
        ActivityKind::Error,
    ] {
        round_trip(kind);
    }
    for status in [
        SubagentStatus::Running,
        SubagentStatus::Completed,
        SubagentStatus::Failed,
        SubagentStatus::Cancelled,
    ] {
        round_trip(status);
    }
    assert!(matches!(
        enum_from_db::<RunStatus>("pas-un-statut"),
        Err(StoreError::InvalidStoredValue(_))
    ));
}

#[tokio::test]
async fn list_threads_filters_project_and_archived_in_sql() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(db_path(&dir)).unwrap();
    let project_a = new_project("/repos/list-a");
    let project_b = new_project("/repos/list-b");
    store.insert_project(project_a.clone()).await.unwrap();
    store.insert_project(project_b.clone()).await.unwrap();

    let harness_a = Harness::create(store.clone(), project_a.id).await;
    let harness_b = Harness::create(store.clone(), project_b.id).await;
    let mut harness_c = Harness::create(store.clone(), project_a.id).await;
    let (thread_a, thread_b, thread_c) = (
        harness_a.thread_id,
        harness_b.thread_id,
        harness_c.thread_id,
    );
    harness_c.run(Command::ArchiveThread).await;

    let all = store.list_threads(true, None).await.unwrap();
    let all_ids: Vec<ThreadId> = all.iter().map(|summary| summary.id).collect();
    assert_eq!(
        all_ids,
        vec![thread_a, thread_b, thread_c],
        "ordre created_at, rowid"
    );
    assert!(all.iter().find(|s| s.id == thread_c).unwrap().archived);

    // Même résultat qu'un filtrage en mémoire du plein listing.
    let expected_a: Vec<_> = all
        .iter()
        .filter(|summary| summary.project_id == project_a.id)
        .cloned()
        .collect();
    let filtered_a = store.list_threads(true, Some(project_a.id)).await.unwrap();
    assert_eq!(filtered_a, expected_a);

    let active_a = store.list_threads(false, Some(project_a.id)).await.unwrap();
    assert_eq!(
        active_a.iter().map(|s| s.id).collect::<Vec<_>>(),
        vec![thread_a],
        "les archivés sont exclus sans include_archived"
    );
    assert!(
        store
            .list_threads(true, Some(ProjectId::new()))
            .await
            .unwrap()
            .is_empty()
    );

    // Le résumé unitaire suit la même sémantique, archivés inclus.
    let summary_c = store
        .get_thread_summary(thread_c)
        .await
        .unwrap()
        .expect("thread archivé");
    assert!(summary_c.archived);
    assert_eq!(
        store.get_thread_summary(ThreadId::new()).await.unwrap(),
        None
    );
}

#[tokio::test]
async fn get_thread_summary_matches_detail_and_total_usage_partial_null() {
    use rucher_protocol::Usage;

    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    let store = Store::open(&path).unwrap();
    let project = new_project("/repos/summary-sql");
    store.insert_project(project.clone()).await.unwrap();
    let mut harness = Harness::create(store.clone(), project.id).await;
    let thread_id = harness.thread_id;

    // Thread frais : idle, aucun run actif, usage total nul.
    let idle = store
        .get_thread_summary(thread_id)
        .await
        .unwrap()
        .expect("résumé");
    assert_eq!(idle.status, rucher_protocol::ThreadStatus::Idle);
    assert!(idle.active_run.is_none());
    assert_eq!(idle.total_usage, None);
    let detail = store
        .load_thread_detail(thread_id)
        .await
        .unwrap()
        .expect("détail");
    assert_eq!(idle, detail.summary);

    let run1 = send_message(&mut harness, "premier").await;
    harness.run(Command::RunStarted { run_id: run1 }).await;
    harness
        .run(Command::ProviderTurnCompleted {
            run_id: run1,
            content: "réponse un".to_owned(),
            usage: Some(Usage {
                input_tokens: 120,
                output_tokens: 48,
            }),
        })
        .await;
    let run2 = send_message(&mut harness, "deuxième").await;
    let run3 = send_message(&mut harness, "troisième").await;
    harness.run(Command::RunStarted { run_id: run2 }).await;
    harness
        .run(Command::ProviderPermissionRequested {
            run_id: run2,
            tool: "shell".to_owned(),
            detail: "cargo test".to_owned(),
            risk: None,
        })
        .await;
    let _ = run3;

    let detail = store
        .load_thread_detail(thread_id)
        .await
        .unwrap()
        .expect("détail");
    let summary = store
        .get_thread_summary(thread_id)
        .await
        .unwrap()
        .expect("résumé");
    assert_eq!(
        summary, detail.summary,
        "SQL dédié = résumé de build_detail"
    );
    assert_eq!(
        summary.status,
        rucher_protocol::ThreadStatus::WaitingPermission
    );
    assert_eq!(summary.active_run.as_ref().unwrap().id, run2);
    assert_eq!(
        summary.total_usage,
        Some(Usage {
            input_tokens: 120,
            output_tokens: 48,
        }),
        "run2 encore actif sans usage : seuls les côtés non nuls comptent"
    );
    assert_eq!(
        store.list_threads(false, Some(project.id)).await.unwrap(),
        vec![summary.clone()]
    );

    // get_run ciblé : identique aux runs du détail, None sinon.
    assert_eq!(
        store.get_run(thread_id, run2).await.unwrap(),
        detail.runs.iter().find(|run| run.id == run2).cloned()
    );
    assert_eq!(
        store.get_run(thread_id, run1).await.unwrap(),
        detail.runs.iter().find(|run| run.id == run1).cloned()
    );
    assert_eq!(store.get_run(thread_id, RunId::new()).await.unwrap(), None);
    assert_eq!(
        store.get_run(ThreadId::new(), run2).await.unwrap(),
        None,
        "un run d'un autre thread n'est pas visible"
    );

    // NULL partiel : SUM ignore les NULL par colonne ; run2/run3 n'ont aucun
    // usage, donc annuler l'output de run1 rend SUM(output) = NULL alors que
    // SUM(input) = 120 → total None (sémantique read_usage : les deux côtés
    // agrégés doivent être non nuls).
    let conn = raw_connection(&path);
    conn.execute(
        "UPDATE runs SET usage_output = NULL WHERE id = ?1",
        rusqlite::params![run1.to_string()],
    )
    .unwrap();
    drop(conn);
    let summary = store
        .get_thread_summary(thread_id)
        .await
        .unwrap()
        .expect("résumé");
    let detail = store
        .load_thread_detail(thread_id)
        .await
        .unwrap()
        .expect("détail");
    assert_eq!(summary.total_usage, None, "output agrégé nul → total None");
    assert_eq!(summary, detail.summary);
}

#[tokio::test]
async fn thread_info_queries_cover_workspace_git_send_and_missing() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(db_path(&dir)).unwrap();
    let project = new_project("/repos/infos");
    store.insert_project(project.clone()).await.unwrap();
    let mut harness = Harness::create(store.clone(), project.id).await;
    let thread_id = harness.thread_id;

    assert_eq!(
        store.thread_workspace_info(thread_id).await.unwrap(),
        Some(ThreadWorkspaceInfo {
            project_id: project.id,
            worktree_path: Some("/worktrees/demo".to_owned()),
            pending_restore: false,
            archived: false,
        })
    );
    assert_eq!(
        store.thread_git_info(thread_id).await.unwrap(),
        Some(ThreadGitInfo {
            project_id: project.id,
            worktree: Some(WorktreeInfo {
                path: "/worktrees/demo".to_owned(),
                branch: "rucher/demo".to_owned(),
            }),
            pending_restore: false,
            archived: false,
        })
    );
    assert_eq!(
        store.thread_send_info(thread_id).await.unwrap(),
        Some(ThreadSendInfo {
            project_id: project.id,
            title: "Thread de test".to_owned(),
            has_user_message: false,
        })
    );

    let unknown = ThreadId::new();
    assert_eq!(store.thread_workspace_info(unknown).await.unwrap(), None);
    assert_eq!(store.thread_git_info(unknown).await.unwrap(), None);
    assert_eq!(store.thread_send_info(unknown).await.unwrap(), None);

    send_message(&mut harness, "bonjour").await;
    assert!(
        store
            .thread_send_info(thread_id)
            .await
            .unwrap()
            .expect("info")
            .has_user_message,
        "EXISTS doit voir le message utilisateur"
    );

    // Archivage sur un thread libre (un run actif rend le thread occupé).
    let mut archived_harness = Harness::create(store.clone(), project.id).await;
    archived_harness.run(Command::ArchiveThread).await;
    let workspace = store
        .thread_workspace_info(archived_harness.thread_id)
        .await
        .unwrap()
        .expect("info");
    assert!(workspace.archived);
    assert!(!workspace.pending_restore);

    // pending_restore : colonne non nulle sur un second thread restauré.
    let mut restoring = Harness::create(store.clone(), project.id).await;
    let checkpoint = complete_turn(&mut restoring, "tour").await;
    restoring
        .run(Command::RestoreCheckpoint {
            restore_id: RestoreId::new(),
            checkpoint_id: checkpoint,
            conversation_rollback: false,
            agent_delegates: false,
        })
        .await;
    let workspace = store
        .thread_workspace_info(restoring.thread_id)
        .await
        .unwrap()
        .expect("info");
    assert!(workspace.pending_restore);
    let git = store
        .thread_git_info(restoring.thread_id)
        .await
        .unwrap()
        .expect("info");
    assert!(git.pending_restore);
    assert!(git.worktree.is_some());
}

#[tokio::test]
async fn load_queue_and_list_checkpoints_match_detail() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(db_path(&dir)).unwrap();
    let project = new_project("/repos/queue-checkpoints");
    store.insert_project(project.clone()).await.unwrap();
    let mut harness = Harness::create(store.clone(), project.id).await;
    let thread_id = harness.thread_id;

    assert_eq!(store.load_queue(thread_id).await.unwrap(), Some(Vec::new()));
    assert_eq!(
        store.list_checkpoints(thread_id).await.unwrap(),
        Some(Vec::new())
    );

    let checkpoint = complete_turn(&mut harness, "un").await;
    send_message(&mut harness, "deux").await;
    send_message(&mut harness, "trois").await;
    send_message(&mut harness, "quatre").await;

    let detail = store
        .load_thread_detail(thread_id)
        .await
        .unwrap()
        .expect("détail");
    assert!(!detail.queue.is_empty(), "au moins un tour en file");
    assert_eq!(
        store.load_queue(thread_id).await.unwrap(),
        Some(detail.queue.clone()),
        "requête ciblée = file construite par build_detail"
    );
    assert_eq!(
        store.list_checkpoints(thread_id).await.unwrap(),
        Some(detail.checkpoints.clone())
    );
    assert_eq!(detail.checkpoints[0].id, checkpoint);

    let unknown = ThreadId::new();
    assert_eq!(store.load_queue(unknown).await.unwrap(), None);
    assert_eq!(store.list_checkpoints(unknown).await.unwrap(), None);
}

#[tokio::test]
async fn purge_activity_keeps_newest_entries_per_thread() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(db_path(&dir)).unwrap();
    let thread_a = ThreadId::new();
    let thread_b = ThreadId::new();

    let append = |thread_id, message: String, created_at: i64| {
        let store = store.clone();
        async move {
            store
                .append_activity(NewActivity {
                    thread_id,
                    run_id: None,
                    kind: ActivityKind::Info,
                    message,
                    created_at,
                })
                .await
                .unwrap()
        }
    };
    for index in 0..5 {
        append(Some(thread_a), format!("a{index}"), T0 + index).await;
    }
    for index in 0..3 {
        append(Some(thread_b), format!("b{index}"), T0 + 10 + index).await;
    }
    for index in 0..4 {
        append(None, format!("n{index}"), T0 + 20 + index).await;
    }

    // 5→2 (a), 3→2 (b), 4→2 (sans thread, groupe unique) : 3+1+2 suppressions.
    assert_eq!(store.purge_activity(2).await.unwrap(), 6);

    let remaining = store.list_activity(None, None).await.unwrap();
    let messages_of = |thread_id: Option<ThreadId>| -> Vec<String> {
        remaining
            .iter()
            .filter(|entry| entry.thread_id == thread_id)
            .map(|entry| entry.message.clone())
            .collect()
    };
    assert_eq!(messages_of(Some(thread_a)), vec!["a3", "a4"]);
    assert_eq!(messages_of(Some(thread_b)), vec!["b1", "b2"]);
    assert_eq!(messages_of(None), vec!["n2", "n3"]);

    // Idempotent une fois borné, puis purge totale à 0.
    assert_eq!(store.purge_activity(2).await.unwrap(), 0);
    assert_eq!(store.purge_activity(0).await.unwrap(), 6);
    assert!(store.list_activity(None, None).await.unwrap().is_empty());
}

#[tokio::test]
async fn search_threads_snippet_index_is_in_chars_with_accents_and_emoji() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(db_path(&dir)).unwrap();
    let project = new_project("/repos/search-chars");
    store.insert_project(project.clone()).await.unwrap();
    let mut harness = Harness::create(store.clone(), project.id).await;

    send_message(
        &mut harness,
        &format!("{}aiguille dans le foin", "é".repeat(50)),
    )
    .await;
    send_message(&mut harness, &format!("{}repère perdu", "😀".repeat(50))).await;
    let cible_content = format!("cible {}", "é".repeat(100));
    send_message(&mut harness, &cible_content).await;

    let search = |query: &str| {
        let store = store.clone();
        let query = query.to_owned();
        async move { store.search_threads(query, None, true, None).await.unwrap() }
    };

    // 50 « é » avant la cible : départ à 40 caractères avant, pas en octets.
    let result = search("AIGUILLE").await;
    let hit = result
        .hits
        .iter()
        .find(|hit| hit.kind == rucher_protocol::SearchHitKind::Message)
        .expect("hit message");
    assert_eq!(
        hit.snippet,
        format!("{}aiguille dans le foin", "é".repeat(40))
    );

    // Emoji (4 octets) avant la cible, requête accentuée en majuscules.
    let result = search("REPÈRE").await;
    let hit = result
        .hits
        .iter()
        .find(|hit| hit.kind == rucher_protocol::SearchHitKind::Message)
        .expect("hit message");
    assert_eq!(hit.snippet, format!("{}repère perdu", "😀".repeat(40)));

    // Cible avant les caractères multibyte : extrait complet (106 car.).
    let result = search("CIBLE").await;
    let hit = result
        .hits
        .iter()
        .find(|hit| hit.kind == rucher_protocol::SearchHitKind::Message)
        .expect("hit message");
    assert_eq!(hit.snippet, cible_content);

    // Le filtre projet reste appliqué (poussé en SQL), résultats inchangés.
    let filtered = store
        .search_threads("AIGUILLE".to_owned(), Some(ProjectId::new()), true, None)
        .await
        .unwrap();
    assert!(filtered.threads.is_empty());
    assert!(filtered.hits.is_empty());
    let included = store
        .search_threads("aiguille".to_owned(), Some(project.id), true, None)
        .await
        .unwrap();
    assert_eq!(included.threads.len(), 1);
}

#[tokio::test]
async fn outbox_commit_with_effects_wakes_notifier() {
    let dir = TempDir::new().unwrap();
    let store = Store::open(db_path(&dir)).unwrap();
    let thread_id = setup_thread(&store).await;

    let notifier = store.outbox_notifier();
    // `notify_waiters` ne conserve aucun permis : l'attenteur doit être
    // enregistré (enable) AVANT le commit, comme le worker avant son claim.
    let mut notified = Box::pin(notifier.notified());
    notified.as_mut().enable();
    store
        .commit(
            CommitBatch::new(thread_id, T0 + 100).with_effects(vec![Effect::StartRun {
                thread_id,
                run_id: RunId::new(),
            }]),
        )
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), notified)
        .await
        .expect("le commit avec effets doit réveiller le worker");
}

#[tokio::test]
async fn subagent_transcript_is_neither_persisted_nor_loaded_but_legacy_is_preserved() {
    use rucher_protocol::{SubagentInfo, SubagentStatus};

    let dir = TempDir::new().unwrap();
    let path = db_path(&dir);
    let store = Store::open(&path).unwrap();
    let project = new_project("/repos/subagent-transcript");
    store.insert_project(project.clone()).await.unwrap();
    let harness = Harness::create(store.clone(), project.id).await;
    let thread_id = harness.thread_id;
    let run_id = RunId::new();
    let base = SubagentInfo {
        id: "rucher-transcript-1".to_owned(),
        parent_run_id: Some(run_id),
        name: "explorer".to_owned(),
        status: SubagentStatus::Running,
        summary: None,
    };
    store
        .upsert_subagent(thread_id, base.clone(), T0)
        .await
        .unwrap();

    let stored: String = raw_connection(&path)
        .query_row(
            "SELECT transcript FROM subagents WHERE id = ?1",
            rusqlite::params![base.id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(stored, "[]", "aucune sérialisation du transcript");
    let detail = store
        .load_thread_detail(thread_id)
        .await
        .unwrap()
        .expect("thread");
    assert_eq!(detail.subagents[0].status, SubagentStatus::Running);

    // Une valeur historique en base survit à un upsert ultérieur.
    raw_connection(&path)
        .execute(
            "UPDATE subagents SET transcript = '[\"héritage\"]' WHERE id = ?1",
            rusqlite::params![base.id],
        )
        .unwrap();
    let mut completed = base;
    completed.status = SubagentStatus::Completed;
    store
        .upsert_subagent(thread_id, completed, T0 + 1)
        .await
        .unwrap();
    let stored: String = raw_connection(&path)
        .query_row(
            "SELECT transcript FROM subagents WHERE id = ?1",
            rusqlite::params!["rucher-transcript-1"],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        stored, "[\"héritage\"]",
        "le transcript stocké n'est pas écrasé"
    );
    let detail = store
        .load_thread_detail(thread_id)
        .await
        .unwrap()
        .expect("thread");
    assert_eq!(detail.subagents[0].status, SubagentStatus::Completed);
}
