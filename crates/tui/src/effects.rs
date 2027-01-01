use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use rucher_client::Client;
use rucher_protocol::{
    ActivityEntry, ActivityListResult, AgentConfigUpdate, AgentListResult,
    AvailableCommandsUpdated, ConfigSnapshot, ConfigUpdateParams, DiffScope, DiffSummary,
    ExportFormat, FileContent, FileEntry, FollowUpMode, FsDeleteParams, FsListParams, FsListResult,
    FsMkdirParams, FsMoveParams, FsReadParams, FsRenameParams, FsSearchParams, FsSearchResult,
    FsWriteParams, MessageAttachment, MessageRole, Method, Notification, NotificationMethod,
    ORCHESTRATOR_AGENT_ID, PermissionDecision, PermissionRequest, PermissionResolved,
    PermissionRespondParams, PlanUpdated, Project, ProjectId, ProviderConfigUpdate,
    ProviderListResult, ProviderModelsResult, QueueUpdated, RunCompleted, RunDelta, RunStarted,
    RuntimeMode, SendMode, SettingsResult, SettingsUpdateParams, SubagentUpdated,
    TerminalCreateParams, TerminalExited, TerminalInfo, TerminalInputParams, TerminalListParams,
    TerminalListResult, TerminalOutput, ThreadCreateParams, ThreadDetail, ThreadDiffParams,
    ThreadExportParams, ThreadExportResult, ThreadForkParams, ThreadId, ThreadListParams,
    ThreadListResult, ThreadOrganizeParams, ThreadQueueEditParams, ThreadQueueResult,
    ThreadQueueRunParams, ThreadRewindParams, ThreadSearchParams, ThreadSearchResult,
    ThreadSendParams, ThreadSummary, ThreadUpdateParams,
};
use serde_json::{Value, json};

use crate::commands::palette_items;
use crate::keymap::{Action, is_text_input};
use crate::state::{
    App, CatalogFetch, CatalogTarget, ConfirmAction, ConfirmState, DiffReload, FileNav,
    FilePromptAction, FilePromptState, Focus, LayoutState, MessageActionsState, Overlay,
    PaletteItemKind, PaletteMode, Panel, ReviewCommentState, ThreadSettingsState, UndoAction,
    next_diff_scope,
};

use crate::update::Effect;

mod catalog;
mod composer;
pub(crate) mod images;
mod keys;
mod loaders;
mod modes;
mod mouse;
mod new_thread;
mod notifications;
mod overlays;
pub(super) mod panels;
mod setup;
mod terminal_keys;

pub use images::{handle_paste, paste_image_clipboard};
pub use loaders::load_settings;
pub use modes::{cycle_runtime_mode, cycle_runtime_mode_in, runtime_mode_label};
pub use mouse::handle_mouse;
#[cfg(test)]
pub use mouse::{
    MouseRegion, PanelMouseAction, apply_panel_target, handle_panel_scroll, mouse_region,
    scroll_diff_by, scroll_files_by, scroll_transcript_by,
};
pub use setup::open_setup_if_first_run;

use catalog::{apply_catalog, request_catalog};
use composer::{execute_command, handle_composer_key, load_mention_files};
use keys::handle_key;
use loaders::{
    adopt_project_threads, create_terminal, load_activity, load_diff, load_diff_for, load_files,
    load_terminals, load_thread, open_file, open_thread_in_project, save_file, save_settings,
    select_thread, switch_project,
};
#[cfg(test)]
use new_thread::reset_new_thread;
use new_thread::{
    apply_added_project, open_new_thread, open_new_thread_with_project, open_project_picker,
    open_thread_settings,
};
use notifications::{handle_notification, upsert_thread};
use overlays::handle_overlay_key;
use panels::{
    adapt_open_file_after_move, clear_open_file_under, ensure_diff_loaded, handle_file_edit_key,
    handle_panel_key, handle_sidebar_key, handle_terminal_input, handle_transcript_key,
    reload_diff, short_sha,
};
#[cfg(test)]
use panels::{extract_path_from_activity, first_changed_line};
/// Accès test au résolveur de références de fichiers (défini `pub(super)`
/// dans `panels`), pour les tests du transcript situés hors `effects`.
#[cfg(test)]
pub fn resolve_file_link_path(
    app: &App,
    target: &crate::markdown::FileLinkTarget,
) -> Option<String> {
    panels::resolve_file_link_path(app, target)
}
use setup::{handle_setup_key, open_setup};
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

pub(super) async fn fetch_project_threads(
    client: &Client,
    project_id: Option<ProjectId>,
) -> Result<Vec<ThreadSummary>, String> {
    let params = ThreadListParams {
        project_id,
        include_archived: true,
    };
    let result: ThreadListResult =
        fetch_json(client, Method::ThreadList, params_value(&params)).await?;
    Ok(result.threads)
}

async fn fetch_scoped_snapshot(
    client: &Client,
    preferred: Option<ProjectId>,
    existing: Option<ProjectId>,
) -> Result<
    (
        Vec<rucher_protocol::ProviderInfo>,
        Vec<rucher_protocol::AgentInfo>,
        Vec<Project>,
        Option<ProjectId>,
        Vec<ThreadSummary>,
    ),
    String,
> {
    let providers: ProviderListResult = fetch_json(client, Method::ProviderList, None).await?;
    let agents: AgentListResult = fetch_json(client, Method::AgentList, None).await?;
    let projects: rucher_protocol::ProjectListResult =
        fetch_json(client, Method::ProjectList, None).await?;
    let projects = projects.projects;
    let candidate = preferred
        .or(existing)
        .filter(|id| projects.iter().any(|project| project.id == *id));
    let (current, threads) = if let Some(id) = candidate {
        (Some(id), fetch_project_threads(client, Some(id)).await?)
    } else if projects.is_empty() {
        (None, Vec::new())
    } else {
        let all = fetch_project_threads(client, None).await?;
        let chosen = all
            .iter()
            .find_map(|summary| {
                projects
                    .iter()
                    .find(|project| project.id == summary.project_id)
                    .map(|project| project.id)
            })
            .or_else(|| projects.last().map(|project| project.id));
        let threads = match chosen {
            Some(id) => all
                .into_iter()
                .filter(|summary| summary.project_id == id)
                .collect(),
            None => Vec::new(),
        };
        (chosen, threads)
    };
    Ok((
        providers.providers,
        agents.agents,
        projects,
        current,
        threads,
    ))
}

async fn register_startup_project(
    app: &mut App,
    client: &Client,
    directory: &Path,
) -> Option<ProjectId> {
    let params = rucher_protocol::ProjectAddParams {
        path: directory.to_string_lossy().into_owned(),
    };
    match client.call(Method::ProjectAdd, params_value(&params)).await {
        Ok(value) => match serde_json::from_value::<Project>(value) {
            Ok(project) => Some(project.id),
            Err(err) => {
                app.error(format!("Projet courant invalide: {err}"));
                None
            }
        },
        Err(err) => {
            app.error(format!("Projet courant indisponible: {err}"));
            None
        }
    }
}

/// Démarre la TUI en enregistrant le répertoire de lancement comme projet
/// courant par défaut (idempotent si le projet existe déjà).
pub async fn start(app: &mut App, client: &Client, directory: Option<&Path>) {
    let preferred = match directory {
        Some(directory) => register_startup_project(app, client, directory).await,
        None => None,
    };
    load_state(app, client, preferred).await;
    app.templates = crate::templates::load_templates();
}

pub async fn reload(app: &mut App, client: &Client) {
    load_state(app, client, None).await;
    app.templates = crate::templates::load_templates();
}

async fn load_state(app: &mut App, client: &Client, preferred: Option<ProjectId>) {
    match fetch_scoped_snapshot(client, preferred, app.current_project_id).await {
        Ok((providers, agents, projects, current, threads)) => {
            let changed = app.current_project_id != current;
            app.providers = providers;
            app.agents = agents;
            app.projects = projects;
            app.current_project_id = current;
            app.threads = threads;
            if changed {
                app.reset_project_context();
            }
            if app.selected >= app.threads.len() {
                app.selected = app.threads.len().saturating_sub(1);
            }
            if let Some(thread) = app.selected_thread() {
                load_thread(app, client, thread.id).await;
            } else {
                app.selected = 0;
                app.detail = None;
                app.plan.clear();
                app.provider_commands.clear();
                app.queue.clear();
                app.pending_permission = None;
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

/// Copie `text` dans le presse-papiers et affiche un retour à l'utilisateur.
pub(crate) fn copy_to_clipboard(app: &mut App, text: &str, label: &str) {
    if text.is_empty() {
        app.info("Rien à copier");
        return;
    }
    match crate::clipboard::copy_text(text) {
        Ok(()) => {
            app.clear_selection();
            app.success(format!("{label} ({} caractères)", text.chars().count()));
        }
        Err(err) => app.error(format!("Copie impossible : {err}")),
    }
}

/// Copie le brouillon complet du composer.
pub(crate) fn copy_composer(app: &mut App) {
    if app.composer.text.is_empty() {
        app.info("Le composer est vide");
        return;
    }
    let text = app.composer.text.clone();
    copy_to_clipboard(app, &text, "Message copié");
}

/// Copie la dernière réponse de l'assistant (message final ou streaming actif).
pub(crate) fn copy_last_response(app: &mut App) {
    let content = app.detail.as_ref().and_then(|detail| {
        detail
            .runs
            .iter()
            .rev()
            .find_map(|run| {
                app.streaming
                    .get(&run.id)
                    .filter(|text| !text.is_empty())
                    .cloned()
            })
            .or_else(|| {
                detail
                    .messages
                    .iter()
                    .rev()
                    .find(|message| {
                        message.role == MessageRole::Assistant && !message.content.is_empty()
                    })
                    .map(|message| message.content.clone())
            })
    });
    match content {
        Some(text) => copy_to_clipboard(app, &text, "Réponse copiée"),
        None => app.info("Aucune réponse à copier"),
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
            Effect::CopyText(text) => copy_to_clipboard(app, &text, "Texte copié"),
            Effect::Tick => tick(app, client).await,
            Effect::LoadMentionFiles(thread_id) => load_mention_files(app, client, thread_id).await,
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

    fn summary(project_id: ProjectId, title: &str) -> ThreadSummary {
        ThreadSummary {
            id: ThreadId::new(),
            project_id,
            title: title.to_owned(),
            provider_id: "fake".to_owned(),
            model_id: "fake-fast".to_owned(),
            model_variant: None,
            agent_id: None,
            runtime_mode: RuntimeMode::Auto,
            status: rucher_protocol::ThreadStatus::Idle,
            worktree: None,
            active_run: None,
            pinned: false,
            settled: false,
            snoozed_until: None,
            unread: false,
            archived: false,
            last_read_at: None,
            total_usage: None,
            pending_restore: None,
            created_at: 0,
            updated_at: 0,
        }
    }

    fn project(name: &str, path: &str) -> Project {
        Project {
            id: ProjectId::new(),
            name: name.to_owned(),
            path: path.to_owned(),
            created_at: 0,
            is_git: false,
        }
    }

    #[test]
    fn upsert_only_keeps_current_project_threads() {
        let mut app = App::new();
        let alpha = project("alpha", "C:\\alpha");
        let beta = project("beta", "C:\\beta");
        app.current_project_id = Some(alpha.id);
        app.projects = vec![alpha.clone(), beta.clone()];

        let alpha_thread = summary(alpha.id, "Alpha");
        let beta_thread = summary(beta.id, "Beta");
        let beta_id = beta_thread.id;

        notifications::upsert_thread(&mut app, alpha_thread.clone());
        notifications::upsert_thread(&mut app, beta_thread);
        assert_eq!(app.threads.len(), 1);
        assert_eq!(app.threads[0].id, alpha_thread.id);
        assert!(app.threads.iter().all(|thread| thread.id != beta_id));

        let mut renamed = alpha_thread.clone();
        renamed.title = "Alpha renommé".to_owned();
        notifications::upsert_thread(&mut app, renamed);
        assert_eq!(app.threads.len(), 1);
        assert_eq!(app.threads[0].title, "Alpha renommé");
    }

    #[test]
    fn adopt_project_threads_resets_state_and_selects_target() {
        let mut app = App::new();
        let alpha = project("alpha", "C:\\alpha");
        let beta = project("beta", "C:\\beta");
        app.current_project_id = Some(alpha.id);
        app.projects = vec![alpha.clone(), beta.clone()];
        app.threads = vec![summary(alpha.id, "Alpha")];
        app.marked.insert(ThreadId::new());
        app.composer.set_text("brouillon");
        app.panel = crate::state::Panel::Files;
        app.undo = Some(crate::state::UndoAction::Archive(ThreadId::new()));
        app.search_result = Some(ThreadSearchResult {
            threads: Vec::new(),
            hits: Vec::new(),
        });
        app.project_selection = 1;

        let first = summary(beta.id, "Beta 1");
        let second = summary(beta.id, "Beta 2");
        let target_id = second.id;
        loaders::adopt_project_threads(&mut app, beta.id, vec![first, second], Some(target_id));

        assert_eq!(app.current_project_id, Some(beta.id));
        assert_eq!(app.threads.len(), 2);
        assert_eq!(
            app.selected_thread().map(|thread| thread.id),
            Some(target_id)
        );
        assert!(app.marked.is_empty());
        assert!(app.composer.text.is_empty());
        assert_eq!(app.panel, crate::state::Panel::None);
        assert!(app.undo.is_none());
        assert!(app.search_result.is_none());
    }

    #[test]
    fn project_picker_starts_on_current_project_and_new_thread_defaults_to_it() {
        let mut app = App::new();
        let alpha = project("alpha", "C:\\alpha");
        let beta = project("beta", "C:\\beta");
        app.projects = vec![alpha.clone(), beta.clone()];
        app.current_project_id = Some(alpha.id);
        open_project_picker(&mut app);
        assert_eq!(app.overlay, Overlay::Projects);
        assert_eq!(app.project_selection, 0);

        reset_new_thread(&mut app, None);
        assert_eq!(app.new_thread.project, 0);
    }

    #[test]
    fn reset_new_thread_applies_orchestrator_agent_defaults() {
        fn provider(id: &str, modes: Vec<RuntimeMode>) -> rucher_protocol::ProviderInfo {
            rucher_protocol::ProviderInfo {
                id: id.to_owned(),
                name: id.to_owned(),
                available: true,
                detail: None,
                capabilities: rucher_protocol::ProviderCapabilities {
                    models: vec![rucher_protocol::ModelInfo::new(
                        format!("{id}-model"),
                        format!("{id} model"),
                    )],
                    resume: false,
                    permission_modes: modes,
                    steering: false,
                    conversation_rollback: false,
                    subagents: false,
                },
            }
        }

        let mut app = App::new();
        app.providers = vec![
            provider("fake", vec![RuntimeMode::Auto]),
            provider(
                "codex",
                vec![RuntimeMode::ReadOnly, RuntimeMode::AutoAcceptEdits],
            ),
        ];
        app.agents = vec![
            rucher_protocol::AgentInfo {
                id: "plain".to_owned(),
                name: "Plain".to_owned(),
                description: String::new(),
                provider_id: None,
                model_id: None,
                model_variant: None,
                runtime_mode: None,
                delegates: false,
            },
            rucher_protocol::AgentInfo {
                id: ORCHESTRATOR_AGENT_ID.to_owned(),
                name: "Orchestrator".to_owned(),
                description: "Agent de base".to_owned(),
                provider_id: Some("codex".to_owned()),
                model_id: None,
                model_variant: None,
                runtime_mode: Some(RuntimeMode::ReadOnly),
                delegates: true,
            },
        ];

        reset_new_thread(&mut app, None);
        assert_eq!(app.new_thread.agent, 1);
        assert_eq!(app.new_thread.provider, 1);
        assert_eq!(app.new_thread.runtime_mode, RuntimeMode::ReadOnly);
        assert_eq!(app.new_thread.model, 0);
        assert_eq!(app.new_thread.variant, 0);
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
