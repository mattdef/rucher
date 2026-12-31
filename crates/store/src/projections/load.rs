use super::*;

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

pub(crate) fn load_projects(conn: &Connection) -> Result<Vec<Project>, StoreError> {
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

pub(super) fn list_thread_ids(
    conn: &Connection,
    include_archived: bool,
) -> Result<Vec<ThreadId>, StoreError> {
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
            "SELECT id, project_id, title, provider_id, model_id, model_variant, agent_id, \
             runtime_mode, worktree_path, branch, conversation_rollback, active_run_id, archived, \
             created_at, updated_at, pinned, settled, snoozed_until, last_read_at, unread, \
             pending_restore \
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
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, String>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, i64>(10)?,
                    row.get::<_, Option<String>>(11)?,
                    row.get::<_, i64>(12)?,
                    row.get::<_, i64>(13)?,
                    row.get::<_, i64>(14)?,
                    row.get::<_, i64>(15)?,
                    row.get::<_, i64>(16)?,
                    row.get::<_, Option<i64>>(17)?,
                    row.get::<_, Option<i64>>(18)?,
                    row.get::<_, i64>(19)?,
                    row.get::<_, Option<String>>(20)?,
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
        agent_id,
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
        pending_restore,
    )) = raw
    else {
        return Ok(None);
    };
    // Un payload corrompu remonte une erreur plutôt que d'être ignoré
    // silencieusement (état domaine divergent sinon).
    let pending_restore = pending_restore
        .as_deref()
        .map(serde_json::from_str::<PendingRestore>)
        .transpose()?;
    Ok(Some(ThreadRow {
        id: parse_id(&id)?,
        project_id: parse_id(&project_id)?,
        title,
        provider_id,
        model_id,
        model_variant,
        agent_id,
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
        pending_restore,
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

/// Charge une valeur JSON depuis la table `meta` ; repli sur la valeur par
/// défaut si la clé est absente ou le JSON invalide.
fn load_meta_json<T: DeserializeOwned + Default>(conn: &Connection, key: &str) -> T {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            rusqlite::params![key],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten();
    raw.and_then(|value| serde_json::from_str(&value).ok())
        .unwrap_or_default()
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
        agent_id: row.agent_id,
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
        pending_restore: row
            .pending_restore
            .as_ref()
            .map(|pending| pending.restore_id),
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
        plan: load_meta_json(conn, &format!("thread_plan:{thread_id}")),
        available_commands: load_meta_json(conn, &format!("thread_commands:{thread_id}")),
    })
}

pub(crate) fn load_subagents(
    conn: &Connection,
    thread_id: ThreadId,
) -> Result<Vec<SubagentInfo>, StoreError> {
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
    // Un événement de suivi sans nom (patch) ne doit pas écraser le libellé connu.
    let name = if subagent.name.trim().is_empty() {
        subagent.id.clone()
    } else {
        subagent.name.clone()
    };
    conn.execute(
        "INSERT INTO subagents (id, thread_id, parent_run_id, name, status, summary, transcript, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
         ON CONFLICT(id) DO UPDATE SET parent_run_id = excluded.parent_run_id, \
         name = CASE WHEN excluded.name <> subagents.id THEN excluded.name ELSE subagents.name END, \
         status = excluded.status, summary = COALESCE(excluded.summary, subagents.summary), \
         transcript = CASE WHEN excluded.transcript <> '[]' THEN excluded.transcript ELSE subagents.transcript END, \
         updated_at = excluded.updated_at \
         WHERE subagents.thread_id = excluded.thread_id \
         AND (subagents.status = 'running' OR excluded.status = subagents.status)",
        params![
            subagent.id,
            thread_id.to_string(),
            subagent.parent_run_id.map(|id| id.to_string()),
            name,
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
        let pending_restore = row.pending_restore.clone();
        let worktree = row.worktree();
        let config = ThreadConfig {
            project_id: row.project_id,
            title: row.title.clone(),
            provider_id: row.provider_id.clone(),
            model_id: row.model_id.clone(),
            model_variant: row.model_variant.clone(),
            agent_id: row.agent_id.clone(),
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
            pending_restore,
        };
        states.push(state);
    }
    Ok(states)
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
