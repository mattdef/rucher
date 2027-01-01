use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use rucher_client::Client;
use rucher_protocol::{
    ActivityEntry, ActivityListResult, AgentConfigUpdate, AgentInfo, AgentListResult,
    AvailableCommandsUpdated, ConfigSnapshot, ConfigUpdateParams, DiffScope, DiffSummary,
    ExportFormat, FileContent, FileEntry, FollowUpMode, FsDeleteParams, FsListParams, FsListResult,
    FsMkdirParams, FsMoveParams, FsReadParams, FsRenameParams, FsSearchParams, FsSearchResult,
    FsWriteParams, MessageAttachment, MessageRole, Method, ModelInfo, Notification,
    NotificationMethod, ORCHESTRATOR_AGENT_ID, PermissionDecision, PermissionRequest,
    PermissionResolved, PermissionRespondParams, PlanUpdated, Project, ProjectId,
    ProviderConfigUpdate, ProviderInfo, ProviderListResult, ProviderModelsResult, QueueUpdated,
    RucherError, RunCompleted, RunDelta, RunStarted, RuntimeMode, SendMode, SettingsResult,
    SettingsUpdateParams, SubagentUpdated, TerminalCreateParams, TerminalExited, TerminalInfo,
    TerminalInputParams, TerminalListParams, TerminalListResult, TerminalOutput,
    ThreadCreateParams, ThreadDetail, ThreadDiffParams, ThreadExportParams, ThreadExportResult,
    ThreadForkParams, ThreadId, ThreadListParams, ThreadListResult, ThreadOrganizeParams,
    ThreadQueueEditParams, ThreadQueueResult, ThreadQueueRunParams, ThreadRewindParams,
    ThreadSearchParams, ThreadSearchResult, ThreadSendParams, ThreadSummary, ThreadUpdateParams,
};
use serde_json::{Value, json};

use crate::commands::palette_items;
use crate::keymap::{Action, is_text_input};
use crate::state::{
    App, BackgroundFetch, CatalogFetch, CatalogTarget, ConfirmAction, ConfirmState, DiffReload,
    FileNav, FilePromptAction, FilePromptState, Focus, LayoutState, MessageActionsState, Overlay,
    PaletteItemKind, PaletteMode, Panel, PendingNewThread, ReviewCommentState, ThreadSettingsState,
    UndoAction, next_diff_scope,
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
pub(crate) use loaders::apply_background_fetch;
pub use loaders::load_settings;
pub use modes::{cycle_runtime_mode, cycle_runtime_mode_in, runtime_mode_label};
pub use mouse::handle_mouse;
#[cfg(test)]
pub use mouse::{
    MouseRegion, PanelMouseAction, apply_panel_target, handle_panel_scroll, mouse_region,
    scroll_diff_by, scroll_files_by, scroll_transcript_by,
};
pub use setup::open_setup_if_first_run;

use catalog::{apply_catalog, apply_new_thread_catalog, request_catalog};
use composer::{execute_command, handle_composer_key, load_mention_files};
use keys::handle_key;
use loaders::{
    adopt_project_threads, create_terminal, load_activity, load_diff, load_diff_for, load_files,
    load_terminals, load_thread, open_file, open_thread_in_project, save_file, save_settings,
    select_thread, spawn_load_thread, switch_project,
};
#[cfg(test)]
use new_thread::reset_new_thread;
use new_thread::{
    apply_added_project, apply_new_thread_agent_overrides, create_new_thread_direct,
    create_new_thread_direct_for_project, cycle_thread_agent, open_new_thread,
    open_new_thread_form, open_new_thread_form_with_project, open_new_thread_with_project,
    open_project_picker, open_thread_settings, submit_new_thread,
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

/// Sérialise des paramètres RPC ; l'échec est rapporté à l'appelant plutôt
/// que masqué en `None` silencieux (un appel sans paramètres ne doit jamais
/// partir à la place d'un appel dont la sérialisation a échoué).
pub(super) fn params_value<T: serde::Serialize>(value: &T) -> Result<Value, RucherError> {
    serde_json::to_value(value)
        .map_err(|err| RucherError::msg(format!("sérialisation des paramètres RPC: {err}")))
}

/// Sérialise `value` pour un appel RPC ; en cas d'échec, affiche l'erreur
/// dans l'UI (`app.error`) et retourne `Err` sans envoyer la requête.
pub(super) async fn call_with_params<T: serde::Serialize>(
    app: &mut App,
    client: &Client,
    method: Method,
    params: &T,
) -> Result<Value, RucherError> {
    let value = match params_value(params) {
        Ok(value) => value,
        Err(err) => {
            app.error(format!("Paramètres invalides: {err}"));
            return Err(err);
        }
    };
    client
        .call(method, Some(value))
        .await
        .map_err(RucherError::from)
}

pub async fn fetch_json<T: serde::de::DeserializeOwned>(
    client: &Client,
    method: Method,
    params: Option<Value>,
) -> Result<T, RucherError> {
    let value = client.call(method, params).await?;
    serde_json::from_value(value).map_err(RucherError::from)
}

pub(super) async fn fetch_project_threads(
    client: &Client,
    project_id: Option<ProjectId>,
) -> Result<Vec<ThreadSummary>, RucherError> {
    let params = ThreadListParams {
        project_id,
        include_archived: true,
    };
    let result: ThreadListResult =
        fetch_json(client, Method::ThreadList, Some(params_value(&params)?)).await?;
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
    RucherError,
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
    match call_with_params(app, client, Method::ProjectAdd, &params).await {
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

/// Applique les préférences `[notifications]` d'un `ConfigSnapshot` (déjà
/// résolus par le serveur via `config.get`) à l'état TUI, surcharge
/// `RUCHER_TUI_DESKTOP` incluse.
pub(crate) fn apply_notifications_snapshot(app: &mut App, snapshot: &ConfigSnapshot) {
    app.notifications =
        crate::notify::NotificationPrefs::from_config_with_env_override(&snapshot.notifications);
}

/// Charge les préférences de notification via `config.get` et les applique
/// à l'état TUI. En cas d'échec, les préférences courantes (repli
/// `notify::load()` au démarrage) sont conservées.
pub async fn load_notifications(app: &mut App, client: &Client) {
    if let Ok(snapshot) =
        fetch_json::<ConfigSnapshot>(client, Method::ConfigGet, Some(json!({}))).await
    {
        apply_notifications_snapshot(app, &snapshot);
    }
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
            if let Some(thread_id) = app.selected_thread().map(|thread| thread.id) {
                load_thread(app, client, thread_id).await;
            } else {
                app.selected = 0;
                app.detail = None;
                app.plan.clear();
                app.provider_commands.clear();
                app.queue_state.turns.clear();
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
        && let Some(thread_id) = app.selected_thread().map(|thread| thread.id)
        && app.terminals.desired.0 >= 20
        && app.terminals.desired.1 >= 5
    {
        let desired = (
            terminal_id.clone(),
            app.terminals.desired.0,
            app.terminals.desired.1,
        );
        if app.terminals.sent.as_ref() != Some(&desired) {
            let params = rucher_protocol::TerminalResizeParams {
                thread_id,
                terminal_id,
                cols: app.terminals.desired.0,
                rows: app.terminals.desired.1,
            };
            if call_with_params(app, client, Method::TerminalResize, &params)
                .await
                .is_ok()
            {
                app.terminals.sent = Some(desired);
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

/// Harnais de test partagé par les tests des sous-modules `effects` :
/// serveur WebSocket factice répondant aux appels JSON-RPC du client réel,
/// enregistrement des requêtes reçues et constructeurs de fixtures.
#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::{Arc, Mutex};

    use futures_util::{SinkExt, StreamExt};
    use rucher_protocol::RunId;
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message;

    use super::*;

    /// Réponse factice à une méthode RPC : `Ok(result_json)` ou `Err(message)`
    /// (erreur JSON-RPC).
    pub(crate) type MockHandler = Arc<dyn Fn(&str, &Value) -> Result<Value, String> + Send + Sync>;

    pub(crate) struct MockServer {
        requests: Arc<Mutex<Vec<(String, Value)>>>,
        _task: tokio::task::JoinHandle<()>,
    }

    impl MockServer {
        /// Toutes les requêtes reçues, dans l'ordre d'arrivée.
        pub(crate) fn requests(&self) -> Vec<(String, Value)> {
            self.requests.lock().unwrap().clone()
        }

        pub(crate) fn count(&self, method: &str) -> usize {
            self.requests
                .lock()
                .unwrap()
                .iter()
                .filter(|(name, _)| name == method)
                .count()
        }

        /// Paramètres de la dernière requête reçue pour `method`.
        pub(crate) fn last_params(&self, method: &str) -> Option<Value> {
            self.requests
                .lock()
                .unwrap()
                .iter()
                .rev()
                .find(|(name, _)| name == method)
                .map(|(_, params)| params.clone())
        }
    }

    /// Lance le serveur factice et connecte un vrai `Client` dessus.
    pub(crate) async fn start_mock(handler: MockHandler) -> (Client, MockServer) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let requests: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let handler = Arc::clone(&handler);
                let recorded = Arc::clone(&recorded);
                tokio::spawn(async move {
                    let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                        return;
                    };
                    while let Some(Ok(Message::Text(text))) = ws.next().await {
                        let Ok(request) = serde_json::from_str::<Value>(&text) else {
                            continue;
                        };
                        let method = request
                            .get("method")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let params = request.get("params").cloned().unwrap_or(Value::Null);
                        recorded
                            .lock()
                            .unwrap()
                            .push((method.clone(), params.clone()));
                        let id = request.get("id").cloned().unwrap_or(Value::Null);
                        let frame = match handler(&method, &params) {
                            Ok(result) => json!({
                                "jsonrpc": "2.0", "id": id, "result": result,
                            }),
                            Err(message) => json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": { "code": -32000, "message": message },
                            }),
                        };
                        if ws
                            .send(Message::Text(frame.to_string().into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                });
            }
        });
        let client = Client::connect(&addr, "jeton-de-test").await.unwrap();
        (
            client,
            MockServer {
                requests,
                _task: task,
            },
        )
    }

    pub(crate) fn project(name: &str, is_git: bool) -> Project {
        Project {
            id: ProjectId::new(),
            name: name.to_owned(),
            path: format!("D:\\projets\\{name}"),
            created_at: 0,
            is_git,
        }
    }

    pub(crate) fn summary(project_id: ProjectId, title: &str) -> ThreadSummary {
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

    pub(crate) fn detail_for(summary: &ThreadSummary) -> ThreadDetail {
        ThreadDetail {
            summary: summary.clone(),
            messages: Vec::new(),
            runs: Vec::new(),
            pending_permissions: Vec::new(),
            checkpoints: Vec::new(),
            queue: Vec::new(),
            subagents: Vec::new(),
            plan: Vec::new(),
            available_commands: Vec::new(),
        }
    }

    pub(crate) fn run_for(
        thread_id: ThreadId,
        status: rucher_protocol::RunStatus,
    ) -> rucher_protocol::Run {
        rucher_protocol::Run {
            id: RunId::new(),
            thread_id,
            status,
            error: None,
            usage: None,
            diff_stats: None,
            created_at: 0,
            started_at: None,
            finished_at: None,
        }
    }

    pub(crate) fn message(
        thread_id: ThreadId,
        role: rucher_protocol::MessageRole,
        content: &str,
    ) -> rucher_protocol::Message {
        rucher_protocol::Message {
            id: rucher_protocol::MessageId::new(),
            thread_id,
            run_id: None,
            role,
            content: content.to_owned(),
            usage: None,
            attachments: Vec::new(),
            created_at: 0,
        }
    }

    pub(crate) fn queued_turn(thread_id: ThreadId, content: &str) -> rucher_protocol::QueuedTurn {
        rucher_protocol::QueuedTurn {
            run: run_for(thread_id, rucher_protocol::RunStatus::Queued),
            message: message(thread_id, rucher_protocol::MessageRole::User, content),
        }
    }

    pub(crate) fn activity_entry(
        thread_id: ThreadId,
        kind: rucher_protocol::ActivityKind,
        message: &str,
    ) -> ActivityEntry {
        ActivityEntry {
            id: 1,
            thread_id: Some(thread_id),
            run_id: None,
            kind,
            message: message.to_owned(),
            created_at: 0,
        }
    }

    pub(crate) fn provider(id: &str, available: bool) -> rucher_protocol::ProviderInfo {
        rucher_protocol::ProviderInfo {
            id: id.to_owned(),
            name: id.to_owned(),
            available,
            detail: None,
            capabilities: rucher_protocol::ProviderCapabilities {
                models: vec![rucher_protocol::ModelInfo::new(
                    format!("{id}-fast"),
                    format!("{id} Fast"),
                )],
                resume: true,
                permission_modes: vec![RuntimeMode::Auto],
                steering: true,
                conversation_rollback: true,
                subagents: true,
            },
        }
    }

    pub(crate) fn permission_for(thread_id: ThreadId) -> PermissionRequest {
        PermissionRequest {
            id: rucher_protocol::PermissionId::new(),
            thread_id,
            run_id: RunId::new(),
            tool: "edit_file".to_owned(),
            detail: "src/lib.rs".to_owned(),
            risk: None,
            created_at: 0,
        }
    }

    /// `App` minimale : projet courant `alpha`, deux threads, le premier
    /// sélectionné et chargé.
    pub(crate) fn app_with_threads() -> (App, Project, ThreadSummary, ThreadSummary) {
        let alpha = project("alpha", true);
        let first = summary(alpha.id, "Premier");
        let second = summary(alpha.id, "Second");
        let mut app = App::new();
        app.projects = vec![alpha.clone()];
        app.current_project_id = Some(alpha.id);
        app.threads = vec![first.clone(), second.clone()];
        app.selected = 0;
        app.detail = Some(detail_for(&first));
        (app, alpha, first, second)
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
                result: Err(RucherError::msg("provider.models: boom")),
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
                result: Err(RucherError::msg("répertoire du projet introuvable")),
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
    fn apply_notifications_snapshot_updates_prefs() {
        let mut app = App::new();
        let snapshot = ConfigSnapshot {
            path: "config.toml".to_owned(),
            exists: true,
            parse_error: None,
            providers: Vec::new(),
            agents: Vec::new(),
            notifications: rucher_protocol::NotificationsConfig {
                desktop: false,
                long_run_seconds: 9,
                notify_permission: false,
                ..rucher_protocol::NotificationsConfig::default()
            },
        };
        apply_notifications_snapshot(&mut app, &snapshot);
        assert_eq!(app.notifications.long_run_seconds, 9);
        assert!(!app.notifications.notify_permission);
        // `desktop` suit le snapshot, sauf surcharge `RUCHER_TUI_DESKTOP`
        // éventuelle de l'environnement de test : vérifié via la conversion.
        let expected = crate::notify::NotificationPrefs::from_config_with_env_override(
            &snapshot.notifications,
        );
        assert_eq!(app.notifications, expected);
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
    fn params_value_reports_serialization_failures() {
        struct Unserializable;
        impl serde::Serialize for Unserializable {
            fn serialize<S: serde::Serializer>(&self, _serializer: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("boom sérialisation"))
            }
        }
        let err = params_value(&Unserializable).unwrap_err();
        assert!(err.to_string().contains("boom sérialisation"), "{err}");
        assert!(params_value(&json!({ "ok": true })).is_ok());
    }

    #[test]
    fn activity_list_params_are_bounded_to_500() {
        let thread_id = ThreadId::new();
        let value = loaders::activity_list_params(thread_id).unwrap();
        assert_eq!(value["limit"], 500);
        assert_eq!(value["threadId"], json!(thread_id));
    }

    fn detail_for(thread: &ThreadSummary, title: &str) -> ThreadDetail {
        ThreadDetail {
            summary: ThreadSummary {
                title: title.to_owned(),
                ..thread.clone()
            },
            messages: Vec::new(),
            runs: Vec::new(),
            pending_permissions: Vec::new(),
            checkpoints: Vec::new(),
            queue: Vec::new(),
            subagents: Vec::new(),
            plan: Vec::new(),
            available_commands: Vec::new(),
        }
    }

    #[test]
    fn background_fetch_applies_only_current_sequences() {
        use rucher_protocol::ActivityKind;

        let project_id = ProjectId::new();
        let selected = summary(project_id, "Sélectionné");
        let other = summary(project_id, "Autre");
        let mut app = App::new();
        app.threads = vec![selected.clone()];
        app.selected = 0;
        app.detail = Some(detail_for(&other, "Autre détail"));
        app.thread_fetch_seq = 5;
        app.activity_fetch_seq = 2;
        let activity_entry = ActivityEntry {
            id: 7,
            thread_id: Some(selected.id),
            run_id: None,
            kind: ActivityKind::Tool,
            message: "activité fraîche".to_owned(),
            created_at: 1,
        };

        // Réponse de thread périmée (séquence plus ancienne) : ignorée.
        loaders::apply_background_fetch(
            &mut app,
            BackgroundFetch::Thread {
                seq: 4,
                activity_seq: 2,
                thread_id: selected.id,
                detail: Box::new(Ok(detail_for(&selected, "Titre périmé"))),
                activity: Some(Ok(vec![activity_entry.clone()])),
            },
        );
        assert_eq!(app.detail.as_ref().unwrap().summary.title, "Autre détail");

        // Réponse courante : détail remplacé et activité appliquée (le
        // thread chargé diffère du détail précédent).
        loaders::apply_background_fetch(
            &mut app,
            BackgroundFetch::Thread {
                seq: 5,
                activity_seq: 2,
                thread_id: selected.id,
                detail: Box::new(Ok(detail_for(&selected, "Titre frais"))),
                activity: Some(Ok(vec![activity_entry.clone()])),
            },
        );
        assert_eq!(app.detail.as_ref().unwrap().summary.title, "Titre frais");
        assert_eq!(app.activity.entries.len(), 1);
        assert_eq!(app.activity.entries[0].message, "activité fraîche");

        // Activité asynchrone périmée puis courante.
        loaders::apply_background_fetch(
            &mut app,
            BackgroundFetch::Activity {
                seq: 1,
                thread_id: selected.id,
                entries: Ok(vec![ActivityEntry {
                    message: "activité périmée".to_owned(),
                    ..activity_entry.clone()
                }]),
            },
        );
        assert_eq!(app.activity.entries[0].message, "activité fraîche");
        loaders::apply_background_fetch(
            &mut app,
            BackgroundFetch::Activity {
                seq: 2,
                thread_id: selected.id,
                entries: Ok(vec![ActivityEntry {
                    message: "activité récente".to_owned(),
                    ..activity_entry
                }]),
            },
        );
        assert_eq!(app.activity.entries[0].message, "activité récente");

        // Réponse pour un thread qui n'est plus sélectionné : ignorée même
        // avec la séquence courante.
        loaders::apply_background_fetch(
            &mut app,
            BackgroundFetch::Thread {
                seq: 5,
                activity_seq: 2,
                thread_id: other.id,
                detail: Box::new(Ok(detail_for(&other, "Autre titre"))),
                activity: None,
            },
        );
        assert_eq!(app.detail.as_ref().unwrap().summary.title, "Titre frais");
    }

    #[test]
    fn terminal_exited_frees_parser_and_marks_terminal_dead() {
        let project_id = ProjectId::new();
        let thread = summary(project_id, "Thread terminal");
        let thread_id = thread.id;
        let mut app = App::new();
        app.threads = vec![thread];
        app.selected = 0;
        app.terminals.terminals = vec![TerminalInfo {
            id: "term-1".to_owned(),
            thread_id,
            title: "shell".to_owned(),
            cols: 80,
            rows: 24,
            alive: true,
        }];
        let mut parser = vt100::Parser::new(
            std::num::NonZeroU16::new(24).unwrap(),
            std::num::NonZeroU16::new(80).unwrap(),
            2000,
        );
        parser.process(b"sortie du terminal");
        app.terminals.parsers.insert("term-1".to_owned(), parser);
        assert!(app.terminals.parsers.contains_key("term-1"));

        notifications::on_terminal_exited(
            &mut app,
            &TerminalExited {
                thread_id,
                terminal_id: "term-1".to_owned(),
                code: Some(0),
            },
        );
        assert!(!app.terminals.parsers.contains_key("term-1"));
        assert_eq!(app.terminals.terminals.len(), 1);
        assert!(!app.terminals.terminals[0].alive);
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
