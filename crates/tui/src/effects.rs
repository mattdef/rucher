use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use rucher_client::Client;
use rucher_protocol::{
    ActivityEntry, ActivityListResult, DeltaKind, DiffScope, DiffSummary, FileContent,
    FollowUpMode, FsListParams, FsListResult, FsReadParams, FsWriteParams, MessageAttachment,
    Method, Notification, NotificationMethod, PermissionDecision, PermissionRequest,
    PermissionResolved, PermissionRespondParams, Project, ProviderListResult, ProviderModelsResult,
    QueueUpdated, RunCompleted, RunDelta, RunStarted, RuntimeMode, SendMode, SettingsResult,
    SettingsUpdateParams, SubagentUpdated, TerminalCreateParams, TerminalExited, TerminalInfo,
    TerminalInputParams, TerminalListParams, TerminalListResult, TerminalOutput,
    ThreadCreateParams, ThreadDetail, ThreadDiffParams, ThreadForkParams, ThreadListResult,
    ThreadOrganizeParams, ThreadQueueEditParams, ThreadQueueResult, ThreadQueueRunParams,
    ThreadRewindParams, ThreadSearchParams, ThreadSearchResult, ThreadSendParams, ThreadSummary,
    ThreadUpdateParams,
};
use serde_json::{Value, json};

use crate::commands::palette_items;
use crate::keymap::{Action, is_text_input};
use crate::state::{
    App, CatalogFetch, CatalogTarget, ConfirmAction, ConfirmState, Focus, LayoutState,
    MessageActionsState, Overlay, PaletteItemKind, PaletteMode, Panel, ReviewCommentState,
    ThreadSettingsState, UndoAction,
};

pub async fn fetch_json<T: serde::de::DeserializeOwned>(
    client: &Client,
    method: Method,
    params: Option<Value>,
) -> Result<T, String> {
    let value = client
        .call(method, params)
        .await
        .map_err(|err| err.to_string())?;
    serde_json::from_value(value).map_err(|err| err.to_string())
}

pub async fn fetch_snapshot(
    client: &Client,
) -> Result<
    (
        Vec<rucher_protocol::ProviderInfo>,
        Vec<Project>,
        Vec<ThreadSummary>,
    ),
    String,
> {
    let providers: ProviderListResult = fetch_json(client, Method::ProviderList, None).await?;
    let projects: rucher_protocol::ProjectListResult =
        fetch_json(client, Method::ProjectList, None).await?;
    let threads: ThreadListResult = fetch_json(
        client,
        Method::ThreadList,
        Some(json!({ "includeArchived": true })),
    )
    .await?;
    Ok((providers.providers, projects.projects, threads.threads))
}

pub async fn reload(app: &mut App, client: &Client) {
    match fetch_snapshot(client).await {
        Ok((providers, projects, threads)) => {
            app.providers = providers;
            app.projects = projects;
            app.threads = threads;
            if app.selected >= app.threads.len() {
                app.selected = app.threads.len().saturating_sub(1);
            }
            if let Some(thread) = app.selected_thread() {
                load_thread(app, client, thread.id).await;
            } else {
                app.detail = None;
                app.queue.clear();
            }
            app.connected = true;
        }
        Err(err) => {
            app.connected = false;
            app.error(format!("Erreur chargement: {err}"));
        }
    }
}

pub async fn load_thread(app: &mut App, client: &Client, thread_id: rucher_protocol::ThreadId) {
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
                app.pending_permission = detail.pending_permissions.first().cloned();
                app.queue = detail.queue.clone();
                app.checkpoints.selected = app
                    .checkpoints
                    .selected
                    .min(detail.checkpoints.len().saturating_sub(1));
                app.detail = Some(detail);
                if !same_thread {
                    app.transcript.follow = true;
                    app.transcript.scroll = 0;
                    app.activity.entries.clear();
                    app.files = Default::default();
                    app.diff = Default::default();
                    app.terminals = Default::default();
                    app.terminals.parsers.clear();
                    app.message_actions = MessageActionsState::default();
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

pub async fn select_thread(app: &mut App, client: &Client, index: usize) {
    if index >= app.threads.len() {
        return;
    }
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

pub async fn load_activity(app: &mut App, client: &Client, thread_id: rucher_protocol::ThreadId) {
    match client
        .call(Method::ActivityList, Some(json!({ "threadId": thread_id })))
        .await
    {
        Ok(value) => match serde_json::from_value::<ActivityListResult>(value) {
            Ok(list) => {
                app.activity.entries = list.entries;
                app.activity.selected = app
                    .activity
                    .selected
                    .min(app.activity.entries.len().saturating_sub(1));
            }
            Err(err) => app.error(format!("Activité invalide: {err}")),
        },
        Err(err) => app.error(format!("Activité indisponible: {err}")),
    }
}

pub async fn load_diff(app: &mut App, client: &Client, scope: DiffScope) {
    let Some(thread) = app.selected_thread() else {
        app.error("Aucun thread sélectionné");
        return;
    };
    let params = ThreadDiffParams {
        thread_id: thread.id,
        scope,
        run_id: None,
        commit: None,
        base: None,
    };
    match client
        .call(
            Method::ThreadDiff,
            Some(serde_json::to_value(&params).unwrap()),
        )
        .await
    {
        Ok(value) => match serde_json::from_value::<DiffSummary>(value) {
            Ok(diff) => {
                app.diff.summary = Some(diff);
                app.diff.scope = scope;
                app.diff.selected_file = 0;
                app.diff.scroll = 0;
                app.panel = Panel::Diff;
                app.focus = Focus::Panel;
            }
            Err(err) => app.error(format!("Diff invalide: {err}")),
        },
        Err(err) => app.error(format!("Diff indisponible: {err}")),
    }
}

pub async fn load_files(app: &mut App, client: &Client, path: Option<String>) {
    let Some(thread) = app.selected_thread() else {
        app.error("Aucun thread sélectionné");
        return;
    };
    let params = FsListParams {
        thread_id: thread.id,
        path,
    };
    match client
        .call(Method::FsList, Some(serde_json::to_value(&params).unwrap()))
        .await
    {
        Ok(value) => match serde_json::from_value::<FsListResult>(value) {
            Ok(list) => {
                app.files.entries = list.entries;
                app.files.selected = 0;
                app.panel = Panel::Files;
                app.focus = Focus::Panel;
            }
            Err(err) => app.error(format!("Fichiers invalides: {err}")),
        },
        Err(err) => app.error(format!("Fichiers indisponibles: {err}")),
    }
}

pub async fn open_file(app: &mut App, client: &Client, path: String) {
    let Some(thread) = app.selected_thread() else {
        return;
    };
    let params = FsReadParams {
        thread_id: thread.id,
        path,
    };
    match client
        .call(Method::FsRead, Some(serde_json::to_value(&params).unwrap()))
        .await
    {
        Ok(value) => match serde_json::from_value::<FileContent>(value) {
            Ok(content) => {
                app.files.path = Some(content.path.clone());
                app.files.edit = Some(content.content.clone());
                app.files.content = Some(content);
                app.files.dirty = false;
                app.files.editing = false;
            }
            Err(err) => app.error(format!("Fichier invalide: {err}")),
        },
        Err(err) => app.error(format!("Lecture impossible: {err}")),
    }
}

pub async fn save_file(app: &mut App, client: &Client) {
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
    match client
        .call(
            Method::FsWrite,
            Some(serde_json::to_value(&params).unwrap()),
        )
        .await
    {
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

pub async fn load_terminals(app: &mut App, client: &Client) {
    let Some(thread) = app.selected_thread() else {
        return;
    };
    let params = TerminalListParams {
        thread_id: thread.id,
    };
    match client
        .call(
            Method::TerminalList,
            Some(serde_json::to_value(&params).unwrap()),
        )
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

pub async fn create_terminal(app: &mut App, client: &Client) {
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
        .call(
            Method::TerminalCreate,
            Some(serde_json::to_value(&params).unwrap()),
        )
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

pub async fn save_settings(app: &mut App, client: &Client) {
    let Some(result) = app.settings.result.as_ref() else {
        return;
    };
    let params = SettingsUpdateParams {
        defaults: result.defaults.clone(),
    };
    match client
        .call(
            Method::SettingsUpdate,
            Some(serde_json::to_value(&params).unwrap()),
        )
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

pub fn request_catalog(app: &mut App, client: &Client, target: CatalogTarget) {
    let Some(tx) = app.catalog_tx.as_ref().cloned() else {
        return;
    };
    let (provider_index, project_id) = match target {
        CatalogTarget::NewThread => {
            if app.providers.get(app.new_thread.provider).is_none() {
                return;
            }
            let Some(project) = app.projects.get(app.new_thread.project) else {
                return;
            };
            (app.new_thread.provider, project.id)
        }
        CatalogTarget::ThreadSettings => {
            if app.providers.get(app.thread_settings.provider).is_none() {
                return;
            }
            let Some(detail) = app.detail.as_ref() else {
                return;
            };
            (app.thread_settings.provider, detail.summary.project_id)
        }
    };
    let Some(provider) = app.providers.get(provider_index) else {
        return;
    };
    let provider_id = provider.id.clone();
    match target {
        CatalogTarget::NewThread => {
            app.catalog_request_id = app.catalog_request_id.wrapping_add(1);
            app.new_thread.request_id = app.catalog_request_id;
            app.new_thread.catalog_error = None;
            app.catalog_loading = true;
        }
        CatalogTarget::ThreadSettings => {
            app.catalog_request_id = app.catalog_request_id.wrapping_add(1);
            app.thread_settings.request_id = app.catalog_request_id;
            app.thread_settings.catalog_error = None;
            app.thread_settings.loading = true;
        }
    }
    let request_id = app.catalog_request_id;
    let client = client.clone();
    tokio::spawn(async move {
        let result = fetch_json::<ProviderModelsResult>(
            &client,
            Method::ProviderModels,
            Some(json!({ "providerId": provider_id, "projectId": project_id })),
        )
        .await
        .map(|result| result.models);
        let _ = tx.send(CatalogFetch {
            target,
            request_id,
            result,
        });
    });
}

pub fn apply_catalog(app: &mut App, fetch: CatalogFetch) {
    match fetch.target {
        CatalogTarget::NewThread => {
            if fetch.request_id != app.new_thread.request_id {
                return;
            }
            app.catalog_loading = false;
            match fetch.result {
                Ok(models) if !models.is_empty() => {
                    app.new_thread.catalog_error = None;
                    let previous_model_id = app
                        .models_for_provider()
                        .get(app.new_thread.model)
                        .map(|model| model.id.clone());
                    let previous_variant_id = app.selected_model_variant();
                    app.new_thread_models = models;
                    let models = &app.new_thread_models;
                    app.new_thread.model = previous_model_id
                        .and_then(|id| models.iter().position(|model| model.id == id))
                        .unwrap_or(0);
                    let choices = app.variant_choices();
                    app.new_thread.variant = previous_variant_id
                        .and_then(|id| {
                            choices.iter().position(|(candidate, _)| {
                                candidate.as_deref() == Some(id.as_str())
                            })
                        })
                        .unwrap_or(0);
                }
                Ok(_) => {
                    let message =
                        "Catalogue de modèles vide : modèles statiques utilisés".to_owned();
                    app.new_thread.catalog_error = Some(message.clone());
                    app.info(message);
                }
                Err(err) => {
                    let detail = err.strip_prefix("RPC error: ").unwrap_or(&err);
                    let message = format!("Catalogue modèles indisponible : {detail}");
                    app.new_thread.catalog_error = Some(message.clone());
                    app.error(message);
                }
            }
        }
        CatalogTarget::ThreadSettings => {
            if fetch.request_id != app.thread_settings.request_id {
                return;
            }
            app.thread_settings.loading = false;
            match fetch.result {
                Ok(models) if !models.is_empty() => {
                    app.thread_settings.catalog_error = None;
                    app.thread_settings.models = models;
                    app.thread_settings.model = app
                        .thread_settings
                        .model
                        .min(app.thread_settings.models.len().saturating_sub(1));
                    let choices = app.settings_variant_choices();
                    app.thread_settings.variant = app
                        .thread_settings
                        .variant
                        .min(choices.len().saturating_sub(1));
                }
                Ok(_) => {
                    let message =
                        "Catalogue de modèles vide : modèles statiques utilisés".to_owned();
                    app.thread_settings.catalog_error = Some(message.clone());
                    app.info(message);
                }
                Err(err) => {
                    let detail = err.strip_prefix("RPC error: ").unwrap_or(&err);
                    let message = format!("Catalogue modèles indisponible : {detail}");
                    app.thread_settings.catalog_error = Some(message.clone());
                    app.error(message);
                }
            }
        }
    }
}

pub async fn handle_notification(app: &mut App, client: &Client, notification: Notification) {
    match notification.method {
        NotificationMethod::ThreadUpdated => {
            if let Ok(summary) = notification.params_as::<ThreadSummary>() {
                upsert_thread(app, summary.clone());
                if let Some(detail) = &mut app.detail
                    && detail.summary.id == summary.id
                {
                    detail.summary = summary;
                }
            }
        }
        NotificationMethod::RunStarted => {
            if let Ok(payload) = notification.params_as::<RunStarted>() {
                upsert_thread(app, payload.thread.clone());
                if app
                    .detail
                    .as_ref()
                    .is_some_and(|detail| detail.summary.id == payload.thread.id)
                {
                    load_thread(app, client, payload.thread.id).await;
                }
            }
        }
        NotificationMethod::RunDelta => {
            if let Ok(delta) = notification.params_as::<RunDelta>() {
                match delta.kind {
                    DeltaKind::Text => app
                        .streaming
                        .entry(delta.run_id)
                        .or_default()
                        .push_str(&delta.delta),
                    DeltaKind::Thinking => app
                        .thinking
                        .entry(delta.run_id)
                        .or_default()
                        .push_str(&delta.delta),
                }
            }
        }
        NotificationMethod::RunCompleted => {
            if let Ok(payload) = notification.params_as::<RunCompleted>() {
                upsert_thread(app, payload.thread.clone());
                app.streaming.remove(&payload.run.id);
                app.thinking.remove(&payload.run.id);
                if app
                    .detail
                    .as_ref()
                    .is_some_and(|detail| detail.summary.id == payload.thread.id)
                {
                    load_thread(app, client, payload.thread.id).await;
                } else {
                    notify_bell();
                    app.info(format!("Thread terminé : {}", payload.thread.title));
                }
            }
        }
        NotificationMethod::PermissionRequested => {
            if let Ok(permission) = notification.params_as::<PermissionRequest>() {
                if app
                    .selected_thread()
                    .is_some_and(|thread| thread.id == permission.thread_id)
                {
                    app.pending_permission = Some(permission);
                    app.overlay = Overlay::Permission;
                } else {
                    notify_bell();
                    app.info(format!(
                        "Permission demandée dans un autre thread ({})",
                        permission.tool
                    ));
                }
            }
        }
        NotificationMethod::PermissionResolved => {
            if let Ok(payload) = notification.params_as::<PermissionResolved>() {
                if app
                    .pending_permission
                    .as_ref()
                    .is_some_and(|permission| permission.id == payload.permission_id)
                {
                    app.pending_permission = None;
                    if app.overlay == Overlay::Permission {
                        app.overlay = Overlay::None;
                    }
                }
                if app
                    .detail
                    .as_ref()
                    .is_some_and(|detail| detail.summary.id == payload.thread_id)
                {
                    load_thread(app, client, payload.thread_id).await;
                }
            }
        }
        NotificationMethod::ActivityAppended => {
            if let Ok(entry) = notification.params_as::<ActivityEntry>()
                && entry.thread_id == app.selected_thread().map(|thread| thread.id)
            {
                app.activity.entries.push(entry);
            }
        }
        NotificationMethod::QueueUpdated => {
            if let Ok(payload) = notification.params_as::<QueueUpdated>()
                && app
                    .selected_thread()
                    .is_some_and(|thread| thread.id == payload.thread_id)
            {
                app.queue = payload.turns;
                app.queue_selected = app.queue_selected.min(app.queue.len().saturating_sub(1));
            }
        }
        NotificationMethod::TerminalOutput => {
            if let Ok(payload) = notification.params_as::<TerminalOutput>() {
                let parser = app
                    .terminals
                    .parsers
                    .entry(payload.terminal_id.clone())
                    .or_insert_with(|| {
                        vt100::Parser::new(28.try_into().unwrap(), 100.try_into().unwrap(), 2000)
                    });
                parser.process(payload.data.as_bytes());
            }
        }
        NotificationMethod::TerminalExited => {
            if let Ok(payload) = notification.params_as::<TerminalExited>() {
                if let Some(terminal) = app
                    .terminals
                    .terminals
                    .iter_mut()
                    .find(|terminal| terminal.id == payload.terminal_id)
                {
                    terminal.alive = false;
                }
                app.info("Terminal terminé");
            }
        }
        NotificationMethod::SubagentUpdated => {
            if let Ok(payload) = notification.params_as::<SubagentUpdated>()
                && let Some(detail) = app.detail.as_mut()
                && detail.summary.id == payload.thread_id
            {
                if let Some(existing) = detail
                    .subagents
                    .iter_mut()
                    .find(|subagent| subagent.id == payload.subagent.id)
                {
                    *existing = payload.subagent;
                } else {
                    detail.subagents.push(payload.subagent);
                }
            }
        }
        NotificationMethod::ServerStopping => {
            app.info("Serveur en cours d'arrêt.");
        }
        NotificationMethod::Unknown(_) => {}
    }
}

pub fn upsert_thread(app: &mut App, summary: ThreadSummary) {
    if let Some(existing) = app
        .threads
        .iter_mut()
        .find(|thread| thread.id == summary.id)
    {
        *existing = summary;
    } else {
        app.threads.push(summary);
    }
}

pub async fn handle_key(app: &mut App, key: KeyEvent, client: &Client) {
    if app.keymap.matches(Action::Quit, key) {
        app.quit = true;
        return;
    }
    if app.overlay != Overlay::None {
        handle_overlay_key(app, key, client).await;
        return;
    }
    if app.panel == Panel::Terminal && app.terminals.input_focus {
        handle_terminal_input(app, key, client).await;
        return;
    }
    if app.panel == Panel::Files && app.files.editing {
        handle_file_edit_key(app, key, client).await;
        return;
    }
    // Raccourcis globaux (Ctrl/F-keys) actifs quel que soit le focus.
    if app.keymap.matches(Action::Palette, key) {
        app.overlay = Overlay::Palette;
        app.palette = Default::default();
        return;
    }
    if app.keymap.matches(Action::Search, key) {
        app.overlay = Overlay::Palette;
        app.palette = crate::state::PaletteState {
            mode: PaletteMode::Search,
            query: String::new(),
            selected: 0,
        };
        app.search_result = None;
        return;
    }
    if app.keymap.matches(Action::Help, key) && app.focus != Focus::Composer {
        app.overlay = Overlay::Help;
        app.overlay_scroll = 0;
        return;
    }
    if app.keymap.matches(Action::NewThread, key) {
        open_new_thread(app, client);
        return;
    }
    if app.keymap.matches(Action::AddProject, key) {
        app.open_new_thread_after_project = app.projects.is_empty();
        app.new_project_path.clear();
        app.overlay = Overlay::AddProject;
        return;
    }
    if app.keymap.matches(Action::ThreadSettings, key) {
        open_thread_settings(app, client);
        return;
    }
    if app.keymap.matches(Action::Queue, key) {
        app.overlay = Overlay::Queue;
        app.queue_selected = 0;
        return;
    }
    if app.keymap.matches(Action::MessageActions, key) {
        app.overlay = Overlay::MessageActions;
        app.message_actions = MessageActionsState::default();
        return;
    }
    if app.keymap.matches(Action::Stop, key) {
        execute_command(app, "stop", client).await;
        return;
    }
    if app.keymap.matches(Action::Refresh, key) {
        reload(app, client).await;
        app.success("État rechargé");
        return;
    }
    if app.keymap.matches(Action::Undo, key) {
        execute_command(app, "undo", client).await;
        return;
    }
    if app.keymap.matches(Action::Stash, key) {
        execute_command(app, "stash", client).await;
        return;
    }
    if app.keymap.matches(Action::AttachFile, key) {
        execute_command(app, "attach-file", client).await;
        return;
    }
    if app.keymap.matches(Action::TogglePanel, key) {
        app.panel = if app.panel == Panel::None {
            Panel::Diff
        } else {
            Panel::None
        };
        app.focus = if app.panel == Panel::None {
            Focus::Composer
        } else {
            Focus::Panel
        };
        return;
    }
    if app.keymap.matches(Action::NextPanel, key) {
        app.panel = app.panel.next();
        app.focus = if app.panel == Panel::None {
            Focus::Composer
        } else {
            Focus::Panel
        };
        return;
    }
    if app.keymap.matches(Action::FocusSidebar, key) {
        app.focus = Focus::Sidebar;
        return;
    }
    if app.keymap.matches(Action::FocusTranscript, key) {
        app.focus = Focus::Transcript;
        return;
    }
    if app.keymap.matches(Action::FocusComposer, key) {
        app.focus = Focus::Composer;
        app.composer.focused = true;
        return;
    }
    if app.keymap.matches(Action::FocusPanel, key) {
        if app.panel == Panel::None {
            app.panel = Panel::Diff;
        }
        app.focus = Focus::Panel;
        return;
    }
    if app.keymap.matches(Action::Fork, key) {
        execute_command(app, "fork", client).await;
        return;
    }
    if app.keymap.matches(Action::Rewind, key) {
        execute_command(app, "rewind", client).await;
        return;
    }
    if app.keymap.matches(Action::Rollback, key) {
        execute_command(app, "rollback", client).await;
        return;
    }

    match app.focus {
        Focus::Composer => handle_composer_key(app, key, client).await,
        Focus::Sidebar => handle_sidebar_key(app, key, client).await,
        Focus::Transcript => handle_transcript_key(app, key, client).await,
        Focus::Panel => handle_panel_key(app, key, client).await,
    }
}

/// Ajoute le projet s'il est absent et retourne son index dans la liste.
fn apply_added_project(app: &mut App, project: Project) -> usize {
    if !app
        .projects
        .iter()
        .any(|existing| existing.id == project.id)
    {
        app.projects.push(project.clone());
    }
    app.projects
        .iter()
        .position(|existing| existing.id == project.id)
        .unwrap_or_else(|| app.projects.len().saturating_sub(1))
}

/// Réinitialise le formulaire de nouveau thread pour un projet donné (ou le
/// projet le plus récent par défaut) et applique les paramètres par défaut.
fn reset_new_thread(app: &mut App, project: Option<usize>) {
    app.new_thread = Default::default();
    app.new_thread.project = project.unwrap_or_else(|| app.projects.len().saturating_sub(1));
    app.new_thread_models.clear();
    app.new_thread.request_id = app.catalog_request_id.wrapping_add(1);
    if let Some(result) = app.settings.result.clone() {
        let defaults = result.defaults;
        if let Some(provider_id) = defaults.provider_id.as_deref()
            && let Some(index) = app
                .providers
                .iter()
                .position(|provider| provider.id == provider_id)
        {
            app.new_thread.provider = index;
        }
        if let Some(model_id) = defaults.model_id.as_deref() {
            let models = app.models_for_provider();
            if let Some(index) = models.iter().position(|model| model.id == model_id) {
                app.new_thread.model = index;
            }
        }
        let modes = app.provider_modes(app.new_thread.provider);
        app.new_thread.runtime_mode = if modes.contains(&defaults.runtime_mode) {
            defaults.runtime_mode
        } else {
            modes.first().copied().unwrap_or(RuntimeMode::Auto)
        };
        app.new_thread.worktree = defaults.use_worktree;
    }
    app.normalize_new_thread_worktree();
}

fn open_new_thread_with_project(app: &mut App, client: &Client, project: Option<usize>) {
    reset_new_thread(app, project);
    app.overlay = Overlay::NewThread;
    request_catalog(app, client, CatalogTarget::NewThread);
}

fn open_new_thread(app: &mut App, client: &Client) {
    if app.providers.is_empty() {
        app.error("Aucun provider actif : configurez config.toml puis relancez rucher serve");
    } else if app.projects.is_empty() {
        app.open_new_thread_after_project = true;
        app.new_project_path.clear();
        app.overlay = Overlay::AddProject;
        app.info("Aucun projet : ajoutez un répertoire local ou un dépôt Git");
    } else {
        open_new_thread_with_project(app, client, None);
    }
}

fn open_thread_settings(app: &mut App, client: &Client) {
    let Some(detail) = app.detail.as_ref() else {
        app.error("Aucun thread sélectionné");
        return;
    };
    let provider_index = app
        .providers
        .iter()
        .position(|provider| provider.id == detail.summary.provider_id)
        .unwrap_or(0);
    let models = app
        .providers
        .get(provider_index)
        .map(|provider| provider.capabilities.models.clone())
        .unwrap_or_default();
    let model_index = models
        .iter()
        .position(|model| model.id == detail.summary.model_id)
        .unwrap_or(0);
    let variant_index = models
        .get(model_index)
        .and_then(|model| {
            detail.summary.model_variant.as_ref().and_then(|variant| {
                model
                    .variants
                    .iter()
                    .position(|candidate| &candidate.id == variant)
                    .map(|index| index + 1)
            })
        })
        .unwrap_or(0);
    app.thread_settings = ThreadSettingsState {
        field: 0,
        provider: provider_index,
        model: model_index,
        variant: variant_index,
        runtime_mode: detail.summary.runtime_mode,
        models,
        loading: false,
        request_id: app.catalog_request_id.wrapping_add(1),
        catalog_error: None,
    };
    app.overlay = Overlay::ThreadSettings;
    request_catalog(app, client, CatalogTarget::ThreadSettings);
}

async fn handle_overlay_key(app: &mut App, key: KeyEvent, client: &Client) {
    match app.overlay {
        Overlay::None => {}
        Overlay::Help => match key.code {
            KeyCode::Esc | KeyCode::Char('q') => app.overlay = Overlay::None,
            KeyCode::Up => app.overlay_scroll = app.overlay_scroll.saturating_sub(1),
            KeyCode::Down => app.overlay_scroll = app.overlay_scroll.saturating_add(1),
            KeyCode::PageUp => app.overlay_scroll = app.overlay_scroll.saturating_sub(10),
            KeyCode::PageDown => app.overlay_scroll = app.overlay_scroll.saturating_add(10),
            _ => {}
        },
        Overlay::AddProject => handle_add_project_key(app, key, client).await,
        Overlay::Permission => handle_permission_key(app, key, client).await,
        Overlay::Commit => handle_commit_key(app, key, client).await,
        Overlay::NewThread => handle_new_thread_key(app, key, client).await,
        Overlay::Palette => handle_palette_key(app, key, client).await,
        Overlay::Queue => handle_queue_key(app, key, client).await,
        Overlay::ThreadSettings => handle_thread_settings_key(app, key, client).await,
        Overlay::MessageActions => handle_message_actions_key(app, key, client).await,
        Overlay::Rename => handle_rename_key(app, key, client).await,
        Overlay::Confirm => handle_confirm_key(app, key, client).await,
        Overlay::ReviewComment => handle_review_comment_key(app, key, client).await,
        Overlay::DiffFind => handle_diff_find_key(app, key, client).await,
        Overlay::TranscriptSearch => handle_transcript_search_key(app, key, client).await,
    }
}

async fn handle_permission_key(app: &mut App, key: KeyEvent, client: &Client) {
    let Some(permission) = app.pending_permission.clone() else {
        app.overlay = Overlay::None;
        return;
    };
    let decision = match key.code {
        KeyCode::Char('o') | KeyCode::Enter => Some(PermissionDecision::AllowOnce),
        KeyCode::Char('s') => Some(PermissionDecision::AllowSession),
        KeyCode::Char('r') | KeyCode::Esc => Some(PermissionDecision::Deny),
        _ => None,
    };
    if let Some(decision) = decision {
        let params = PermissionRespondParams {
            thread_id: permission.thread_id,
            permission_id: permission.id,
            decision,
        };
        match client
            .call(
                Method::PermissionRespond,
                Some(serde_json::to_value(&params).unwrap()),
            )
            .await
        {
            Ok(_) => {
                app.overlay = Overlay::None;
                app.pending_permission = None;
                load_thread(app, client, permission.thread_id).await;
            }
            Err(err) => app.error(format!("Réponse permission échouée: {err}")),
        }
    }
}

async fn handle_commit_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Backspace => {
            app.commit_message.pop();
        }
        KeyCode::Enter => {
            let message = app.commit_message.trim().to_owned();
            if message.is_empty() {
                app.error("Message de commit vide");
            } else if let Some(thread) = app.selected_thread() {
                match client
                    .call(
                        Method::ThreadCommit,
                        Some(json!({ "threadId": thread.id, "message": message })),
                    )
                    .await
                {
                    Ok(value) => {
                        app.success(format!(
                            "Commit {} sur {}",
                            value["commit"].as_str().unwrap_or("?"),
                            value["branch"].as_str().unwrap_or("?")
                        ));
                        app.commit_message.clear();
                        app.overlay = Overlay::None;
                    }
                    Err(err) => app.error(format!("Commit échoué: {err}")),
                }
            }
        }
        KeyCode::Char(ch) if is_text_input(key.modifiers) => app.commit_message.push(ch),
        _ => {}
    }
}

async fn handle_add_project_key(app: &mut App, key: KeyEvent, client: &Client) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Esc => {
            app.new_project_path.clear();
            if app.open_new_thread_after_project
                && !app.projects.is_empty()
                && !app.providers.is_empty()
            {
                open_new_thread_with_project(app, client, None);
            } else {
                app.overlay = Overlay::None;
            }
            app.open_new_thread_after_project = false;
        }
        KeyCode::Enter => {
            let path = app.new_project_path.trim().to_owned();
            if path.is_empty() {
                app.error("Chemin vide");
                return;
            }
            match client
                .call(Method::ProjectAdd, Some(json!({ "path": path })))
                .await
            {
                Ok(value) => match serde_json::from_value::<Project>(value) {
                    Ok(project) => {
                        let index = apply_added_project(app, project.clone());
                        app.new_project_path.clear();
                        app.success(format!(
                            "Projet ajouté ({}) : {}",
                            App::project_kind(&project),
                            project.name
                        ));
                        if !app.providers.is_empty() {
                            open_new_thread_with_project(app, client, Some(index));
                        } else {
                            app.overlay = Overlay::None;
                            app.error(
                                "Aucun provider actif : configurez config.toml puis relancez rucher serve",
                            );
                        }
                        app.open_new_thread_after_project = false;
                    }
                    Err(err) => app.error(format!("Réponse projet invalide: {err}")),
                },
                Err(err) => app.error(format!("Ajout de projet échoué: {err}")),
            }
        }
        KeyCode::Backspace => {
            app.new_project_path.pop();
        }
        KeyCode::Char('u') if ctrl => app.new_project_path.clear(),
        KeyCode::Char(ch) if is_text_input(key.modifiers) => app.new_project_path.push(ch),
        _ => {}
    }
}

async fn handle_new_thread_key(app: &mut App, key: KeyEvent, client: &Client) {
    const FIELDS: usize = 6;
    match key.code {
        KeyCode::Esc => {
            app.new_thread.request_id = app.catalog_request_id.wrapping_add(1);
            app.catalog_loading = false;
            app.overlay = Overlay::None;
        }
        KeyCode::Tab => app.new_thread.field = (app.new_thread.field + 1) % FIELDS,
        KeyCode::BackTab => app.new_thread.field = (app.new_thread.field + FIELDS - 1) % FIELDS,
        KeyCode::Up => app.new_thread.field = (app.new_thread.field + FIELDS - 1) % FIELDS,
        KeyCode::Down => app.new_thread.field = (app.new_thread.field + 1) % FIELDS,
        KeyCode::Left | KeyCode::Right => {
            let delta: isize = if key.code == KeyCode::Right { 1 } else { -1 };
            match app.new_thread.field {
                0 => {
                    let count = app.projects.len().max(1) as isize;
                    let next =
                        ((app.new_thread.project as isize + delta).rem_euclid(count)) as usize;
                    if next != app.new_thread.project {
                        app.new_thread.project = next;
                        app.normalize_new_thread_worktree();
                        app.new_thread_models.clear();
                        app.new_thread.model = 0;
                        app.new_thread.variant = 0;
                        request_catalog(app, client, CatalogTarget::NewThread);
                    }
                }
                1 => {
                    let count = app.providers.len().max(1) as isize;
                    let next =
                        ((app.new_thread.provider as isize + delta).rem_euclid(count)) as usize;
                    if next != app.new_thread.provider {
                        app.new_thread.provider = next;
                        app.new_thread_models.clear();
                        app.new_thread.model = 0;
                        app.new_thread.variant = 0;
                        request_catalog(app, client, CatalogTarget::NewThread);
                    }
                }
                2 => {
                    let count = app.models_for_provider().len().max(1) as isize;
                    let next = ((app.new_thread.model as isize + delta).rem_euclid(count)) as usize;
                    if next != app.new_thread.model {
                        app.new_thread.model = next;
                        app.new_thread.variant = 0;
                    }
                }
                3 => {
                    let count = app.variant_choices().len().max(1) as isize;
                    app.new_thread.variant =
                        ((app.new_thread.variant as isize + delta).rem_euclid(count)) as usize;
                }
                4 => {
                    let modes = app.provider_modes(app.new_thread.provider);
                    app.new_thread.runtime_mode =
                        cycle_runtime_mode_in(&modes, app.new_thread.runtime_mode, delta);
                }
                _ => {
                    if app.new_thread_project_is_git() {
                        app.new_thread.worktree = !app.new_thread.worktree;
                    } else {
                        app.new_thread.worktree = false;
                        app.error("Worktree indisponible pour un répertoire local sans Git");
                    }
                }
            }
        }
        KeyCode::Char('w') => {
            if app.new_thread_project_is_git() {
                app.new_thread.worktree = !app.new_thread.worktree;
            } else {
                app.new_thread.worktree = false;
                app.error("Worktree indisponible pour un répertoire local sans Git");
            }
        }
        KeyCode::Char('u') => {
            if app.new_thread_project_is_git() {
                app.new_thread.reuse_worktree = !app.new_thread.reuse_worktree;
            }
        }
        KeyCode::Enter => {
            let Some(project) = app.projects.get(app.new_thread.project).cloned() else {
                app.error("Aucun projet");
                return;
            };
            let Some(provider) = app.providers.get(app.new_thread.provider).cloned() else {
                app.error("Aucun provider");
                return;
            };
            if !provider.available {
                app.error(format!("Provider {} indisponible", provider.id));
                return;
            }
            let models = app.models_for_provider();
            let model_id = models
                .get(app.new_thread.model)
                .map(|model| model.id.clone())
                .unwrap_or_else(|| provider.id.clone());
            let model_variant = app.selected_model_variant();
            let reuse_worktree_path = if app.new_thread.reuse_worktree && project.is_git {
                app.detail
                    .as_ref()
                    .and_then(|detail| detail.summary.worktree.as_ref())
                    .filter(|_| {
                        app.detail
                            .as_ref()
                            .is_some_and(|detail| detail.summary.project_id == project.id)
                    })
                    .map(|worktree| worktree.path.clone())
            } else {
                None
            };
            let params = ThreadCreateParams {
                project_id: project.id,
                title: Some(format!("Thread {}", app.threads.len() + 1)),
                provider_id: provider.id,
                model_id,
                model_variant,
                runtime_mode: app.new_thread.runtime_mode,
                use_worktree: app.new_thread.worktree && project.is_git,
                reuse_worktree_path,
            };
            match client
                .call(
                    Method::ThreadCreate,
                    Some(serde_json::to_value(&params).unwrap()),
                )
                .await
            {
                Ok(value) => match serde_json::from_value::<ThreadDetail>(value) {
                    Ok(detail) => {
                        app.threads.push(detail.summary.clone());
                        app.selected = app.threads.len() - 1;
                        app.detail = Some(detail);
                        app.queue.clear();
                        app.activity.entries.clear();
                        app.overlay = Overlay::None;
                        app.composer.clear();
                        app.composer.chips.clear();
                        app.focus = Focus::Composer;
                        app.success("Thread créé");
                    }
                    Err(err) => app.error(format!("Réponse invalide: {err}")),
                },
                Err(err) => app.error(format!("Création échouée: {err}")),
            }
        }
        _ => {}
    }
}

async fn handle_palette_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Tab => {
            app.palette.mode = match app.palette.mode {
                PaletteMode::Commands => PaletteMode::Search,
                PaletteMode::Search => PaletteMode::Commands,
            };
            app.palette.selected = 0;
            app.search_result = None;
        }
        KeyCode::Up => app.palette.selected = app.palette.selected.saturating_sub(1),
        KeyCode::Down => {
            let count = palette_items(app).len();
            if app.palette.selected + 1 < count {
                app.palette.selected += 1;
            }
        }
        KeyCode::Backspace => {
            app.palette.query.pop();
            app.palette.selected = 0;
            app.search_result = None;
        }
        KeyCode::Char(ch) if is_text_input(key.modifiers) => {
            app.palette.query.push(ch);
            app.palette.selected = 0;
            app.search_result = None;
        }
        KeyCode::Enter => {
            if app.palette.mode == PaletteMode::Search && app.search_result.is_none() {
                let query = app.palette.query.trim().to_owned();
                if query.is_empty() {
                    return;
                }
                let params = ThreadSearchParams {
                    query,
                    project_id: None,
                    include_archived: true,
                    limit: Some(50),
                };
                match client
                    .call(
                        Method::ThreadSearch,
                        Some(serde_json::to_value(&params).unwrap()),
                    )
                    .await
                {
                    Ok(value) => match serde_json::from_value::<ThreadSearchResult>(value) {
                        Ok(result) => {
                            app.search_result = Some(result);
                            app.palette.selected = 0;
                        }
                        Err(err) => app.error(format!("Recherche invalide: {err}")),
                    },
                    Err(err) => app.error(format!("Recherche échouée: {err}")),
                }
                return;
            }
            let items = palette_items(app);
            let Some(item) = items.get(app.palette.selected).cloned() else {
                return;
            };
            app.overlay = Overlay::None;
            match item.kind {
                PaletteItemKind::Command(id) => execute_command(app, id, client).await,
                PaletteItemKind::Thread(thread_id) => {
                    if let Some(index) =
                        app.threads.iter().position(|thread| thread.id == thread_id)
                    {
                        select_thread(app, client, index).await;
                    } else {
                        load_thread(app, client, thread_id).await;
                    }
                }
                PaletteItemKind::SearchHit(thread_id, _) => {
                    if let Some(index) =
                        app.threads.iter().position(|thread| thread.id == thread_id)
                    {
                        select_thread(app, client, index).await;
                    } else {
                        load_thread(app, client, thread_id).await;
                    }
                }
                PaletteItemKind::SearchAll(query) => {
                    app.overlay = Overlay::Palette;
                    app.palette.mode = PaletteMode::Search;
                    app.palette.query = query;
                    app.search_result = None;
                }
            }
        }
        _ => {}
    }
}

async fn handle_queue_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Up => app.queue_selected = app.queue_selected.saturating_sub(1),
        KeyCode::Down => {
            if app.queue_selected + 1 < app.queue.len() {
                app.queue_selected += 1;
            }
        }
        KeyCode::Char('e') | KeyCode::Enter => {
            if let Some(turn) = app.queue.get(app.queue_selected).cloned() {
                app.composer.set_text(turn.message.content);
                app.queue_edit_run = Some(turn.run.id);
                app.overlay = Overlay::None;
                app.focus = Focus::Composer;
                app.info("Édition du message en file — Entrée pour enregistrer");
            }
        }
        KeyCode::Char('x') | KeyCode::Delete => {
            if let Some(turn) = app.queue.get(app.queue_selected).cloned()
                && let Some(thread) = app.selected_thread()
            {
                let params = ThreadQueueRunParams {
                    thread_id: thread.id,
                    run_id: turn.run.id,
                };
                match client
                    .call(
                        Method::ThreadQueueRemove,
                        Some(serde_json::to_value(&params).unwrap()),
                    )
                    .await
                {
                    Ok(value) => {
                        if let Ok(result) = serde_json::from_value::<ThreadQueueResult>(value) {
                            app.queue = result.turns;
                        }
                        app.undo = Some(UndoAction::QueueRemove {
                            thread_id: thread.id,
                            content: turn.message.content,
                        });
                        app.success("Message retiré de la file");
                    }
                    Err(err) => app.error(format!("Suppression échouée: {err}")),
                }
            }
        }
        KeyCode::Char('p') => {
            if let Some(turn) = app.queue.get(app.queue_selected).cloned()
                && let Some(thread) = app.selected_thread()
            {
                let params = ThreadQueueRunParams {
                    thread_id: thread.id,
                    run_id: turn.run.id,
                };
                match client
                    .call(
                        Method::ThreadQueuePromote,
                        Some(serde_json::to_value(&params).unwrap()),
                    )
                    .await
                {
                    Ok(value) => {
                        if let Ok(result) = serde_json::from_value::<ThreadQueueResult>(value) {
                            app.queue = result.turns;
                        }
                        app.success("Message promu en tête de file");
                    }
                    Err(err) => app.error(format!("Promotion échouée: {err}")),
                }
            }
        }
        _ => {}
    }
}

async fn handle_thread_settings_key(app: &mut App, key: KeyEvent, client: &Client) {
    const FIELDS: usize = 4;
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Tab | KeyCode::Down => {
            app.thread_settings.field = (app.thread_settings.field + 1) % FIELDS
        }
        KeyCode::BackTab | KeyCode::Up => {
            app.thread_settings.field = (app.thread_settings.field + FIELDS - 1) % FIELDS
        }
        KeyCode::Left | KeyCode::Right => {
            let delta: isize = if key.code == KeyCode::Right { 1 } else { -1 };
            match app.thread_settings.field {
                0 => {
                    let count = app.providers.len().max(1) as isize;
                    let next = ((app.thread_settings.provider as isize + delta).rem_euclid(count))
                        as usize;
                    if next != app.thread_settings.provider {
                        app.thread_settings.provider = next;
                        app.thread_settings.models.clear();
                        app.thread_settings.model = 0;
                        app.thread_settings.variant = 0;
                        request_catalog(app, client, CatalogTarget::ThreadSettings);
                    }
                }
                1 => {
                    let count = app.settings_models().len().max(1) as isize;
                    let next =
                        ((app.thread_settings.model as isize + delta).rem_euclid(count)) as usize;
                    if next != app.thread_settings.model {
                        app.thread_settings.model = next;
                        app.thread_settings.variant = 0;
                    }
                }
                2 => {
                    let count = app.settings_variant_choices().len().max(1) as isize;
                    app.thread_settings.variant =
                        ((app.thread_settings.variant as isize + delta).rem_euclid(count)) as usize;
                }
                _ => {
                    let modes = app.provider_modes(app.thread_settings.provider);
                    app.thread_settings.runtime_mode =
                        cycle_runtime_mode_in(&modes, app.thread_settings.runtime_mode, delta);
                }
            }
        }
        KeyCode::Enter => {
            let Some(thread) = app.selected_thread() else {
                return;
            };
            let Some(provider) = app.providers.get(app.thread_settings.provider) else {
                return;
            };
            let models = app.settings_models();
            let model_id = models
                .get(app.thread_settings.model)
                .map(|model| model.id.clone())
                .unwrap_or_else(|| thread.model_id.clone());
            let choices = app.settings_variant_choices();
            let variant = choices
                .get(
                    app.thread_settings
                        .variant
                        .min(choices.len().saturating_sub(1)),
                )
                .and_then(|(id, _)| id.clone());
            let params = ThreadUpdateParams {
                thread_id: thread.id,
                title: None,
                provider_id: Some(provider.id.clone()),
                model_id: Some(model_id),
                model_variant: Some(variant.unwrap_or_else(|| "default".to_owned())),
                runtime_mode: Some(app.thread_settings.runtime_mode),
            };
            match client
                .call(
                    Method::ThreadUpdate,
                    Some(serde_json::to_value(&params).unwrap()),
                )
                .await
            {
                Ok(value) => {
                    if let Ok(detail) = serde_json::from_value::<ThreadDetail>(value) {
                        upsert_thread(app, detail.summary.clone());
                        app.detail = Some(detail);
                    }
                    app.overlay = Overlay::None;
                    app.success("Thread mis à jour");
                }
                Err(err) => app.error(format!("Mise à jour échouée: {err}")),
            }
        }
        _ => {}
    }
}

async fn handle_message_actions_key(app: &mut App, key: KeyEvent, client: &Client) {
    let count = app
        .detail
        .as_ref()
        .map(|detail| detail.messages.len())
        .unwrap_or(0);
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Up => {
            app.message_actions.selected = app.message_actions.selected.saturating_sub(1)
        }
        KeyCode::Down => {
            if app.message_actions.selected + 1 < count {
                app.message_actions.selected += 1;
            }
        }
        KeyCode::Char('f') => {
            if let Some(message) = app
                .detail
                .as_ref()
                .and_then(|detail| detail.messages.get(app.message_actions.selected))
                .cloned()
            {
                let params = ThreadForkParams {
                    thread_id: message.thread_id,
                    from_message_id: Some(message.id),
                    title: None,
                    use_worktree: false,
                };
                app.overlay = Overlay::None;
                match client
                    .call(
                        Method::ThreadFork,
                        Some(serde_json::to_value(&params).unwrap()),
                    )
                    .await
                {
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
        }
        KeyCode::Char('r') | KeyCode::Char('R') => {
            if let Some(message) = app
                .detail
                .as_ref()
                .and_then(|detail| detail.messages.get(app.message_actions.selected))
                .cloned()
            {
                let restore_files = key.code == KeyCode::Char('R');
                app.overlay = Overlay::Confirm;
                app.confirm = Some(ConfirmState {
                    title: "Rewind".to_owned(),
                    message: format!(
                        "Tronquer la conversation à partir de ce message{} ?",
                        if restore_files {
                            " et restaurer les fichiers"
                        } else {
                            ""
                        }
                    ),
                    action: ConfirmAction::Rewind {
                        thread_id: message.thread_id,
                        message_id: message.id,
                        restore_files,
                    },
                });
            }
        }
        KeyCode::Char('c') => {
            if let Some(message) = app
                .detail
                .as_ref()
                .and_then(|detail| detail.messages.get(app.message_actions.selected))
                .cloned()
            {
                let snippet: String = message.content.chars().take(400).collect();
                app.composer.chips.push(MessageAttachment::Quote {
                    path: "message".to_owned(),
                    start_line: 0,
                    end_line: 0,
                    snippet,
                    comment: None,
                });
                app.overlay = Overlay::None;
                app.focus = Focus::Composer;
                app.success("Message cité dans le composer");
            }
        }
        _ => {}
    }
}

async fn handle_rename_key(app: &mut App, key: KeyEvent, client: &Client) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Backspace => {
            app.rename.input.pop();
        }
        KeyCode::Char('u') if ctrl => app.rename.input.clear(),
        KeyCode::Char(ch) if is_text_input(key.modifiers) => app.rename.input.push(ch),
        KeyCode::Enter => {
            let title = app.rename.input.trim().to_owned();
            if title.is_empty() {
                app.error("Titre vide");
                return;
            }
            if let Some(thread) = app.selected_thread() {
                let params = ThreadOrganizeParams {
                    thread_id: thread.id,
                    title: Some(title),
                    ..Default::default()
                };
                match client
                    .call(
                        Method::ThreadOrganize,
                        Some(serde_json::to_value(&params).unwrap()),
                    )
                    .await
                {
                    Ok(value) => {
                        if let Ok(summary) = serde_json::from_value::<ThreadSummary>(value) {
                            upsert_thread(app, summary);
                        }
                        app.overlay = Overlay::None;
                        app.success("Thread renommé");
                    }
                    Err(err) => app.error(format!("Renommage échoué: {err}")),
                }
            }
        }
        _ => {}
    }
}

async fn handle_confirm_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc | KeyCode::Char('n') => {
            app.overlay = Overlay::None;
            app.confirm = None;
        }
        KeyCode::Enter | KeyCode::Char('y') => {
            let Some(confirm) = app.confirm.take() else {
                app.overlay = Overlay::None;
                return;
            };
            app.overlay = Overlay::None;
            match confirm.action {
                ConfirmAction::Archive { thread_id, force } => {
                    let params = rucher_protocol::ThreadArchiveParams { thread_id, force };
                    match client
                        .call(
                            Method::ThreadArchive,
                            Some(serde_json::to_value(&params).unwrap()),
                        )
                        .await
                    {
                        Ok(_) => {
                            app.undo = Some(UndoAction::Archive(thread_id));
                            app.threads.retain(|thread| thread.id != thread_id);
                            app.selected = app.selected.min(app.threads.len().saturating_sub(1));
                            if app
                                .detail
                                .as_ref()
                                .is_some_and(|detail| detail.summary.id == thread_id)
                            {
                                app.detail = None;
                            }
                            app.success("Thread archivé (Ctrl+Z pour annuler)");
                        }
                        Err(err) => app.error(format!("Archivage échoué: {err}")),
                    }
                }
                ConfirmAction::ArchiveMany { thread_ids } => {
                    let mut archived = Vec::new();
                    for thread_id in thread_ids {
                        let params = rucher_protocol::ThreadArchiveParams {
                            thread_id,
                            force: false,
                        };
                        match client
                            .call(
                                Method::ThreadArchive,
                                Some(serde_json::to_value(&params).unwrap()),
                            )
                            .await
                        {
                            Ok(_) => archived.push(thread_id),
                            Err(err) => app.error(format!("Archivage échoué: {err}")),
                        }
                    }
                    if !archived.is_empty() {
                        app.undo = Some(UndoAction::ArchiveMany(archived.clone()));
                        app.threads.retain(|thread| !archived.contains(&thread.id));
                        app.marked.clear();
                        app.selected = app.selected.min(app.threads.len().saturating_sub(1));
                        if app
                            .detail
                            .as_ref()
                            .is_some_and(|detail| archived.contains(&detail.summary.id))
                        {
                            app.detail = None;
                        }
                        app.success(format!(
                            "{} thread(s) archivé(s) (Ctrl+Z pour annuler)",
                            archived.len()
                        ));
                    }
                }
                ConfirmAction::Rollback {
                    thread_id,
                    checkpoint_id,
                } => {
                    let params = rucher_protocol::ThreadRollbackParams {
                        thread_id,
                        checkpoint_id,
                    };
                    match client
                        .call(
                            Method::ThreadRollback,
                            Some(serde_json::to_value(&params).unwrap()),
                        )
                        .await
                    {
                        Ok(_) => {
                            load_thread(app, client, thread_id).await;
                            app.success("Rollback effectué");
                        }
                        Err(err) => app.error(format!("Rollback échoué: {err}")),
                    }
                }
                ConfirmAction::Rewind {
                    thread_id,
                    message_id,
                    restore_files,
                } => {
                    let params = ThreadRewindParams {
                        thread_id,
                        from_message_id: message_id,
                        restore_files,
                    };
                    match client
                        .call(
                            Method::ThreadRewind,
                            Some(serde_json::to_value(&params).unwrap()),
                        )
                        .await
                    {
                        Ok(value) => {
                            if let Ok(detail) = serde_json::from_value::<ThreadDetail>(value) {
                                upsert_thread(app, detail.summary.clone());
                                app.detail = Some(detail);
                            }
                            app.success("Rewind effectué");
                        }
                        Err(err) => app.error(format!("Rewind échoué: {err}")),
                    }
                }
                ConfirmAction::CloseTerminal {
                    thread_id,
                    terminal_id,
                } => {
                    let params = rucher_protocol::TerminalCloseParams {
                        thread_id,
                        terminal_id: terminal_id.clone(),
                    };
                    match client
                        .call(
                            Method::TerminalClose,
                            Some(serde_json::to_value(&params).unwrap()),
                        )
                        .await
                    {
                        Ok(_) => {
                            app.terminals
                                .terminals
                                .retain(|terminal| terminal.id != terminal_id);
                            app.terminals.parsers.remove(&terminal_id);
                            app.success("Terminal fermé");
                        }
                        Err(err) => app.error(format!("Fermeture échouée: {err}")),
                    }
                }
            }
        }
        _ => {}
    }
}

async fn handle_review_comment_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc => {
            app.overlay = Overlay::None;
            app.review_comment = None;
        }
        KeyCode::Tab => {
            if let Some(state) = app.review_comment.as_mut() {
                state.field = (state.field + 1) % 3;
            }
        }
        KeyCode::BackTab => {
            if let Some(state) = app.review_comment.as_mut() {
                state.field = (state.field + 2) % 3;
            }
        }
        KeyCode::Up | KeyCode::Left | KeyCode::Down | KeyCode::Right => {
            let delta: i64 = match key.code {
                KeyCode::Up | KeyCode::Left => -1,
                _ => 1,
            };
            if let Some(state) = app.review_comment.as_mut() {
                match state.field {
                    0 => {
                        let next = (i64::from(state.start_line) + delta).max(1) as u32;
                        state.start_line = next.min(state.end_line);
                    }
                    1 => {
                        state.end_line = (i64::from(state.end_line) + delta)
                            .max(i64::from(state.start_line))
                            as u32;
                    }
                    _ => {}
                }
            }
        }
        KeyCode::Backspace => {
            if let Some(state) = app.review_comment.as_mut()
                && state.field == 2
            {
                state.comment.pop();
            }
        }
        KeyCode::Char(ch) if is_text_input(key.modifiers) => {
            if let Some(state) = app.review_comment.as_mut()
                && state.field == 2
            {
                state.comment.push(ch);
            }
        }
        KeyCode::Enter => {
            if let Some(state) = app.review_comment.take() {
                app.composer.chips.push(MessageAttachment::Quote {
                    path: state.path,
                    start_line: state.start_line,
                    end_line: state.end_line,
                    snippet: state.snippet,
                    comment: if state.comment.trim().is_empty() {
                        None
                    } else {
                        Some(state.comment.trim().to_owned())
                    },
                });
                app.overlay = Overlay::None;
                app.focus = Focus::Composer;
                app.success("Commentaire ajouté au composer");
            }
        }
        _ => {}
    }
    let _ = client;
}

async fn handle_diff_find_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Backspace => {
            if let Some(find) = app.diff.find.as_mut() {
                find.pop();
            }
        }
        KeyCode::Char(ch) if is_text_input(key.modifiers) => {
            app.diff.find.get_or_insert_with(String::new).push(ch);
        }
        KeyCode::Enter => {
            app.overlay = Overlay::None;
        }
        _ => {}
    }
    let _ = client;
}

async fn handle_transcript_search_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::None,
        KeyCode::Backspace => {
            app.transcript_search_input.pop();
        }
        KeyCode::Char(ch) if is_text_input(key.modifiers) => {
            app.transcript_search_input.push(ch);
        }
        KeyCode::Enter => {
            let query = app.transcript_search_input.trim().to_owned();
            if query.is_empty() {
                app.transcript.search = None;
            } else {
                app.transcript.search = Some(query);
                app.transcript.search_index = 0;
                app.transcript.follow = false;
            }
            app.overlay = Overlay::None;
        }
        _ => {}
    }
    let _ = client;
}

async fn handle_sidebar_key(app: &mut App, key: KeyEvent, client: &Client) {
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
            if let Some(thread) = app.selected_thread()
                && !app.marked.insert(thread.id)
            {
                app.marked.remove(&thread.id);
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

async fn handle_transcript_key(app: &mut App, key: KeyEvent, client: &Client) {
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
            app.transcript_search_input = app.transcript.search.clone().unwrap_or_default();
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
        KeyCode::Char('r') => execute_command(app, "refresh", client).await,
        KeyCode::Char('?') => {
            app.overlay = Overlay::Help;
            app.overlay_scroll = 0;
        }
        KeyCode::Char('q') => app.quit = true,
        _ => {}
    }
}

async fn handle_panel_key(app: &mut App, key: KeyEvent, client: &Client) {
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
            app.diff.selected_file = app.diff.selected_file.saturating_sub(1);
        }
        KeyCode::Down => {
            let count = app
                .diff
                .summary
                .as_ref()
                .map(|diff| diff.files.len())
                .unwrap_or(0);
            if app.diff.selected_file + 1 < count {
                app.diff.selected_file += 1;
            }
        }
        KeyCode::PageUp => app.diff.scroll = app.diff.scroll.saturating_sub(10),
        KeyCode::PageDown => app.diff.scroll = app.diff.scroll.saturating_add(10),
        KeyCode::Char('s') => {
            let next = match app.diff.scope {
                DiffScope::Uncommitted => DiffScope::Turn,
                DiffScope::Turn => DiffScope::Branch,
                DiffScope::Branch => DiffScope::Commit,
                DiffScope::Commit => DiffScope::Uncommitted,
            };
            if next == DiffScope::Commit {
                load_commits_diff(app, client).await;
            } else {
                load_diff(app, client, next).await;
            }
        }
        KeyCode::Char('f') => {
            app.diff.find = Some(String::new());
            app.overlay = Overlay::DiffFind;
        }
        KeyCode::Char('c') => {
            if let Some(file) = app
                .diff
                .summary
                .as_ref()
                .and_then(|diff| diff.files.get(app.diff.selected_file))
                .cloned()
            {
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
            }
        }
        KeyCode::Char('r') => {
            let scope = app.diff.scope;
            load_diff(app, client, scope).await;
        }
        _ => {}
    }
}

async fn load_commits_diff(app: &mut App, client: &Client) {
    let Some(thread) = app.selected_thread() else {
        return;
    };
    match client
        .call(
            Method::ThreadCommits,
            Some(json!({ "threadId": thread.id, "limit": 20 })),
        )
        .await
    {
        Ok(value) => {
            let commits = value
                .get("commits")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let Some(first) = commits.first() else {
                app.info("Aucun commit local");
                return;
            };
            let hash = first.get("hash").and_then(Value::as_str).unwrap_or("");
            let params = ThreadDiffParams {
                thread_id: thread.id,
                scope: DiffScope::Commit,
                run_id: None,
                commit: Some(hash.to_owned()),
                base: None,
            };
            match client
                .call(
                    Method::ThreadDiff,
                    Some(serde_json::to_value(&params).unwrap()),
                )
                .await
            {
                Ok(value) => {
                    if let Ok(diff) = serde_json::from_value::<DiffSummary>(value) {
                        app.diff.summary = Some(diff);
                        app.diff.scope = DiffScope::Commit;
                        app.diff.selected_file = 0;
                        app.panel = Panel::Diff;
                        app.focus = Focus::Panel;
                    }
                }
                Err(err) => app.error(format!("Diff commit échoué: {err}")),
            }
        }
        Err(err) => app.error(format!("Commits indisponibles: {err}")),
    }
}

async fn handle_files_panel_key(app: &mut App, key: KeyEvent, client: &Client) {
    match key.code {
        KeyCode::Esc => {
            if app.files.path.is_some() {
                app.files.path = None;
                app.files.content = None;
                app.files.edit = None;
                app.files.editing = false;
            } else {
                app.focus = Focus::Composer;
            }
        }
        KeyCode::Up => app.files.selected = app.files.selected.saturating_sub(1),
        KeyCode::Down => {
            if app.files.selected + 1 < app.files.entries.len() {
                app.files.selected += 1;
            }
        }
        KeyCode::Enter => {
            if let Some(entry) = app.files.entries.get(app.files.selected).cloned() {
                if entry.is_dir {
                    load_files(app, client, Some(entry.path)).await;
                } else {
                    open_file(app, client, entry.path).await;
                }
            }
        }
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
                    app.info(
                        "Images non prises en charge par le provider : le chemin est joint comme fichier.",
                    );
                }
                app.composer
                    .chips
                    .push(MessageAttachment::File { path, label: None });
                app.focus = Focus::Composer;
                app.success("Fichier attaché au message");
            }
        }
        KeyCode::Char('r') => {
            load_files(app, client, None).await;
        }
        _ => {}
    }
}

async fn handle_file_edit_key(app: &mut App, key: KeyEvent, client: &Client) {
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
        KeyCode::Up => app.activity.selected = app.activity.selected.saturating_sub(1),
        KeyCode::Down => {
            if app.activity.selected + 1 < app.activity.entries.len() {
                app.activity.selected += 1;
            }
        }
        KeyCode::Char('f') => app.activity.filter = app.activity.filter.next(),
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
        KeyCode::Enter => {
            let tool_message = app
                .activity
                .entries
                .get(app.activity.selected)
                .filter(|entry| entry.kind == rucher_protocol::ActivityKind::Tool)
                .map(|entry| entry.message.clone());
            if let Some(message) = tool_message {
                load_diff(app, client, DiffScope::Uncommitted).await;
                if let Some(file) = extract_path_from_activity(&message) {
                    app.diff.find = Some(file);
                }
            }
        }
        _ => {}
    }
}

fn first_changed_line(patch: &str) -> u32 {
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

fn extract_path_from_activity(message: &str) -> Option<String> {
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
                && let Some(thread) = app.selected_thread()
            {
                app.overlay = Overlay::Confirm;
                app.confirm = Some(ConfirmState {
                    title: "Fermer le terminal".to_owned(),
                    message: format!("Fermer {} ?", terminal.title),
                    action: ConfirmAction::CloseTerminal {
                        thread_id: thread.id,
                        terminal_id: terminal.id,
                    },
                });
            }
        }
        _ => {}
    }
}

async fn handle_terminal_input(app: &mut App, key: KeyEvent, client: &Client) {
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
    if let Err(err) = client
        .call(
            Method::TerminalInput,
            Some(serde_json::to_value(&params).unwrap()),
        )
        .await
    {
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
                let params = rucher_protocol::ThreadCheckpointDiffParams {
                    thread_id: checkpoint.thread_id,
                    checkpoint_id: checkpoint.id,
                };
                match client
                    .call(
                        Method::ThreadCheckpointDiff,
                        Some(serde_json::to_value(&params).unwrap()),
                    )
                    .await
                {
                    Ok(value) => {
                        if let Ok(diff) = serde_json::from_value::<DiffSummary>(value) {
                            app.diff.summary = Some(diff);
                            app.diff.scope = DiffScope::Uncommitted;
                            app.diff.selected_file = 0;
                            app.panel = Panel::Diff;
                            app.focus = Focus::Panel;
                        }
                    }
                    Err(err) => app.error(format!("Diff checkpoint échoué: {err}")),
                }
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

async fn handle_composer_key(app: &mut App, key: KeyEvent, client: &Client) {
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

async fn send_composer(app: &mut App, client: &Client) {
    let content = std::mem::take(&mut app.composer.text);
    app.composer.cursor = 0;
    app.composer.scroll = 0;
    app.composer.history_index = None;
    if content.trim().is_empty() && app.composer.chips.is_empty() {
        return;
    }
    if let Some(run_id) = app.queue_edit_run.take() {
        let Some(thread) = app.selected_thread() else {
            app.composer.set_text(content);
            return;
        };
        let params = ThreadQueueEditParams {
            thread_id: thread.id,
            run_id,
            content,
        };
        match client
            .call(
                Method::ThreadQueueEdit,
                Some(serde_json::to_value(&params).unwrap()),
            )
            .await
        {
            Ok(value) => {
                if let Ok(result) = serde_json::from_value::<ThreadQueueResult>(value) {
                    app.queue = result.turns;
                }
                app.success("Message en file modifié");
            }
            Err(err) => app.error(format!("Édition échouée: {err}")),
        }
        return;
    }
    if content.trim_start().starts_with('/') {
        execute_slash_command(app, content.trim(), client).await;
        return;
    }
    let Some(thread) = app.selected_thread() else {
        app.composer.set_text(content);
        app.error("Aucun thread sélectionné");
        return;
    };
    let mut attachments = std::mem::take(&mut app.composer.chips);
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
        thread_id: thread.id,
        content: content.clone(),
        mode,
        attachments,
    };
    match client
        .call(
            Method::ThreadSend,
            Some(serde_json::to_value(&params).unwrap()),
        )
        .await
    {
        Ok(value) => {
            let queued = value["queued"].as_bool().unwrap_or(false);
            app.success(if queued {
                "Message mis en file"
            } else {
                "Message envoyé"
            });
            app.transcript.follow = true;
        }
        Err(err) => {
            app.composer.set_text(content);
            app.error(format!("Envoi échoué: {err}"));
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
    let files = match app.selected_thread() {
        Some(thread) => {
            let params = FsListParams {
                thread_id: thread.id,
                path: None,
            };
            client
                .call(Method::FsList, Some(serde_json::to_value(&params).unwrap()))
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
                app.info(
                    "Images non prises en charge par le provider : le chemin est joint comme fichier.",
                );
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

fn is_image_path(path: &str) -> bool {
    let lower = path.to_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp"]
        .iter()
        .any(|extension| lower.ends_with(extension))
}

async fn execute_slash_command(app: &mut App, content: &str, client: &Client) {
    let mut parts = content.split_whitespace();
    let command = parts.next().unwrap_or("");
    let argument = parts.collect::<Vec<_>>().join(" ");
    let mapped = match command {
        "/help" => Some("help"),
        "/new" => Some("new-thread"),
        "/diff" => Some(match argument.as_str() {
            "turn" => "diff-turn",
            "branch" => "diff-branch",
            "commits" => "diff-commits",
            _ => "diff-uncommitted",
        }),
        "/files" => Some("files"),
        "/activity" => Some("activity"),
        "/terminal" => Some("terminal"),
        "/settings" => Some("settings"),
        "/model" | "/mode" => Some("thread-settings"),
        "/stop" => Some("stop"),
        "/queue" => Some("queue"),
        "/fork" => Some("fork"),
        "/rewind" => Some("rewind"),
        "/rollback" => Some("rollback"),
        "/search" => {
            app.overlay = Overlay::Palette;
            app.palette = crate::state::PaletteState {
                mode: PaletteMode::Search,
                query: argument,
                selected: 0,
            };
            app.search_result = None;
            return;
        }
        _ => None,
    };
    if let Some(command_id) = mapped {
        execute_command(app, command_id, client).await;
    } else {
        app.error(format!("Commande inconnue: {command}"));
    }
}

pub async fn execute_command(app: &mut App, command: &str, client: &Client) {
    match command {
        "new-thread" => open_new_thread(app, client),
        "add-project" => {
            app.open_new_thread_after_project = false;
            app.new_project_path.clear();
            app.overlay = Overlay::AddProject;
        }
        "thread-settings" => open_thread_settings(app, client),
        "queue" => {
            app.overlay = Overlay::Queue;
            app.queue_selected = 0;
        }
        "message-actions" => {
            app.overlay = Overlay::MessageActions;
            app.message_actions = MessageActionsState::default();
        }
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
            match client
                .call(
                    Method::ThreadFork,
                    Some(serde_json::to_value(&params).unwrap()),
                )
                .await
            {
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
        "diff-commits" => load_commits_diff(app, client).await,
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
                match client
                    .call(
                        Method::AgentRestartSession,
                        Some(serde_json::to_value(&params).unwrap()),
                    )
                    .await
                {
                    Ok(_) => app.success("Session agent redémarrée"),
                    Err(err) => app.error(format!("Redémarrage session échoué: {err}")),
                }
            }
        }
        "commit" => {
            if app.selected_thread().is_some() {
                app.overlay = Overlay::Commit;
            } else {
                app.error("Aucun thread sélectionné");
            }
        }
        "push" => {
            if let Some(thread) = app.selected_thread() {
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
            if let Some(thread) = app.selected_thread() {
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
            };
            app.search_result = None;
        }
        "search-transcript" => {
            app.transcript_search_input = app.transcript.search.clone().unwrap_or_default();
            app.overlay = Overlay::TranscriptSearch;
        }
        "rename" => {
            if let Some(thread) = app.selected_thread() {
                app.rename.input = thread.title;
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
            } else if let Some(thread) = app.selected_thread() {
                app.overlay = Overlay::Confirm;
                app.confirm = Some(ConfirmState {
                    title: "Archiver le thread".to_owned(),
                    message: format!(
                        "Archiver « {} » ? Le worktree sera supprimé s'il est propre.",
                        thread.title
                    ),
                    action: ConfirmAction::Archive {
                        thread_id: thread.id,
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
                match client
                    .call(
                        Method::ThreadUnarchive,
                        Some(serde_json::to_value(&params).unwrap()),
                    )
                    .await
                {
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
                match client
                    .call(
                        Method::ThreadUnarchive,
                        Some(serde_json::to_value(&params).unwrap()),
                    )
                    .await
                {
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
                    if client
                        .call(
                            Method::ThreadUnarchive,
                            Some(serde_json::to_value(&params).unwrap()),
                        )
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
                match client
                    .call(
                        Method::ThreadSend,
                        Some(serde_json::to_value(&params).unwrap()),
                    )
                    .await
                {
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
            app.info(if app.show_tool_calls {
                "Tool calls affichés"
            } else {
                "Tool calls masqués"
            });
        }
        "help" => app.overlay = Overlay::Help,
        "quit" => app.quit = true,
        other => app.error(format!("Commande inconnue: {other}")),
    }
}

async fn organize_current<F>(app: &mut App, client: &Client, mutate: F)
where
    F: Fn(&mut ThreadOrganizeParams, &ThreadSummary),
{
    let targets: Vec<ThreadSummary> = if app.marked.is_empty() {
        app.selected_thread().into_iter().collect()
    } else {
        app.threads
            .iter()
            .filter(|thread| app.marked.contains(&thread.id))
            .cloned()
            .collect()
    };
    if targets.is_empty() {
        app.error("Aucun thread sélectionné");
        return;
    }
    let mut updated = 0usize;
    for thread in &targets {
        let mut params = ThreadOrganizeParams {
            thread_id: thread.id,
            ..Default::default()
        };
        mutate(&mut params, thread);
        match client
            .call(
                Method::ThreadOrganize,
                Some(serde_json::to_value(&params).unwrap()),
            )
            .await
        {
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

pub fn cycle_runtime_mode(current: RuntimeMode, delta: isize) -> RuntimeMode {
    cycle_runtime_mode_in(&RuntimeMode::ALL, current, delta)
}

pub fn cycle_runtime_mode_in(
    modes: &[RuntimeMode],
    current: RuntimeMode,
    delta: isize,
) -> RuntimeMode {
    if modes.is_empty() {
        return current;
    }
    let index = modes.iter().position(|mode| *mode == current).unwrap_or(0) as isize;
    modes[((index + delta).rem_euclid(modes.len() as isize)) as usize]
}

pub fn runtime_mode_label(mode: RuntimeMode) -> &'static str {
    match mode {
        RuntimeMode::ReadOnly => "readOnly (lecture seule)",
        RuntimeMode::AutoAcceptEdits => "autoAcceptEdits (édits auto)",
        RuntimeMode::Auto => "auto (sandbox/permissions)",
        RuntimeMode::FullAccess => "fullAccess (accès complet)",
    }
}

pub fn key_to_terminal_bytes(key: &KeyEvent) -> Vec<u8> {
    if key.modifiers.contains(KeyModifiers::CONTROL)
        && !key.modifiers.contains(KeyModifiers::ALT)
        && let KeyCode::Char(ch) = key.code
    {
        let upper = ch.to_ascii_uppercase();
        if upper.is_ascii_alphabetic() {
            return vec![(upper as u8) - 0x40];
        }
    }
    match key.code {
        KeyCode::Char(ch) => ch.to_string().into_bytes(),
        KeyCode::Enter => b"\r".to_vec(),
        KeyCode::Backspace => vec![0x7f],
        KeyCode::Tab => b"\t".to_vec(),
        KeyCode::Esc => vec![0x1b],
        KeyCode::Up => b"\x1b[A".to_vec(),
        KeyCode::Down => b"\x1b[B".to_vec(),
        KeyCode::Right => b"\x1b[C".to_vec(),
        KeyCode::Left => b"\x1b[D".to_vec(),
        KeyCode::Home => b"\x1b[H".to_vec(),
        KeyCode::End => b"\x1b[F".to_vec(),
        KeyCode::PageUp => b"\x1b[5~".to_vec(),
        KeyCode::PageDown => b"\x1b[6~".to_vec(),
        KeyCode::Delete => b"\x1b[3~".to_vec(),
        _ => Vec::new(),
    }
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

pub async fn tick(app: &mut App, client: &Client) {
    app.expire_toasts();
    if app.panel == Panel::Terminal
        && let Some(terminal_id) = app.terminals.active.clone()
        && let Some(thread) = app.selected_thread()
        && app.terminal_desired.0 >= 20
        && app.terminal_desired.1 >= 5
    {
        let desired = (
            terminal_id.clone(),
            app.terminal_desired.0,
            app.terminal_desired.1,
        );
        if app.terminal_sent.as_ref() != Some(&desired) {
            let params = rucher_protocol::TerminalResizeParams {
                thread_id: thread.id,
                terminal_id,
                cols: app.terminal_desired.0,
                rows: app.terminal_desired.1,
            };
            if client
                .call(
                    Method::TerminalResize,
                    Some(serde_json::to_value(&params).unwrap()),
                )
                .await
                .is_ok()
            {
                app.terminal_sent = Some(desired);
            }
        }
    }
    let _ = Duration::from_millis(0);
}

fn notify_bell() {
    if std::env::var_os("RUCHER_TUI_BELL").is_some_and(|value| value == "1") {
        use std::io::Write;
        let _ = std::io::stdout().write_all(b"\x07");
        let _ = std::io::stdout().flush();
    }
}

use crate::update::Effect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseRegion {
    Sidebar,
    Transcript,
    Composer,
    Panel,
    None,
}

/// Zone de l'interface sous le pointeur, d'après le dernier rendu.
pub fn mouse_region(app: &App, column: u16, row: u16) -> MouseRegion {
    let contains = LayoutState::rect_contains;
    if contains(app.layout.sidebar, column, row) {
        MouseRegion::Sidebar
    } else if contains(app.layout.transcript, column, row) {
        MouseRegion::Transcript
    } else if contains(app.layout.composer, column, row) {
        MouseRegion::Composer
    } else if app
        .layout
        .panel
        .is_some_and(|rect| contains(rect, column, row))
    {
        MouseRegion::Panel
    } else {
        MouseRegion::None
    }
}

/// Fait défiler le transcript de `delta` lignes (négatif = vers le haut).
pub fn scroll_transcript_by(app: &mut App, delta: i32) {
    let max = app.transcript.max_scroll;
    if max == 0 {
        app.transcript.scroll = 0;
        app.transcript.follow = true;
        return;
    }
    if delta < 0 {
        let step = delta.unsigned_abs().min(u16::MAX as u32) as u16;
        if app.transcript.follow {
            app.transcript.follow = false;
            app.transcript.scroll = max.saturating_sub(step);
        } else {
            app.transcript.scroll = app.transcript.scroll.saturating_sub(step);
        }
    } else if delta > 0 {
        if app.transcript.follow {
            return;
        }
        let step = delta.min(u16::MAX as i32) as u16;
        let next = app.transcript.scroll.saturating_add(step);
        if next >= max {
            app.transcript.scroll = 0;
            app.transcript.follow = true;
        } else {
            app.transcript.scroll = next;
        }
    }
}

/// Gère les clics et la molette : sélection de thread, focus de zone, défilement.
pub async fn handle_mouse(app: &mut App, mouse: MouseEvent, client: &Client) {
    if app.overlay != Overlay::None {
        return;
    }
    let region = mouse_region(app, mouse.column, mouse.row);
    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            if region != MouseRegion::Panel {
                app.terminals.input_focus = false;
            }
            match region {
                MouseRegion::Sidebar => {
                    app.focus = Focus::Sidebar;
                    app.composer.focused = false;
                    if let Some(index) = app.layout.thread_at(mouse.column, mouse.row)
                        && index != app.selected
                    {
                        select_thread(app, client, index).await;
                    }
                }
                MouseRegion::Transcript => {
                    app.focus = Focus::Transcript;
                    app.composer.focused = false;
                }
                MouseRegion::Composer => {
                    app.focus = Focus::Composer;
                    app.composer.focused = true;
                }
                MouseRegion::Panel => {
                    app.focus = Focus::Panel;
                    app.composer.focused = false;
                }
                MouseRegion::None => {}
            }
        }
        MouseEventKind::ScrollUp => match region {
            MouseRegion::Transcript => scroll_transcript_by(app, -3),
            MouseRegion::Sidebar => {
                app.focus = Focus::Sidebar;
                app.composer.focused = false;
                app.terminals.input_focus = false;
                if app.selected > 0 {
                    let index = app.selected - 1;
                    select_thread(app, client, index).await;
                }
            }
            _ => {}
        },
        MouseEventKind::ScrollDown => match region {
            MouseRegion::Transcript => scroll_transcript_by(app, 3),
            MouseRegion::Sidebar => {
                app.focus = Focus::Sidebar;
                app.composer.focused = false;
                app.terminals.input_focus = false;
                if app.selected + 1 < app.threads.len() {
                    let index = app.selected + 1;
                    select_thread(app, client, index).await;
                }
            }
            _ => {}
        },
        _ => {}
    }
}

/// Exécute les effets produits par le reducer pur (`update::reduce`).
pub async fn execute_effects(app: &mut App, effects: Vec<Effect>, client: &Client) {
    for effect in effects {
        match effect {
            Effect::DelegateKey(key) => handle_key(app, key, client).await,
            Effect::DelegateNotification(notification) => {
                handle_notification(app, client, notification).await
            }
            Effect::ApplyCatalog(fetch) => apply_catalog(app, fetch),
            Effect::Tick => tick(app, client).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_mode_cycle_respects_provider_modes() {
        let modes = [RuntimeMode::ReadOnly, RuntimeMode::Auto];
        assert_eq!(
            cycle_runtime_mode_in(&modes, RuntimeMode::ReadOnly, 1),
            RuntimeMode::Auto
        );
        assert_eq!(
            cycle_runtime_mode_in(&modes, RuntimeMode::Auto, 1),
            RuntimeMode::ReadOnly
        );
        assert_eq!(
            cycle_runtime_mode_in(&[], RuntimeMode::Auto, 1),
            RuntimeMode::Auto
        );
    }

    #[test]
    fn added_project_is_selected_for_new_thread() {
        let mut app = App::new();
        let dampen = Project {
            id: rucher_protocol::ProjectId::new(),
            name: "dampen".to_owned(),
            path: "D:\\Projects\\test\\dampen".to_owned(),
            created_at: 1,
            is_git: false,
        };
        let my_app = Project {
            id: rucher_protocol::ProjectId::new(),
            name: "my-app".to_owned(),
            path: "D:\\Projects\\test\\my-app".to_owned(),
            created_at: 2,
            is_git: false,
        };
        app.projects.push(dampen);

        let index = apply_added_project(&mut app, my_app.clone());
        assert_eq!(index, 1);
        assert_eq!(app.projects.len(), 2);

        reset_new_thread(&mut app, Some(index));
        assert_eq!(app.new_thread.project, 1);
        assert_eq!(app.new_thread.field, 0);
        assert_eq!(app.new_thread.catalog_error, None);

        // Un ajout idempotent ne duplique pas le projet et le resélectionne.
        let again = apply_added_project(&mut app, my_app);
        assert_eq!(again, 1);
        assert_eq!(app.projects.len(), 2);

        // Sans projet explicite, le projet le plus récent est proposé.
        reset_new_thread(&mut app, None);
        assert_eq!(app.new_thread.project, 1);
        assert_eq!(app.new_thread.field, 0);
    }

    #[test]
    fn catalog_errors_are_recorded_and_cleared() {
        let mut app = App::new();
        app.new_thread.request_id = 3;
        app.thread_settings.request_id = 4;

        apply_catalog(
            &mut app,
            CatalogFetch {
                target: CatalogTarget::NewThread,
                request_id: 3,
                result: Err("provider.models: boom".to_owned()),
            },
        );
        assert_eq!(
            app.new_thread.catalog_error.as_deref(),
            Some("Catalogue modèles indisponible : provider.models: boom")
        );

        apply_catalog(
            &mut app,
            CatalogFetch {
                target: CatalogTarget::ThreadSettings,
                request_id: 4,
                result: Err("répertoire du projet introuvable".to_owned()),
            },
        );
        assert_eq!(
            app.thread_settings.catalog_error.as_deref(),
            Some("Catalogue modèles indisponible : répertoire du projet introuvable")
        );

        let models = vec![rucher_protocol::ModelInfo::new("m1", "Modèle 1")];
        apply_catalog(
            &mut app,
            CatalogFetch {
                target: CatalogTarget::NewThread,
                request_id: 3,
                result: Ok(models.clone()),
            },
        );
        assert!(app.new_thread.catalog_error.is_none());

        apply_catalog(
            &mut app,
            CatalogFetch {
                target: CatalogTarget::ThreadSettings,
                request_id: 4,
                result: Ok(models),
            },
        );
        assert!(app.thread_settings.catalog_error.is_none());
    }

    #[test]
    fn terminal_key_bytes_encode_control_and_arrows() {
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(key_to_terminal_bytes(&ctrl_c), vec![0x03]);
        let up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        assert_eq!(key_to_terminal_bytes(&up), b"\x1b[A".to_vec());
        let altgr_at = KeyEvent::new(
            KeyCode::Char('@'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        );
        assert_eq!(key_to_terminal_bytes(&altgr_at), b"@".to_vec());
    }

    #[test]
    fn tool_call_helpers_extract_line_and_path() {
        assert_eq!(first_changed_line("@@ -1,2 +10,3 @@\n old\n+new"), 10);
        assert_eq!(first_changed_line("@@ -1 +1 @@\n-old\n+new"), 1);
        assert_eq!(
            extract_path_from_activity("outil edit_file (call-1) démarré : src/lib.rs"),
            Some("src/lib.rs".to_owned())
        );
    }
}
