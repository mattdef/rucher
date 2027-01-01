use super::*;

use super::composer::{execute_command, is_image_path};
use crate::markdown::FileLinkTarget;

pub(super) async fn handle_sidebar_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Up => {
            if app.selected > 0 {
                select_thread(app, client, app.selected - 1).await;
            }
        }
        KeyCode::Down => {
            if app.selected + 1 < app.threads.len() {
                select_thread(app, client, app.selected + 1).await;
            }
        }
        KeyCode::Enter | KeyCode::Tab => {
            app.focus = Focus::Composer;
            app.composer.focused = true;
        }
        KeyCode::Char(' ') => {
            if let Some(thread_id) = app.selected_thread().map(|thread| thread.id)
                && !app.marked.insert(thread_id)
            {
                app.marked.remove(&thread_id);
            }
        }
        KeyCode::Char(ch) => {
            let action = match ch {
                '!' => Some("pin"),
                'z' => Some("settle"),
                'x' => Some("archive"),
                'u' => Some("unarchive"),
                'n' => Some("snooze"),
                'w' => Some("wake"),
                'r' => Some("rename"),
                'm' => Some("mark-read"),
                _ => None,
            };
            if let Some(command) = action {
                execute_command(app, command, client).await;
            }
        }
        _ => {}
    }
}

pub(super) async fn handle_transcript_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Enter | KeyCode::Tab => {
            app.focus = Focus::Composer;
            app.composer.focused = true;
        }
        KeyCode::PageUp => {
            let max = app.transcript.max_scroll;
            if app.transcript.follow {
                app.transcript.follow = false;
                app.transcript.scroll = max.saturating_sub(10);
            } else {
                app.transcript.scroll = app.transcript.scroll.saturating_sub(10);
            }
        }
        KeyCode::PageDown => {
            app.transcript.scroll = app.transcript.scroll.saturating_add(10);
            if app.transcript.scroll >= app.transcript.max_scroll {
                app.transcript.scroll = 0;
                app.transcript.follow = true;
            }
        }
        KeyCode::Home => {
            app.transcript.follow = false;
            app.transcript.scroll = 0;
        }
        KeyCode::End => {
            app.transcript.follow = true;
            app.transcript.scroll = 0;
        }
        KeyCode::Char('/') => {
            app.transcript.search_input = app.transcript.search.clone().unwrap_or_default();
            app.overlay = Overlay::TranscriptSearch;
        }
        KeyCode::Char('n') => {
            if let Some(query) = app.transcript.search.clone() {
                let count = app
                    .detail
                    .as_ref()
                    .map(|detail| {
                        detail
                            .messages
                            .iter()
                            .filter(|message| {
                                message
                                    .content
                                    .to_lowercase()
                                    .contains(&query.to_lowercase())
                            })
                            .count()
                    })
                    .unwrap_or(0);
                if count > 0 {
                    app.transcript.search_index = (app.transcript.search_index + 1) % count;
                    app.info(format!(
                        "Résultat {}/{} pour « {query} »",
                        app.transcript.search_index + 1,
                        count
                    ));
                }
            }
        }
        KeyCode::Char('N') => {
            if let Some(query) = app.transcript.search.clone() {
                let count = app
                    .detail
                    .as_ref()
                    .map(|detail| {
                        detail
                            .messages
                            .iter()
                            .filter(|message| {
                                message
                                    .content
                                    .to_lowercase()
                                    .contains(&query.to_lowercase())
                            })
                            .count()
                    })
                    .unwrap_or(0);
                if count > 0 {
                    app.transcript.search_index = (app.transcript.search_index + count - 1) % count;
                    app.info(format!(
                        "Résultat {}/{} pour « {query} »",
                        app.transcript.search_index + 1,
                        count
                    ));
                }
            }
        }
        KeyCode::Char('d') => execute_command(app, "diff", client).await,
        KeyCode::Char('a') => execute_command(app, "activity", client).await,
        KeyCode::Char('e') => execute_command(app, "files", client).await,
        KeyCode::Char('t') => execute_command(app, "terminal", client).await,
        KeyCode::Char('k') => execute_command(app, "checkpoints", client).await,
        KeyCode::Char('s') => execute_command(app, "settings", client).await,
        KeyCode::Char('c') => execute_command(app, "commit", client).await,
        KeyCode::Char('p') => execute_command(app, "push", client).await,
        KeyCode::Char('P') => execute_command(app, "pr", client).await,
        KeyCode::Char('y') => copy_last_response(app),
        KeyCode::Char('r') => execute_command(app, "refresh", client).await,
        KeyCode::Char('?') => {
            app.overlay = Overlay::Help;
            app.overlay_scroll = 0;
        }
        _ => {}
    }
}

pub(super) async fn handle_panel_key(app: &mut App, key: KeyEvent, client: &Client) {
    match app.panel {
        Panel::None => {
            app.focus = Focus::Composer;
        }
        Panel::Diff => handle_diff_panel_key(app, key, client).await,
        Panel::Files => handle_files_panel_key(app, key, client).await,
        Panel::Activity => handle_activity_panel_key(app, key, client).await,
        Panel::Terminal => handle_terminal_panel_key(app, key, client).await,
        Panel::Subagents => {
            if key.code == KeyCode::Esc {
                app.focus = Focus::Composer;
            }
        }
        Panel::Checkpoints => handle_checkpoints_panel_key(app, key, client).await,
        Panel::Settings => handle_settings_panel_key(app, key, client).await,
    }
}

async fn handle_diff_panel_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc => {
            app.focus = Focus::Composer;
        }
        KeyCode::Up => {
            app.diff.move_selection(false);
        }
        KeyCode::Down => {
            app.diff.move_selection(true);
        }
        KeyCode::PageUp => app.diff.scroll = app.diff.scroll.saturating_sub(10),
        KeyCode::PageDown => app.diff.scroll = app.diff.scroll.saturating_add(10),
        KeyCode::Char('s') => cycle_diff_scope(app, client).await,
        KeyCode::Char('f') => {
            // La requête courante est conservée pour pouvoir la corriger.
            app.overlay = Overlay::DiffFind;
        }
        KeyCode::Char('c') => {
            // Le commentaire porte toujours sur un fichier visible avec le filtre.
            if let Some(file) = app.diff.selected_file_entry().cloned() {
                let snippet: String = file
                    .patch
                    .as_deref()
                    .unwrap_or("")
                    .lines()
                    .take(8)
                    .collect::<Vec<_>>()
                    .join("\n");
                let line = first_changed_line(file.patch.as_deref().unwrap_or(""));
                app.review_comment = Some(ReviewCommentState {
                    field: 0,
                    path: file.path,
                    start_line: line,
                    end_line: line,
                    snippet,
                    comment: String::new(),
                });
                app.overlay = Overlay::ReviewComment;
            } else {
                app.info("Aucun fichier sélectionné");
            }
        }
        KeyCode::Char('r') => reload_diff(app, client).await,
        _ => {}
    }
}

/// Charge le diff non commité à l'ouverture du panneau Diff quand aucun diff
/// n'est encore affiché : l'utilisateur ne tombe plus sur un panneau vide.
pub(super) async fn ensure_diff_loaded(app: &mut App, client: &Client) {
    if app.panel != Panel::Diff
        || app.diff.summary.is_some()
        || app.selected_thread().is_none()
        || !app.selected_project_is_git()
    {
        return;
    }
    load_diff(app, client, DiffScope::Uncommitted).await;
}

/// Hash court (8 caractères) pour les messages de statut.
pub(super) fn short_sha(hash: &str) -> String {
    hash.chars().take(8).collect()
}

/// Recharge le diff affiché (périmètre, commit mémorisé ou checkpoint courant).
pub(super) async fn reload_diff(app: &mut App, client: &Client) {
    match app.diff.reload_target() {
        DiffReload::Checkpoint(checkpoint) => {
            load_checkpoint_diff(app, client, checkpoint).await;
        }
        DiffReload::Commit(hash) => {
            load_diff_for(app, client, DiffScope::Commit, Some(hash)).await;
        }
        DiffReload::Commits => {
            load_commits_diff(app, client).await;
        }
        DiffReload::Scope(scope) => load_diff(app, client, scope).await,
    }
}

/// Passe au périmètre de diff suivant (souris ou touche `s`).
///
/// Sans checkpoint, `dernier tour` est sauté avec une simple information ; sans
/// commit local, le périmètre courant est conservé.
pub(super) async fn cycle_diff_scope(app: &mut App, client: &Client) {
    let has_checkpoint = app
        .detail
        .as_ref()
        .is_some_and(|detail| !detail.checkpoints.is_empty());
    let step = next_diff_scope(app.diff.scope, has_checkpoint);
    if step.skipped.is_some() {
        app.info("Aucun checkpoint : périmètre « dernier tour » ignoré");
    }
    if step.scope == DiffScope::Commit {
        load_commits_diff(app, client).await;
    } else {
        load_diff(app, client, step.scope).await;
    }
}

/// Charge le diff du dernier commit local. Retourne `true` si un diff a été
/// chargé ; sans commit local, le diff affiché est conservé.
pub(super) async fn load_commits_diff(app: &mut App, client: &Client) -> bool {
    let Some(thread) = app.selected_thread() else {
        app.error("Aucun thread sélectionné");
        return false;
    };
    let commits = match client
        .call(
            Method::ThreadCommits,
            Some(json!({ "threadId": thread.id, "limit": 20 })),
        )
        .await
    {
        Ok(value) => value
            .get("commits")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        Err(err) => {
            app.error(format!("Commits indisponibles: {err}"));
            return false;
        }
    };
    let hash = commits
        .first()
        .and_then(|commit| commit.get("hash"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if hash.is_empty() {
        app.info("Aucun commit local — périmètre conservé");
        return false;
    }
    load_diff_for(app, client, DiffScope::Commit, Some(hash)).await
}

/// Charge le diff d'un checkpoint (panneau Checkpoints, touche `d`).
pub(super) async fn load_checkpoint_diff(
    app: &mut App,
    client: &Client,
    checkpoint: rucher_protocol::CheckpointId,
) -> bool {
    let Some(thread) = app.selected_thread() else {
        app.error("Aucun thread sélectionné");
        return false;
    };
    let params = rucher_protocol::ThreadCheckpointDiffParams {
        thread_id: thread.id,
        checkpoint_id: checkpoint,
    };
    match call_with_params(app, client, Method::ThreadCheckpointDiff, &params).await {
        Ok(value) => match serde_json::from_value::<DiffSummary>(value) {
            Ok(diff) => {
                app.diff.set_summary(diff);
                app.diff.scope = DiffScope::Uncommitted;
                app.diff.commit = None;
                app.diff.checkpoint = Some(checkpoint);
                app.panel = Panel::Diff;
                app.focus = Focus::Panel;
                true
            }
            Err(err) => {
                app.error(format!("Diff checkpoint invalide: {err}"));
                false
            }
        },
        Err(err) => {
            app.error(format!("Diff checkpoint échoué: {err}"));
            false
        }
    }
}

async fn handle_files_panel_key(app: &mut App, key: KeyEvent, client: &Client) {
    // Recherche de code : la saisie et la navigation des résultats prennent
    // le pas sur le reste du panneau Fichiers.
    if app.files.search_editing {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => {
                app.files.search_editing = false;
                if app.files.search_results.is_empty() {
                    app.files.search_active = false;
                }
            }
            KeyCode::Backspace => {
                app.files.search_input.pop();
            }
            KeyCode::Char('u') if ctrl => app.files.search_input.clear(),
            KeyCode::Char(ch) if is_text_input(key.modifiers) => app.files.search_input.push(ch),
            KeyCode::Enter => {
                if app.files.search_input.trim().is_empty() {
                    app.files.search_active = false;
                    app.files.search_editing = false;
                } else {
                    run_file_search(app, client).await;
                }
            }
            _ => {}
        }
        return;
    }
    if app.files.search_active {
        match key.code {
            KeyCode::Up => {
                app.files.search_selected = app.files.search_selected.saturating_sub(1);
            }
            KeyCode::Down => {
                if app.files.search_selected + 1 < app.files.search_results.len() {
                    app.files.search_selected += 1;
                }
            }
            KeyCode::Enter => {
                if let Some(found) = app
                    .files
                    .search_results
                    .get(app.files.search_selected)
                    .cloned()
                {
                    open_file(app, client, found.path.clone()).await;
                    if app.files.path.as_deref() == Some(found.path.as_str()) {
                        app.files.scroll = found.line_number.saturating_sub(1).min(500) as u16;
                        app.files.search_active = false;
                        app.files.search_editing = false;
                    }
                }
            }
            KeyCode::Esc => {
                app.files.search_active = false;
                app.files.search_results.clear();
                app.files.search_editing = false;
            }
            KeyCode::Char('/') => {
                app.files.search_editing = true;
            }
            KeyCode::Char('r') if !app.files.search_input.trim().is_empty() => {
                run_file_search(app, client).await;
            }
            _ => {}
        }
        return;
    }
    if key.code == KeyCode::Char('/') {
        app.files.search_active = true;
        app.files.search_editing = true;
        app.files.search_input.clear();
        app.files.search_results.clear();
        app.files.search_selected = 0;
        app.files.search_truncated = false;
        app.files.search_files_scanned = 0;
        app.files.scroll = 0;
        return;
    }
    match key.code {
        KeyCode::Esc => {
            if app.files.path.is_some() {
                app.files.path = None;
                app.files.content = None;
                app.files.edit = None;
                app.files.editing = false;
                app.files.scroll = 0;
            } else {
                app.focus = Focus::Composer;
            }
        }
        KeyCode::Up => app.files.selected = app.files.selected.saturating_sub(1),
        KeyCode::Down => {
            if app.files.selected + 1 < app.files.total_rows() {
                app.files.selected += 1;
            }
        }
        KeyCode::Enter => activate_file_entry(app, client, app.files.selected).await,
        KeyCode::Char('e') => {
            if app.files.content.is_some() {
                app.files.editing = true;
                app.files.dirty = false;
            }
        }
        KeyCode::Char('c') => {
            if let Some(path) = app.files.path.clone() {
                let snippet: String = app
                    .files
                    .edit
                    .as_deref()
                    .unwrap_or("")
                    .lines()
                    .take(8)
                    .collect::<Vec<_>>()
                    .join("\n");
                app.review_comment = Some(ReviewCommentState {
                    field: 0,
                    path,
                    start_line: 1,
                    end_line: 1,
                    snippet,
                    comment: String::new(),
                });
                app.overlay = Overlay::ReviewComment;
            }
        }
        KeyCode::Char('a') => {
            if let Some(path) = app.files.path.clone() {
                if is_image_path(&path) {
                    app.info("Image jointe comme fichier : le chemin est transmis à l'agent.");
                }
                app.composer
                    .chips
                    .push(MessageAttachment::File { path, label: None });
                app.focus = Focus::Composer;
                app.success("Fichier attaché au message");
            }
        }
        KeyCode::Char('o') => {
            let relative = app.files.path.clone().or_else(|| {
                app.files
                    .selected_entry()
                    .filter(|entry| !entry.is_dir)
                    .map(|entry| entry.path.clone())
            });
            if let Some(relative) = relative {
                match open_external(app, &relative) {
                    Ok(()) => {
                        app.success(format!("Ouvert dans l'application externe : {relative}"))
                    }
                    Err(err) => app.error(format!("Ouverture externe impossible : {err}")),
                }
            }
        }
        KeyCode::Char('r') => {
            load_files(app, client, app.files.dir.clone()).await;
        }
        KeyCode::Char('n') => {
            let parent = app
                .files
                .selected_entry()
                .filter(|entry| entry.is_dir)
                .map(|entry| entry.path.clone())
                .unwrap_or_else(|| app.files.dir.clone().unwrap_or_default());
            let input = if parent.is_empty() {
                String::new()
            } else {
                format!("{parent}/")
            };
            app.file_prompt = Some(FilePromptState {
                action: FilePromptAction::NewFolder,
                input,
            });
            app.overlay = Overlay::FilePrompt;
        }
        KeyCode::Char('R') => {
            if let Some((from, _)) = file_target(app) {
                app.file_prompt = Some(FilePromptState {
                    input: from.clone(),
                    action: FilePromptAction::Rename { from },
                });
                app.overlay = Overlay::FilePrompt;
            }
        }
        KeyCode::Char('m') => {
            if let Some((from, _)) = file_target(app) {
                app.file_prompt = Some(FilePromptState {
                    input: from.clone(),
                    action: FilePromptAction::Move { from },
                });
                app.overlay = Overlay::FilePrompt;
            }
        }
        KeyCode::Char('d') | KeyCode::Delete => {
            if let Some((path, is_dir)) = file_target(app) {
                let Some(thread_id) = app.selected_thread().map(|thread| thread.id) else {
                    app.error("Aucun thread sélectionné");
                    return;
                };
                app.overlay = Overlay::Confirm;
                app.confirm = Some(ConfirmState {
                    title: "Supprimer".to_owned(),
                    message: format!(
                        "Supprimer « {path} »{} ?",
                        if is_dir { " (dossier et contenu)" } else { "" }
                    ),
                    action: ConfirmAction::DeleteFile {
                        thread_id,
                        path,
                        recursive: is_dir,
                    },
                });
            }
        }
        _ => {}
    }
}

/// Sélectionne puis ouvre la ligne `row` (ligne de navigation virtuelle ou
/// entrée de fichier réelle, décalée de `nav_count()`).
pub(super) async fn activate_file_entry(app: &mut App, client: &Client, row: usize) {
    if let Some(nav) = app.files.nav_entry(row) {
        app.files.selected = row;
        match nav {
            FileNav::Root => load_files(app, client, None).await,
            FileNav::Parent => {
                let parent = app.files.parent_dir().filter(|dir| !dir.is_empty());
                load_files(app, client, parent).await;
            }
        }
        return;
    }
    let Some(entry) = app.files.entry_at(row).cloned() else {
        return;
    };
    app.files.selected = row;
    if entry.is_dir {
        load_files(app, client, Some(entry.path)).await;
    } else {
        open_file(app, client, entry.path).await;
    }
}

/// Cible des opérations fichiers : entrée sélectionnée, sinon fichier ouvert.
pub(super) fn file_target(app: &App) -> Option<(String, bool)> {
    if let Some(entry) = app.files.selected_entry() {
        return Some((entry.path.clone(), entry.is_dir));
    }
    app.files.path.as_ref().map(|path| (path.clone(), false))
}

/// Efface l'état du fichier ouvert (contenu, édition, défilement).
pub(super) fn clear_open_file(app: &mut App) {
    app.files.path = None;
    app.files.content = None;
    app.files.edit = None;
    app.files.editing = false;
    app.files.dirty = false;
    app.files.scroll = 0;
}

/// Adapte le fichier ouvert après un renommage/déplacement de `from` vers `to`
/// (égalité ou préfixe « from/ » pour un dossier déplacé).
pub(super) fn adapt_open_file_after_move(app: &mut App, from: &str, to: &str) {
    let from_trimmed = from.trim_end_matches('/');
    let to_trimmed = to.trim_end_matches('/');
    if from_trimmed.is_empty() || to_trimmed.is_empty() {
        return;
    }
    let Some(open) = app.files.path.clone() else {
        return;
    };
    let new_path = if open == from_trimmed {
        to_trimmed.to_owned()
    } else if let Some(rest) = open
        .strip_prefix(from_trimmed)
        .filter(|rest| rest.starts_with('/'))
    {
        format!("{to_trimmed}{rest}")
    } else {
        return;
    };
    app.files.path = Some(new_path.clone());
    if let Some(content) = app.files.content.as_mut() {
        content.path = new_path;
    }
}

/// Efface le fichier ouvert s'il correspond à `path` ou se trouve sous ce dossier.
pub(super) fn clear_open_file_under(app: &mut App, path: &str) {
    let target = path.trim_end_matches('/');
    if target.is_empty() {
        return;
    }
    let Some(open) = app.files.path.clone() else {
        return;
    };
    if open == target
        || open
            .strip_prefix(target)
            .is_some_and(|rest| rest.starts_with('/'))
    {
        clear_open_file(app);
    }
}

/// Lance une recherche de code (`fs.search`, regex) dans le panneau Fichiers.
pub(super) async fn run_file_search(app: &mut App, client: &Client) {
    let Some(thread) = app.selected_thread() else {
        app.error("Aucun thread sélectionné");
        app.files.search_editing = false;
        return;
    };
    let params = FsSearchParams {
        thread_id: thread.id,
        query: app.files.search_input.trim().to_owned(),
        path: None,
        case_sensitive: None,
        regex: true,
        max_results: Some(200),
    };
    match call_with_params(app, client, Method::FsSearch, &params).await {
        Ok(value) => match serde_json::from_value::<FsSearchResult>(value) {
            Ok(result) => {
                app.files.search_results = result.matches;
                app.files.search_truncated = result.truncated;
                app.files.search_files_scanned = result.files_scanned;
                app.files.search_selected = 0;
                app.files.search_active = true;
                app.files.search_editing = false;
                app.files.scroll = 0;
            }
            Err(err) => {
                app.files.search_editing = false;
                app.error(format!("Recherche échouée: {err}"));
            }
        },
        Err(err) => {
            app.files.search_editing = false;
            app.error(format!("Recherche échouée: {err}"));
        }
    }
}

pub(super) fn file_workspace_root(app: &App) -> Option<std::path::PathBuf> {
    let detail = app.detail.as_ref()?;
    if let Some(worktree) = &detail.summary.worktree {
        return Some(std::path::PathBuf::from(&worktree.path));
    }
    app.projects
        .iter()
        .find(|project| project.id == detail.summary.project_id)
        .map(|project| std::path::PathBuf::from(&project.path))
}

fn is_windows_drive(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// Normalise un chemin en `/` : résout `.`/`..` sans jamais remonter au-delà
/// de la racine (absolue) ou du départ (relatif). `None` si la traversée sort
/// du périmètre ou si le résultat est vide.
fn normalize_link_path(path: &str) -> Option<String> {
    let normalized = path.replace('\\', "/");
    let (prefix, rest, absolute) = if is_windows_drive(&normalized) {
        // `C:/…` absolu ; `C:…` relatif à un lecteur : refusé.
        if normalized.len() > 2 && !normalized[2..].starts_with('/') {
            return None;
        }
        (normalized[..2].to_owned(), &normalized[2..], true)
    } else if let Some(stripped) = normalized.strip_prefix('/') {
        (String::new(), stripped, true)
    } else {
        (String::new(), normalized.as_str(), false)
    };
    let mut parts: Vec<&str> = Vec::new();
    for segment in rest.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(segment),
        }
    }
    if parts.is_empty() {
        return None;
    }
    let joined = parts.join("/");
    if is_windows_drive(&prefix) {
        Some(format!("{prefix}/{joined}"))
    } else if absolute {
        Some(format!("/{joined}"))
    } else {
        Some(joined)
    }
}

/// Résout la cible d'une référence de fichier du transcript en chemin relatif
/// au workspace du thread courant. Les chemins absolus (y compris issus d'un
/// `file://` déjà réduit par le parser Markdown) ne sont acceptés que sous la
/// racine du workspace ; les relatifs ne doivent jamais en sortir via `..`.
pub(super) fn resolve_file_link_path(app: &App, target: &FileLinkTarget) -> Option<String> {
    let raw = target.path.trim();
    if raw.is_empty() {
        return None;
    }
    let normalized = raw.replace('\\', "/");
    let is_absolute = normalized.starts_with('/') || is_windows_drive(&normalized);
    if !is_absolute {
        return normalize_link_path(&normalized);
    }
    let candidate = normalize_link_path(&normalized)?;
    let root_path = file_workspace_root(app)?;
    let root_text = root_path.to_string_lossy().replace('\\', "/");
    let root = normalize_link_path(root_text.trim_end_matches('/'))?;
    let insensitive = cfg!(windows) || is_windows_drive(&candidate) || is_windows_drive(&root);
    let candidate_segments: Vec<&str> = candidate
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    let root_segments: Vec<&str> = root.split('/').filter(|part| !part.is_empty()).collect();
    if candidate_segments.len() <= root_segments.len() {
        return None;
    }
    let under_root =
        root_segments
            .iter()
            .zip(candidate_segments.iter())
            .all(|(expected, actual)| {
                if insensitive {
                    expected.eq_ignore_ascii_case(actual)
                } else {
                    expected == actual
                }
            });
    if !under_root {
        return None;
    }
    Some(candidate_segments[root_segments.len()..].join("/"))
}

pub(crate) fn safe_join(
    root: &std::path::Path,
    relative: &str,
) -> Result<std::path::PathBuf, RucherError> {
    use std::path::Component;
    let relative_path = std::path::Path::new(relative);
    if relative_path.is_absolute() {
        return Err(RucherError::msg("chemin absolu refusé"));
    }
    let mut joined = root.to_path_buf();
    for component in relative_path.components() {
        match component {
            Component::Normal(part) => joined.push(part),
            Component::CurDir => {}
            _ => return Err(RucherError::msg("chemin invalide")),
        }
    }
    if !joined.is_file() {
        return Err(RucherError::msg(format!(
            "fichier introuvable : {}",
            joined.display()
        )));
    }
    Ok(joined)
}

/// Ouvre un fichier du workspace avec l'application système par défaut
/// (preview externe pour images/PDF/HTML sans embarquer de navigateur).
fn open_external(app: &App, relative: &str) -> Result<(), RucherError> {
    let root = file_workspace_root(app)
        .ok_or_else(|| RucherError::msg("répertoire du thread introuvable"))?;
    let path = safe_join(&root, relative)?;
    let mut command = if cfg!(target_os = "windows") {
        let mut command = std::process::Command::new("cmd");
        command.arg("/C").arg("start").arg("").arg(&path);
        command
    } else if cfg!(target_os = "macos") {
        let mut command = std::process::Command::new("open");
        command.arg(&path);
        command
    } else {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(&path);
        command
    };
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|err| RucherError::msg(format!("lancement impossible : {err}")))
}

pub(super) async fn handle_file_edit_key(app: &mut App, key: KeyEvent, client: &Client) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Esc => {
            app.files.editing = false;
        }
        KeyCode::Char('s') if ctrl => {
            save_file(app, client).await;
        }
        KeyCode::Char(ch) if is_text_input(key.modifiers) => {
            if let Some(edit) = app.files.edit.as_mut() {
                edit.push(ch);
                app.files.dirty = true;
            }
        }
        KeyCode::Enter => {
            if let Some(edit) = app.files.edit.as_mut() {
                edit.push('\n');
                app.files.dirty = true;
            }
        }
        KeyCode::Backspace => {
            if let Some(edit) = app.files.edit.as_mut() {
                edit.pop();
                app.files.dirty = true;
            }
        }
        _ => {}
    }
}

async fn handle_activity_panel_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc => app.focus = Focus::Composer,
        KeyCode::Up => move_activity_selection(app, false),
        KeyCode::Down => move_activity_selection(app, true),
        KeyCode::PageUp => {
            for _ in 0..ACTIVITY_PAGE_STEP {
                move_activity_selection(app, false);
            }
        }
        KeyCode::PageDown => {
            for _ in 0..ACTIVITY_PAGE_STEP {
                move_activity_selection(app, true);
            }
        }
        KeyCode::Char('f') => {
            app.activity.filter = app.activity.filter.next();
            normalize_activity_selection(app);
        }
        KeyCode::Char('z') => {
            app.zen_mode = !app.zen_mode;
            app.info(if app.zen_mode {
                "Mode Zen activé"
            } else {
                "Mode Zen désactivé"
            });
        }
        KeyCode::Char('r') => {
            if let Some(thread) = app.selected_thread() {
                load_activity(app, client, thread.id).await;
            }
        }
        KeyCode::Enter => activate_activity_entry(app, client, app.activity.selected).await,
        _ => {}
    }
}

/// Nombre d'entrées parcourues par `PageUp` / `PageDown` dans le panneau Activité.
const ACTIVITY_PAGE_STEP: usize = 10;

/// Déplace la sélection d'activité parmi les entrées visibles du filtre courant.
pub(super) fn move_activity_selection(app: &mut App, forward: bool) {
    app.activity.move_selection(forward);
}

/// Ramène la sélection sur une entrée visible après un changement de filtre.
pub(super) fn normalize_activity_selection(app: &mut App) {
    app.activity.normalize_selection();
}

/// Sélectionne puis ouvre le diff associé à l'entrée d'activité `index`.
///
/// Une entrée masquée par le filtre courant n'est jamais activée : la sélection
/// est d'abord recalée sur une entrée visible.
pub(super) async fn activate_activity_entry(app: &mut App, client: &Client, index: usize) {
    let Some(tool_message) = app.activity.entries.get(index).and_then(|entry| {
        app.activity
            .filter
            .matches(entry.kind)
            .then(|| (entry.kind, entry.message.clone()))
    }) else {
        app.activity.normalize_selection();
        return;
    };
    app.activity.selected = index;
    if tool_message.0 == rucher_protocol::ActivityKind::Tool {
        load_diff(app, client, DiffScope::Uncommitted).await;
        if let Some(file) = extract_path_from_activity(&tool_message.1) {
            app.diff.set_find(Some(file));
        }
    }
}

pub(super) fn first_changed_line(patch: &str) -> u32 {
    let mut current = 1u32;
    for line in patch.lines() {
        if let Some(rest) = line.strip_prefix("@@") {
            if let Some(plus) = rest.split_whitespace().find(|part| part.starts_with('+')) {
                let digits: String = plus
                    .trim_start_matches('+')
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect();
                if let Ok(line) = digits.parse::<u32>() {
                    current = line.max(1);
                }
            }
        } else if (line.starts_with('+') && !line.starts_with("+++"))
            || (line.starts_with('-') && !line.starts_with("---"))
        {
            return current;
        }
    }
    1
}

pub(super) fn extract_path_from_activity(message: &str) -> Option<String> {
    message
        .split(|c: char| c.is_whitespace() || matches!(c, ':' | ',' | ';' | '(' | ')'))
        .map(|token| token.trim_matches(|c: char| c == '\'' || c == '"'))
        .find(|token| {
            (token.contains('/') || token.contains('\\') || token.contains('.'))
                && !token.starts_with("http")
                && token.len() > 2
        })
        .map(str::to_owned)
}

async fn handle_terminal_panel_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc => app.focus = Focus::Composer,
        KeyCode::Up => {
            app.terminals.selected = app.terminals.selected.saturating_sub(1);
            app.terminals.active = app
                .terminals
                .terminals
                .get(app.terminals.selected)
                .map(|terminal| terminal.id.clone());
        }
        KeyCode::Down => {
            if app.terminals.selected + 1 < app.terminals.terminals.len() {
                app.terminals.selected += 1;
                app.terminals.active = app
                    .terminals
                    .terminals
                    .get(app.terminals.selected)
                    .map(|terminal| terminal.id.clone());
            }
        }
        KeyCode::Char('n') => create_terminal(app, client).await,
        KeyCode::Char('r') => load_terminals(app, client).await,
        KeyCode::Enter => {
            if app.terminals.active.is_some() {
                app.terminals.input_focus = true;
                app.info("Terminal actif — Échap pour revenir à la TUI");
            }
        }
        KeyCode::Char('x') => {
            if let Some(terminal) = app.terminals.terminals.get(app.terminals.selected).cloned()
                && let Some(thread_id) = app.selected_thread().map(|thread| thread.id)
            {
                app.overlay = Overlay::Confirm;
                app.confirm = Some(ConfirmState {
                    title: "Fermer le terminal".to_owned(),
                    message: format!("Fermer {} ?", terminal.title),
                    action: ConfirmAction::CloseTerminal {
                        thread_id,
                        terminal_id: terminal.id,
                    },
                });
            }
        }
        _ => {}
    }
}

pub(super) async fn handle_terminal_input(app: &mut App, key: KeyEvent, client: &Client) {
    if key.code == KeyCode::Esc {
        app.terminals.input_focus = false;
        return;
    }
    let Some(thread) = app.selected_thread() else {
        return;
    };
    let Some(terminal_id) = app.terminals.active.clone() else {
        return;
    };
    let bytes = key_to_terminal_bytes(&key);
    if bytes.is_empty() {
        return;
    }
    let data = String::from_utf8_lossy(&bytes).into_owned();
    let params = TerminalInputParams {
        thread_id: thread.id,
        terminal_id,
        data,
    };
    if let Err(err) = call_with_params(app, client, Method::TerminalInput, &params).await {
        app.error(format!("Terminal: {err}"));
    }
}

async fn handle_checkpoints_panel_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc => app.focus = Focus::Composer,
        KeyCode::Up => app.checkpoints.selected = app.checkpoints.selected.saturating_sub(1),
        KeyCode::Down => {
            let count = app
                .detail
                .as_ref()
                .map(|detail| detail.checkpoints.len())
                .unwrap_or(0);
            if app.checkpoints.selected + 1 < count {
                app.checkpoints.selected += 1;
            }
        }
        KeyCode::Enter => {
            if let Some(checkpoint) = app
                .detail
                .as_ref()
                .and_then(|detail| detail.checkpoints.get(app.checkpoints.selected))
                .cloned()
            {
                app.overlay = Overlay::Confirm;
                app.confirm = Some(ConfirmState {
                    title: "Rollback".to_owned(),
                    message: format!(
                        "Restaurer les fichiers au checkpoint {} ?",
                        &checkpoint.commit[..checkpoint.commit.len().min(8)]
                    ),
                    action: ConfirmAction::Rollback {
                        thread_id: checkpoint.thread_id,
                        checkpoint_id: checkpoint.id,
                    },
                });
            }
        }
        KeyCode::Char('d') => {
            if let Some(checkpoint) = app
                .detail
                .as_ref()
                .and_then(|detail| detail.checkpoints.get(app.checkpoints.selected))
                .cloned()
            {
                load_checkpoint_diff(app, client, checkpoint.id).await;
            }
        }
        _ => {}
    }
}

async fn handle_settings_panel_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc => app.focus = Focus::Composer,
        KeyCode::Up => app.settings.selected = app.settings.selected.saturating_sub(1),
        KeyCode::Down => app.settings.selected = (app.settings.selected + 1).min(4),
        KeyCode::Left | KeyCode::Right => {
            let delta: isize = if key.code == KeyCode::Right { 1 } else { -1 };
            let provider_models: Vec<(String, Vec<String>)> = app
                .providers
                .iter()
                .map(|provider| {
                    (
                        provider.id.clone(),
                        provider
                            .capabilities
                            .models
                            .iter()
                            .map(|model| model.id.clone())
                            .collect(),
                    )
                })
                .collect();
            if let Some(result) = app.settings.result.as_mut() {
                match app.settings.selected {
                    0 => {
                        result.defaults.follow_up_mode = match result.defaults.follow_up_mode {
                            FollowUpMode::Queue => FollowUpMode::Steer,
                            FollowUpMode::Steer => FollowUpMode::Queue,
                        };
                    }
                    1 => {
                        result.defaults.runtime_mode =
                            cycle_runtime_mode(result.defaults.runtime_mode, delta);
                    }
                    2 => result.defaults.use_worktree = !result.defaults.use_worktree,
                    3 => {
                        if !provider_models.is_empty() {
                            let current = result
                                .defaults
                                .provider_id
                                .as_deref()
                                .and_then(|id| {
                                    provider_models
                                        .iter()
                                        .position(|(candidate, _)| candidate == id)
                                })
                                .unwrap_or(0) as isize;
                            let next = ((current + delta)
                                .rem_euclid(provider_models.len() as isize))
                                as usize;
                            result.defaults.provider_id = Some(provider_models[next].0.clone());
                            result.defaults.model_id = provider_models[next].1.first().cloned();
                        }
                    }
                    _ => {
                        let provider_id = result
                            .defaults
                            .provider_id
                            .clone()
                            .or_else(|| provider_models.first().map(|(id, _)| id.clone()));
                        if let Some((_, models)) = provider_models
                            .iter()
                            .find(|(id, _)| Some(id) == provider_id.as_ref())
                            && !models.is_empty()
                        {
                            let current = result
                                .defaults
                                .model_id
                                .as_deref()
                                .and_then(|id| models.iter().position(|m| m == id))
                                .unwrap_or(0) as isize;
                            let next =
                                ((current + delta).rem_euclid(models.len() as isize)) as usize;
                            result.defaults.model_id = Some(models[next].clone());
                        }
                    }
                }
                app.settings.dirty = true;
            }
        }
        KeyCode::Char('s') => save_settings(app, client).await,
        KeyCode::Char('r') => load_settings(app, client).await,
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rucher_protocol::FileEntry;

    fn entry(path: &str, is_dir: bool) -> FileEntry {
        FileEntry {
            name: path.rsplit('/').next().unwrap_or(path).to_owned(),
            path: path.to_owned(),
            is_dir,
            size: 0,
            ignored: false,
        }
    }

    fn open_file_state(app: &mut App, path: &str) {
        app.files.path = Some(path.to_owned());
        app.files.content = Some(FileContent {
            path: path.to_owned(),
            content: "code".to_owned(),
            truncated: false,
            binary: false,
            hash: None,
        });
        app.files.edit = Some("code".to_owned());
    }

    #[test]
    fn file_target_prefers_selected_entry_then_open_file() {
        let mut app = App::new();
        app.files.entries = vec![entry("src", true), entry("README.md", false)];
        // À la racine, `Répertoire racine` occupe la ligne 0 : README est en 2.
        app.files.selected = 2;
        app.files.path = Some("autre.rs".to_owned());
        assert_eq!(file_target(&app), Some(("README.md".to_owned(), false)));

        // Une ligne de navigation virtuelle ne cible jamais une entrée réelle.
        app.files.selected = 0;
        assert_eq!(file_target(&app), Some(("autre.rs".to_owned(), false)));

        app.files.entries.clear();
        assert_eq!(file_target(&app), Some(("autre.rs".to_owned(), false)));
    }

    #[test]
    fn adapt_open_file_after_move_renames_open_file_and_directory_contents() {
        let mut app = App::new();
        open_file_state(&mut app, "src/old.rs");
        adapt_open_file_after_move(&mut app, "src/old.rs", "src/new.rs");
        assert_eq!(app.files.path.as_deref(), Some("src/new.rs"));
        assert_eq!(
            app.files
                .content
                .as_ref()
                .map(|content| content.path.as_str()),
            Some("src/new.rs")
        );

        open_file_state(&mut app, "src/sub/file.rs");
        adapt_open_file_after_move(&mut app, "src", "dest");
        assert_eq!(app.files.path.as_deref(), Some("dest/sub/file.rs"));

        adapt_open_file_after_move(&mut app, "ailleurs", "autre");
        assert_eq!(app.files.path.as_deref(), Some("dest/sub/file.rs"));
    }

    #[test]
    fn clear_open_file_under_only_clears_matching_paths() {
        let mut app = App::new();
        open_file_state(&mut app, "src/lib.rs");
        clear_open_file_under(&mut app, "src2");
        assert_eq!(app.files.path.as_deref(), Some("src/lib.rs"));

        clear_open_file_under(&mut app, "src");
        assert!(app.files.path.is_none());
        assert!(app.files.content.is_none());
        assert!(app.files.edit.is_none());
    }
}
