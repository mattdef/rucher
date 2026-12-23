use std::collections::VecDeque;
use std::fmt::Display;
use std::str::FromStr;

use rucher_core::{Effect, Event, ThreadConfig, ThreadLifecycle, ThreadState};
use rucher_protocol::{
    ActivityEntry, ActivityKind, Checkpoint, CheckpointId, Message, MessageRole, PermissionId,
    PermissionRequest, Project, ProjectId, QueuedTurn, Run, RunId, RunStatus, RuntimeMode,
    SearchHit, SearchHitKind, SubagentInfo, SubagentStatus, ThreadDetail, ThreadId,
    ThreadSearchResult, ThreadStatus, ThreadSummary, Usage, WorktreeInfo,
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
        Event::ThreadUpdated {
            title,
            provider_id,
            model_id,
            model_variant,
            runtime_mode,
            at,
        } => {
            let mode = enum_to_db(runtime_mode)?;
            let changed = tx.execute(
                "UPDATE threads SET title = ?2, provider_id = ?3, model_id = ?4, \
                 model_variant = ?5, runtime_mode = ?6, updated_at = MAX(updated_at, ?7) \
                 WHERE id = ?1",
                params![
                    thread_id.to_string(),
                    title,
                    provider_id,
                    model_id,
                    model_variant,
                    mode,
                    at
                ],
            )?;
            if changed == 0 {
                return Err(StoreError::ThreadNotFound(thread_id));
            }
        }
        Event::ThreadOrganized {
            title,
            pinned,
            settled,
            snoozed_until,
            clear_snooze,
            last_read_at,
            at,
        } => {
            let changed = tx.execute(
                "UPDATE threads SET \
                 title = COALESCE(?2, title), \
                 pinned = COALESCE(?3, pinned), \
                 settled = COALESCE(?4, settled), \
                 snoozed_until = CASE WHEN ?5 THEN NULL ELSE COALESCE(?6, snoozed_until) END, \
                 last_read_at = COALESCE(?7, last_read_at), \
                 unread = CASE WHEN ?7 IS NOT NULL THEN 0 ELSE unread END, \
                 updated_at = MAX(updated_at, ?8) \
                 WHERE id = ?1",
                params![
                    thread_id.to_string(),
                    title,
                    pinned.map(i64::from),
                    settled.map(i64::from),
                    i64::from(*clear_snooze),
                    snoozed_until,
                    last_read_at,
                    at
                ],
            )?;
            if changed == 0 {
                return Err(StoreError::ThreadNotFound(thread_id));
            }
        }
        Event::ThreadArchived { at } => {
            let changed = tx.execute(
                "UPDATE threads SET archived = 1, updated_at = MAX(updated_at, ?2) WHERE id = ?1",
                params![thread_id.to_string(), at],
            )?;
            if changed == 0 {
                return Err(StoreError::ThreadNotFound(thread_id));
            }
        }
        Event::ThreadUnarchived { at } => {
            let changed = tx.execute(
                "UPDATE threads SET archived = 0, settled = 0, updated_at = MAX(updated_at, ?2) WHERE id = ?1",
                params![thread_id.to_string(), at],
            )?;
            if changed == 0 {
                return Err(StoreError::ThreadNotFound(thread_id));
            }
        }
        Event::MessageAdded { message } => {
            insert_message(tx, message)?;
            let changed = tx.execute(
                "UPDATE threads SET updated_at = MAX(updated_at, ?2), unread = 1 WHERE id = ?1",
                params![thread_id.to_string(), message.created_at],
            )?;
            if changed == 0 {
                return Err(StoreError::ThreadNotFound(thread_id));
            }
        }
        Event::TurnQueued { run } => {
            insert_run(tx, run)?;
            touch_thread(tx, thread_id, run.created_at)?;
        }
        Event::QueuedTurnEdited {
            run_id,
            content,
            at,
        } => {
            let role = enum_to_db(&MessageRole::User)?;
            tx.execute(
                "UPDATE messages SET content = ?2 WHERE run_id = ?1 AND role = ?3",
                params![run_id.to_string(), content, role],
            )?;
            touch_thread(tx, thread_id, *at)?;
        }
        Event::QueuedTurnRemoved { run_id, at, .. } => {
            tx.execute(
                "DELETE FROM messages WHERE run_id = ?1",
                params![run_id.to_string()],
            )?;
            tx.execute(
                "DELETE FROM runs WHERE id = ?1",
                params![run_id.to_string()],
            )?;
            touch_thread(tx, thread_id, *at)?;
        }
        Event::QueuedTurnPromoted { run_id, at, .. } => {
            let changed = tx.execute(
                "UPDATE runs SET queue_position = COALESCE((SELECT MIN(queue_position) FROM runs WHERE thread_id = ?2), 0) - 1 WHERE id = ?1",
                params![run_id.to_string(), thread_id.to_string()],
            )?;
            if changed == 0 {
                return Err(StoreError::RunNotFound(*run_id));
            }
            touch_thread(tx, thread_id, *at)?;
        }
        Event::ThreadRewound {
            thread_id,
            from_message_id,
            at,
        } => {
            let target = tx
                .query_row(
                    "SELECT rowid, run_id, created_at FROM messages WHERE id = ?1 AND thread_id = ?2",
                    params![from_message_id.to_string(), thread_id.to_string()],
                    |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, i64>(2)?,
                        ))
                    },
                )
                .optional()?;
            if let Some((rowid, run_id, created_at)) = target {
                if let Some(run_id) = run_id {
                    let run_created: Option<i64> = tx
                        .query_row(
                            "SELECT created_at FROM runs WHERE id = ?1",
                            params![run_id],
                            |row| row.get(0),
                        )
                        .optional()?;
                    let cutoff = run_created.unwrap_or(created_at);
                    tx.execute(
                        "DELETE FROM runs WHERE thread_id = ?1 AND created_at >= ?2",
                        params![thread_id.to_string(), cutoff],
                    )?;
                }
                tx.execute(
                    "DELETE FROM messages WHERE thread_id = ?1 AND rowid >= ?2",
                    params![thread_id.to_string(), rowid],
                )?;
            }
            touch_thread(tx, *thread_id, *at)?;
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
    let queue_position: i64 = tx.query_row(
        "SELECT COALESCE(MAX(queue_position), 0) + 1 FROM runs WHERE thread_id = ?1",
        params![run.thread_id.to_string()],
        |row| row.get(0),
    )?;
    tx.execute(
        "INSERT INTO runs \
         (id, thread_id, status, error, usage_input, usage_output, created_at, started_at, \
          finished_at, queue_position) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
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
            queue_position,
        ],
    )?;
    Ok(())
}

fn insert_message(tx: &Transaction<'_>, message: &Message) -> Result<(), StoreError> {
    let role = enum_to_db(&message.role)?;
    let (usage_input, usage_output) = usage_cols(message.usage);
    let attachments = serde_json::to_string(&message.attachments)?;
    tx.execute(
        "INSERT INTO messages \
         (id, thread_id, run_id, role, content, usage_input, usage_output, created_at, attachments) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            message.id.to_string(),
            message.thread_id.to_string(),
            message.run_id.map(|id| id.to_string()),
            role,
            message.content,
            usage_input,
            usage_output,
            message.created_at,
            attachments,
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
    pinned: bool,
    settled: bool,
    snoozed_until: Option<i64>,
    last_read_at: Option<i64>,
    unread: bool,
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
             updated_at, pinned, settled, snoozed_until, last_read_at, unread \
             FROM threads WHERE id = ?1",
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
                    row.get::<_, i64>(14)?,
                    row.get::<_, i64>(15)?,
                    row.get::<_, Option<i64>>(16)?,
                    row.get::<_, Option<i64>>(17)?,
                    row.get::<_, i64>(18)?,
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
        pinned,
        settled,
        snoozed_until,
        last_read_at,
        unread,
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
        pinned: pinned != 0,
        settled: settled != 0,
        snoozed_until,
        last_read_at,
        unread: unread != 0,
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
            diff_stats: None,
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
        "SELECT id, thread_id, run_id, role, content, usage_input, usage_output, created_at, \
         attachments FROM messages WHERE thread_id = ?1 ORDER BY created_at, rowid",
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
            row.get::<_, String>(8)?,
        ))
    })?;
    let mut messages = Vec::new();
    for row in rows {
        let (
            id,
            thread_id,
            run_id,
            role,
            content,
            usage_input,
            usage_output,
            created_at,
            attachments,
        ) = row?;
        messages.push(Message {
            id: parse_id(&id)?,
            thread_id: parse_id(&thread_id)?,
            run_id: run_id.map(|value| parse_id(&value)).transpose()?,
            role: enum_from_db(&role)?,
            content,
            usage: read_usage(usage_input, usage_output),
            attachments: serde_json::from_str(&attachments).unwrap_or_default(),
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
    let total_usage = load_total_usage(conn, thread_id)?;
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
        pinned: row.pinned,
        settled: row.settled,
        snoozed_until: row.snoozed_until,
        unread: row.unread,
        archived: row.archived,
        last_read_at: row.last_read_at,
        total_usage,
        created_at: row.created_at,
        updated_at: row.updated_at,
    };
    let messages = load_messages(conn, thread_id, &runs)?;
    let queue = load_queue(conn, thread_id, row.active_run_id, &runs, &messages)?;
    let pending_permissions = load_permissions(conn, thread_id)?;
    let checkpoints = load_checkpoints(conn, thread_id)?;
    Ok(ThreadDetail {
        summary,
        messages,
        runs,
        pending_permissions,
        checkpoints,
        queue,
        subagents: load_subagents(conn, thread_id)?,
    })
}

fn load_subagents(conn: &Connection, thread_id: ThreadId) -> Result<Vec<SubagentInfo>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT id, parent_run_id, name, status, summary, transcript FROM subagents \
         WHERE thread_id = ?1 ORDER BY updated_at, rowid",
    )?;
    let rows = stmt.query_map(params![thread_id.to_string()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, String>(5)?,
        ))
    })?;
    let mut subagents = Vec::new();
    for row in rows {
        let (id, parent_run_id, name, status, summary, transcript) = row?;
        subagents.push(SubagentInfo {
            id,
            parent_run_id: parent_run_id.map(|value| parse_id(&value)).transpose()?,
            name,
            status: enum_from_db::<SubagentStatus>(&status)?,
            summary,
            transcript: serde_json::from_str(&transcript).unwrap_or_default(),
        });
    }
    Ok(subagents)
}

pub(crate) fn upsert_subagent(
    conn: &Connection,
    thread_id: ThreadId,
    subagent: &SubagentInfo,
    now: i64,
) -> Result<(), StoreError> {
    let status = enum_to_db(&subagent.status)?;
    let transcript = serde_json::to_string(&subagent.transcript)?;
    conn.execute(
        "INSERT INTO subagents (id, thread_id, parent_run_id, name, status, summary, transcript, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
         ON CONFLICT(id) DO UPDATE SET parent_run_id = excluded.parent_run_id, name = excluded.name, \
         status = excluded.status, summary = excluded.summary, transcript = excluded.transcript, \
         updated_at = excluded.updated_at",
        params![
            subagent.id,
            thread_id.to_string(),
            subagent.parent_run_id.map(|id| id.to_string()),
            subagent.name,
            status,
            subagent.summary,
            transcript,
            now
        ],
    )?;
    Ok(())
}

fn load_total_usage(conn: &Connection, thread_id: ThreadId) -> Result<Option<Usage>, StoreError> {
    let (input, output): (Option<i64>, Option<i64>) = conn.query_row(
        "SELECT SUM(usage_input), SUM(usage_output) FROM runs WHERE thread_id = ?1",
        params![thread_id.to_string()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(read_usage(input, output))
}

fn load_queue(
    conn: &Connection,
    thread_id: ThreadId,
    active_run_id: Option<RunId>,
    runs: &[Run],
    messages: &[Message],
) -> Result<Vec<QueuedTurn>, StoreError> {
    let mut stmt = conn.prepare(
        "SELECT id FROM runs WHERE thread_id = ?1 AND status = ?2 \
         ORDER BY COALESCE(queue_position, created_at), created_at, rowid",
    )?;
    let queued_status = enum_to_db(&RunStatus::Queued)?;
    let ids = stmt.query_map(params![thread_id.to_string(), queued_status], |row| {
        row.get::<_, String>(0)
    })?;
    let mut turns = Vec::new();
    for id in ids {
        let run_id: RunId = parse_id(&id?)?;
        if Some(run_id) == active_run_id {
            continue;
        }
        let Some(run) = runs.iter().find(|run| run.id == run_id).cloned() else {
            continue;
        };
        let Some(message) = messages
            .iter()
            .find(|message| message.run_id == Some(run_id) && message.role == MessageRole::User)
            .cloned()
        else {
            continue;
        };
        turns.push(QueuedTurn { run, message });
    }
    Ok(turns)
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
        let queue: VecDeque<RunId> = detail.queue.iter().map(|turn| turn.run.id).collect();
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

pub(crate) fn search_threads(
    conn: &Connection,
    query: &str,
    project_id: Option<ProjectId>,
    include_archived: bool,
    limit: Option<u32>,
) -> Result<ThreadSearchResult, StoreError> {
    let needle = query.trim().to_lowercase();
    let max_threads = limit.unwrap_or(50).max(1) as usize;
    let projects = load_projects(conn)?;
    let mut threads = Vec::new();
    let mut hits = Vec::new();
    if needle.is_empty() {
        return Ok(ThreadSearchResult { threads, hits });
    }
    for thread_id in list_thread_ids(conn, include_archived)? {
        let Some(detail) = load_thread_detail(conn, thread_id)? else {
            continue;
        };
        if project_id.is_some_and(|id| detail.summary.project_id != id) {
            continue;
        }
        let mut matched = false;
        if detail.summary.title.to_lowercase().contains(&needle) {
            matched = true;
            hits.push(SearchHit {
                thread_id,
                message_id: None,
                kind: SearchHitKind::Title,
                snippet: detail.summary.title.clone(),
            });
        }
        if let Some(worktree) = &detail.summary.worktree
            && worktree.branch.to_lowercase().contains(&needle)
        {
            matched = true;
            hits.push(SearchHit {
                thread_id,
                message_id: None,
                kind: SearchHitKind::Branch,
                snippet: worktree.branch.clone(),
            });
        }
        if let Some(project) = projects
            .iter()
            .find(|project| project.id == detail.summary.project_id)
            && (project.name.to_lowercase().contains(&needle)
                || project.path.to_lowercase().contains(&needle))
        {
            matched = true;
            hits.push(SearchHit {
                thread_id,
                message_id: None,
                kind: SearchHitKind::Project,
                snippet: format!("{} ({})", project.name, project.path),
            });
        }
        for message in &detail.messages {
            if message.content.to_lowercase().contains(&needle) {
                matched = true;
                let lower = message.content.to_lowercase();
                let pos = lower.find(&needle).unwrap_or(0);
                let start = pos.saturating_sub(40);
                let snippet: String = message
                    .content
                    .chars()
                    .skip(start)
                    .take(140)
                    .collect::<String>()
                    .replace('\n', " ");
                hits.push(SearchHit {
                    thread_id,
                    message_id: Some(message.id),
                    kind: SearchHitKind::Message,
                    snippet,
                });
            }
        }
        if matched {
            threads.push(detail.summary);
            if threads.len() >= max_threads {
                break;
            }
        }
    }
    hits.truncate(200);
    Ok(ThreadSearchResult { threads, hits })
}

pub(crate) fn list_thread_summaries(
    conn: &Connection,
    include_archived: bool,
) -> Result<Vec<ThreadSummary>, StoreError> {
    let mut summaries = Vec::new();
    for thread_id in list_thread_ids(conn, include_archived)? {
        if let Some(detail) = load_thread_detail(conn, thread_id)? {
            summaries.push(detail.summary);
        }
    }
    Ok(summaries)
}

pub(crate) fn cancel_subagents(
    conn: &Connection,
    thread_id: ThreadId,
    parent_run_id: RunId,
) -> Result<Vec<SubagentInfo>, StoreError> {
    let running = enum_to_db(&SubagentStatus::Running)?;
    let cancelled = enum_to_db(&SubagentStatus::Cancelled)?;
    conn.execute(
        "UPDATE subagents SET status = ?3 WHERE thread_id = ?1 AND parent_run_id = ?2 AND status = ?4",
        params![
            thread_id.to_string(),
            parent_run_id.to_string(),
            cancelled,
            running
        ],
    )?;
    let subagents = load_subagents(conn, thread_id)?;
    Ok(subagents
        .into_iter()
        .filter(|subagent| subagent.parent_run_id == Some(parent_run_id))
        .collect())
}
