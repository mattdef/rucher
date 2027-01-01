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
    let index = select_thread_id
        .and_then(|id| app.threads.iter().position(|thread| thread.id == id))
        .unwrap_or(0);
    app.select_thread_index(index);
}

pub(super) async fn switch_project(app: &mut App, client: &Client, project_id: ProjectId) {
    let Some(project) = app
        .projects
        .iter()
        .find(|project| project.id == project_id)
        .cloned()
    else {
        app.close_overlay();
        app.error("Projet introuvable");
        return;
    };
    if app.current_project_id == Some(project_id) {
        app.close_overlay();
        return;
    }
    match fetch_project_threads(client, Some(project_id)).await {
        Ok(threads) => {
            adopt_project_threads(app, project_id, threads, None);
            if let Some(thread) = app.selected_thread() {
                load_thread(app, client, thread.id).await;
            }
            app.close_overlay();
            app.success(format!("Projet courant : {}", project.name));
        }
        Err(err) => {
            app.close_overlay();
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
            app.close_overlay();
        }
        Err(err) => {
            app.close_overlay();
            app.error(format!("Threads du projet indisponibles: {err}"));
        }
    }
}

/// Paramètres de `activity.list`, bornés à 500 entrées côté TUI.
pub(super) fn activity_list_params(
    thread_id: rucher_protocol::ThreadId,
) -> Result<Value, RucherError> {
    params_value(&rucher_protocol::ActivityListParams {
        thread_id: Some(thread_id),
        limit: Some(500),
    })
}

async fn fetch_thread_detail(
    client: &Client,
    thread_id: rucher_protocol::ThreadId,
) -> Result<ThreadDetail, RucherError> {
    match client
        .call(Method::ThreadGet, Some(json!({ "threadId": thread_id })))
        .await
    {
        Ok(value) => serde_json::from_value::<ThreadDetail>(value)
            .map_err(|err| RucherError::msg(format!("Thread invalide: {err}"))),
        Err(err) => Err(RucherError::msg(format!("thread.get échoué: {err}"))),
    }
}

async fn fetch_activity_result(
    client: &Client,
    thread_id: rucher_protocol::ThreadId,
) -> Result<Vec<ActivityEntry>, RucherError> {
    let params = activity_list_params(thread_id)
        .map_err(|err| RucherError::msg(format!("Activité indisponible: {err}")))?;
    match client.call(Method::ActivityList, Some(params)).await {
        Ok(value) => serde_json::from_value::<ActivityListResult>(value)
            .map(|list| list.entries)
            .map_err(|err| RucherError::msg(format!("Activité invalide: {err}"))),
        Err(err) => Err(RucherError::msg(format!("Activité indisponible: {err}"))),
    }
}

pub(super) async fn load_thread(
    app: &mut App,
    client: &Client,
    thread_id: rucher_protocol::ThreadId,
) {
    // Un chargement synchrone invalide les résultats asynchrones en attente.
    app.thread_fetch_seq = app.thread_fetch_seq.wrapping_add(1);
    app.activity_fetch_seq = app.activity_fetch_seq.wrapping_add(1);
    match fetch_thread_detail(client, thread_id).await {
        Ok(detail) => {
            let same_thread = app
                .detail
                .as_ref()
                .is_some_and(|current| current.summary.id == detail.summary.id);
            let activity = if same_thread {
                None
            } else {
                Some(fetch_activity_result(client, thread_id).await)
            };
            app.apply_fetched_thread_detail(detail, activity, true);
        }
        Err(err) => app.error(err.to_string()),
    }
}

/// Lance le chargement d'un thread hors de la boucle d'UI : les RPC tournent
/// dans une tâche.spawn, le résultat est renvoyé par le canal applicatif et
/// appliqué par la boucle principale (`apply_background_fetch`) avec
/// contrôle de séquence (les réponses périmées, ex. après un changement de
/// thread, sont ignorées). Sans canal configuré, retombe sur le chargement
/// synchrone (tests, démarrages précoces).
pub(super) async fn spawn_load_thread(
    app: &mut App,
    client: &Client,
    thread_id: rucher_protocol::ThreadId,
) {
    let Some(tx) = app.background_tx.clone() else {
        load_thread(app, client, thread_id).await;
        return;
    };
    app.thread_fetch_seq = app.thread_fetch_seq.wrapping_add(1);
    let seq = app.thread_fetch_seq;
    app.activity_fetch_seq = app.activity_fetch_seq.wrapping_add(1);
    let activity_seq = app.activity_fetch_seq;
    let client = client.clone();
    tokio::spawn(async move {
        let detail = fetch_thread_detail(&client, thread_id).await;
        let activity = match &detail {
            Ok(_) => Some(fetch_activity_result(&client, thread_id).await),
            Err(_) => None,
        };
        let _ = tx.send(BackgroundFetch::Thread {
            seq,
            activity_seq,
            thread_id,
            detail: Box::new(detail),
            activity,
        });
    });
}

/// Applique un résultat de chargement asynchrone reçu par la boucle
/// principale ; les réponses de séquence périmée ou d'un thread qui n'est
/// plus le thread courant sont ignorées.
pub(crate) fn apply_background_fetch(app: &mut App, fetch: BackgroundFetch) {
    let expected_thread = app
        .selected_thread()
        .map(|thread| thread.id)
        .or_else(|| app.detail.as_ref().map(|detail| detail.summary.id));
    match fetch {
        BackgroundFetch::Thread {
            seq,
            activity_seq,
            thread_id,
            detail,
            activity,
        } => {
            if seq != app.thread_fetch_seq {
                return;
            }
            if expected_thread.is_some_and(|expected| expected != thread_id) {
                return;
            }
            match *detail {
                Ok(detail) => app.apply_fetched_thread_detail(
                    detail,
                    activity,
                    activity_seq == app.activity_fetch_seq,
                ),
                Err(err) => app.error(err.to_string()),
            }
        }
        BackgroundFetch::Activity {
            seq,
            thread_id,
            entries,
        } => {
            if seq != app.activity_fetch_seq {
                return;
            }
            if expected_thread.is_some_and(|expected| expected != thread_id) {
                return;
            }
            match entries {
                Ok(entries) => app.activity.set_entries(entries),
                Err(err) => app.error(err.to_string()),
            }
        }
    }
}

pub(super) async fn select_thread(app: &mut App, client: &Client, index: usize) {
    if index >= app.threads.len() {
        return;
    }
    app.select_thread_index(index);
    app.composer.clear();
    app.composer.chips.clear();
    app.queue_state.edit_run = None;
    if let Some(thread_id) = app.selected_thread().map(|thread| thread.id) {
        load_thread(app, client, thread_id).await;
        let _ = client
            .call(
                Method::ThreadOrganize,
                Some(json!({ "threadId": thread_id, "markRead": true })),
            )
            .await;
    }
}

/// Charge l'activité du thread (bornée à 500 entrées). Avec le canal
/// applicatif configuré, le RPC part dans une tâche.spawn et le résultat est
/// appliqué par la boucle principale avec contrôle de séquence ; sinon,
/// chargement synchrone immédiat.
pub(super) async fn load_activity(
    app: &mut App,
    client: &Client,
    thread_id: rucher_protocol::ThreadId,
) {
    let Some(tx) = app.background_tx.clone() else {
        match fetch_activity_result(client, thread_id).await {
            Ok(entries) => app.activity.set_entries(entries),
            Err(err) => app.error(err.to_string()),
        }
        return;
    };
    app.activity_fetch_seq = app.activity_fetch_seq.wrapping_add(1);
    let seq = app.activity_fetch_seq;
    let client = client.clone();
    tokio::spawn(async move {
        let entries = fetch_activity_result(&client, thread_id).await;
        let _ = tx.send(BackgroundFetch::Activity {
            seq,
            thread_id,
            entries,
        });
    });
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
    match call_with_params(app, client, Method::ThreadDiff, &params).await {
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
                app.set_panel(Panel::Diff);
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
    match call_with_params(app, client, Method::FsList, &params).await {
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
                app.set_panel(Panel::Files);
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
    match call_with_params(app, client, Method::FsRead, &params).await {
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
    match call_with_params(app, client, Method::FsWrite, &params).await {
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
    match call_with_params(app, client, Method::TerminalList, &params).await {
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
                // Les parsers des terminaux disparus ou terminés sont libérés
                // (scrollback compris) dès le rafraîchissement de la liste.
                let alive_ids: Vec<String> = app
                    .terminals
                    .terminals
                    .iter()
                    .filter(|terminal| terminal.alive)
                    .map(|terminal| terminal.id.clone())
                    .collect();
                app.terminals.parsers.retain(|id, _| alive_ids.contains(id));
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
    match call_with_params(app, client, Method::TerminalCreate, &params).await {
        Ok(value) => match serde_json::from_value::<TerminalInfo>(value) {
            Ok(info) => {
                app.terminals.active = Some(info.id.clone());
                app.terminals.terminals.push(info);
                app.terminals.selected = app.terminals.terminals.len().saturating_sub(1);
                app.set_panel(Panel::Terminal);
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
    match call_with_params(app, client, Method::SettingsUpdate, &params).await {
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use rucher_protocol::{
        ActivityKind, ActivityListResult, DiffSummary, FileContent, FileDiff, FileStatus,
        FsListResult, MessageRole, RunStatus, SettingsDefaults, SettingsResult,
    };

    use super::*;
    use crate::effects::test_support::{
        activity_entry, app_with_threads, detail_for, message, project, provider, queued_turn,
        run_for, start_mock,
    };

    fn value<T: serde::Serialize>(item: &T) -> Value {
        serde_json::to_value(item).unwrap()
    }

    #[tokio::test]
    async fn load_thread_applies_detail_and_activity_then_skips_activity_for_same_thread() {
        let (mut app, _alpha, first, second) = app_with_threads();
        // Le détail courant est celui du second thread : le chargement du
        // premier est un changement de thread (activité récupérée).
        app.detail = Some(detail_for(&second));
        app.files.entries = vec![rucher_protocol::FileEntry {
            name: "ancien.rs".to_owned(),
            path: "ancien.rs".to_owned(),
            is_dir: false,
            size: 1,
            ignored: false,
        }];
        let mut loaded = detail_for(&first);
        loaded.summary.title = "Premier chargé".to_owned();
        loaded.messages = vec![message(first.id, MessageRole::User, "bonjour")];
        loaded.queue = vec![queued_turn(first.id, "en file")];
        let loaded_for_mock = loaded.clone();
        let activity = vec![activity_entry(first.id, ActivityKind::Tool, "outil")];
        let (client, server) = start_mock(Arc::new(move |method, _params| match method {
            "thread.get" => Ok(value(&loaded_for_mock)),
            "activity.list" => Ok(value(&ActivityListResult {
                entries: activity.clone(),
            })),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;

        load_thread(&mut app, &client, first.id).await;

        let detail = app.detail.as_ref().expect("détail chargé");
        assert_eq!(detail.summary.title, "Premier chargé");
        assert_eq!(detail.messages.len(), 1);
        assert_eq!(app.queue_state.turns.len(), 1);
        assert_eq!(app.activity.entries.len(), 1);
        assert_eq!(app.activity.entries[0].message, "outil");
        // Changement de thread : les fichiers de l'ancien contexte sont reset.
        assert!(app.files.entries.is_empty());
        assert!(app.transcript.follow);
        assert_eq!(server.count("thread.get"), 1);
        assert_eq!(server.count("activity.list"), 1);
        // L'activité est bornée à 500 entrées côté client.
        assert_eq!(server.last_params("activity.list").unwrap()["limit"], 500);

        // Rechargement du même thread : pas de nouvel appel activité.
        load_thread(&mut app, &client, first.id).await;
        assert_eq!(server.count("thread.get"), 2);
        assert_eq!(server.count("activity.list"), 1);
    }

    #[tokio::test]
    async fn load_thread_failure_keeps_previous_detail_and_reports_error() {
        let (mut app, _alpha, first, _second) = app_with_threads();
        let (client, server) =
            start_mock(Arc::new(|method, _params| Err(format!("boom {method}")))).await;

        load_thread(&mut app, &client, first.id).await;

        assert_eq!(
            app.detail.as_ref().unwrap().summary.id,
            first.id,
            "le détail précédent est conservé"
        );
        assert!(app.status.contains("thread.get échoué"), "{}", app.status);
        assert_eq!(server.count("thread.get"), 1);
    }

    #[tokio::test]
    async fn select_thread_clears_composer_loads_and_marks_read() {
        let (mut app, _alpha, first, second) = app_with_threads();
        app.composer.set_text("brouillon");
        app.queue_state.edit_run = Some(run_for(first.id, RunStatus::Queued).id);
        let second_detail = detail_for(&second);
        let (client, server) = start_mock(Arc::new(move |method, _params| match method {
            "thread.get" => Ok(value(&second_detail)),
            "activity.list" => Ok(value(&ActivityListResult {
                entries: Vec::new(),
            })),
            "thread.organize" => Ok(Value::Null),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;

        // Index hors bornes : aucun effet.
        select_thread(&mut app, &client, 99).await;
        assert_eq!(server.requests().len(), 0);
        assert_eq!(app.selected, 0);

        select_thread(&mut app, &client, 1).await;
        assert_eq!(app.selected, 1);
        assert!(app.composer.text.is_empty());
        assert!(app.composer.chips.is_empty());
        assert!(app.queue_state.edit_run.is_none());
        assert_eq!(app.detail.as_ref().unwrap().summary.id, second.id);
        assert_eq!(server.count("thread.organize"), 1);
        let organize = server.last_params("thread.organize").unwrap();
        assert_eq!(organize["markRead"], true);
        assert_eq!(organize["threadId"], value(&second.id));
        let _ = first;
    }

    #[tokio::test]
    async fn spawn_load_thread_sequences_and_stale_result_is_ignored() {
        let (mut app, _alpha, first, _second) = app_with_threads();
        app.detail = None;
        let counter = Arc::new(AtomicUsize::new(0));
        let counter_in_handler = Arc::clone(&counter);
        let first_in_handler = first.clone();
        let (client, server) = start_mock(Arc::new(move |method, _params| match method {
            "thread.get" => {
                let n = counter_in_handler.fetch_add(1, Ordering::SeqCst) + 1;
                let mut detail = detail_for(&first_in_handler);
                detail.summary.title = format!("Chargement {n}");
                Ok(value(&detail))
            }
            "activity.list" => Ok(value(&ActivityListResult {
                entries: Vec::new(),
            })),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<BackgroundFetch>();
        app.background_tx = Some(tx);

        spawn_load_thread(&mut app, &client, first.id).await;
        let stale = rx.recv().await.expect("premier chargement");
        spawn_load_thread(&mut app, &client, first.id).await;
        let fresh = rx.recv().await.expect("second chargement");

        let BackgroundFetch::Thread { seq: fresh_seq, .. } = &fresh else {
            panic!("chargement de thread attendu");
        };
        assert_eq!(*fresh_seq, 2);
        assert_eq!(app.thread_fetch_seq, 2);

        // Le premier résultat arrive en retard : ignoré (séquence périmée).
        apply_background_fetch(&mut app, stale);
        assert!(
            app.detail.is_none(),
            "le résultat périmé ne doit rien appliquer"
        );

        apply_background_fetch(&mut app, fresh);
        assert_eq!(app.detail.as_ref().unwrap().summary.title, "Chargement 2");
        assert_eq!(server.count("thread.get"), 2);
    }

    #[tokio::test]
    async fn load_activity_background_and_synchronous_paths() {
        let (mut app, _alpha, first, _second) = app_with_threads();
        let entries = vec![activity_entry(first.id, ActivityKind::Info, "activité")];
        let entries_for_mock = entries.clone();
        let (client, server) = start_mock(Arc::new(move |method, _params| match method {
            "activity.list" => Ok(value(&ActivityListResult {
                entries: entries_for_mock.clone(),
            })),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;

        // Sans canal applicatif : chargement synchrone immédiat.
        load_activity(&mut app, &client, first.id).await;
        assert_eq!(app.activity.entries.len(), 1);
        assert_eq!(server.count("activity.list"), 1);

        // Avec canal : le résultat transite par BackgroundFetch.
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<BackgroundFetch>();
        app.background_tx = Some(tx);
        load_activity(&mut app, &client, first.id).await;
        let fetch = rx.recv().await.expect("activité asynchrone");
        let BackgroundFetch::Activity { seq, thread_id, .. } = &fetch else {
            panic!("activité attendue");
        };
        assert_eq!(*seq, app.activity_fetch_seq);
        assert_eq!(*thread_id, first.id);
        app.activity.clear();
        apply_background_fetch(&mut app, fetch);
        assert_eq!(app.activity.entries.len(), 1);

        // Réponse pour un thread qui n'est plus sélectionné : ignorée.
        let other_thread = ThreadId::new();
        let current_seq = app.activity_fetch_seq;
        apply_background_fetch(
            &mut app,
            BackgroundFetch::Activity {
                seq: current_seq,
                thread_id: other_thread,
                entries: Ok(entries.clone()),
            },
        );
        assert_eq!(app.activity.entries.len(), 1);
    }

    #[test]
    fn apply_fetched_thread_detail_same_other_thread_and_permission() {
        let (mut app, _alpha, first, second) = app_with_threads();
        app.queue_state.selected = 5;
        app.activity.set_entries(vec![activity_entry(
            first.id,
            ActivityKind::Tool,
            "conservée",
        )]);
        app.files.entries = vec![rucher_protocol::FileEntry {
            name: "lib.rs".to_owned(),
            path: "src/lib.rs".to_owned(),
            is_dir: false,
            size: 1,
            ignored: false,
        }];
        app.transcript.follow = false;

        // Même thread : activité/fichiers conservés, file recalée, plan à jour.
        let mut refreshed = detail_for(&first);
        refreshed.plan = vec![rucher_protocol::PlanEntry {
            content: "étape".to_owned(),
            status: rucher_protocol::PlanEntryStatus::Pending,
            priority: None,
        }];
        app.apply_fetched_thread_detail(
            refreshed,
            Some(Err(RucherError::msg("activité indisponible"))),
            false,
        );
        assert_eq!(app.activity.entries.len(), 1);
        assert_eq!(app.files.entries.len(), 1);
        assert!(!app.transcript.follow);
        assert_eq!(app.plan.len(), 1);
        assert_eq!(app.queue_state.selected, 0);

        // Autre thread : contextes réinitialisés, permission en attente
        // non récupérée ici (activité périmée non appliquée).
        let mut other = detail_for(&second);
        other.pending_permissions = vec![crate::effects::test_support::permission_for(second.id)];
        app.apply_fetched_thread_detail(other, Some(Ok(vec![])), false);
        assert!(app.files.entries.is_empty());
        assert!(app.activity.entries.is_empty());
        assert!(app.transcript.follow);
        assert_eq!(
            app.pending_permission.as_ref().map(|p| p.thread_id),
            Some(second.id)
        );
        assert_eq!(app.overlay, Overlay::Permission);
    }

    #[tokio::test]
    async fn settings_load_and_save_roundtrip() {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        let result = SettingsResult {
            defaults: SettingsDefaults {
                provider_id: Some("fake".to_owned()),
                model_id: None,
                model_variant: None,
                runtime_mode: RuntimeMode::Auto,
                use_worktree: false,
                follow_up_mode: rucher_protocol::FollowUpMode::Queue,
            },
            providers: vec![provider("fake", true)],
            data_dir: "D:\\data".to_owned(),
            config_path: "D:\\data\\config.toml".to_owned(),
        };
        let result_for_mock = result.clone();
        let (client, server) = start_mock(Arc::new(move |method, _params| match method {
            "settings.get" | "settings.update" => Ok(value(&result_for_mock)),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;

        app.settings.selected = 3;
        app.settings.dirty = true;
        load_settings(&mut app, &client).await;
        assert!(app.settings.result.is_some());
        assert_eq!(app.settings.selected, 0);
        assert!(!app.settings.dirty);

        app.settings.dirty = true;
        save_settings(&mut app, &client).await;
        assert!(!app.settings.dirty);
        assert!(
            app.status.contains("Paramètres enregistrés"),
            "{}",
            app.status
        );
        let params = server.last_params("settings.update").unwrap();
        assert_eq!(params["defaults"]["providerId"], "fake");
    }

    #[tokio::test]
    async fn load_diff_and_open_file_success_and_failure() {
        let (mut app, _alpha, first, _second) = app_with_threads();
        let summary = DiffSummary {
            files: vec![FileDiff {
                path: "src/lib.rs".to_owned(),
                old_path: None,
                status: FileStatus::Modified,
                additions: 1,
                deletions: 0,
                binary: false,
                patch: Some("+ligne".to_owned()),
                truncated: false,
            }],
            total_additions: 1,
            total_deletions: 0,
        };
        let content = FileContent {
            path: "src/lib.rs".to_owned(),
            content: "fn main() {}".to_owned(),
            truncated: false,
            binary: false,
            hash: Some("h1".to_owned()),
        };
        let (client, server) = start_mock(Arc::new(move |method, params| match method {
            "thread.diff" => Ok(value(&summary)),
            "fs.read" => {
                if params["path"] == "introuvable.rs" {
                    Err("fichier introuvable".to_owned())
                } else {
                    Ok(value(&content))
                }
            }
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;

        load_diff(&mut app, &client, DiffScope::Uncommitted).await;
        assert_eq!(app.panel, Panel::Diff);
        assert_eq!(app.focus, Focus::Panel);
        assert_eq!(app.diff.scope, DiffScope::Uncommitted);
        assert_eq!(app.diff.file_count(), 1);
        assert!(app.diff.checkpoint.is_none());
        let _ = first;

        assert!(open_file(&mut app, &client, "src/lib.rs".to_owned()).await);
        assert_eq!(app.files.path.as_deref(), Some("src/lib.rs"));
        assert_eq!(app.files.edit.as_deref(), Some("fn main() {}"));
        assert!(!app.files.dirty);

        // Échec : le fichier précédemment ouvert est conservé.
        assert!(!open_file(&mut app, &client, "introuvable.rs".to_owned()).await);
        assert_eq!(app.files.path.as_deref(), Some("src/lib.rs"));
        assert!(app.status.contains("Lecture impossible"), "{}", app.status);
        assert_eq!(server.count("fs.read"), 2);
    }

    #[tokio::test]
    async fn load_files_sets_entries_and_panel() {
        let (mut app, _alpha, _first, _second) = app_with_threads();
        let list = FsListResult {
            entries: vec![rucher_protocol::FileEntry {
                name: "lib.rs".to_owned(),
                path: "src/lib.rs".to_owned(),
                is_dir: false,
                size: 3,
                ignored: false,
            }],
        };
        let (client, _server) = start_mock(Arc::new(move |method, _params| match method {
            "fs.list" => Ok(value(&list)),
            other => Err(format!("méthode inattendue: {other}")),
        }))
        .await;

        load_files(&mut app, &client, Some("src".to_owned())).await;
        assert_eq!(app.panel, Panel::Files);
        assert_eq!(app.focus, Focus::Panel);
        assert_eq!(app.files.dir.as_deref(), Some("src"));
        assert_eq!(app.files.entries.len(), 1);
        // Sélection sur la première entrée réelle (après la ligne « racine »).
        assert_eq!(app.files.selected, app.files.nav_count());
        let _ = project("beta", false);
    }
}
