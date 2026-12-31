use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;

use crate::error::StoreError;

/// Version de schéma attendue par ce binaire.
pub(crate) const LATEST_SCHEMA_VERSION: i64 = 7;

/// Migrations versionnées : l'index + 1 correspond à `PRAGMA user_version`.
const MIGRATIONS: &[&str] = &[
    MIGRATION_1,
    MIGRATION_2,
    MIGRATION_3,
    MIGRATION_4,
    MIGRATION_5,
    MIGRATION_6,
    MIGRATION_7,
];

const MIGRATION_1: &str = r#"
CREATE TABLE projects (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    path TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL
);

CREATE TABLE threads (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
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

CREATE TABLE runs (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    status TEXT NOT NULL,
    error TEXT,
    usage_input INTEGER,
    usage_output INTEGER,
    created_at INTEGER NOT NULL,
    started_at INTEGER,
    finished_at INTEGER
);
CREATE INDEX idx_runs_thread ON runs(thread_id, created_at);

CREATE TABLE messages (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    run_id TEXT REFERENCES runs(id) ON DELETE SET NULL DEFERRABLE INITIALLY DEFERRED,
    role TEXT NOT NULL,
    content TEXT NOT NULL,
    usage_input INTEGER,
    usage_output INTEGER,
    created_at INTEGER NOT NULL
);
CREATE INDEX idx_messages_thread ON messages(thread_id, created_at);

CREATE TABLE permissions (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    tool TEXT NOT NULL,
    detail TEXT NOT NULL,
    risk TEXT,
    created_at INTEGER NOT NULL
);
CREATE INDEX idx_permissions_thread ON permissions(thread_id);

CREATE TABLE checkpoints (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    run_id TEXT NOT NULL UNIQUE REFERENCES runs(id) ON DELETE CASCADE,
    git_ref TEXT NOT NULL,
    commit_hash TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX idx_checkpoints_thread ON checkpoints(thread_id, created_at);

CREATE TABLE events (
    thread_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    kind TEXT NOT NULL,
    payload TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (thread_id, seq)
);

CREATE TABLE outbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    thread_id TEXT,
    lane TEXT NOT NULL,
    kind TEXT NOT NULL,
    payload TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'pending'
        CHECK (state IN ('pending', 'leased', 'acked', 'dead')),
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    available_at INTEGER NOT NULL,
    lease_until INTEGER,
    last_error TEXT,
    created_at INTEGER NOT NULL
);
CREATE INDEX idx_outbox_state_kind_available ON outbox(state, kind, available_at);
CREATE INDEX idx_outbox_claim ON outbox(state, lane, available_at);

CREATE TABLE activity (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    thread_id TEXT,
    run_id TEXT,
    kind TEXT NOT NULL,
    message TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX idx_activity_thread ON activity(thread_id, id);

CREATE TABLE meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
"#;

/// Les projets existants étaient nécessairement des dépôts Git.
const MIGRATION_2: &str = r#"
ALTER TABLE projects ADD COLUMN is_git INTEGER NOT NULL DEFAULT 1;
"#;

/// Variante de modèle choisie pour un thread (`provider/model#variant`).
const MIGRATION_3: &str = r#"
ALTER TABLE threads ADD COLUMN model_variant TEXT;
"#;

/// Protocole v2 : organisation des threads, file ordonnée, pièces jointes.
const MIGRATION_4: &str = r#"
ALTER TABLE threads ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
ALTER TABLE threads ADD COLUMN settled INTEGER NOT NULL DEFAULT 0;
ALTER TABLE threads ADD COLUMN snoozed_until INTEGER;
ALTER TABLE threads ADD COLUMN last_read_at INTEGER;
ALTER TABLE threads ADD COLUMN unread INTEGER NOT NULL DEFAULT 0;
ALTER TABLE runs ADD COLUMN queue_position INTEGER;
ALTER TABLE messages ADD COLUMN attachments TEXT NOT NULL DEFAULT '[]';
"#;

/// Protocole v2 : sous-agents délégués persistés par thread.
const MIGRATION_5: &str = r#"
CREATE TABLE subagents (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
    parent_run_id TEXT,
    name TEXT NOT NULL,
    status TEXT NOT NULL,
    summary TEXT,
    transcript TEXT NOT NULL DEFAULT '[]',
    updated_at INTEGER NOT NULL
);
CREATE INDEX idx_subagents_thread ON subagents(thread_id);
"#;

/// Agent spécialisé intégré associé au thread (`agent_id` optionnel).
const MIGRATION_6: &str = "ALTER TABLE threads ADD COLUMN agent_id TEXT;";

/// Restauration en cours (time travel) sérialisée en JSON, le cas échéant.
const MIGRATION_7: &str = "ALTER TABLE threads ADD COLUMN pending_restore TEXT;";

/// Ouvre la connexion, configure SQLite (WAL, FK, busy_timeout) et migre.
pub(crate) fn open_connection(path: &Path) -> Result<Connection, StoreError> {
    let mut conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_secs(5))?;

    let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(StoreError::InvalidStoredValue(format!(
            "failed to enable WAL journal mode (got {mode})"
        )));
    }
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA synchronous = NORMAL;")?;
    migrate(&mut conn)?;
    Ok(conn)
}

pub(crate) fn migrate(conn: &mut Connection) -> Result<(), StoreError> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version > LATEST_SCHEMA_VERSION {
        return Err(StoreError::UnsupportedSchema(version));
    }
    for (index, sql) in MIGRATIONS.iter().enumerate() {
        let target = (index + 1) as i64;
        if target <= version {
            continue;
        }
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", target)?;
        tx.commit()?;
    }
    Ok(())
}
