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
    let mut stmt = conn.prepare_cached(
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
    list_thread_ids_filtered(conn, include_archived, None)
}

/// Liste les ids de threads avec filtres poussés en SQL (`archived`, projet),
/// dans l'ordre `created_at, rowid`.
pub(super) fn list_thread_ids_filtered(
    conn: &Connection,
    include_archived: bool,
    project_id: Option<ProjectId>,
) -> Result<Vec<ThreadId>, StoreError> {
    let mut stmt = conn.prepare_cached(
        "SELECT id FROM threads \
         WHERE (?1 = 1 OR archived = 0) AND (?2 IS NULL OR project_id = ?2) \
         ORDER BY created_at, rowid",
    )?;
    let rows = stmt.query_map(
        params![
            i64::from(include_archived),
            project_id.map(|id| id.to_string())
        ],
        |row| row.get::<_, String>(0),
    )?;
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

type RunRow = (
    String,
    String,
    String,
    Option<String>,
    Option<i64>,
    Option<i64>,
    i64,
    Option<i64>,
    Option<i64>,
);

fn map_run_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RunRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
    ))
}

fn run_from_row(row: RunRow) -> Result<Run, StoreError> {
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
    ) = row;
    Ok(Run {
        id: parse_id(&id)?,
        thread_id: parse_id(&thread_id)?,
        status: enum_from_db(&status)?,
        error,
        usage: read_usage(usage_input, usage_output),
        diff_stats: None,
        created_at,
        started_at,
        finished_at,
    })
}

const RUN_COLUMNS: &str =
    "id, thread_id, status, error, usage_input, usage_output, created_at, started_at, finished_at";

fn load_runs(conn: &Connection, thread_id: ThreadId) -> Result<Vec<Run>, StoreError> {
    let sql =
        format!("SELECT {RUN_COLUMNS} FROM runs WHERE thread_id = ?1 ORDER BY created_at, rowid");
    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map(params![thread_id.to_string()], map_run_row)?;
    let mut runs = Vec::new();
    for row in rows {
        runs.push(run_from_row(row?)?);
    }
    Ok(runs)
}

/// Lit un run précis d'un thread (requête ciblée, aucun détail chargé).
pub(crate) fn load_run(
    conn: &Connection,
    thread_id: ThreadId,
    run_id: RunId,
) -> Result<Option<Run>, StoreError> {
    let sql = format!("SELECT {RUN_COLUMNS} FROM runs WHERE thread_id = ?1 AND id = ?2");
    let raw = {
        let mut stmt = conn.prepare_cached(&sql)?;
        stmt.query_row(
            params![thread_id.to_string(), run_id.to_string()],
            map_run_row,
        )
        .optional()?
    };
    raw.map(run_from_row).transpose()
}

type MessageRow = (
    String,
    String,
    Option<String>,
    String,
    String,
    Option<i64>,
    Option<i64>,
    i64,
    String,
);

fn map_message_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MessageRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
    ))
}

fn message_from_row(row: MessageRow) -> Result<Message, StoreError> {
    let (id, thread_id, run_id, role, content, usage_input, usage_output, created_at, attachments) =
        row;
    Ok(Message {
        id: parse_id(&id)?,
        thread_id: parse_id(&thread_id)?,
        run_id: run_id.map(|value| parse_id(&value)).transpose()?,
        role: enum_from_db(&role)?,
        content,
        usage: read_usage(usage_input, usage_output),
        attachments: serde_json::from_str(&attachments).unwrap_or_default(),
        created_at,
    })
}

const MESSAGE_COLUMNS: &str = "id, thread_id, run_id, role, content, usage_input, \
     usage_output, created_at, attachments";

fn load_messages(
    conn: &Connection,
    thread_id: ThreadId,
    runs: &[Run],
) -> Result<Vec<Message>, StoreError> {
    let sql = format!(
        "SELECT {MESSAGE_COLUMNS} FROM messages WHERE thread_id = ?1 ORDER BY created_at, rowid"
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map(params![thread_id.to_string()], map_message_row)?;
    let mut messages = Vec::new();
    for row in rows {
        messages.push(message_from_row(row?)?);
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

/// Métadonnées seules des messages (ni `content`, ni `attachments`, ni
/// `usage`), dans le même ordre conversationnel que [`load_messages`].
/// Pour reconstruire le `ThreadState` RAM, qui ne garde que ces métadonnées.
fn load_message_metadata(
    conn: &Connection,
    thread_id: ThreadId,
    runs: &[Run],
) -> Result<Vec<Message>, StoreError> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, thread_id, run_id, role, created_at FROM messages \
         WHERE thread_id = ?1 ORDER BY created_at, rowid",
    )?;
    let rows = stmt.query_map(params![thread_id.to_string()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, i64>(4)?,
        ))
    })?;
    let mut messages = Vec::new();
    for row in rows {
        let (id, message_thread_id, run_id, role, created_at) = row?;
        messages.push(Message {
            id: parse_id(&id)?,
            thread_id: parse_id(&message_thread_id)?,
            run_id: run_id.map(|value| parse_id(&value)).transpose()?,
            role: enum_from_db(&role)?,
            content: String::new(),
            usage: None,
            attachments: Vec::new(),
            created_at,
        });
    }

    // Même ordre conversationnel que `load_messages` : par run (création),
    // puis user avant assistant dans un même run.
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

/// Identifiants des runs en file, même sémantique que [`build_queue`] :
/// statut `Queued`, run actif exclu, seuls les runs ayant un message
/// utilisateur sont retenus, ordre `COALESCE(queue_position, created_at),
/// created_at, rowid`.
fn load_queue_run_ids(
    conn: &Connection,
    thread_id: ThreadId,
    active_run_id: Option<RunId>,
) -> Result<VecDeque<RunId>, StoreError> {
    let queued_status = enum_to_db(&RunStatus::Queued)?;
    let user_role = enum_to_db(&MessageRole::User)?;
    let mut stmt = conn.prepare_cached(
        "SELECT r.id FROM runs r \
         WHERE r.thread_id = ?1 AND r.status = ?2 \
         AND (?3 IS NULL OR r.id <> ?3) \
         AND EXISTS (SELECT 1 FROM messages m \
         WHERE m.thread_id = ?1 AND m.run_id = r.id AND m.role = ?4) \
         ORDER BY COALESCE(r.queue_position, r.created_at), r.created_at, r.rowid",
    )?;
    let rows = stmt.query_map(
        params![
            thread_id.to_string(),
            queued_status,
            active_run_id.map(|id| id.to_string()),
            user_role
        ],
        |row| row.get::<_, String>(0),
    )?;
    let mut queue = VecDeque::new();
    for row in rows {
        queue.push_back(parse_id::<RunId>(&row?)?);
    }
    Ok(queue)
}

fn load_permissions(
    conn: &Connection,
    thread_id: ThreadId,
) -> Result<Vec<PermissionRequest>, StoreError> {
    let mut stmt = conn.prepare_cached(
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
    let mut stmt = conn.prepare_cached(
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
    let queue = build_queue(conn, thread_id, row.active_run_id, &runs, &messages)?;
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
    // Le transcript n'est jamais lu (la colonne subsiste pour compatibilité
    // avec les bases existantes ; le protocole ne l'expose plus).
    let mut stmt = conn.prepare_cached(
        "SELECT id, parent_run_id, name, status, summary FROM subagents \
         WHERE thread_id = ?1 ORDER BY updated_at, rowid",
    )?;
    let rows = stmt.query_map(params![thread_id.to_string()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, Option<String>>(4)?,
        ))
    })?;
    let mut subagents = Vec::new();
    for row in rows {
        let (id, parent_run_id, name, status, summary) = row?;
        subagents.push(SubagentInfo {
            id,
            parent_run_id: parent_run_id.map(|value| parse_id(&value)).transpose()?,
            name,
            status: enum_from_db::<SubagentStatus>(&status)?,
            summary,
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
    // Le transcript n'est plus sérialisé ni persisté ; en conflit, la valeur
    // historiquement stockée est préservée telle quelle.
    let transcript = "[]";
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

fn build_queue(
    conn: &Connection,
    thread_id: ThreadId,
    active_run_id: Option<RunId>,
    runs: &[Run],
    messages: &[Message],
) -> Result<Vec<QueuedTurn>, StoreError> {
    let queued_status = enum_to_db(&RunStatus::Queued)?;
    let ids: Vec<RunId> = {
        let mut stmt = conn.prepare_cached(
            "SELECT id FROM runs WHERE thread_id = ?1 AND status = ?2 \
             ORDER BY COALESCE(queue_position, created_at), created_at, rowid",
        )?;
        let rows = stmt.query_map(params![thread_id.to_string(), queued_status], |row| {
            row.get::<_, String>(0)
        })?;
        let mut ids = Vec::new();
        for id in rows {
            ids.push(parse_id::<RunId>(&id?)?);
        }
        ids
    };
    // Index `RunId -> position` : aucun balayage linéaire, et seules les
    // entrées réellement retenues sont clonées (une fois chacune).
    let run_index: std::collections::HashMap<RunId, usize> = runs
        .iter()
        .enumerate()
        .map(|(index, run)| (run.id, index))
        .collect();
    let mut first_user_index: std::collections::HashMap<RunId, usize> =
        std::collections::HashMap::new();
    for (index, message) in messages.iter().enumerate() {
        if message.role == MessageRole::User
            && let Some(run_id) = message.run_id
        {
            first_user_index.entry(run_id).or_insert(index);
        }
    }
    let mut turns = Vec::new();
    for run_id in ids {
        if Some(run_id) == active_run_id {
            continue;
        }
        let Some(&run_pos) = run_index.get(&run_id) else {
            continue;
        };
        let Some(&message_pos) = first_user_index.get(&run_id) else {
            continue;
        };
        turns.push(QueuedTurn {
            run: runs[run_pos].clone(),
            message: messages[message_pos].clone(),
        });
    }
    Ok(turns)
}

/// File d'attente d'un thread par requêtes ciblées (runs en file + premier
/// message utilisateur de chacun), sans charger le détail complet.
/// `None` si le thread n'existe pas. Sémantique identique à `build_queue`.
pub(crate) fn load_queue(
    conn: &Connection,
    thread_id: ThreadId,
) -> Result<Option<Vec<QueuedTurn>>, StoreError> {
    let raw_active: Option<Option<String>> = conn
        .query_row(
            "SELECT active_run_id FROM threads WHERE id = ?1",
            params![thread_id.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    let Some(raw_active) = raw_active else {
        return Ok(None);
    };
    let active_run_id: Option<RunId> = raw_active.map(|value| parse_id(&value)).transpose()?;
    let active_param = active_run_id.map(|id| id.to_string());
    let queued_status = enum_to_db(&RunStatus::Queued)?;

    let runs_sql = format!(
        "SELECT {RUN_COLUMNS} FROM runs WHERE thread_id = ?1 AND status = ?2 \
         AND (?3 IS NULL OR id <> ?3) \
         ORDER BY COALESCE(queue_position, created_at), created_at, rowid"
    );
    let runs: Vec<Run> = {
        let mut stmt = conn.prepare_cached(&runs_sql)?;
        let rows = stmt.query_map(
            params![
                thread_id.to_string(),
                queued_status.clone(),
                active_param.clone()
            ],
            map_run_row,
        )?;
        let mut runs = Vec::new();
        for row in rows {
            runs.push(run_from_row(row?)?);
        }
        runs
    };
    if runs.is_empty() {
        return Ok(Some(Vec::new()));
    }

    let user_role = enum_to_db(&MessageRole::User)?;
    let messages_sql = format!(
        "SELECT {MESSAGE_COLUMNS} FROM messages WHERE thread_id = ?1 AND role = ?2 \
         AND run_id IN (SELECT id FROM runs WHERE thread_id = ?1 AND status = ?3 \
         AND (?4 IS NULL OR id <> ?4)) \
         ORDER BY created_at, rowid"
    );
    let mut first_by_run: std::collections::HashMap<RunId, Message> =
        std::collections::HashMap::new();
    {
        let mut stmt = conn.prepare_cached(&messages_sql)?;
        let rows = stmt.query_map(
            params![
                thread_id.to_string(),
                user_role,
                queued_status,
                active_param
            ],
            map_message_row,
        )?;
        for row in rows {
            let message = message_from_row(row?)?;
            if let Some(run_id) = message.run_id {
                first_by_run.entry(run_id).or_insert(message);
            }
        }
    }
    let turns = runs
        .into_iter()
        .filter_map(|run| {
            first_by_run
                .remove(&run.id)
                .map(|message| QueuedTurn { run, message })
        })
        .collect();
    Ok(Some(turns))
}

/// Checkpoints d'un thread par requête ciblée (`None` si thread absent).
pub(crate) fn list_checkpoints(
    conn: &Connection,
    thread_id: ThreadId,
) -> Result<Option<Vec<Checkpoint>>, StoreError> {
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM threads WHERE id = ?1",
            params![thread_id.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    if exists.is_none() {
        return Ok(None);
    }
    Ok(Some(load_checkpoints(conn, thread_id)?))
}

/// Métadonnées d'atelier : seule la table `threads` est lue.
pub(crate) fn thread_workspace_info(
    conn: &Connection,
    thread_id: ThreadId,
) -> Result<Option<ThreadWorkspaceInfo>, StoreError> {
    let raw = conn
        .query_row(
            "SELECT project_id, worktree_path, pending_restore IS NOT NULL, archived \
             FROM threads WHERE id = ?1",
            params![thread_id.to_string()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            },
        )
        .optional()?;
    raw.map(|(project_id, worktree_path, pending_restore, archived)| {
        Ok(ThreadWorkspaceInfo {
            project_id: parse_id(&project_id)?,
            worktree_path,
            pending_restore: pending_restore != 0,
            archived: archived != 0,
        })
    })
    .transpose()
}

/// Métadonnées Git : seule la table `threads` est lue.
pub(crate) fn thread_git_info(
    conn: &Connection,
    thread_id: ThreadId,
) -> Result<Option<ThreadGitInfo>, StoreError> {
    let raw = conn
        .query_row(
            "SELECT project_id, worktree_path, branch, pending_restore IS NOT NULL, archived \
             FROM threads WHERE id = ?1",
            params![thread_id.to_string()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            },
        )
        .optional()?;
    raw.map(
        |(project_id, worktree_path, branch, pending_restore, archived)| {
            Ok(ThreadGitInfo {
                project_id: parse_id(&project_id)?,
                worktree: match (worktree_path, branch) {
                    (Some(path), Some(branch)) => Some(WorktreeInfo { path, branch }),
                    _ => None,
                },
                pending_restore: pending_restore != 0,
                archived: archived != 0,
            })
        },
    )
    .transpose()
}

/// Titre + existence d'un message utilisateur, sans charger le détail.
pub(crate) fn thread_send_info(
    conn: &Connection,
    thread_id: ThreadId,
) -> Result<Option<ThreadSendInfo>, StoreError> {
    let user_role = enum_to_db(&MessageRole::User)?;
    let raw = conn
        .query_row(
            "SELECT t.project_id, t.title, \
             EXISTS(SELECT 1 FROM messages m WHERE m.thread_id = t.id AND m.role = ?2) \
             FROM threads t WHERE t.id = ?1",
            params![thread_id.to_string(), user_role],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )
        .optional()?;
    raw.map(|(project_id, title, has_user_message)| {
        Ok(ThreadSendInfo {
            project_id: parse_id(&project_id)?,
            title,
            has_user_message: has_user_message != 0,
        })
    })
    .transpose()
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
///
/// Contrairement à `build_detail` (message complet, subagents, plan,
/// commandes), seuls les métadonnées des messages sont lues : l'état RAM
/// ne garde ni contenu, ni pièces jointes, ni usage par message (parité
/// avec `ThreadState::apply`). Le détail complet reste servi par
/// `load_thread_detail`.
pub(crate) fn load_thread_states(conn: &Connection) -> Result<Vec<ThreadState>, StoreError> {
    let mut states = Vec::new();
    for thread_id in list_thread_ids(conn, true)? {
        let Some(row) = load_thread_row(conn, thread_id)? else {
            continue;
        };
        let runs = load_runs(conn, thread_id)?;
        let messages = load_message_metadata(conn, thread_id, &runs)?;
        let queue = load_queue_run_ids(conn, thread_id, row.active_run_id)?;
        let pending_permissions = load_permissions(conn, thread_id)?;
        let checkpoints = load_checkpoints(conn, thread_id)?;

        let mut state = ThreadState::new();
        state.lifecycle = if row.archived {
            ThreadLifecycle::Archived
        } else {
            ThreadLifecycle::Active
        };
        state.id = Some(row.id);
        let worktree = row.worktree();
        state.config = Some(ThreadConfig {
            project_id: row.project_id,
            title: row.title,
            provider_id: row.provider_id,
            model_id: row.model_id,
            model_variant: row.model_variant,
            agent_id: row.agent_id,
            runtime_mode: row.runtime_mode,
            worktree,
            conversation_rollback: row.conversation_rollback,
        });
        state.messages = messages;
        state.runs = runs;
        state.active_run = row.active_run_id;
        state.queue = queue;
        state.pending_permissions = pending_permissions;
        state.checkpoints = checkpoints;
        state.pending_restore = row.pending_restore;
        state.reindex_runs();
        states.push(state);
    }
    Ok(states)
}

/// Résumés en une seule requête SQL : threads + jointure du run actif +
/// agrégat d'usage total par thread. Filtres `archived` / projet / id en SQL,
/// ordre `created_at, rowid` préservé (même sémantique que `build_detail`).
const THREAD_SUMMARY_SQL: &str = "SELECT t.id, t.project_id, t.title, t.provider_id, \
     t.model_id, t.model_variant, t.agent_id, t.runtime_mode, t.worktree_path, t.branch, \
     t.archived, t.pinned, t.settled, t.snoozed_until, t.last_read_at, t.unread, \
     t.created_at, t.updated_at, t.pending_restore, tu.total_input, tu.total_output, \
     ar.id, ar.status, ar.error, ar.usage_input, ar.usage_output, ar.created_at, \
     ar.started_at, ar.finished_at \
     FROM threads t \
     LEFT JOIN runs ar ON ar.id = t.active_run_id AND ar.thread_id = t.id \
     LEFT JOIN (SELECT thread_id, SUM(usage_input) AS total_input, \
     SUM(usage_output) AS total_output FROM runs GROUP BY thread_id) tu \
     ON tu.thread_id = t.id \
     WHERE (?1 = 1 OR t.archived = 0) AND (?2 IS NULL OR t.project_id = ?2) \
     AND (?3 IS NULL OR t.id = ?3) \
     ORDER BY t.created_at, t.rowid";

#[derive(Debug)]
struct ThreadSummaryRow {
    id: String,
    project_id: String,
    title: String,
    provider_id: String,
    model_id: String,
    model_variant: Option<String>,
    agent_id: Option<String>,
    runtime_mode: String,
    worktree_path: Option<String>,
    branch: Option<String>,
    archived: i64,
    pinned: i64,
    settled: i64,
    snoozed_until: Option<i64>,
    last_read_at: Option<i64>,
    unread: i64,
    created_at: i64,
    updated_at: i64,
    pending_restore: Option<String>,
    total_input: Option<i64>,
    total_output: Option<i64>,
    active_id: Option<String>,
    active_status: Option<String>,
    active_error: Option<String>,
    active_usage_input: Option<i64>,
    active_usage_output: Option<i64>,
    active_created_at: Option<i64>,
    active_started_at: Option<i64>,
    active_finished_at: Option<i64>,
}

fn summary_from_row(row: ThreadSummaryRow) -> Result<ThreadSummary, StoreError> {
    let thread_id: ThreadId = parse_id(&row.id)?;
    let active_run = match (row.active_id, row.active_status, row.active_created_at) {
        (Some(id), Some(status), Some(created_at)) => Some(Run {
            id: parse_id(&id)?,
            thread_id,
            status: enum_from_db(&status)?,
            error: row.active_error,
            usage: read_usage(row.active_usage_input, row.active_usage_output),
            diff_stats: None,
            created_at,
            started_at: row.active_started_at,
            finished_at: row.active_finished_at,
        }),
        _ => None,
    };
    let status = match active_run.as_ref().map(|run| run.status) {
        Some(RunStatus::WaitingPermission) => ThreadStatus::WaitingPermission,
        Some(_) => ThreadStatus::Running,
        None => ThreadStatus::Idle,
    };
    let worktree = match (row.worktree_path, row.branch) {
        (Some(path), Some(branch)) => Some(WorktreeInfo { path, branch }),
        _ => None,
    };
    // Un payload corrompu remonte une erreur plutôt que d'être ignoré
    // silencieusement (même choix que `load_thread_row`).
    let pending_restore = row
        .pending_restore
        .as_deref()
        .map(serde_json::from_str::<PendingRestore>)
        .transpose()?
        .map(|pending| pending.restore_id);
    Ok(ThreadSummary {
        id: thread_id,
        project_id: parse_id(&row.project_id)?,
        title: row.title,
        provider_id: row.provider_id,
        model_id: row.model_id,
        model_variant: row.model_variant,
        agent_id: row.agent_id,
        runtime_mode: enum_from_db(&row.runtime_mode)?,
        status,
        worktree,
        active_run,
        pinned: row.pinned != 0,
        settled: row.settled != 0,
        snoozed_until: row.snoozed_until,
        unread: row.unread != 0,
        archived: row.archived != 0,
        last_read_at: row.last_read_at,
        total_usage: read_usage(row.total_input, row.total_output),
        pending_restore,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

fn load_thread_summaries_query(
    conn: &Connection,
    include_archived: bool,
    project_id: Option<ProjectId>,
    thread_id: Option<ThreadId>,
) -> Result<Vec<ThreadSummary>, StoreError> {
    let mut stmt = conn.prepare_cached(THREAD_SUMMARY_SQL)?;
    let rows = stmt.query_map(
        params![
            i64::from(include_archived),
            project_id.map(|id| id.to_string()),
            thread_id.map(|id| id.to_string())
        ],
        |row| {
            Ok(ThreadSummaryRow {
                id: row.get(0)?,
                project_id: row.get(1)?,
                title: row.get(2)?,
                provider_id: row.get(3)?,
                model_id: row.get(4)?,
                model_variant: row.get(5)?,
                agent_id: row.get(6)?,
                runtime_mode: row.get(7)?,
                worktree_path: row.get(8)?,
                branch: row.get(9)?,
                archived: row.get(10)?,
                pinned: row.get(11)?,
                settled: row.get(12)?,
                snoozed_until: row.get(13)?,
                last_read_at: row.get(14)?,
                unread: row.get(15)?,
                created_at: row.get(16)?,
                updated_at: row.get(17)?,
                pending_restore: row.get(18)?,
                total_input: row.get(19)?,
                total_output: row.get(20)?,
                active_id: row.get(21)?,
                active_status: row.get(22)?,
                active_error: row.get(23)?,
                active_usage_input: row.get(24)?,
                active_usage_output: row.get(25)?,
                active_created_at: row.get(26)?,
                active_started_at: row.get(27)?,
                active_finished_at: row.get(28)?,
            })
        },
    )?;
    let mut summaries = Vec::new();
    for row in rows {
        summaries.push(summary_from_row(row?)?);
    }
    Ok(summaries)
}

pub(crate) fn list_thread_summaries(
    conn: &Connection,
    include_archived: bool,
    project_id: Option<ProjectId>,
) -> Result<Vec<ThreadSummary>, StoreError> {
    load_thread_summaries_query(conn, include_archived, project_id, None)
}

/// Résumé d'un seul thread par la même requête SQL dédiée (archivés inclus).
pub(crate) fn get_thread_summary(
    conn: &Connection,
    thread_id: ThreadId,
) -> Result<Option<ThreadSummary>, StoreError> {
    let mut summaries = load_thread_summaries_query(conn, true, None, Some(thread_id))?;
    Ok(if summaries.is_empty() {
        None
    } else {
        Some(summaries.remove(0))
    })
}
