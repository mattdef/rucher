use super::*;

use super::panels::load_commits_diff;
use crate::commands::{
    SlashAction, find_provider_command, find_slash_command, find_template, parse_new_thread_args,
};

pub(super) async fn handle_composer_key(app: &mut App, key: KeyEvent, client: &Client) {
    if app.keymap.matches(Action::PasteImage, key) {
        paste_image_clipboard(app, client).await;
        return;
    }
    if key.code == KeyCode::Enter
        && !key
            .modifiers
            .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        send_composer(app, client).await;
        return;
    }
    crate::update::apply_composer_edit(app, key);
}

/// Charge les fichiers du workspace du thread pour le menu de mentions
/// `@fichier` (`fs.list` plafonné à 5000 entrées pour couvrir les gros dépôts).
/// Seuls les fichiers sans blanc dans le chemin sont conservés : une mention
/// tient en un seul token, un chemin avec blanc serait irrésoluble à l'envoi.
/// En cas d'échec, le thread est quand même marqué chargé (liste vide) pour ne
/// pas boucler les retries à chaque frappe ; un toast signale l'erreur.
pub(super) async fn load_mention_files(app: &mut App, client: &Client, thread_id: ThreadId) {
    let params = FsListParams {
        thread_id,
        path: None,
        limit: Some(5000),
    };
    let result = match params_value(&params) {
        Ok(value) => fetch_json::<FsListResult>(client, Method::FsList, Some(value)).await,
        Err(err) => Err(err),
    };
    match result {
        Ok(list) => {
            app.mention_files.thread_id = Some(thread_id);
            app.mention_files.files = mention_file_paths(&list.entries);
        }
        Err(err) => {
            app.mention_files.thread_id = Some(thread_id);
            app.mention_files.files.clear();
            app.error(format!("Fichiers de mention indisponibles: {err}"));
        }
    }
}

/// Chemins relatifs des fichiers seuls (pas les dossiers) et sans blanc,
/// dans l'ordre reçu de `fs.list`.
fn mention_file_paths(entries: &[FileEntry]) -> Vec<String> {
    entries
        .iter()
        .filter(|entry| !entry.is_dir && !entry.path.chars().any(char::is_whitespace))
        .map(|entry| entry.path.clone())
        .collect()
}

async fn send_composer(app: &mut App, client: &Client) {
    let content = std::mem::take(&mut app.composer.text);
    app.composer.cursor = 0;
    app.composer.scroll = 0;
    app.composer.history_index = None;
    app.composer.slash_selected = 0;
    app.composer.mention_selected = 0;
    app.composer.mention_dismissed_at = None;
    if content.trim().is_empty() && app.composer.chips.is_empty() {
        return;
    }
    if let Some(run_id) = app.queue_state.edit_run.take() {
        let Some(thread) = app.selected_thread() else {
            app.composer.set_text(content);
            return;
        };
        let params = ThreadQueueEditParams {
            thread_id: thread.id,
            run_id,
            content,
        };
        match call_with_params(app, client, Method::ThreadQueueEdit, &params).await {
            Ok(value) => {
                if let Ok(result) = serde_json::from_value::<ThreadQueueResult>(value) {
                    app.queue_state.turns = result.turns;
                }
                app.success("Message en file modifié");
            }
            Err(err) => app.error(format!("Édition échouée: {err}")),
        }
        return;
    }
    // Glisser-déposer sans bracketed paste (notamment sous Windows) : le chemin
    // arrive comme du texte ; si le message ne contient que des chemins d'images
    // existants, les convertir en pièces jointes à l'envoi (avant le test slash,
    // un chemin Unix absolu commence par `/`).
    if app.composer.chips.is_empty() {
        let paths = super::images::extract_image_paths(&content);
        if !paths.is_empty() {
            if super::images::attach_image_paths_on_send(app, client, &paths).await {
                send_thread_message(app, client, String::new(), content).await;
            } else {
                if !super::images::model_supports_images(app, client).await {
                    app.info(
                        "Images non prises en charge par ce modèle : le chemin est envoyé en texte.",
                    );
                }
                send_thread_message(app, client, content.clone(), content).await;
            }
            return;
        }
    }
    if content.trim_start().starts_with('/') {
        execute_slash_command(app, content.trim(), client).await;
        return;
    }
    send_thread_message(app, client, content.clone(), content).await;
}

/// Envoie `content` comme message normal au thread sélectionné, avec les chips
/// du composer et les mentions `@` résolues. En l'absence de thread ou en cas
/// d'échec, `restore_on_error` est replacé dans le composer (ainsi que les
/// chips éventuellement consommés). Retourne `true` si le message est parti.
async fn send_thread_message(
    app: &mut App,
    client: &Client,
    content: String,
    restore_on_error: String,
) -> bool {
    let Some(thread_id) = app.selected_thread().map(|thread| thread.id) else {
        app.composer.set_text(restore_on_error);
        app.error("Aucun thread sélectionné");
        return false;
    };
    let mut attachments = std::mem::take(&mut app.composer.chips);
    let restore_attachments = attachments.clone();
    resolve_file_mentions(app, client, &content, &mut attachments).await;
    let mode = app
        .settings
        .result
        .as_ref()
        .map(|result| match result.defaults.follow_up_mode {
            FollowUpMode::Queue => SendMode::Queue,
            FollowUpMode::Steer => SendMode::Steer,
        })
        .unwrap_or_default();
    let params = ThreadSendParams {
        thread_id,
        content,
        mode,
        attachments,
    };
    match call_with_params(app, client, Method::ThreadSend, &params).await {
        Ok(value) => {
            let queued = value["queued"].as_bool().unwrap_or(false);
            // Recharge immédiatement le thread pour que le message envoyé apparaisse
            // tout de suite en bas du transcript (sans attendre `run.started`).
            load_thread(app, client, thread_id).await;
            app.transcript.follow = true;
            app.success(if queued {
                "Message mis en file"
            } else {
                "Message envoyé"
            });
            true
        }
        Err(err) => {
            app.composer.chips = restore_attachments;
            app.composer.set_text(restore_on_error);
            app.error(format!("Envoi échoué: {err}"));
            false
        }
    }
}

async fn resolve_file_mentions(
    app: &mut App,
    client: &Client,
    content: &str,
    attachments: &mut Vec<MessageAttachment>,
) {
    let tokens: Vec<&str> = content.split_whitespace().collect();
    let mentions: Vec<String> = tokens
        .iter()
        .filter_map(|token| token.strip_prefix('@'))
        .map(|token| {
            token
                .trim_matches(|c: char| c.is_ascii_punctuation())
                .to_owned()
        })
        .filter(|token| !token.is_empty())
        .collect();
    let pr_references: Vec<String> = tokens
        .iter()
        .filter_map(|token| {
            let cleaned = token.trim_matches(|c: char| c.is_ascii_punctuation());
            if (cleaned.starts_with('#') && cleaned.len() > 1)
                || cleaned.contains("/pull/")
                || cleaned.contains("/merge_requests/")
            {
                Some(cleaned.to_owned())
            } else {
                None
            }
        })
        .collect();
    if mentions.is_empty() && pr_references.is_empty() {
        return;
    }
    for reference in pr_references {
        attachments.push(MessageAttachment::PullRequest { reference });
    }
    if mentions.is_empty() {
        return;
    }
    let files = match app.selected_thread().map(|thread| thread.id) {
        Some(thread_id) => {
            let params = FsListParams {
                thread_id,
                path: None,
                limit: None,
            };
            call_with_params(app, client, Method::FsList, &params)
                .await
                .ok()
                .and_then(|value| serde_json::from_value::<FsListResult>(value).ok())
                .map(|list| list.entries)
                .unwrap_or_default()
        }
        None => Vec::new(),
    };
    for mention in mentions {
        let needle = mention.to_lowercase();
        if let Some(entry) = files.iter().find(|entry| {
            !entry.is_dir
                && (entry.path.eq_ignore_ascii_case(&mention)
                    || entry.name.eq_ignore_ascii_case(&mention))
        }) {
            if is_image_path(&entry.path) {
                app.info("Image jointe comme fichier : le chemin est transmis à l'agent.");
            }
            attachments.push(MessageAttachment::File {
                path: entry.path.clone(),
                label: None,
            });
            continue;
        }
        if let Some(thread) = app
            .threads
            .iter()
            .find(|thread| {
                thread.title.to_lowercase().contains(&needle)
                    || thread.id.to_string().to_lowercase().starts_with(&needle)
            })
            .cloned()
        {
            attachments.push(MessageAttachment::Thread {
                thread_id: thread.id,
                title: thread.title,
            });
            continue;
        }
        let mut resolved_model = None;
        for provider in &app.providers {
            for model in &provider.capabilities.models {
                if model.id.to_lowercase().contains(&needle)
                    || model.name.to_lowercase().contains(&needle)
                {
                    resolved_model = Some((provider.id.clone(), model.id.clone()));
                    break;
                }
            }
            if resolved_model.is_some() {
                break;
            }
        }
        if let Some((provider_id, model_id)) = resolved_model {
            attachments.push(MessageAttachment::Model {
                provider_id,
                model_id,
            });
            continue;
        }
        if let Some(project) = app
            .projects
            .iter()
            .find(|project| {
                project.name.to_lowercase().contains(&needle)
                    || project.id.to_string().to_lowercase().starts_with(&needle)
            })
            .cloned()
        {
            attachments.push(MessageAttachment::Project {
                project_id: project.id,
                name: project.name,
                path: project.path,
            });
        }
    }
}

pub(super) fn is_image_path(path: &str) -> bool {
    let lower = path.to_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp"]
        .iter()
        .any(|extension| lower.ends_with(extension))
}

async fn execute_slash_command(app: &mut App, content: &str, client: &Client) {
    let trimmed = content.trim();
    let (command, argument) = match trimmed.find(char::is_whitespace) {
        Some(index) => (&trimmed[..index], trimmed[index..].trim()),
        None => (trimmed, ""),
    };
    let name = command.strip_prefix('/').unwrap_or(command);
    let original = trimmed.to_owned();
    // 1. Commande intégrée.
    if let Some(entry) = find_slash_command(name) {
        match entry.action {
            SlashAction::Command(command_id) => execute_command(app, command_id, client).await,
            SlashAction::Diff => {
                let command_id = match argument {
                    "turn" => "diff-turn",
                    "branch" => "diff-branch",
                    "commits" => "diff-commits",
                    _ => "diff-uncommitted",
                };
                execute_command(app, command_id, client).await;
            }
            SlashAction::Search => {
                app.overlay = Overlay::Palette;
                app.palette = crate::state::PaletteState {
                    mode: PaletteMode::Search,
                    query: argument.to_owned(),
                    selected: 0,
                    ..Default::default()
                };
                app.search_result = None;
            }
            SlashAction::Export => {
                export_current_thread(app, client, parse_export_format(argument)).await;
            }
            SlashAction::NewThread => {
                let args = parse_new_thread_args(argument);
                if args.form {
                    open_new_thread_form(app, client, args.agent.as_deref());
                } else {
                    create_new_thread_direct(app, client, args.agent).await;
                }
            }
        }
        return;
    }
    // 2. Gabarit local : le texte expansé part comme un message normal.
    if let Some(template) = find_template(app, name).cloned() {
        let expanded = crate::templates::expand_template(&template, argument);
        send_thread_message(app, client, expanded, original).await;
        return;
    }
    // 3. Commande du provider : le texte brut part comme un message normal,
    //    le provider se charge de l'interpréter.
    if find_provider_command(app, name).is_some() {
        send_thread_message(app, client, original.clone(), original).await;
        return;
    }
    app.composer.set_text(original);
    app.error(format!("Commande inconnue: {command}"));
}

/// Format d'export déduit de l'argument de la commande (`json` → JSON, sinon Markdown).
fn parse_export_format(argument: &str) -> ExportFormat {
    let first = argument.split_whitespace().next().unwrap_or_default();
    if first.eq_ignore_ascii_case("json") {
        ExportFormat::Json
    } else {
        ExportFormat::Markdown
    }
}

/// Répertoire d'export résolu depuis un éventuel `RUCHER_HOME` et le profil utilisateur.
fn export_dir_from(
    env_value: Option<std::ffi::OsString>,
    home: Option<&std::path::Path>,
) -> Option<std::path::PathBuf> {
    if let Some(value) = env_value
        && !value.is_empty()
    {
        return Some(std::path::PathBuf::from(value).join("exports"));
    }
    home.map(|home_dir| home_dir.join(".rucher").join("exports"))
}

/// Répertoire d'export : `$RUCHER_HOME/exports`, sinon `~/.rucher/exports`.
fn export_dir() -> Option<std::path::PathBuf> {
    let home = directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_path_buf());
    export_dir_from(std::env::var_os("RUCHER_HOME"), home.as_deref())
}

/// Nom de fichier sûr pour l'export : seul le dernier composant du nom annoncé
/// par le serveur est conservé, ce qui écarte toute traversée de répertoire.
fn safe_export_filename(filename: &str) -> Option<std::path::PathBuf> {
    std::path::Path::new(filename)
        .file_name()
        .filter(|name| !name.is_empty())
        .map(std::path::PathBuf::from)
}

/// Chemin complet du fichier exporté dans `dir`, ou `None` si le nom est invalide.
fn export_path(dir: &std::path::Path, filename: &str) -> Option<std::path::PathBuf> {
    safe_export_filename(filename).map(|name| dir.join(name))
}

/// Exporte le thread courant (`thread.export`) et écrit le contenu dans
/// `~/.rucher/exports/<filename>` (`$RUCHER_HOME/exports` si défini).
async fn export_current_thread(app: &mut App, client: &Client, format: ExportFormat) {
    let Some(thread) = app.selected_thread() else {
        app.error("Aucun thread sélectionné");
        return;
    };
    let params = ThreadExportParams {
        thread_id: thread.id,
        format,
    };
    let fetched = match params_value(&params) {
        Ok(value) => fetch_json(client, Method::ThreadExport, Some(value)).await,
        Err(err) => Err(err),
    };
    let result: ThreadExportResult = match fetched {
        Ok(result) => result,
        Err(err) => {
            app.error(format!("Export échoué: {err}"));
            return;
        }
    };
    let Some(dir) = export_dir() else {
        app.error("Répertoire d'export introuvable");
        return;
    };
    let Some(path) = export_path(&dir, &result.filename) else {
        app.error("Nom de fichier d'export invalide");
        return;
    };
    if let Err(err) = std::fs::create_dir_all(&dir) {
        app.error(format!("Export échoué: {err}"));
        return;
    }
    match std::fs::write(&path, &result.content) {
        Ok(()) => app.success(format!("Thread exporté : {}", path.display())),
        Err(err) => app.error(format!("Export échoué: {err}")),
    }
}

pub(super) async fn execute_command(app: &mut App, command: &str, client: &Client) {
    match command {
        "new-thread" => create_new_thread_direct(app, client, None).await,
        "new-thread-form" => open_new_thread(app, client),
        "add-project" => {
            app.pending_new_thread = None;
            app.new_project_path.clear();
            app.overlay = Overlay::AddProject;
        }
        "projects" => open_project_picker(app),
        "thread-settings" => open_thread_settings(app, client),
        "queue" => {
            app.overlay = Overlay::Queue;
            app.queue_state.selected = 0;
        }
        "message-actions" => {
            app.overlay = Overlay::MessageActions;
            app.message_actions = MessageActionsState::default();
        }
        "copy-response" => copy_last_response(app),
        "copy-composer" => copy_composer(app),
        "fork" => {
            let Some(thread) = app.selected_thread() else {
                app.error("Aucun thread sélectionné");
                return;
            };
            let params = ThreadForkParams {
                thread_id: thread.id,
                from_message_id: None,
                title: None,
                use_worktree: false,
            };
            match call_with_params(app, client, Method::ThreadFork, &params).await {
                Ok(value) => match serde_json::from_value::<ThreadDetail>(value) {
                    Ok(detail) => {
                        app.threads.push(detail.summary.clone());
                        app.selected = app.threads.len() - 1;
                        app.detail = Some(detail);
                        app.success("Thread forké");
                    }
                    Err(err) => app.error(format!("Fork invalide: {err}")),
                },
                Err(err) => app.error(format!("Fork échoué: {err}")),
            }
        }
        "rewind" => {
            let Some(detail) = app.detail.as_ref() else {
                app.error("Aucun thread sélectionné");
                return;
            };
            let Some(message) = detail
                .messages
                .iter()
                .rev()
                .find(|message| message.role == rucher_protocol::MessageRole::User)
                .cloned()
            else {
                app.error("Aucun message utilisateur à réécrire");
                return;
            };
            app.overlay = Overlay::Confirm;
            app.confirm = Some(ConfirmState {
                title: "Rewind".to_owned(),
                message: "Tronquer la conversation à partir du dernier message utilisateur ?"
                    .to_owned(),
                action: ConfirmAction::Rewind {
                    thread_id: message.thread_id,
                    message_id: message.id,
                    restore_files: false,
                },
            });
        }
        "rollback" => {
            let Some(checkpoint) = app
                .detail
                .as_ref()
                .and_then(|detail| detail.checkpoints.last())
                .cloned()
            else {
                app.error("Aucun checkpoint disponible");
                return;
            };
            app.overlay = Overlay::Confirm;
            app.confirm = Some(ConfirmState {
                title: "Rollback".to_owned(),
                message: format!(
                    "Restaurer les fichiers au dernier checkpoint ({}) ?",
                    &checkpoint.commit[..checkpoint.commit.len().min(8)]
                ),
                action: ConfirmAction::Rollback {
                    thread_id: checkpoint.thread_id,
                    checkpoint_id: checkpoint.id,
                },
            });
        }
        "stop" => {
            if let Some(thread) = app.selected_thread() {
                match client
                    .call(Method::ThreadStop, Some(json!({ "threadId": thread.id })))
                    .await
                {
                    Ok(_) => {
                        load_thread(app, client, thread.id).await;
                        app.success("Run arrêté");
                    }
                    Err(err) => app.error(format!("Arrêt échoué: {err}")),
                }
            }
        }
        "diff" => load_diff(app, client, DiffScope::Uncommitted).await,
        "diff-uncommitted" => load_diff(app, client, DiffScope::Uncommitted).await,
        "diff-turn" => load_diff(app, client, DiffScope::Turn).await,
        "diff-branch" => load_diff(app, client, DiffScope::Branch).await,
        "diff-commits" => {
            load_commits_diff(app, client).await;
        }
        "files" => load_files(app, client, None).await,
        "activity" => {
            if let Some(thread) = app.selected_thread() {
                load_activity(app, client, thread.id).await;
                app.panel = Panel::Activity;
                app.focus = Focus::Panel;
            }
        }
        "terminal" => {
            load_terminals(app, client).await;
            app.panel = Panel::Terminal;
            app.focus = Focus::Panel;
        }
        "subagents" => {
            app.panel = Panel::Subagents;
            app.focus = Focus::Panel;
        }
        "checkpoints" => {
            app.panel = Panel::Checkpoints;
            app.focus = Focus::Panel;
        }
        "settings" => {
            load_settings(app, client).await;
            app.panel = Panel::Settings;
            app.focus = Focus::Panel;
        }
        "restart-session" => {
            if let Some(thread) = app.selected_thread() {
                let params = rucher_protocol::AgentRestartSessionParams {
                    thread_id: thread.id,
                };
                match call_with_params(app, client, Method::AgentRestartSession, &params).await {
                    Ok(_) => app.success("Session agent redémarrée"),
                    Err(err) => app.error(format!("Redémarrage session échoué: {err}")),
                }
            }
        }
        "commit" => {
            if git_operation_allowed(app, "commit") {
                app.overlay = Overlay::Commit;
            }
        }
        "push" => {
            if git_operation_allowed(app, "push")
                && let Some(thread) = app.selected_thread()
            {
                match client
                    .call(Method::ThreadPush, Some(json!({ "threadId": thread.id })))
                    .await
                {
                    Ok(value) => app.success(format!(
                        "Poussé sur {}/{}",
                        value["remote"].as_str().unwrap_or("origin"),
                        value["branch"].as_str().unwrap_or("?")
                    )),
                    Err(err) => app.error(format!("Push échoué: {err}")),
                }
            }
        }
        "pr" => {
            if git_operation_allowed(app, "création de PR")
                && let Some(thread) = app.selected_thread()
            {
                match client
                    .call(Method::ThreadPr, Some(json!({ "threadId": thread.id })))
                    .await
                {
                    Ok(value) => app.success(format!(
                        "PR créée : {}",
                        value["url"].as_str().unwrap_or("?")
                    )),
                    Err(err) => app.error(format!("PR échouée: {err}")),
                }
            }
        }
        "export" => export_current_thread(app, client, ExportFormat::Markdown).await,
        "refresh" => {
            reload(app, client).await;
            app.success("État rechargé");
        }
        "search" => {
            app.overlay = Overlay::Palette;
            app.palette = crate::state::PaletteState {
                mode: PaletteMode::Search,
                query: String::new(),
                selected: 0,
                ..Default::default()
            };
            app.search_result = None;
        }
        "search-transcript" => {
            app.transcript.search_input = app.transcript.search.clone().unwrap_or_default();
            app.overlay = Overlay::TranscriptSearch;
        }
        "rename" => {
            if let Some(thread) = app.selected_thread() {
                app.rename.input = thread.title.clone();
                app.overlay = Overlay::Rename;
            }
        }
        "pin" => {
            organize_current(app, client, |params, thread| {
                params.pinned = Some(!thread.pinned);
            })
            .await
        }
        "settle" => {
            organize_current(app, client, |params, thread| {
                params.settled = Some(!thread.settled);
            })
            .await
        }
        "snooze" => {
            let until = now_ms() + 3_600_000;
            organize_current(app, client, move |params, _| {
                params.snoozed_until = Some(until);
            })
            .await
        }
        "wake" => {
            organize_current(app, client, |params, _| {
                params.clear_snooze = true;
            })
            .await
        }
        "mark-read" => {
            organize_current(app, client, |params, _| {
                params.mark_read = true;
            })
            .await
        }
        "archive" => {
            if !app.marked.is_empty() {
                let thread_ids: Vec<rucher_protocol::ThreadId> =
                    app.marked.iter().copied().collect();
                app.overlay = Overlay::Confirm;
                app.confirm = Some(ConfirmState {
                    title: "Archiver les threads marqués".to_owned(),
                    message: format!("Archiver {} thread(s) marqué(s) ?", thread_ids.len()),
                    action: ConfirmAction::ArchiveMany { thread_ids },
                });
            } else if let Some((thread_id, title)) = app
                .selected_thread()
                .map(|thread| (thread.id, thread.title.clone()))
            {
                app.overlay = Overlay::Confirm;
                app.confirm = Some(ConfirmState {
                    title: "Archiver le thread".to_owned(),
                    message: format!(
                        "Archiver « {} » ? Le worktree sera supprimé s'il est propre.",
                        title
                    ),
                    action: ConfirmAction::Archive {
                        thread_id,
                        force: false,
                    },
                });
            }
        }
        "unarchive" => {
            if let Some(thread) = app.selected_thread() {
                let params = rucher_protocol::ThreadUnarchiveParams {
                    thread_id: thread.id,
                };
                match call_with_params(app, client, Method::ThreadUnarchive, &params).await {
                    Ok(value) => {
                        if let Ok(summary) = serde_json::from_value::<ThreadSummary>(value) {
                            upsert_thread(app, summary);
                        }
                        app.success("Thread désarchivé");
                    }
                    Err(err) => app.error(format!("Désarchivage échoué: {err}")),
                }
            }
        }
        "undo" => match app.undo.take() {
            Some(UndoAction::Archive(thread_id)) => {
                let params = rucher_protocol::ThreadUnarchiveParams { thread_id };
                match call_with_params(app, client, Method::ThreadUnarchive, &params).await {
                    Ok(value) => {
                        if let Ok(summary) = serde_json::from_value::<ThreadSummary>(value) {
                            upsert_thread(app, summary);
                        }
                        reload(app, client).await;
                        app.success("Archivage annulé");
                    }
                    Err(err) => app.error(format!("Annulation échouée: {err}")),
                }
            }
            Some(UndoAction::ArchiveMany(thread_ids)) => {
                let mut restored = 0usize;
                for thread_id in thread_ids {
                    let params = rucher_protocol::ThreadUnarchiveParams { thread_id };
                    if call_with_params(app, client, Method::ThreadUnarchive, &params)
                        .await
                        .is_ok()
                    {
                        restored += 1;
                    }
                }
                reload(app, client).await;
                app.success(format!("{restored} archivage(s) annulé(s)"));
            }
            Some(UndoAction::QueueRemove { thread_id, content }) => {
                let params = ThreadSendParams {
                    thread_id,
                    content,
                    mode: SendMode::Queue,
                    attachments: Vec::new(),
                };
                match call_with_params(app, client, Method::ThreadSend, &params).await {
                    Ok(_) => app.success("Message remis en file"),
                    Err(err) => app.error(format!("Annulation échouée: {err}")),
                }
            }
            None => app.info("Rien à annuler"),
        },
        "stash" => {
            if app.composer.text.trim().is_empty() {
                if let Some(stashed) = app.composer.stash.pop() {
                    app.composer.set_text(stashed);
                    app.success("Brouillon restauré");
                } else {
                    app.info("Aucun brouillon en stash");
                }
            } else {
                let text = std::mem::take(&mut app.composer.text);
                app.composer.cursor = 0;
                app.composer.scroll = 0;
                app.composer.stash.push(text);
                app.success("Brouillon mis en stash");
            }
        }
        "attach-file" => {
            load_files(app, client, None).await;
            app.info("Sélectionnez un fichier puis 'a' pour l'attacher");
        }
        "toggle-zen" => {
            app.zen_mode = !app.zen_mode;
            app.info(if app.zen_mode {
                "Mode Zen activé"
            } else {
                "Mode Zen désactivé"
            });
        }
        "toggle-tools" => {
            app.show_tool_calls = !app.show_tool_calls;
            if app.show_tool_calls
                && let Some(thread) = app.selected_thread()
            {
                load_activity(app, client, thread.id).await;
            }
            app.info(if app.show_tool_calls {
                "Appels d'outils affichés"
            } else {
                "Appels d'outils masqués"
            });
        }
        "toggle-thinking" => {
            app.show_thinking = !app.show_thinking;
            app.info(if app.show_thinking {
                "Réflexion affichée"
            } else {
                "Réflexion masquée"
            });
        }
        "help" => app.overlay = Overlay::Help,
        "setup" => open_setup(app, client).await,
        "quit" => app.quit = true,
        other => app.error(format!("Commande inconnue: {other}")),
    }
}

/// Vrai si l'opération Git `label` peut être tentée : un thread est sélectionné
/// et son projet est un dépôt Git. Échoue tôt, sans appel RPC, sur un projet
/// local non Git (le serveur refuserait de toute façon).
fn git_operation_allowed(app: &mut App, label: &str) -> bool {
    if app.selected_thread().is_none() {
        app.error("Aucun thread sélectionné");
        return false;
    }
    if !app.selected_project_is_git() {
        app.error(format!("Projet local non Git : {label} indisponible"));
        return false;
    }
    true
}

async fn organize_current<F>(app: &mut App, client: &Client, mutate: F)
where
    F: Fn(&mut ThreadOrganizeParams, &ThreadSummary),
{
    let targets: Vec<rucher_protocol::ThreadId> = if app.marked.is_empty() {
        app.selected_thread()
            .map(|thread| thread.id)
            .into_iter()
            .collect()
    } else {
        app.threads
            .iter()
            .filter(|thread| app.marked.contains(&thread.id))
            .map(|thread| thread.id)
            .collect()
    };
    if targets.is_empty() {
        app.error("Aucun thread sélectionné");
        return;
    }
    let mut updated = 0usize;
    for thread_id in targets {
        let Some(thread) = app.threads.iter().find(|thread| thread.id == thread_id) else {
            continue;
        };
        let mut params = ThreadOrganizeParams {
            thread_id,
            ..Default::default()
        };
        mutate(&mut params, thread);
        match call_with_params(app, client, Method::ThreadOrganize, &params).await {
            Ok(value) => {
                if let Ok(summary) = serde_json::from_value::<ThreadSummary>(value) {
                    upsert_thread(app, summary);
                }
                updated += 1;
            }
            Err(err) => app.error(format!("Mise à jour échouée: {err}")),
        }
    }
    if updated > 0 {
        app.success(format!("{updated} thread(s) mis à jour"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::test_support::{
        app_with_threads, detail_for, provider, start_mock, summary,
    };
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn mention_file_paths_keep_only_files_without_whitespace() {
        let entry = |name: &str, path: &str, is_dir: bool| FileEntry {
            name: name.to_owned(),
            path: path.to_owned(),
            is_dir,
            size: 1,
            ignored: false,
        };
        let entries = vec![
            entry("src", "src", true),
            entry("lib.rs", "src/lib.rs", false),
            entry("mon fichier.txt", "mon fichier.txt", false),
            entry("a\tb.txt", "docs/a\tb.md", false),
            entry("main.rs", "src/main.rs", false),
        ];
        assert_eq!(
            mention_file_paths(&entries),
            vec!["src/lib.rs".to_owned(), "src/main.rs".to_owned()]
        );
    }

    #[test]
    fn export_format_parsing_defaults_to_markdown() {
        assert_eq!(parse_export_format("json"), ExportFormat::Json);
        assert_eq!(parse_export_format(" JSON "), ExportFormat::Json);
        assert_eq!(parse_export_format("json svp"), ExportFormat::Json);
        assert_eq!(parse_export_format("md"), ExportFormat::Markdown);
        assert_eq!(parse_export_format("markdown"), ExportFormat::Markdown);
        assert_eq!(parse_export_format(""), ExportFormat::Markdown);
    }

    #[test]
    fn export_dir_resolution_prefers_rucher_home_then_home_dot_rucher() {
        let custom = export_dir_from(
            Some(std::ffi::OsString::from("/custom/rucher")),
            Some(Path::new("/home/u")),
        )
        .unwrap();
        assert_eq!(custom, Path::new("/custom/rucher").join("exports"));

        let from_home = export_dir_from(None, Some(Path::new("/home/u"))).unwrap();
        assert_eq!(from_home, Path::new("/home/u/.rucher/exports"));

        let empty_env =
            export_dir_from(Some(std::ffi::OsString::new()), Some(Path::new("/home/u"))).unwrap();
        assert_eq!(empty_env, Path::new("/home/u/.rucher/exports"));

        assert_eq!(export_dir_from(None, None), None);
    }

    #[test]
    fn export_filename_is_sanitized_against_traversal() {
        assert_eq!(
            safe_export_filename("thread.md"),
            Some(std::path::PathBuf::from("thread.md"))
        );
        assert_eq!(
            export_path(Path::new("/exports"), "../../thread.json"),
            Some(Path::new("/exports").join("thread.json"))
        );
        assert_eq!(safe_export_filename(""), None);
        assert_eq!(safe_export_filename(".."), None);
        assert_eq!(export_path(Path::new("/exports"), "/"), None);
    }

    // ---------- `/new` : création directe et formulaire ----------

    fn slash_agent(id: &str) -> rucher_protocol::AgentInfo {
        rucher_protocol::AgentInfo {
            id: id.to_owned(),
            name: id.to_owned(),
            description: String::new(),
            provider_id: None,
            model_id: None,
            model_variant: None,
            runtime_mode: None,
            delegates: false,
        }
    }

    fn new_direct_app() -> (App, Project) {
        let (mut app, alpha, _first, _second) = app_with_threads();
        let mut codex = provider("codex", true);
        codex.capabilities.permission_modes = vec![RuntimeMode::ReadOnly, RuntimeMode::Auto];
        app.providers = vec![provider("fake", true), codex];
        let mut orchestrator = slash_agent("orchestrator");
        orchestrator.provider_id = Some("fake".to_owned());
        let mut explorer = slash_agent("explorer");
        explorer.provider_id = Some("codex".to_owned());
        explorer.model_id = Some("codex-pro".to_owned());
        explorer.model_variant = Some("high".to_owned());
        explorer.runtime_mode = Some(RuntimeMode::ReadOnly);
        app.agents = vec![orchestrator, explorer];
        (app, alpha)
    }

    fn new_direct_mock(created: ThreadDetail) -> crate::effects::test_support::MockHandler {
        Arc::new(move |method, _params| match method {
            "provider.models" => Ok(serde_json::to_value(ProviderModelsResult {
                models: vec![
                    ModelInfo::new("fake-fast", "Fake Fast"),
                    ModelInfo::new("codex-fast", "Codex Fast"),
                    ModelInfo::new("codex-pro", "Codex Pro").with_variants(vec![
                        rucher_protocol::ModelVariant::new("low", "Low"),
                        rucher_protocol::ModelVariant::new("high", "High"),
                    ]),
                ],
            })
            .unwrap()),
            "thread.create" => Ok(serde_json::to_value(&created).unwrap()),
            other => Err(format!("méthode inattendue: {other}")),
        })
    }

    #[tokio::test]
    async fn slash_new_without_argument_creates_directly_with_orchestrator() {
        let (mut app, alpha) = new_direct_app();
        let created_summary = summary(alpha.id, "Créé");
        let created_id = created_summary.id;
        let created_detail = detail_for(&created_summary);
        let (client, server) = start_mock(new_direct_mock(created_detail)).await;
        app.composer.set_text("brouillon");
        let before = app.threads.len();
        execute_slash_command(&mut app, "/new", &client).await;
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.focus, Focus::Composer);
        assert!(app.composer.text.is_empty());
        assert_eq!(app.threads.len(), before + 1);
        assert_eq!(app.selected, app.threads.len() - 1);
        assert_eq!(app.detail.as_ref().unwrap().summary.id, created_id);
        assert!(app.status.contains("Thread créé"), "{}", app.status);
        let params = server.last_params("thread.create").unwrap();
        assert_eq!(params["agentId"], "orchestrator");
        assert_eq!(params["providerId"], "fake");
        assert_eq!(params["modelId"], "fake-fast");
        assert_eq!(params["projectId"], serde_json::to_value(alpha.id).unwrap());
        assert_eq!(params["useWorktree"], false);
    }

    #[tokio::test]
    async fn slash_new_agent_applies_agent_overrides_and_catalog_model() {
        let (mut app, alpha) = new_direct_app();
        let created_detail = detail_for(&summary(alpha.id, "Créé"));
        let (client, server) = start_mock(new_direct_mock(created_detail)).await;
        execute_slash_command(&mut app, "/new explorer", &client).await;
        let params = server.last_params("thread.create").unwrap();
        assert_eq!(params["agentId"], "explorer");
        assert_eq!(params["providerId"], "codex");
        assert_eq!(params["modelId"], "codex-pro");
        assert_eq!(params["modelVariant"], "high");
        assert_eq!(params["runtimeMode"], "readOnly");
    }

    #[tokio::test]
    async fn slash_new_unknown_agent_errors_without_creating() {
        let (mut app, alpha) = new_direct_app();
        let created_detail = detail_for(&summary(alpha.id, "Créé"));
        let (client, server) = start_mock(new_direct_mock(created_detail)).await;
        execute_slash_command(&mut app, "/new inconnu", &client).await;
        assert!(
            app.status.contains("Agent inconnu : inconnu"),
            "{}",
            app.status
        );
        assert!(
            app.status.contains("orchestrator"),
            "ids disponibles attendus : {}",
            app.status
        );
        assert_eq!(server.count("thread.create"), 0);
        assert_eq!(app.overlay, Overlay::None);
    }

    #[tokio::test]
    async fn slash_new_choisir_opens_form_and_requests_catalog() {
        let (mut app, alpha) = new_direct_app();
        let created_detail = detail_for(&summary(alpha.id, "Créé"));
        let (client, server) = start_mock(new_direct_mock(created_detail)).await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<CatalogFetch>();
        app.catalog_tx = Some(tx);
        execute_slash_command(&mut app, "/new --choisir", &client).await;
        assert_eq!(app.overlay, Overlay::NewThread);
        assert_eq!(server.count("thread.create"), 0);
        let fetch = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("catalogue attendu")
            .expect("catalogue");
        assert_eq!(fetch.target, CatalogTarget::NewThread);
        assert!(fetch.result.is_ok());
    }

    #[tokio::test]
    async fn palette_new_thread_form_opens_form() {
        let (mut app, alpha) = new_direct_app();
        let created_detail = detail_for(&summary(alpha.id, "Créé"));
        let (client, server) = start_mock(new_direct_mock(created_detail)).await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<CatalogFetch>();
        app.catalog_tx = Some(tx);
        execute_command(&mut app, "new-thread-form", &client).await;
        assert_eq!(app.overlay, Overlay::NewThread);
        assert_eq!(server.count("thread.create"), 0);
        let fetch = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("catalogue attendu")
            .expect("catalogue");
        assert_eq!(fetch.target, CatalogTarget::NewThread);
    }

    #[tokio::test]
    async fn slash_new_agent_choisir_preselects_agent_in_form() {
        let (mut app, alpha) = new_direct_app();
        let created_detail = detail_for(&summary(alpha.id, "Créé"));
        let (client, server) = start_mock(new_direct_mock(created_detail)).await;
        execute_slash_command(&mut app, "/new explorer --choisir", &client).await;
        assert_eq!(app.overlay, Overlay::NewThread);
        assert_eq!(app.new_thread.agent, 1, "explorer présélectionné");
        assert_eq!(app.new_thread.provider, 1, "provider de l'agent appliqué");
        assert_eq!(server.count("thread.create"), 0);
    }

    #[tokio::test]
    async fn slash_new_provider_unavailable_errors_without_creating() {
        let (mut app, alpha) = new_direct_app();
        app.providers[0].available = false;
        let created_detail = detail_for(&summary(alpha.id, "Créé"));
        let (client, server) = start_mock(new_direct_mock(created_detail)).await;
        execute_slash_command(&mut app, "/new", &client).await;
        assert!(
            app.status.contains("Provider fake indisponible"),
            "{}",
            app.status
        );
        assert_eq!(server.count("thread.create"), 0);
    }

    #[tokio::test]
    async fn slash_new_without_provider_errors() {
        let (mut app, alpha) = new_direct_app();
        app.providers.clear();
        let created_detail = detail_for(&summary(alpha.id, "Créé"));
        let (client, server) = start_mock(new_direct_mock(created_detail)).await;
        execute_slash_command(&mut app, "/new", &client).await;
        assert!(
            app.status.contains("Aucun provider actif : lancez /setup"),
            "{}",
            app.status
        );
        assert_eq!(server.count("thread.create"), 0);
    }

    #[tokio::test]
    async fn slash_new_without_project_defers_creation_after_add_project() {
        let (mut app, _alpha) = new_direct_app();
        app.projects.clear();
        app.current_project_id = None;
        let (client, server) = start_mock(Arc::new(|_m, _p| Ok(Value::Null))).await;
        execute_slash_command(&mut app, "/new explorer", &client).await;
        assert_eq!(app.overlay, Overlay::AddProject);
        assert_eq!(
            app.pending_new_thread,
            Some(crate::state::PendingNewThread::Direct(Some(
                "explorer".to_owned()
            )))
        );
        assert_eq!(server.count("thread.create"), 0);
    }

    #[tokio::test]
    async fn palette_new_thread_creates_directly() {
        let (mut app, alpha) = new_direct_app();
        let created_detail = detail_for(&summary(alpha.id, "Créé"));
        let (client, server) = start_mock(new_direct_mock(created_detail)).await;
        execute_command(&mut app, "new-thread", &client).await;
        assert_eq!(app.overlay, Overlay::None);
        let params = server.last_params("thread.create").unwrap();
        assert_eq!(params["agentId"], "orchestrator");
    }
}
