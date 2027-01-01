use super::load::{list_thread_ids_filtered, load_projects};
use super::*;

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
    let mut entries = Vec::new();
    let limit = limit.map(i64::from);

    let raw_rows: Vec<ActivityRow> = match limit {
        Some(limit) => {
            let mut stmt = conn.prepare_cached(
                "SELECT id, thread_id, run_id, kind, message, created_at FROM activity \
                 WHERE (?1 IS NULL OR thread_id = ?1) ORDER BY id DESC LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![thread_param, limit], map_activity_row)?;
            rows.collect::<Result<Vec<_>, _>>()?
        }
        None => {
            let mut stmt = conn.prepare_cached(
                "SELECT id, thread_id, run_id, kind, message, created_at FROM activity \
                 WHERE (?1 IS NULL OR thread_id = ?1) ORDER BY id ASC",
            )?;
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

/// Purge bornée : ne conserve que les `max_per_thread` dernières entrées
/// (par `id` décroissant) de chaque thread ; les entrées sans thread
/// (`thread_id` NULL) forment un groupe unique. Retourne le nombre supprimé.
pub(crate) fn purge_activity(
    conn: &Connection,
    max_per_thread: usize,
) -> Result<usize, StoreError> {
    let keep = max_per_thread.min(i64::MAX as usize) as i64;
    let deleted = conn.execute(
        "DELETE FROM activity WHERE id IN (\
         SELECT id FROM (\
         SELECT id, ROW_NUMBER() OVER (PARTITION BY thread_id ORDER BY id DESC) AS rn \
         FROM activity) WHERE rn > ?1)",
        params![keep],
    )?;
    Ok(deleted)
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
    for thread_id in list_thread_ids_filtered(conn, include_archived, project_id)? {
        let Some(detail) = load_thread_detail(conn, thread_id)? else {
            continue;
        };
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
            // Un seul `to_lowercase()` par message, réutilisé pour le test
            // et pour la position — convertie en caractères (pas en octets)
            // avant de découper le contenu original.
            let lower = message.content.to_lowercase();
            if let Some(pos) = lower.find(&needle) {
                matched = true;
                let char_pos = lower[..pos].chars().count();
                let start = char_pos.saturating_sub(40);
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
