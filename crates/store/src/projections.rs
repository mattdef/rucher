use std::collections::VecDeque;
use std::fmt::Display;
use std::str::FromStr;

use rucher_core::{Effect, Event, ThreadConfig, ThreadLifecycle, ThreadState};
use rucher_protocol::{
    ActivityEntry, ActivityKind, Checkpoint, CheckpointId, Message, MessageRole, PermissionId,
    PermissionRequest, Project, ProjectId, Run, RunId, RunStatus, RuntimeMode, ThreadDetail,
    ThreadId, ThreadStatus, ThreadSummary, Usage, WorktreeInfo,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::error::StoreError;

/// Lot atomique : événements de domaine, projections et effets outbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitBatch {
    pub thread_id: ThreadId,
    /// Horodatage (ms UTC) utilisé pour `available_at`/`created_at` des effets.
    pub now: i64,
    pub events: Vec<Event>,
    pub effects: Vec<Effect>,
}

impl CommitBatch {
    pub fn new(thread_id: ThreadId, now: i64) -> Self {
        Self {
            thread_id,
            now,
            events: Vec::new(),
            effects: Vec::new(),
        }
    }

    pub fn with_events(mut self, events: Vec<Event>) -> Self {
        self.events = events;
        self
    }

    pub fn with_effects(mut self, effects: Vec<Effect>) -> Self {
        self.effects = effects;
        self
    }
}

/// Nouvelle entrée d'activité à persister (l'id est attribué par SQLite).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewActivity {
    pub thread_id: Option<ThreadId>,
    pub run_id: Option<RunId>,
    pub kind: ActivityKind,
    pub message: String,
    pub created_at: i64,
}

/// Snapshot complet des projections, utilisé au démarrage et par les clients.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Projections {
    pub projects: Vec<Project>,
    pub threads: Vec<ThreadDetail>,
    pub activity: Vec<ActivityEntry>,
}

pub(crate) fn enum_to_db<T: Serialize>(value: &T) -> Result<String, StoreError> {
    match serde_json::to_value(value)? {
        Value::String(text) => Ok(text),
        other => Err(StoreError::InvalidStoredValue(format!(
            "expected enum string, got {other}"
        ))),
    }
}

pub(crate) fn enum_from_db<T: DeserializeOwned>(value: &str) -> Result<T, StoreError> {
    serde_json::from_value(Value::String(value.to_owned())).map_err(StoreError::from)
}

fn parse_id<T>(value: &str) -> Result<T, StoreError>
where
    T: FromStr,
    T::Err: Display,
{
    value
        .parse::<T>()
        .map_err(|err| StoreError::InvalidStoredValue(format!("invalid id '{value}': {err}")))
}

fn usage_cols(usage: Option<Usage>) -> (Option<i64>, Option<i64>) {
    match usage {
        Some(usage) => (
            Some(usage.input_tokens.min(i64::MAX as u64) as i64),
            Some(usage.output_tokens.min(i64::MAX as u64) as i64),
        ),
        None => (None, None),
    }
}

fn read_usage(input: Option<i64>, output: Option<i64>) -> Option<Usage> {
    match (input, output) {
        (Some(input_tokens), Some(output_tokens)) => Some(Usage {
            input_tokens: input_tokens.max(0) as u64,
            output_tokens: output_tokens.max(0) as u64,
        }),
        _ => None,
    }
}

fn role_rank(role: MessageRole) -> u8 {
    match role {
        MessageRole::User => 0,
        MessageRole::Assistant => 1,
        MessageRole::System => 2,
    }
}

// --- Écriture des projections (dans la transaction de commit) --------------

pub(crate) fn apply_event(
    tx: &Transaction<'_>,
    thread_id: ThreadId,
    event: &Event,
) -> Result<(), StoreError> {
    match event {
        Event::ThreadCreated {
            thread_id,
            config,
            created_at,
        } => insert_thread(tx, *thread_id, config, *created_at)?,
        Event::ThreadArchived { at } => {
            let changed = tx.execute(
                "UPDATE threads SET archived = 1, updated_at = MAX(updated_at, ?2) WHERE id = ?1",
                params![thread_id.to_string(), at],
            )?;
            if changed == 0 {
                return Err(StoreError::ThreadNotFound(thread_id));
            }
        }
        Event::MessageAdded { message } => {
            insert_message(tx, message)?;
            touch_thread(tx, thread_id, message.created_at)?;
        }
        Event::TurnQueued { run } => {
            insert_run(tx, run)?;
            touch_thread(tx, thread_id, run.created_at)?;
        }
        Event::RunPromoted { run_id, at, .. } => {
            let changed = tx.execute(
                "UPDATE threads SET active_run_id = ?2, updated_at = MAX(updated_at, ?3) \
                 WHERE id = ?1",
                params![thread_id.to_string(), run_id.to_string(), at],
            )?;
            if changed == 0 {
                return Err(StoreError::ThreadNotFound(thread_id));
            }
        }
        Event::RunStarted { run_id, started_at } => {
            let status = enum_to_db(&RunStatus::Running)?;
            tx.execute(
                "UPDATE runs SET status = ?2, started_at = ?3 WHERE id = ?1",
                params![run_id.to_string(), status, started_at],
            )?;
            touch_thread(tx, thread_id, *started_at)?;
        }
        Event::PermissionRequested { permission } => {
            tx.execute(
                "INSERT INTO permissions (id, thread_id, run_id, tool, detail, risk, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    permission.id.to_string(),
                    permission.thread_id.to_string(),
                    permission.run_id.to_string(),
                    permission.tool,
                    permission.detail,
                    permission.risk,
                    permission.created_at,
                ],
            )?;
            let status = enum_to_db(&RunStatus::WaitingPermission)?;
            tx.execute(
                "UPDATE runs SET status = ?2 WHERE id = ?1",
                params![permission.run_id.to_string(), status],
            )?;
            touch_thread(tx, thread_id, permission.created_at)?;
        }
        Event::PermissionResolved {
            run_id,
            permission_id,
            resolved_at,
            ..
        } => {
            tx.execute(
                "DELETE FROM permissions WHERE id = ?1",
                params![permission_id.to_string()],
            )?;
            let remaining: i64 = tx.query_row(
                "SELECT COUNT(*) FROM permissions WHERE run_id = ?1",
                params![run_id.to_string()],
                |row| row.get(0),
            )?;
            if remaining == 0 {
                let running = enum_to_db(&RunStatus::Running)?;
                let waiting = enum_to_db(&RunStatus::WaitingPermission)?;
                tx.execute(
                    "UPDATE runs SET status = ?2 WHERE id = ?1 AND status = ?3",
                    params![run_id.to_string(), running, waiting],
                )?;
            }
            touch_thread(tx, thread_id, *resolved_at)?;
        }
        Event::RunCompleted {
            run_id,
            message,
            usage,
            finished_at,
            ..
        } => {
            let status = enum_to_db(&RunStatus::Completed)?;
            let (usage_input, usage_output) = usage_cols(*usage);
            tx.execute(
                "UPDATE runs SET status = ?2, error = NULL, usage_input = ?3, \
                 usage_output = ?4, finished_at = ?5 WHERE id = ?1",
                params![
                    run_id.to_string(),
                    status,
                    usage_input,
                    usage_output,
                    finished_at
                ],
            )?;
            clear_active_run(tx, thread_id, *run_id, *finished_at)?;
            clear_permissions(tx, *run_id)?;
            if let Some(message) = message {
                insert_message(tx, message)?;
            }
        }
        Event::RunFailed {
            run_id,
            error,
            finished_at,
        } => {
            let status = enum_to_db(&RunStatus::Failed)?;
            tx.execute(
                "UPDATE runs SET status = ?2, error = ?3, finished_at = ?4 WHERE id = ?1",
                params![run_id.to_string(), status, error, finished_at],
            )?;
            clear_active_run(tx, thread_id, *run_id, *finished_at)?;
            clear_permissions(tx, *run_id)?;
        }
        Event::RunCancelled {
            run_id,
            finished_at,
            ..
        } => {
            let status = enum_to_db(&RunStatus::Cancelled)?;
            tx.execute(
                "UPDATE runs SET status = ?2, finished_at = ?3 WHERE id = ?1",
                params![run_id.to_string(), status, finished_at],
            )?;
            clear_active_run(tx, thread_id, *run_id, *finished_at)?;
            clear_permissions(tx, *run_id)?;
        }
        Event::RunInterrupted {
            run_id,
            finished_at,
            ..
        } => {
            let status = enum_to_db(&RunStatus::Interrupted)?;
            tx.execute(
                "UPDATE runs SET status = ?2, finished_at = ?3 WHERE id = ?1",
                params![run_id.to_string(), status, finished_at],
            )?;
            clear_active_run(tx, thread_id, *run_id, *finished_at)?;
            clear_permissions(tx, *run_id)?;
        }
        Event::CheckpointRecorded { checkpoint } => {
            tx.execute(
                "INSERT INTO checkpoints \
                 (id, thread_id, run_id, git_ref, commit_hash, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    checkpoint.id.to_string(),
                    checkpoint.thread_id.to_string(),
                    checkpoint.run_id.to_string(),
                    checkpoint.git_ref,
                    checkpoint.commit,
                    checkpoint.created_at,
                ],
            )?;
            touch_thread(tx, thread_id, checkpoint.created_at)?;
        }
        Event::RollbackRequested { .. } => {}
    }
    Ok(())
}

fn insert_thread(
    tx: &Transaction<'_>,
    thread_id: ThreadId,
    config: &ThreadConfig,
    created_at: i64,
) -> Result<(), StoreError> {
    let runtime_mode = enum_to_db(&config.runtime_mode)?;
    let (worktree_path, branch) = match &config.worktree {
        Some(worktree) => (Some(worktree.path.as_str()), Some(worktree.branch.as_str())),
        None => (None, None),
    };
    tx.execute(
        "INSERT INTO threads \
         (id, project_id, title, provider_id, model_id, model_variant, runtime_mode, \
          worktree_path, branch, conversation_rollback, active_run_id, archived, created_at, \
          updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, 0, ?11, ?11)",
        params![
            thread_id.to_string(),
            config.project_id.to_string(),
            config.title,
            config.provider_id,
            config.model_id,
            config.model_variant,
            runtime_mode,
            worktree_path,
            branch,
            i64::from(config.conversation_rollback),
            created_at,
        ],
    )?;
    Ok(())
}

fn insert_run(tx: &Transaction<'_>, run: &Run) -> Result<(), StoreError> {
    let status = enum_to_db(&run.status)?;
    let (usage_input, usage_output) = usage_cols(run.usage);
    tx.execute(
        "INSERT INTO runs \
         (id, thread_id, status, error, usage_input, usage_output, created_at, started_at, \
          finished_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            run.id.to_string(),
            run.thread_id.to_string(),
            status,
            run.error,
            usage_input,
            usage_output,
            run.created_at,
            run.started_at,
            run.finished_at,
        ],
    )?;
    Ok(())
}

fn insert_message(tx: &Transaction<'_>, message: &Message) -> Result<(), StoreError> {
    let role = enum_to_db(&message.role)?;
    let (usage_input, usage_output) = usage_cols(message.usage);
    tx.execute(
        "INSERT INTO messages \
         (id, thread_id, run_id, role, content, usage_input, usage_output, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            message.id.to_string(),
            message.thread_id.to_string(),
            message.run_id.map(|id| id.to_string()),
            role,
            message.content,
            usage_input,
            usage_output,
            message.created_at,
        ],
    )?;
    Ok(())
}

fn touch_thread(tx: &Transaction<'_>, thread_id: ThreadId, at: i64) -> Result<(), StoreError> {
    let changed = tx.execute(
        "UPDATE threads SET updated_at = MAX(updated_at, ?2) WHERE id = ?1",
        params![thread_id.to_string(), at],
    )?;
    if changed == 0 {
        return Err(StoreError::ThreadNotFound(thread_id));
    }
    Ok(())
}

fn clear_active_run(
    tx: &Transaction<'_>,
    thread_id: ThreadId,
    run_id: RunId,
    at: i64,
) -> Result<(), StoreError> {
    let changed = tx.execute(
        "UPDATE threads SET active_run_id = CASE WHEN active_run_id = ?2 THEN NULL \
         ELSE active_run_id END, updated_at = MAX(updated_at, ?3) WHERE id = ?1",
        params![thread_id.to_string(), run_id.to_string(), at],
    )?;
    if changed == 0 {
        return Err(StoreError::ThreadNotFound(thread_id));
    }
    Ok(())
}

fn clear_permissions(tx: &Transaction<'_>, run_id: RunId) -> Result<(), StoreError> {
    tx.execute(
        "DELETE FROM permissions WHERE run_id = ?1",
        params![run_id.to_string()],
    )?;
    Ok(())
}

// --- Lecture des projections ------------------------------------------------

#[derive(Debug, Clone)]
struct ThreadRow {
    id: ThreadId,
    project_id: ProjectId,
    title: String,
    provider_id: String,
    model_id: String,
    model_variant: Option<String>,
    runtime_mode: RuntimeMode,
    worktree_path: Option<String>,
    branch: Option<String>,
    conversation_rollback: bool,
    active_run_id: Option<RunId>,
    archived: bool,
    created_at: i64,
    updated_at: i64,
}

impl ThreadRow {
    fn worktree(&self) -> Option<WorktreeInfo> {
        match (&self.worktree_path, &self.branch) {
            (Some(path), Some(branch)) => Some(WorktreeInfo {
                path: path.clone(),
                branch: branch.clone(),
            }),
            _ => None,
        }
    }
}

pub(crate) fn insert_project(conn: &Connection, project: &Project) -> Result<(), StoreError> {
    let exists = conn
        .query_row(
            "SELECT id FROM projects WHERE path = ?1",
            params![project.path],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    if exists.is_some() {
        return Err(StoreError::ProjectAlreadyExists(project.path.clone()));
    }
    conn.execute(
        "INSERT INTO projects (id, name, path, created_at, is_git) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            project.id.to_string(),
            project.name,
            project.path,
            project.created_at,
            i64::from(project.is_git)
        ],
    )?;
    Ok(())
}

pub(crate) fn find_project_by_path(
    conn: &Connection,
    path: &str,
) -> Result<Option<Project>, StoreError> {
    let raw = conn
        .query_row(
            "SELECT id, name, path, created_at, is_git FROM projects WHERE path = ?1",
            params![path],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            },
        )
        .optional()?;
    raw.map(|(id, name, path, created_at, is_git)| {
        Ok(Project {
            id: parse_id(&id)?,
            name,
            path,
            created_at,
            is_git: is_git != 0,
        })
    })
    .transpose()
}

pub(crate) fn load_projections(conn: &Connection) -> Result<Projections, StoreError> {
    let projects = load_projects(conn)?;
    let mut threads = Vec::new();
    for thread_id in list_thread_ids(conn, false)? {
        if let Some(detail) = load_thread_detail(conn, thread_id)? {
            threads.push(detail);
        }
    }
    let activity = load_activity(conn, None, None)?;
    Ok(Projections {
        projects,
        threads,
        activity,
    })
}

fn load_projects(conn: &Connection) -> Result<Vec<Project>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, name, path, created_at, is_git FROM projects ORDER BY created_at, rowid",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
            row.get::<_, i64>(4)?,
        ))
    })?;
    let mut projects = Vec::new();
    for row in rows {
        let (id, name, path, created_at, is_git) = row?;
        projects.push(Project {
            id: parse_id(&id)?,
            name,
            path,
            created_at,
            is_git: is_git != 0,
        });
    }
    Ok(projects)
}

fn list_thread_ids(conn: &Connection, include_archived: bool) -> Result<Vec<ThreadId>, StoreError> {
    let sql = if include_archived {
        "SELECT id FROM threads ORDER BY created_at, rowid"
    } else {
        "SELECT id FROM threads WHERE archived = 0 ORDER BY created_at, rowid"
    };
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    let mut ids = Vec::new();
    for row in rows {
        ids.push(parse_id(&row?)?);
    }
    Ok(ids)
}

fn load_thread_row(
    conn: &Connection,
    thread_id: ThreadId,
) -> Result<Option<ThreadRow>, StoreError> {
    let raw = conn
        .query_row(
            "SELECT id, project_id, title, provider_id, model_id, model_variant, runtime_mode, \
             worktree_path, branch, conversation_rollback, active_run_id, archived, created_at, \
             updated_at FROM threads WHERE id = ?1",
            params![thread_id.to_string()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, i64>(9)?,
                    row.get::<_, Option<String>>(10)?,
                    row.get::<_, i64>(11)?,
                    row.get::<_, i64>(12)?,
                    row.get::<_, i64>(13)?,
                ))
            },
        )
        .optional()?;
    let Some((
        id,
        project_id,
        title,
        provider_id,
        model_id,
        model_variant,
        runtime_mode,
        worktree_path,
        branch,
        conversation_rollback,
        active_run_id,
        archived,
        created_at,
        updated_at,
    )) = raw
    else {
        return Ok(None);
    };
    Ok(Some(ThreadRow {
        id: parse_id(&id)?,
        project_id: parse_id(&project_id)?,
        title,
        provider_id,
        model_id,
        model_variant,
        runtime_mode: enum_from_db(&runtime_mode)?,
        worktree_path,
        branch,
        conversation_rollback: conversation_rollback != 0,
        active_run_id: active_run_id.map(|value| parse_id(&value)).transpose()?,
        archived: archived != 0,
        created_at,
        updated_at,
    }))
}

fn load_runs(conn: &Connection, thread_id: ThreadId) -> Result<Vec<Run>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, thread_id, status, error, usage_input, usage_output, created_at, \
         started_at, finished_at FROM runs WHERE thread_id = ?1 ORDER BY created_at, rowid",
    )?;
    let rows = stmt.query_map(params![thread_id.to_string()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<i64>>(4)?,
            row.get::<_, Option<i64>>(5)?,
            row.get::<_, i64>(6)?,
            row.get::<_, Option<i64>>(7)?,
            row.get::<_, Option<i64>>(8)?,
        ))
    })?;
    let mut runs = Vec::new();
    for row in rows {
        let (
            id,
            thread_id,
            status,
            error,
            usage_input,
            usage_output,
            created_at,
            started_at,
            finished_at,
        ) = row?;
        runs.push(Run {
            id: parse_id(&id)?,
            thread_id: parse_id(&thread_id)?,
            status: enum_from_db(&status)?,
            error,
            usage: read_usage(usage_input, usage_output),
            created_at,
            started_at,
            finished_at,
        });
    }
    Ok(runs)
}

fn load_messages(
    conn: &Connection,
    thread_id: ThreadId,
    runs: &[Run],
) -> Result<Vec<Message>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, thread_id, run_id, role, content, usage_input, usage_output, created_at \
         FROM messages WHERE thread_id = ?1 ORDER BY created_at, rowid",
    )?;
    let rows = stmt.query_map(params![thread_id.to_string()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, Option<i64>>(5)?,
            row.get::<_, Option<i64>>(6)?,
            row.get::<_, i64>(7)?,
        ))
    })?;
    let mut messages = Vec::new();
    for row in rows {
        let (id, thread_id, run_id, role, content, usage_input, usage_output, created_at) = row?;
        messages.push(Message {
            id: parse_id(&id)?,
            thread_id: parse_id(&thread_id)?,
            run_id: run_id.map(|value| parse_id(&value)).transpose()?,
            role: enum_from_db(&role)?,
            content,
            usage: read_usage(usage_input, usage_output),
            created_at,
        });
    }

    // Ordre conversationnel : par run (création), puis user avant assistant dans un même run.
    let mut run_created = std::collections::HashMap::new();
    for run in runs {
        run_created.insert(run.id, run.created_at);
    }
    messages.sort_by_key(|message| {
        let run_at = message
            .run_id
            .and_then(|run_id| run_created.get(&run_id).copied())
            .unwrap_or(message.created_at);
        (run_at, role_rank(message.role), message.created_at)
    });
    Ok(messages)
}

fn load_permissions(
    conn: &Connection,
    thread_id: ThreadId,
) -> Result<Vec<PermissionRequest>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, thread_id, run_id, tool, detail, risk, created_at \
         FROM permissions WHERE thread_id = ?1 ORDER BY created_at, rowid",
    )?;
    let rows = stmt.query_map(params![thread_id.to_string()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, Option<String>>(5)?,
            row.get::<_, i64>(6)?,
        ))
    })?;
    let mut permissions = Vec::new();
    for row in rows {
        let (id, thread_id, run_id, tool, detail, risk, created_at) = row?;
        permissions.push(PermissionRequest {
            id: parse_id::<PermissionId>(&id)?,
            thread_id: parse_id(&thread_id)?,
            run_id: parse_id(&run_id)?,
            tool,
            detail,
            risk,
            created_at,
        });
    }
    Ok(permissions)
}

fn load_checkpoints(conn: &Connection, thread_id: ThreadId) -> Result<Vec<Checkpoint>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, thread_id, run_id, git_ref, commit_hash, created_at \
         FROM checkpoints WHERE thread_id = ?1 ORDER BY created_at, rowid",
    )?;
    let rows = stmt.query_map(params![thread_id.to_string()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, i64>(5)?,
        ))
    })?;
    let mut checkpoints = Vec::new();
    for row in rows {
        let (id, thread_id, run_id, git_ref, commit, created_at) = row?;
        checkpoints.push(Checkpoint {
            id: parse_id::<CheckpointId>(&id)?,
            thread_id: parse_id(&thread_id)?,
            run_id: parse_id(&run_id)?,
            git_ref,
            commit,
            created_at,
        });
    }
    Ok(checkpoints)
}

fn build_detail(conn: &Connection, row: ThreadRow) -> Result<ThreadDetail, StoreError> {
    let runs = load_runs(conn, row.id)?;
    let active_run = row
        .active_run_id
        .and_then(|active_id| runs.iter().find(|run| run.id == active_id).cloned());
    let status = match active_run.as_ref().map(|run| run.status) {
        Some(RunStatus::WaitingPermission) => ThreadStatus::WaitingPermission,
        Some(_) => ThreadStatus::Running,
        None => ThreadStatus::Idle,
    };
    let worktree = row.worktree();
    let thread_id = row.id;
    let summary = ThreadSummary {
        id: thread_id,
        project_id: row.project_id,
        title: row.title,
        provider_id: row.provider_id,
        model_id: row.model_id,
        model_variant: row.model_variant,
        runtime_mode: row.runtime_mode,
        status,
        worktree,
        active_run,
        created_at: row.created_at,
        updated_at: row.updated_at,
    };
    let messages = load_messages(conn, thread_id, &runs)?;
    let pending_permissions = load_permissions(conn, thread_id)?;
    let checkpoints = load_checkpoints(conn, thread_id)?;
    Ok(ThreadDetail {
        summary,
        messages,
        runs,
        pending_permissions,
        checkpoints,
    })
}

pub(crate) fn load_thread_detail(
    conn: &Connection,
    thread_id: ThreadId,
) -> Result<Option<ThreadDetail>, StoreError> {
    let Some(row) = load_thread_row(conn, thread_id)? else {
        return Ok(None);
    };
    build_detail(conn, row).map(Some)
}

/// Reconstruit les états de domaine de tous les threads (y compris archivés).
pub(crate) fn load_thread_states(conn: &Connection) -> Result<Vec<ThreadState>, StoreError> {
    let mut states = Vec::new();
    for thread_id in list_thread_ids(conn, true)? {
        let Some(row) = load_thread_row(conn, thread_id)? else {
            continue;
        };
        let active_run = row.active_run_id;
        let archived = row.archived;
        let worktree = row.worktree();
        let config = ThreadConfig {
            project_id: row.project_id,
            title: row.title.clone(),
            provider_id: row.provider_id.clone(),
            model_id: row.model_id.clone(),
            model_variant: row.model_variant.clone(),
            runtime_mode: row.runtime_mode,
            worktree,
            conversation_rollback: row.conversation_rollback,
        };
        let detail = build_detail(conn, row)?;
        let queue: VecDeque<RunId> = detail
            .runs
            .iter()
            .filter(|run| run.status == RunStatus::Queued && Some(run.id) != active_run)
            .map(|run| run.id)
            .collect();
        let state = ThreadState {
            lifecycle: if archived {
                ThreadLifecycle::Archived
            } else {
                ThreadLifecycle::Active
            },
            id: Some(thread_id),
            config: Some(config),
            messages: detail.messages,
            runs: detail.runs,
            active_run,
            queue,
            pending_permissions: detail.pending_permissions,
            checkpoints: detail.checkpoints,
        };
        states.push(state);
    }
    Ok(states)
}

pub(crate) fn append_activity(
    conn: &Connection,
    entry: &NewActivity,
) -> Result<ActivityEntry, StoreError> {
    let kind = enum_to_db(&entry.kind)?;
    conn.execute(
        "INSERT INTO activity (thread_id, run_id, kind, message, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            entry.thread_id.map(|id| id.to_string()),
            entry.run_id.map(|id| id.to_string()),
            kind,
            entry.message,
            entry.created_at,
        ],
    )?;
    let id = conn.last_insert_rowid();
    Ok(ActivityEntry {
        id,
        thread_id: entry.thread_id,
        run_id: entry.run_id,
        kind: entry.kind,
        message: entry.message.clone(),
        created_at: entry.created_at,
    })
}

pub(crate) fn load_activity(
    conn: &Connection,
    thread_id: Option<ThreadId>,
    limit: Option<u32>,
) -> Result<Vec<ActivityEntry>, StoreError> {
    let thread_param = thread_id.map(|id| id.to_string());
    let base = "SELECT id, thread_id, run_id, kind, message, created_at FROM activity \
                WHERE (?1 IS NULL OR thread_id = ?1)";
    let mut entries = Vec::new();
    let limit = limit.map(i64::from);

    let raw_rows: Vec<ActivityRow> = match limit {
        Some(limit) => {
            let sql = format!("{base} ORDER BY id DESC LIMIT ?2");
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![thread_param, limit], map_activity_row)?;
            rows.collect::<Result<Vec<_>, _>>()?
        }
        None => {
            let sql = format!("{base} ORDER BY id ASC");
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![thread_param], map_activity_row)?;
            rows.collect::<Result<Vec<_>, _>>()?
        }
    };

    for (id, thread_id, run_id, kind, message, created_at) in raw_rows {
        entries.push(ActivityEntry {
            id,
            thread_id: thread_id.map(|value| parse_id(&value)).transpose()?,
            run_id: run_id.map(|value| parse_id(&value)).transpose()?,
            kind: enum_from_db::<ActivityKind>(&kind)?,
            message,
            created_at,
        });
    }
    if limit.is_some() {
        entries.reverse();
    }
    Ok(entries)
}

type ActivityRow = (i64, Option<String>, Option<String>, String, String, i64);

fn map_activity_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ActivityRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
    ))
}
