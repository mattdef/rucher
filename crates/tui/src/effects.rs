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

use crate::update::Effect;

mod catalog;
mod composer;
mod keys;
mod loaders;
mod modes;
mod mouse;
mod new_thread;
mod notifications;
mod overlays;
pub(super) mod panels;
mod terminal_keys;

pub use loaders::load_settings;
pub use modes::{cycle_runtime_mode, cycle_runtime_mode_in, runtime_mode_label};
pub use mouse::handle_mouse;
#[cfg(test)]
pub use mouse::{MouseRegion, mouse_region, scroll_transcript_by};

use catalog::{apply_catalog, request_catalog};
use composer::{execute_command, handle_composer_key};
use keys::handle_key;
use loaders::{
    create_terminal, load_activity, load_diff, load_files, load_terminals, load_thread, open_file,
    save_file, save_settings, select_thread,
};
#[cfg(test)]
use new_thread::reset_new_thread;
use new_thread::{
    apply_added_project, open_new_thread, open_new_thread_with_project, open_thread_settings,
};
use notifications::{handle_notification, upsert_thread};
use overlays::handle_overlay_key;
#[cfg(test)]
use panels::{extract_path_from_activity, first_changed_line};
use panels::{
    handle_file_edit_key, handle_panel_key, handle_sidebar_key, handle_terminal_input,
    handle_transcript_key,
};
use terminal_keys::key_to_terminal_bytes;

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
