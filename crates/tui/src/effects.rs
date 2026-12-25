use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use rucher_client::Client;
use rucher_protocol::{
    ActivityEntry, ActivityListResult, DiffScope, DiffSummary, FileContent, FollowUpMode,
    FsListParams, FsListResult, FsReadParams, FsWriteParams, MessageAttachment, Method,
    Notification, NotificationMethod, PermissionDecision, PermissionRequest, PermissionResolved,
    PermissionRespondParams, Project, ProviderListResult, ProviderModelsResult, QueueUpdated,
    RunCompleted, RunDelta, RunStarted, RuntimeMode, SendMode, SettingsResult,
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

mod composer;
mod overlays;
pub(super) mod panels;

use composer::{execute_command, handle_composer_key};
use overlays::handle_overlay_key;
#[cfg(test)]
use panels::{extract_path_from_activity, first_changed_line};
use panels::{
    handle_file_edit_key, handle_panel_key, handle_sidebar_key, handle_terminal_input,
    handle_transcript_key,
};

/// Sérialise des paramètres RPC ; `None` en cas d'échec (impossible pour les DTOs
/// sérialisables du protocole, mais évite un `unwrap` sur le chemin d'appel).
pub(super) fn params_value<T: serde::Serialize>(value: &T) -> Option<Value> {
    serde_json::to_value(value).ok()
}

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
    match client.call(Method::ThreadDiff, params_value(&params)).await {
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
    match client.call(Method::FsList, params_value(&params)).await {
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
    match client.call(Method::FsRead, params_value(&params)).await {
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

pub async fn load_terminals(app: &mut App, client: &Client) {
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

pub async fn save_settings(app: &mut App, client: &Client) {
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
                app.push_delta(delta.run_id, delta.kind, &delta.delta);
            }
        }
        NotificationMethod::RunCompleted => {
            if let Ok(payload) = notification.params_as::<RunCompleted>() {
                upsert_thread(app, payload.thread.clone());
                app.streaming.remove(&payload.run.id);
                app.thinking.remove(&payload.run.id);
                app.pending_streaming.remove(&payload.run.id);
                app.pending_thinking.remove(&payload.run.id);
                app.stream_render_cache.remove(&payload.run.id);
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
                        vt100::Parser::new(
                            std::num::NonZeroU16::new(28).unwrap_or(std::num::NonZeroU16::MIN),
                            std::num::NonZeroU16::new(100).unwrap_or(std::num::NonZeroU16::MIN),
                            2000,
                        )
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
    if app.keymap.matches(Action::ToggleTools, key) {
        execute_command(app, "toggle-tools", client).await;
        return;
    }
    if app.keymap.matches(Action::ToggleThinking, key) {
        execute_command(app, "toggle-thinking", client).await;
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
                .call(Method::TerminalResize, params_value(&params))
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
