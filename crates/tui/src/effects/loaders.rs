use super::*;

/// Applique les threads d'un nouveau projet courant et réinitialise tout état
/// lié au thread/projet précédent.
pub(super) fn adopt_project_threads(
    app: &mut App,
    project_id: ProjectId,
    threads: Vec<ThreadSummary>,
    select_thread_id: Option<ThreadId>,
) {
    app.current_project_id = Some(project_id);
    app.threads = threads;
    app.reset_project_context();
    app.selected = select_thread_id
        .and_then(|id| app.threads.iter().position(|thread| thread.id == id))
        .unwrap_or(0);
}

pub(super) async fn switch_project(app: &mut App, client: &Client, project_id: ProjectId) {
    let Some(project) = app
        .projects
        .iter()
        .find(|project| project.id == project_id)
        .cloned()
    else {
        app.overlay = Overlay::None;
        app.error("Projet introuvable");
        return;
    };
    if app.current_project_id == Some(project_id) {
        app.overlay = Overlay::None;
        return;
    }
    match fetch_project_threads(client, Some(project_id)).await {
        Ok(threads) => {
            adopt_project_threads(app, project_id, threads, None);
            if let Some(thread) = app.selected_thread() {
                load_thread(app, client, thread.id).await;
            }
            app.overlay = Overlay::None;
            app.success(format!("Projet courant : {}", project.name));
        }
        Err(err) => {
            app.overlay = Overlay::None;
            app.error(format!("Threads du projet indisponibles: {err}"));
        }
    }
}

/// Ouvre un thread pouvant appartenir à un autre projet que le projet courant
/// (résultat de recherche globale) : bascule le projet si nécessaire.
pub(super) async fn open_thread_in_project(
    app: &mut App,
    client: &Client,
    project_id: ProjectId,
    thread_id: ThreadId,
) {
    if app.current_project_id == Some(project_id) {
        if let Some(index) = app.threads.iter().position(|thread| thread.id == thread_id) {
            select_thread(app, client, index).await;
        } else {
            load_thread(app, client, thread_id).await;
        }
        return;
    }
    match fetch_project_threads(client, Some(project_id)).await {
        Ok(threads) => {
            adopt_project_threads(app, project_id, threads, Some(thread_id));
            // Le thread cible est sélectionné s'il est présent dans le nouveau
            // projet ; sinon on le charge directement.
            load_thread(app, client, thread_id).await;
            app.overlay = Overlay::None;
        }
        Err(err) => {
            app.overlay = Overlay::None;
            app.error(format!("Threads du projet indisponibles: {err}"));
        }
    }
}

pub(super) async fn load_thread(
    app: &mut App,
    client: &Client,
    thread_id: rucher_protocol::ThreadId,
) {
    match client
        .call(Method::ThreadGet, Some(json!({ "threadId": thread_id })))
        .await
    {
        Ok(value) => match serde_json::from_value::<ThreadDetail>(value) {
            Ok(detail) => {
                let same_thread = app
                    .detail
                    .as_ref()
                    .is_some_and(|current| current.summary.id == detail.summary.id);
                if !same_thread {
                    app.clear_selection();
                }
                app.pending_permission = detail.pending_permissions.first().cloned();
                app.queue = detail.queue.clone();
                app.checkpoints.selected = app
                    .checkpoints
                    .selected
                    .min(detail.checkpoints.len().saturating_sub(1));
                app.plan = detail.plan.clone();
                app.provider_commands = detail.available_commands.clone();
                app.detail = Some(detail);
                if !same_thread {
                    app.transcript.follow = true;
                    app.transcript.scroll = 0;
                    app.activity.clear();
                    app.files = Default::default();
                    app.diff = Default::default();
                    app.terminals = Default::default();
                    app.terminals.parsers.clear();
                    app.message_actions = MessageActionsState::default();
                }
                if !same_thread {
                    load_activity(app, client, thread_id).await;
                }
                if app.pending_permission.is_some()
                    && matches!(app.overlay, Overlay::None | Overlay::Permission)
                {
                    app.overlay = Overlay::Permission;
                }
            }
            Err(err) => app.error(format!("Thread invalide: {err}")),
        },
        Err(err) => app.error(format!("thread.get échoué: {err}")),
    }
}

pub(super) async fn select_thread(app: &mut App, client: &Client, index: usize) {
    if index >= app.threads.len() {
        return;
    }
    app.clear_selection();
    app.selected = index;
    app.composer.clear();
    app.composer.chips.clear();
    app.queue_edit_run = None;
    if let Some(thread) = app.selected_thread() {
        load_thread(app, client, thread.id).await;
        let _ = client
            .call(
                Method::ThreadOrganize,
                Some(json!({ "threadId": thread.id, "markRead": true })),
            )
            .await;
    }
}

pub(super) async fn load_activity(
    app: &mut App,
    client: &Client,
    thread_id: rucher_protocol::ThreadId,
) {
    match client
        .call(Method::ActivityList, Some(json!({ "threadId": thread_id })))
        .await
    {
        Ok(value) => match serde_json::from_value::<ActivityListResult>(value) {
            Ok(list) => {
                app.activity.set_entries(list.entries);
            }
            Err(err) => app.error(format!("Activité invalide: {err}")),
        },
        Err(err) => app.error(format!("Activité indisponible: {err}")),
    }
}

/// Charge le diff d'un périmètre pour le thread sélectionné.
pub(super) async fn load_diff(app: &mut App, client: &Client, scope: DiffScope) {
    load_diff_for(app, client, scope, None).await;
}

/// Charge le diff d'un périmètre (avec le hash du commit pour `DiffScope::Commit`).
///
/// Retourne `true` si le diff a été chargé : en cas d'échec, le diff affiché
/// reste en place et le périmètre courant n'est pas modifié.
pub(super) async fn load_diff_for(
    app: &mut App,
    client: &Client,
    scope: DiffScope,
    commit: Option<String>,
) -> bool {
    let Some(thread) = app.selected_thread() else {
        app.error("Aucun thread sélectionné");
        return false;
    };
    let params = ThreadDiffParams {
        thread_id: thread.id,
        scope,
        run_id: None,
        commit: commit.clone(),
        base: None,
    };
    match client.call(Method::ThreadDiff, params_value(&params)).await {
        Ok(value) => match serde_json::from_value::<DiffSummary>(value) {
            Ok(diff) => {
                app.diff.set_summary(diff);
                app.diff.scope = scope;
                app.diff.commit = if scope == DiffScope::Commit {
                    commit.filter(|hash| !hash.is_empty())
                } else {
                    None
                };
                app.diff.checkpoint = None;
                app.panel = Panel::Diff;
                app.focus = Focus::Panel;
                true
            }
            Err(err) => {
                app.error(format!("Diff invalide: {err}"));
                false
            }
        },
        Err(err) => {
            app.error(format!("Diff indisponible: {err}"));
            false
        }
    }
}

pub(super) async fn load_files(app: &mut App, client: &Client, path: Option<String>) {
    let Some(thread) = app.selected_thread() else {
        app.error("Aucun thread sélectionné");
        return;
    };
    let dir = path.clone();
    let params = FsListParams {
        thread_id: thread.id,
        path,
        limit: None,
    };
    match client.call(Method::FsList, params_value(&params)).await {
        Ok(value) => match serde_json::from_value::<FsListResult>(value) {
            Ok(list) => {
                app.files.entries = list.entries;
                app.files.dir = dir;
                app.files.selected = if app.files.entries.is_empty() {
                    app.files.total_rows().saturating_sub(1)
                } else {
                    app.files.nav_count()
                };
                app.files.scroll = 0;
                app.files.search_active = false;
                app.files.search_editing = false;
                app.files.search_results.clear();
                app.files.search_selected = 0;
                app.files.search_truncated = false;
                app.files.search_files_scanned = 0;
                app.panel = Panel::Files;
                app.focus = Focus::Panel;
            }
            Err(err) => app.error(format!("Fichiers invalides: {err}")),
        },
        Err(err) => app.error(format!("Fichiers indisponibles: {err}")),
    }
}

/// Ouvre un fichier du workspace ; retourne `true` en cas de succès (l'erreur
/// est affichée en toast sinon, sans modifier le fichier ouvert).
pub(super) async fn open_file(app: &mut App, client: &Client, path: String) -> bool {
    let Some(thread) = app.selected_thread() else {
        return false;
    };
    let params = FsReadParams {
        thread_id: thread.id,
        path,
    };
    match client.call(Method::FsRead, params_value(&params)).await {
        Ok(value) => match serde_json::from_value::<FileContent>(value) {
            Ok(content) => {
                app.files.path = Some(content.path.clone());
                app.files.edit = Some(content.content.clone());
                app.files.content = Some(content);
                app.files.dirty = false;
                app.files.editing = false;
                app.files.scroll = 0;
                true
            }
            Err(err) => {
                app.error(format!("Fichier invalide: {err}"));
                false
            }
        },
        Err(err) => {
            app.error(format!("Lecture impossible: {err}"));
            false
        }
    }
}

pub(super) async fn save_file(app: &mut App, client: &Client) {
    let Some(thread) = app.selected_thread() else {
        return;
    };
    let Some(path) = app.files.path.clone() else {
        return;
    };
    let Some(content) = app.files.edit.clone() else {
        return;
    };
    let expected_hash = app
        .files
        .content
        .as_ref()
        .and_then(|content| content.hash.clone());
    let params = FsWriteParams {
        thread_id: thread.id,
        path,
        content,
        expected_hash,
    };
    match client.call(Method::FsWrite, params_value(&params)).await {
        Ok(value) => {
            let hash = value.get("hash").and_then(Value::as_str).map(str::to_owned);
            if let Some(content) = app.files.content.as_mut() {
                content.content = app.files.edit.clone().unwrap_or_default();
                content.hash = hash;
            }
            app.files.dirty = false;
            app.success("Fichier enregistré");
        }
        Err(err) => app.error(format!("Sauvegarde échouée: {err}")),
    }
}

pub(super) async fn load_terminals(app: &mut App, client: &Client) {
    let Some(thread) = app.selected_thread() else {
        return;
    };
    let params = TerminalListParams {
        thread_id: thread.id,
    };
    match client
        .call(Method::TerminalList, params_value(&params))
        .await
    {
        Ok(value) => match serde_json::from_value::<TerminalListResult>(value) {
            Ok(list) => {
                app.terminals.terminals = list.terminals;
                app.terminals.selected = app
                    .terminals
                    .selected
                    .min(app.terminals.terminals.len().saturating_sub(1));
                if app.terminals.active.is_none() {
                    app.terminals.active = app
                        .terminals
                        .terminals
                        .first()
                        .map(|terminal| terminal.id.clone());
                }
            }
            Err(err) => app.error(format!("Terminaux invalides: {err}")),
        },
        Err(err) => app.error(format!("Terminaux indisponibles: {err}")),
    }
}

pub(super) async fn create_terminal(app: &mut App, client: &Client) {
    let Some(thread) = app.selected_thread() else {
        return;
    };
    let params = TerminalCreateParams {
        thread_id: thread.id,
        shell: None,
        cols: 100,
        rows: 28,
    };
    match client
        .call(Method::TerminalCreate, params_value(&params))
        .await
    {
        Ok(value) => match serde_json::from_value::<TerminalInfo>(value) {
            Ok(info) => {
                app.terminals.active = Some(info.id.clone());
                app.terminals.terminals.push(info);
                app.terminals.selected = app.terminals.terminals.len().saturating_sub(1);
                app.panel = Panel::Terminal;
                app.focus = Focus::Panel;
                app.success("Terminal créé");
            }
            Err(err) => app.error(format!("Terminal invalide: {err}")),
        },
        Err(err) => app.error(format!("Création terminal échouée: {err}")),
    }
}

pub async fn load_settings(app: &mut App, client: &Client) {
    match fetch_json::<SettingsResult>(client, Method::SettingsGet, None).await {
        Ok(result) => {
            app.settings.result = Some(result);
            app.settings.selected = 0;
            app.settings.dirty = false;
        }
        Err(err) => app.error(format!("Paramètres indisponibles: {err}")),
    }
}

pub(super) async fn save_settings(app: &mut App, client: &Client) {
    let Some(result) = app.settings.result.as_ref() else {
        return;
    };
    let params = SettingsUpdateParams {
        defaults: result.defaults.clone(),
    };
    match client
        .call(Method::SettingsUpdate, params_value(&params))
        .await
    {
        Ok(value) => {
            if let Ok(result) = serde_json::from_value::<SettingsResult>(value) {
                app.settings.result = Some(result);
            }
            app.settings.dirty = false;
            app.success("Paramètres enregistrés");
        }
        Err(err) => app.error(format!("Sauvegarde paramètres échouée: {err}")),
    }
}
