//! Adaptateur Codex app-server : JSON-RPC 2.0 sur stdio de `codex app-server`.

pub mod wire;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rucher_protocol::{
    ModelInfo, PermissionDecision, ProviderCapabilities, ProviderInfo, RuntimeMode,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::binary::{ResolvedCommand, resolve_codex_command};
use crate::error::ProviderError;
use crate::jsonrpc_stdio::{Incoming, JsonRpcError, RpcClient, RpcConnection, spawn_jsonrpc};
use crate::registry::ProviderConfig;
use crate::supervise::{ChildPipes, SupervisedChild};
use crate::traits::{
    Provider, ProviderEvent, ProviderFuture, ProviderSession, StartSessionParams, TurnPrompt,
};

const AUTO_REFRESH_TTL: Duration = Duration::from_secs(5);
const CATALOG_TTL: Duration = Duration::from_secs(60);
const CATALOG_PROBE_TIMEOUT: Duration = Duration::from_secs(30);

struct CodexCache {
    resolved: Option<ResolvedCommand>,
    detail: String,
    last_attempt: Instant,
}

#[derive(Default)]
struct CatalogCache {
    fetched_at: Option<Instant>,
    models: Vec<ModelInfo>,
}

fn codex_info(available: bool, detail: Option<String>) -> ProviderInfo {
    ProviderInfo {
        id: "codex".to_owned(),
        name: "Codex app-server".to_owned(),
        available,
        detail,
        capabilities: ProviderCapabilities {
            models: vec![ModelInfo::new("codex-default", "Codex (défaut)").with_images(true)],
            resume: true,
            permission_modes: vec![
                RuntimeMode::ReadOnly,
                RuntimeMode::Auto,
                RuntimeMode::FullAccess,
            ],
            steering: false,
            conversation_rollback: true,
            subagents: true,
        },
    }
}

async fn spawn_codex_process(
    program: &str,
    args: &[String],
    cwd: &Path,
    events: &mpsc::UnboundedSender<ProviderEvent>,
) -> Result<(SupervisedChild, ChildPipes), ProviderError> {
    let (stderr_tx, mut stderr_rx) = mpsc::unbounded_channel::<String>();
    let (supervisor, pipes) =
        SupervisedChild::spawn_with_stderr_sink(program, args, Some(cwd), Some(stderr_tx)).await?;
    let stderr_events = events.clone();
    tokio::spawn(async move {
        while let Some(line) = stderr_rx.recv().await {
            let _ = stderr_events.send(ProviderEvent::Stderr(line));
        }
    });
    Ok((supervisor, pipes))
}

fn update_cache(
    cache: &Mutex<CodexCache>,
    result: Result<ResolvedCommand, String>,
) -> Result<ResolvedCommand, String> {
    let mut guard = crate::lock_mutex(cache);
    guard.last_attempt = Instant::now();
    match &result {
        Ok(resolved) => {
            guard.resolved = Some(resolved.clone());
            guard.detail = format!("source: {}", resolved.source);
        }
        Err(err) => {
            guard.resolved = None;
            guard.detail = err.clone();
        }
    }
    result
}

/// Provider Codex app-server (`codex app-server` par défaut).
///
/// En mode `auto` (aucune `command` configurée), résout dynamiquement le binaire :
/// `PATH` → alias `WindowsApps` → package Store `OpenAI.Codex` (version la plus
/// récente) → bundles macOS. Le cache est revalidé si le chemin disparaît.
pub struct CodexProvider {
    configured: Option<String>,
    args: Vec<String>,
    cache: Arc<Mutex<CodexCache>>,
    catalog: Arc<tokio::sync::Mutex<CatalogCache>>,
}

impl CodexProvider {
    /// Provider avec une commande explicite (chemin ou nom résolu dans `PATH`).
    pub fn new(command: impl Into<String>, mut args: Vec<String>) -> Self {
        let command = command.into();
        if args.is_empty() {
            args.push("app-server".to_owned());
        }
        let configured = (!command.trim().is_empty()).then_some(command);
        Self::with_configuration(configured, args)
    }

    /// Provider avec auto-détection du binaire Codex.
    pub fn auto() -> Self {
        Self::with_configuration(None, vec!["app-server".to_owned()])
    }

    fn with_configuration(configured: Option<String>, args: Vec<String>) -> Self {
        let cache = Arc::new(Mutex::new(CodexCache {
            resolved: None,
            detail: String::new(),
            last_attempt: Instant::now(),
        }));
        let initial = resolve_codex_command(configured.as_deref());
        let _ = update_cache(&cache, initial);
        Self {
            configured,
            args,
            cache,
            catalog: Arc::new(tokio::sync::Mutex::new(CatalogCache::default())),
        }
    }

    /// Construit depuis `[providers.codex]` ; `command` absent ou `"auto"` →
    /// auto-détection, sinon commande explicite.
    pub fn from_config(config: &ProviderConfig) -> Self {
        let configured = config
            .command
            .as_deref()
            .map(str::trim)
            .filter(|command| !command.is_empty() && !command.eq_ignore_ascii_case("auto"))
            .map(str::to_owned);
        let mut args = config.args.clone();
        if args.is_empty() {
            args.push("app-server".to_owned());
        }
        Self::with_configuration(configured, args)
    }

    /// Commande configurée (`"auto"` si auto-détection) et arguments.
    pub fn command_line(&self) -> (&str, &[String]) {
        (self.configured.as_deref().unwrap_or("auto"), &self.args)
    }

    /// Provenance du binaire résolu (`config`, `path`, `windows-alias`,
    /// `windows-store`, `macos-app`).
    pub fn resolution_source(&self) -> Option<&'static str> {
        self.refresh_if_needed();
        crate::lock_mutex(&self.cache)
            .resolved
            .as_ref()
            .map(|resolved| resolved.source)
    }

    fn refresh_if_needed(&self) {
        let needs = {
            let guard = crate::lock_mutex(&self.cache);
            match &guard.resolved {
                Some(resolved) => !Path::new(&resolved.program).is_file(),
                None => guard.last_attempt.elapsed() >= AUTO_REFRESH_TTL,
            }
        };
        if !needs {
            return;
        }
        let result = resolve_codex_command(self.configured.as_deref());
        let _ = update_cache(&self.cache, result);
    }

    /// Interroge `windowsSandbox/readiness` (Windows uniquement ; `None` ailleurs).
    ///
    /// Utilisé par `rucher doctor` pour signaler un sandbox Codex non configuré
    /// avant qu'un thread en mode `Auto` n'échoue.
    pub async fn probe_windows_sandbox_readiness(&self) -> Result<Option<String>, ProviderError> {
        #[cfg(not(windows))]
        {
            let _ = self;
            Ok(None)
        }
        #[cfg(windows)]
        {
            let resolved = update_cache(
                &self.cache,
                resolve_codex_command(self.configured.as_deref()),
            )
            .map_err(ProviderError::Unavailable)?;
            let (supervisor, pipes) =
                SupervisedChild::spawn(&resolved.program, &self.args, None).await?;
            let RpcConnection {
                client,
                incoming: _incoming,
            } = spawn_jsonrpc(pipes.stdout, pipes.stdin);
            let result = async {
                client
                    .request(wire::INITIALIZE, wire::initialize_params())
                    .await
                    .map_err(|err| rpc_error("initialize", err))?;
                let _ = client.notify(wire::INITIALIZED, json!({}));
                let readiness = client
                    .request(wire::WINDOWS_SANDBOX_READINESS, json!({}))
                    .await
                    .map_err(|err| rpc_error("windowsSandbox/readiness", err))?;
                Ok(wire::windows_sandbox_readiness(&readiness).map(str::to_owned))
            }
            .await;
            drop(client);
            let _ = supervisor.shutdown(Duration::from_millis(300)).await;
            result
        }
    }
}

impl Provider for CodexProvider {
    fn info(&self) -> ProviderInfo {
        self.refresh_if_needed();
        let guard = crate::lock_mutex(&self.cache);
        codex_info(guard.resolved.is_some(), Some(guard.detail.clone()))
    }

    fn start_session(
        &self,
        params: StartSessionParams,
        events: mpsc::UnboundedSender<ProviderEvent>,
    ) -> ProviderFuture<'_, Result<Box<dyn ProviderSession>, ProviderError>> {
        let configured = self.configured.clone();
        let args = self.args.clone();
        let cache = Arc::clone(&self.cache);
        Box::pin(async move {
            // Résolution fraîche à chaque session : suit une mise à jour du package Store.
            let mut resolved = update_cache(&cache, resolve_codex_command(configured.as_deref()))
                .map_err(ProviderError::Unavailable)?;
            let cwd = params.cwd.clone();
            let spawn_result =
                spawn_codex_process(&resolved.program, &args, cwd.as_path(), &events).await;
            let (supervisor, pipes) = match spawn_result {
                Ok(pair) => pair,
                Err(first_error) => {
                    // Le binaire a pu être remplacé entre la résolution et le spawn.
                    let retry = update_cache(&cache, resolve_codex_command(configured.as_deref()));
                    match retry {
                        Ok(again) if again.program != resolved.program => {
                            resolved = again;
                            spawn_codex_process(&resolved.program, &args, cwd.as_path(), &events)
                                .await?
                        }
                        _ => return Err(first_error),
                    }
                }
            };
            let conn = spawn_jsonrpc(pipes.stdout, pipes.stdin);
            let session =
                CodexSession::connect_checked(conn, Some(supervisor), events, &params).await?;
            Ok(Box::new(session) as Box<dyn ProviderSession>)
        })
    }

    fn list_models(&self, cwd: &Path) -> ProviderFuture<'_, Result<Vec<ModelInfo>, ProviderError>> {
        let configured = self.configured.clone();
        let args = self.args.clone();
        let sentinel = self.info().capabilities.models;
        let cache = Arc::clone(&self.cache);
        let catalog = Arc::clone(&self.catalog);
        let cwd = cwd.to_path_buf();
        Box::pin(async move {
            let mut guard = catalog.lock().await;
            if guard
                .fetched_at
                .is_some_and(|at| at.elapsed() < CATALOG_TTL)
                && !guard.models.is_empty()
            {
                return Ok(guard.models.clone());
            }
            let resolved = update_cache(&cache, resolve_codex_command(configured.as_deref()))
                .map_err(ProviderError::Unavailable)?;
            let probed = match tokio::time::timeout(
                CATALOG_PROBE_TIMEOUT,
                probe_catalog(&resolved.program, &args, &cwd),
            )
            .await
            {
                Ok(result) => result?,
                Err(_) => {
                    return Err(ProviderError::Protocol(format!(
                        "catalogue Codex timeout après {}s",
                        CATALOG_PROBE_TIMEOUT.as_secs()
                    )));
                }
            };
            if probed.is_empty() {
                return Err(ProviderError::Protocol(
                    "aucun modèle exposé par le provider codex".to_owned(),
                ));
            }
            let mut models = sentinel;
            for model in probed {
                if !models.iter().any(|existing| existing.id == model.id) {
                    models.push(model);
                }
            }
            guard.fetched_at = Some(Instant::now());
            guard.models = models.clone();
            Ok(models)
        })
    }

    fn rollback_conversation(
        &self,
        _thread_id: rucher_protocol::ThreadId,
        resume_id: Option<String>,
        turns: usize,
    ) -> ProviderFuture<'_, Result<(), ProviderError>> {
        let configured = self.configured.clone();
        let args = self.args.clone();
        let cache = Arc::clone(&self.cache);
        Box::pin(async move {
            if turns == 0 {
                return Ok(());
            }
            let Some(thread_id) = resume_id.filter(|id| !id.trim().is_empty()) else {
                return Ok(());
            };
            let resolved = update_cache(&cache, resolve_codex_command(configured.as_deref()))
                .map_err(ProviderError::Unavailable)?;
            let (supervisor, pipes) =
                SupervisedChild::spawn(&resolved.program, &args, None).await?;
            let RpcConnection {
                client,
                incoming: _incoming,
            } = spawn_jsonrpc(pipes.stdout, pipes.stdin);
            let result = rollback_thread(&client, &thread_id, turns).await;
            drop(client);
            let _ = supervisor.shutdown(Duration::from_millis(300)).await;
            result
        })
    }
}

async fn rollback_thread(
    client: &RpcClient,
    thread_id: &str,
    turns: usize,
) -> Result<(), ProviderError> {
    client
        .request(wire::INITIALIZE, wire::initialize_params())
        .await
        .map_err(|err| rpc_error("initialize", err))?;
    let _ = client.notify(wire::INITIALIZED, json!({}));
    let limit = u32::try_from(turns).unwrap_or(u32::MAX).clamp(1, 100);
    let listed = client
        .request(
            wire::THREAD_TURNS_LIST,
            wire::thread_turns_list_params(thread_id, limit),
        )
        .await;
    let response = match listed {
        Ok(response) => response,
        Err(err) => {
            let message = err.to_string();
            if message.contains("not materialized") || message.contains("no rollout found") {
                return Ok(());
            }
            return Err(rpc_error("thread/turns/list", err));
        }
    };
    let turn_ids = wire::parse_turn_ids(&response);
    if turn_ids.is_empty() {
        return Ok(());
    }
    let index = turns.saturating_sub(1).min(turn_ids.len() - 1);
    let before_turn_id = &turn_ids[index];
    client
        .request(
            wire::THREAD_REVERT,
            wire::thread_revert_params(thread_id, before_turn_id),
        )
        .await
        .map_err(|err| rpc_error("thread/revert", err))?;
    Ok(())
}

struct CodexState {
    thread_id: String,
    turn_id: Option<String>,
    cancelled: bool,
    turn_active: bool,
    pending_permissions: HashMap<String, Value>,
}

/// Session Codex app-server active (un thread Codex par run, reprise via `resume_id`).
pub struct CodexSession {
    client: RpcClient,
    events: mpsc::UnboundedSender<ProviderEvent>,
    state: Arc<Mutex<CodexState>>,
    resume_id: String,
    supervisor: tokio::sync::Mutex<Option<SupervisedChild>>,
    event_task: tokio::sync::Mutex<Option<JoinHandle<()>>>,
}

impl CodexSession {
    #[cfg(test)]
    async fn connect(
        conn: RpcConnection,
        supervisor: Option<SupervisedChild>,
        events: mpsc::UnboundedSender<ProviderEvent>,
        params: &StartSessionParams,
    ) -> Result<Self, ProviderError> {
        Self::connect_inner(conn, supervisor, events, params, false).await
    }

    async fn connect_checked(
        conn: RpcConnection,
        supervisor: Option<SupervisedChild>,
        events: mpsc::UnboundedSender<ProviderEvent>,
        params: &StartSessionParams,
    ) -> Result<Self, ProviderError> {
        Self::connect_inner(conn, supervisor, events, params, cfg!(windows)).await
    }

    async fn connect_inner(
        conn: RpcConnection,
        supervisor: Option<SupervisedChild>,
        events: mpsc::UnboundedSender<ProviderEvent>,
        params: &StartSessionParams,
        check_windows_sandbox: bool,
    ) -> Result<Self, ProviderError> {
        let RpcConnection { client, incoming } = conn;
        let cwd = params.cwd.to_string_lossy().into_owned();

        client
            .request(wire::INITIALIZE, wire::initialize_params())
            .await
            .map_err(|err| rpc_error("initialize", err))?;
        let _ = client.notify(wire::INITIALIZED, serde_json::json!({}));

        if check_windows_sandbox
            && matches!(
                params.runtime_mode,
                RuntimeMode::Auto | RuntimeMode::AutoAcceptEdits
            )
        {
            let readiness = client
                .request(wire::WINDOWS_SANDBOX_READINESS, json!({}))
                .await
                .map_err(|err| rpc_error("windowsSandbox/readiness", err))?;
            let status = wire::windows_sandbox_readiness(&readiness).unwrap_or("unknown");
            if status != "ready" {
                return Err(ProviderError::Unavailable(
                    wire::windows_sandbox_unavailable_message(status),
                ));
            }
        }

        let thread_id = if let Some(resume_id) = params.resume_id.clone() {
            let result = client
                .request(
                    wire::THREAD_RESUME,
                    wire::thread_resume_params(
                        &resume_id,
                        &cwd,
                        &params.model_id,
                        params.model_variant.as_deref(),
                        params.runtime_mode,
                    ),
                )
                .await
                .map_err(|err| rpc_error("thread/resume", err))?;
            wire::extract_thread_id(&result).unwrap_or(resume_id)
        } else {
            let result = client
                .request(
                    wire::THREAD_START,
                    wire::thread_start_params(
                        &cwd,
                        &params.model_id,
                        params.model_variant.as_deref(),
                        params.runtime_mode,
                    ),
                )
                .await
                .map_err(|err| rpc_error("thread/start", err))?;
            wire::extract_thread_id(&result).ok_or_else(|| {
                ProviderError::Protocol("Codex thread/start sans identifiant de thread".to_owned())
            })?
        };

        let state = Arc::new(Mutex::new(CodexState {
            thread_id: thread_id.clone(),
            turn_id: None,
            cancelled: false,
            turn_active: false,
            pending_permissions: HashMap::new(),
        }));
        let task_state = Arc::clone(&state);
        let task_client = client.clone();
        let task_events = events.clone();
        let handle = tokio::spawn(async move {
            codex_event_loop(incoming, task_client, task_events, task_state).await;
        });

        Ok(Self {
            client,
            events,
            state,
            resume_id: thread_id,
            supervisor: tokio::sync::Mutex::new(supervisor),
            event_task: tokio::sync::Mutex::new(Some(handle)),
        })
    }
}

impl ProviderSession for CodexSession {
    fn resume_id(&self) -> Option<String> {
        Some(self.resume_id.clone())
    }

    fn send_turn(&self, prompt: TurnPrompt) -> ProviderFuture<'_, Result<(), ProviderError>> {
        let client = self.client.clone();
        let events = self.events.clone();
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            let thread_id = {
                let mut guard = crate::lock_mutex(&state);
                if guard.cancelled {
                    return Err(ProviderError::SessionClosed);
                }
                if guard.turn_active {
                    return Err(ProviderError::Protocol("tour Codex déjà actif".to_owned()));
                }
                guard.turn_active = true;
                guard.thread_id.clone()
            };
            let task_state = Arc::clone(&state);
            tokio::spawn(async move {
                // Le tour est l'opération longue : pas de délai client.
                let result = client
                    .request_unbounded(
                        wire::TURN_START,
                        wire::turn_start_params(&thread_id, &prompt),
                    )
                    .await;
                match result {
                    Ok(value) => {
                        if let Some(turn_id) = wire::extract_turn_id(&value) {
                            let mut guard = crate::lock_mutex(&task_state);
                            if guard.turn_id.is_none() {
                                guard.turn_id = Some(turn_id);
                            }
                        }
                    }
                    Err(err) => {
                        let cancelled = {
                            let mut guard = crate::lock_mutex(&task_state);
                            guard.turn_active = false;
                            guard.cancelled
                        };
                        if !cancelled {
                            let _ = events.send(ProviderEvent::TurnFailed {
                                message: format!("Codex turn/start failed: {err}"),
                            });
                        }
                    }
                }
            });
            Ok(())
        })
    }

    fn respond_permission(
        &self,
        request_id: &str,
        decision: PermissionDecision,
    ) -> ProviderFuture<'_, Result<(), ProviderError>> {
        let client = self.client.clone();
        let state = Arc::clone(&self.state);
        let request_id = request_id.to_owned();
        Box::pin(async move {
            let rpc_id = crate::lock_mutex(&state)
                .pending_permissions
                .remove(&request_id)
                .ok_or_else(|| ProviderError::UnknownPermission(request_id.clone()))?;
            client
                .respond(rpc_id, wire::approval_response(decision))
                .map_err(|err| rpc_error("respond_permission", err))
        })
    }

    fn cancel(&self) -> ProviderFuture<'_, Result<(), ProviderError>> {
        let client = self.client.clone();
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            let (thread_id, turn_id) = {
                let mut guard = crate::lock_mutex(&state);
                if guard.cancelled {
                    return Ok(());
                }
                guard.cancelled = true;
                guard.pending_permissions.clear();
                (guard.thread_id.clone(), guard.turn_id.clone())
            };
            let params = wire::turn_interrupt_params(&thread_id, turn_id.as_deref());
            let _ = client
                .request_timeout(wire::TURN_INTERRUPT, params, Duration::from_secs(2))
                .await;
            Ok(())
        })
    }

    fn shutdown(&self) -> ProviderFuture<'_, Result<(), ProviderError>> {
        Box::pin(async move {
            {
                let mut guard = crate::lock_mutex(&self.state);
                guard.cancelled = true;
                guard.pending_permissions.clear();
            }
            if let Some(handle) = self.event_task.lock().await.take() {
                handle.abort();
            }
            if let Some(supervisor) = self.supervisor.lock().await.take() {
                let _ = supervisor.shutdown(Duration::from_secs(2)).await;
            }
            Ok(())
        })
    }
}

async fn probe_catalog(
    program: &str,
    args: &[String],
    cwd: &Path,
) -> Result<Vec<ModelInfo>, ProviderError> {
    let (supervisor, pipes) = SupervisedChild::spawn(program, args, Some(cwd)).await?;
    let RpcConnection {
        client,
        incoming: _incoming,
    } = spawn_jsonrpc(pipes.stdout, pipes.stdin);
    let result = probe_catalog_session(&client).await;
    drop(client);
    let _ = supervisor.shutdown(Duration::from_millis(300)).await;
    result
}

/// Initialise Codex app-server et parcourt `model/list` (pagination incluse).
async fn probe_catalog_session(client: &RpcClient) -> Result<Vec<ModelInfo>, ProviderError> {
    client
        .request(wire::INITIALIZE, wire::initialize_params())
        .await
        .map_err(|err| rpc_error("initialize", err))?;
    let _ = client.notify(wire::INITIALIZED, json!({}));
    let mut models: Vec<ModelInfo> = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..20 {
        let response = client
            .request(wire::MODEL_LIST, wire::model_list_params(cursor.as_deref()))
            .await
            .map_err(|err| rpc_error("model/list", err))?;
        let (page, next_cursor) = wire::parse_models_response(&response);
        for model in page {
            if !models.iter().any(|existing| existing.id == model.id) {
                models.push(model);
            }
        }
        cursor = next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    Ok(models)
}

fn rpc_error(what: &str, err: JsonRpcError) -> ProviderError {
    ProviderError::Protocol(format!("Codex {what}: {err}"))
}

fn id_key(id: &Value) -> String {
    match id {
        Value::String(value) => value.clone(),
        other => other.to_string(),
    }
}

async fn codex_event_loop(
    mut incoming: mpsc::UnboundedReceiver<Incoming>,
    client: RpcClient,
    events: mpsc::UnboundedSender<ProviderEvent>,
    state: Arc<Mutex<CodexState>>,
) {
    while let Some(message) = incoming.recv().await {
        match message {
            Incoming::Notification { method, params } => {
                let cancelled = crate::lock_mutex(&state).cancelled;
                if cancelled {
                    continue;
                }
                if method == wire::TURN_STARTED
                    && let Some(turn_id) = params
                        .pointer("/turn/id")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                {
                    let mut guard = crate::lock_mutex(&state);
                    if guard.turn_id.is_none() {
                        guard.turn_id = Some(turn_id);
                    }
                }
                let terminal = method == wire::TURN_COMPLETED || method == wire::ERROR_NOTIFICATION;
                for event in wire::map_notification(&method, &params) {
                    let _ = events.send(event);
                }
                if terminal {
                    let mut guard = crate::lock_mutex(&state);
                    guard.turn_active = false;
                    drop(guard);
                    break;
                }
            }
            Incoming::Request { id, method, params } => {
                let cancelled = crate::lock_mutex(&state).cancelled;
                if wire::is_approval_request(&method) {
                    if cancelled {
                        let _ =
                            client.respond(id, wire::approval_response(PermissionDecision::Deny));
                        continue;
                    }
                    let key = id_key(&id);
                    let (tool, detail) = wire::approval_tool_and_detail(&method, &params);
                    crate::lock_mutex(&state)
                        .pending_permissions
                        .insert(key.clone(), id);
                    let _ = events.send(ProviderEvent::PermissionRequested {
                        id: key,
                        tool,
                        detail,
                    });
                } else {
                    let _ =
                        client.respond_error(id, -32601, format!("unsupported method: {method}"));
                }
            }
        }
    }

    let still_active = {
        let mut guard = crate::lock_mutex(&state);
        let active = guard.turn_active && !guard.cancelled;
        guard.turn_active = false;
        active
    };
    if still_active {
        let _ = events.send(ProviderEvent::TurnFailed {
            message: "Codex app-server connection closed".to_owned(),
        });
    }
    let _ = events.send(ProviderEvent::Exited { code: None });
}
