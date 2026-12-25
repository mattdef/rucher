//! Adaptateur ACP (Agent Client Protocol) : JSON-RPC 2.0 sur stdio de l'agent.

pub mod wire;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rucher_protocol::{
    ModelInfo, PermissionDecision, ProviderCapabilities, ProviderInfo, RuntimeMode,
};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::error::ProviderError;
use crate::jsonrpc_stdio::{Incoming, JsonRpcError, RpcClient, RpcConnection, spawn_jsonrpc};
use crate::registry::ProviderConfig;
use crate::supervise::{SupervisedChild, command_exists};
use crate::traits::{Provider, ProviderEvent, ProviderFuture, ProviderSession, StartSessionParams};

const CATALOG_TTL: Duration = Duration::from_secs(60);
const CATALOG_PROBE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Default)]
struct CatalogCache {
    cwd: Option<PathBuf>,
    fetched_at: Option<Instant>,
    models: Vec<ModelInfo>,
}

/// Provider ACP générique lancé via une commande configurée.
pub struct AcpProvider {
    command: String,
    args: Vec<String>,
    info: ProviderInfo,
    default_model_id: String,
    dynamic_models: bool,
    catalog: Arc<tokio::sync::Mutex<CatalogCache>>,
}

impl AcpProvider {
    pub fn new(command: impl Into<String>, args: Vec<String>) -> Self {
        Self::with_identity("acp", "ACP agent", "acp", command, args, true, false)
    }

    /// Provider Mistral Vibe (`vibe-acp`), sans reprise `session/load` pour l'instant.
    pub fn vibe(command: impl Into<String>, args: Vec<String>) -> Self {
        Self::with_identity("vibe", "Mistral Vibe", "vibe", command, args, false, true)
    }

    /// Provider OpenCode (`opencode acp`), avec reprise `session/load` et catalogue dynamique.
    pub fn opencode(command: impl Into<String>, mut args: Vec<String>) -> Self {
        if args.is_empty() {
            args.push("acp".to_owned());
        }
        Self::with_identity(
            "opencode", "OpenCode", "opencode", command, args, true, true,
        )
    }

    fn with_identity(
        id: &str,
        name: &str,
        model_prefix: &str,
        command: impl Into<String>,
        args: Vec<String>,
        resume: bool,
        dynamic_models: bool,
    ) -> Self {
        let command = command.into();
        let available = command_exists(&command);
        let detail = (!available).then(|| format!("binaire introuvable: {command}"));
        let default_model_id = format!("{model_prefix}-default");
        let info = ProviderInfo {
            id: id.to_owned(),
            name: name.to_owned(),
            available,
            detail,
            capabilities: ProviderCapabilities {
                models: vec![ModelInfo::new(
                    default_model_id.clone(),
                    format!("{name} (défaut)"),
                )],
                resume,
                permission_modes: vec![
                    RuntimeMode::ReadOnly,
                    RuntimeMode::Auto,
                    RuntimeMode::FullAccess,
                ],
                steering: false,
                conversation_rollback: false,
                subagents: false,
            },
        };
        Self {
            command,
            args,
            info,
            default_model_id,
            dynamic_models,
            catalog: Arc::new(tokio::sync::Mutex::new(CatalogCache::default())),
        }
    }

    /// Construit un provider ACP depuis `[providers.acp]` (commande requise).
    pub fn from_config(config: &ProviderConfig) -> Option<Self> {
        let command = config.command.clone()?;
        Some(Self::new(command, config.args.clone()))
    }
}

impl Provider for AcpProvider {
    fn info(&self) -> ProviderInfo {
        self.info.clone()
    }

    fn start_session(
        &self,
        params: StartSessionParams,
        events: mpsc::UnboundedSender<ProviderEvent>,
    ) -> ProviderFuture<'_, Result<Box<dyn ProviderSession>, ProviderError>> {
        let command = self.command.clone();
        let args = self.args.clone();
        let info = self.info.clone();
        let default_model_id = self.default_model_id.clone();
        Box::pin(async move {
            if !info.available {
                return Err(ProviderError::Unavailable(
                    info.detail
                        .unwrap_or_else(|| format!("ACP indisponible: {command}")),
                ));
            }
            let (supervisor, pipes) =
                SupervisedChild::spawn(&command, &args, Some(params.cwd.as_path())).await?;
            let conn = spawn_jsonrpc(pipes.stdout, pipes.stdin);
            let session =
                AcpSession::connect(conn, Some(supervisor), events, &params, &default_model_id)
                    .await?;
            Ok(Box::new(session) as Box<dyn ProviderSession>)
        })
    }

    fn list_models(&self, cwd: &Path) -> ProviderFuture<'_, Result<Vec<ModelInfo>, ProviderError>> {
        let command = self.command.clone();
        let args = self.args.clone();
        let info = self.info.clone();
        let dynamic = self.dynamic_models;
        let catalog = Arc::clone(&self.catalog);
        let cwd = cwd.to_path_buf();
        Box::pin(async move {
            if !dynamic {
                return Ok(info.capabilities.models);
            }
            if !info.available {
                return Err(ProviderError::Unavailable(
                    info.detail
                        .unwrap_or_else(|| format!("ACP indisponible: {command}")),
                ));
            }
            let mut guard = catalog.lock().await;
            if guard.cwd.as_ref() == Some(&cwd)
                && guard
                    .fetched_at
                    .is_some_and(|at| at.elapsed() < CATALOG_TTL)
                && !guard.models.is_empty()
            {
                return Ok(guard.models.clone());
            }
            let probed = match tokio::time::timeout(
                CATALOG_PROBE_TIMEOUT,
                probe_catalog(&command, &args, &cwd),
            )
            .await
            {
                Ok(result) => result?,
                Err(_) => {
                    return Err(ProviderError::Protocol(format!(
                        "catalogue ACP timeout après {}s",
                        CATALOG_PROBE_TIMEOUT.as_secs()
                    )));
                }
            };
            if probed.is_empty() {
                return Err(ProviderError::Protocol(format!(
                    "aucun modèle exposé par le provider {}",
                    info.id
                )));
            }
            let mut models = info.capabilities.models.clone();
            for model in probed {
                if !models.iter().any(|existing| existing.id == model.id) {
                    models.push(model);
                }
            }
            guard.cwd = Some(cwd);
            guard.fetched_at = Some(Instant::now());
            guard.models = models.clone();
            Ok(models)
        })
    }
}

struct PendingPermission {
    rpc_id: Value,
    options: Vec<Value>,
}

struct AcpState {
    session_id: String,
    cancelled: bool,
    turn_active: bool,
    pending_permissions: HashMap<String, PendingPermission>,
}

/// Session ACP active ; le protocole est porté par un acteur d'événements.
pub struct AcpSession {
    client: RpcClient,
    events: mpsc::UnboundedSender<ProviderEvent>,
    state: Arc<Mutex<AcpState>>,
    resume_id: String,
    supervisor: tokio::sync::Mutex<Option<SupervisedChild>>,
    event_task: tokio::sync::Mutex<Option<JoinHandle<()>>>,
}

impl AcpSession {
    async fn connect(
        conn: RpcConnection,
        supervisor: Option<SupervisedChild>,
        events: mpsc::UnboundedSender<ProviderEvent>,
        params: &StartSessionParams,
        default_model_id: &str,
    ) -> Result<Self, ProviderError> {
        let RpcConnection { client, incoming } = conn;
        let cwd = params.cwd.to_string_lossy().into_owned();

        let _init = client
            .request(wire::INITIALIZE, wire::initialize_params())
            .await
            .map_err(|err| rpc_error("initialize", err))?;

        let session_id = if let Some(resume_id) = params.resume_id.clone() {
            let loaded = client
                .request(
                    wire::SESSION_LOAD,
                    wire::session_load_params(&resume_id, &cwd),
                )
                .await
                .map_err(|err| rpc_error("session/load", err))?;
            apply_acp_config(&client, &resume_id, &loaded, params, default_model_id).await?;
            resume_id
        } else {
            let result = client
                .request(wire::SESSION_NEW, wire::session_new_params(&cwd))
                .await
                .map_err(|err| rpc_error("session/new", err))?;
            let session_id = wire::extract_session_id(&result).ok_or_else(|| {
                ProviderError::Protocol("ACP session/new sans sessionId".to_owned())
            })?;
            apply_acp_config(&client, &session_id, &result, params, default_model_id).await?;
            session_id
        };

        let state = Arc::new(Mutex::new(AcpState {
            session_id: session_id.clone(),
            cancelled: false,
            turn_active: false,
            pending_permissions: HashMap::new(),
        }));
        let task_state = Arc::clone(&state);
        let task_client = client.clone();
        let task_events = events.clone();
        let handle = tokio::spawn(async move {
            acp_event_loop(incoming, task_client, task_events, task_state).await;
        });

        Ok(Self {
            client,
            events,
            state,
            resume_id: session_id,
            supervisor: tokio::sync::Mutex::new(supervisor),
            event_task: tokio::sync::Mutex::new(Some(handle)),
        })
    }
}

impl ProviderSession for AcpSession {
    fn resume_id(&self) -> Option<String> {
        Some(self.resume_id.clone())
    }

    fn send_turn(&self, prompt: String) -> ProviderFuture<'_, Result<(), ProviderError>> {
        let client = self.client.clone();
        let events = self.events.clone();
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            let session_id = {
                let mut guard = state.lock().unwrap();
                if guard.cancelled {
                    return Err(ProviderError::SessionClosed);
                }
                if guard.turn_active {
                    return Err(ProviderError::Protocol("tour ACP déjà actif".to_owned()));
                }
                guard.turn_active = true;
                guard.session_id.clone()
            };
            let task_state = Arc::clone(&state);
            tokio::spawn(async move {
                // Le prompt est l'opération longue du tour : pas de délai client.
                let result = client
                    .request_unbounded(
                        wire::SESSION_PROMPT,
                        wire::prompt_params(&session_id, &prompt),
                    )
                    .await;
                let cancelled = {
                    let mut guard = task_state.lock().unwrap();
                    guard.turn_active = false;
                    guard.cancelled
                };
                if cancelled {
                    return;
                }
                match result {
                    Ok(_) => {
                        let _ = events.send(ProviderEvent::TurnCompleted { usage: None });
                    }
                    Err(err) => {
                        let _ = events.send(ProviderEvent::TurnFailed {
                            message: format!("ACP prompt failed: {err}"),
                        });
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
            let pending = state
                .lock()
                .unwrap()
                .pending_permissions
                .remove(&request_id)
                .ok_or_else(|| ProviderError::UnknownPermission(request_id.clone()))?;
            let response = wire::permission_response(&pending.options, decision);
            client
                .respond(pending.rpc_id, response)
                .map_err(|err| rpc_error("respond_permission", err))
        })
    }

    fn cancel(&self) -> ProviderFuture<'_, Result<(), ProviderError>> {
        let client = self.client.clone();
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            let session_id = {
                let mut guard = state.lock().unwrap();
                if guard.cancelled {
                    return Ok(());
                }
                guard.cancelled = true;
                guard.pending_permissions.clear();
                guard.session_id.clone()
            };
            client
                .notify(
                    wire::SESSION_CANCEL,
                    wire::session_cancel_params(&session_id),
                )
                .map_err(|err| rpc_error("session/cancel", err))
        })
    }

    fn shutdown(&self) -> ProviderFuture<'_, Result<(), ProviderError>> {
        Box::pin(async move {
            let session_id = {
                let mut guard = self.state.lock().unwrap();
                guard.cancelled = true;
                guard.pending_permissions.clear();
                guard.session_id.clone()
            };
            let _ = self.client.notify(
                wire::SESSION_CANCEL,
                wire::session_cancel_params(&session_id),
            );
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

fn rpc_error(what: &str, err: JsonRpcError) -> ProviderError {
    ProviderError::Protocol(format!("ACP {what}: {err}"))
}

/// Applique modèle, variant puis mode au moyen de `session/set_config_option`.
async fn apply_acp_config(
    client: &RpcClient,
    session_id: &str,
    initial: &Value,
    params: &StartSessionParams,
    default_model_id: &str,
) -> Result<(), ProviderError> {
    let mut options = initial.clone();
    let select_model = !params.model_id.trim().is_empty() && params.model_id != default_model_id;
    if select_model {
        let option = wire::model_option(&options).ok_or_else(|| {
            ProviderError::Protocol(format!(
                "ACP: option modèle absente des configOptions (demandé: {})",
                params.model_id
            ))
        })?;
        let config_id = wire::config_option_id(option)
            .ok_or_else(|| {
                ProviderError::Protocol("ACP: option modèle sans identifiant".to_owned())
            })?
            .to_owned();
        if let Some(values) = option.get("options").and_then(Value::as_array)
            && !values
                .iter()
                .any(|entry| entry.get("value").and_then(Value::as_str) == Some(&params.model_id))
        {
            return Err(ProviderError::Protocol(format!(
                "ACP modèle inconnu: {}",
                params.model_id
            )));
        }
        let response = client
            .request(
                wire::SESSION_SET_CONFIG_OPTION,
                wire::session_set_config_option_params(session_id, &config_id, &params.model_id),
            )
            .await
            .map_err(|err| rpc_error("session/set_config_option(model)", err))?;
        if response.get("configOptions").is_some() {
            options = response;
        }
    }

    if let Some(variant) = params
        .model_variant
        .as_deref()
        .filter(|variant| !variant.trim().is_empty() && !variant.eq_ignore_ascii_case("default"))
    {
        let option = wire::effort_option(&options).ok_or_else(|| {
            ProviderError::Protocol(format!(
                "ACP: aucun variant disponible pour le modèle {}",
                params.model_id
            ))
        })?;
        let config_id = wire::config_option_id(option)
            .ok_or_else(|| {
                ProviderError::Protocol("ACP: option variant sans identifiant".to_owned())
            })?
            .to_owned();
        let variants = wire::parse_variants(&options);
        if !variants.iter().any(|candidate| candidate.id == variant) {
            return Err(ProviderError::Protocol(format!(
                "ACP variant inconnu pour {}: {variant}",
                params.model_id
            )));
        }
        let response = client
            .request(
                wire::SESSION_SET_CONFIG_OPTION,
                wire::session_set_config_option_params(session_id, &config_id, variant),
            )
            .await
            .map_err(|err| rpc_error("session/set_config_option(effort)", err))?;
        if response.get("configOptions").is_some() {
            options = response;
        }
    }

    if let Some(mode) = wire::select_mode_value(&options, params.runtime_mode) {
        let _ = client
            .request(
                wire::SESSION_SET_CONFIG_OPTION,
                wire::session_set_config_option_params(session_id, "mode", &mode),
            )
            .await;
    }
    Ok(())
}

/// Lance une session ACP éphémère pour lire le catalogue de modèles/variants.
async fn probe_catalog(
    command: &str,
    args: &[String],
    cwd: &Path,
) -> Result<Vec<ModelInfo>, ProviderError> {
    let (supervisor, pipes) = SupervisedChild::spawn(command, args, Some(cwd)).await?;
    let RpcConnection {
        client,
        incoming: _incoming,
    } = spawn_jsonrpc(pipes.stdout, pipes.stdin);
    let result = probe_catalog_session(&client, cwd).await;
    if let Ok((_, Some(session_id))) = &result {
        let _ = client
            .request_timeout(
                wire::SESSION_CLOSE,
                wire::session_close_params(session_id),
                Duration::from_secs(2),
            )
            .await;
    }
    let _ = supervisor.shutdown(Duration::from_millis(300)).await;
    result.map(|(models, _)| models)
}

/// Initialise une session ACP et interroge chaque modèle pour obtenir ses variants.
async fn probe_catalog_session(
    client: &RpcClient,
    cwd: &Path,
) -> Result<(Vec<ModelInfo>, Option<String>), ProviderError> {
    let cwd = cwd.to_string_lossy().into_owned();
    client
        .request(wire::INITIALIZE, wire::initialize_params())
        .await
        .map_err(|err| rpc_error("initialize", err))?;
    let created = client
        .request(wire::SESSION_NEW, wire::session_new_params(&cwd))
        .await
        .map_err(|err| rpc_error("session/new", err))?;
    let session_id = wire::extract_session_id(&created)
        .ok_or_else(|| ProviderError::Protocol("ACP session/new sans sessionId".to_owned()))?;
    let Some(option) = wire::model_option(&created) else {
        return Ok((Vec::new(), Some(session_id)));
    };
    let Some(config_id) = wire::config_option_id(option).map(str::to_owned) else {
        return Ok((Vec::new(), Some(session_id)));
    };
    let current = option
        .get("currentValue")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut models = wire::parse_models(&created);
    for model in &mut models {
        if current.as_deref() == Some(model.id.as_str()) {
            continue;
        }
        let response = client
            .request(
                wire::SESSION_SET_CONFIG_OPTION,
                wire::session_set_config_option_params(&session_id, &config_id, &model.id),
            )
            .await
            .map_err(|err| rpc_error("session/set_config_option(model)", err))?;
        model.variants = wire::parse_variants(&response);
    }
    Ok((models, Some(session_id)))
}

fn id_key(id: &Value) -> String {
    match id {
        Value::String(value) => value.clone(),
        other => other.to_string(),
    }
}

async fn acp_event_loop(
    mut incoming: mpsc::UnboundedReceiver<Incoming>,
    client: RpcClient,
    events: mpsc::UnboundedSender<ProviderEvent>,
    state: Arc<Mutex<AcpState>>,
) {
    while let Some(message) = incoming.recv().await {
        match message {
            Incoming::Notification { method, params } => {
                if method != wire::SESSION_UPDATE {
                    continue;
                }
                let accepted = {
                    let guard = state.lock().unwrap();
                    !guard.cancelled
                        && params
                            .get("sessionId")
                            .and_then(Value::as_str)
                            .is_none_or(|id| id == guard.session_id)
                };
                if !accepted {
                    continue;
                }
                if let Some(update) = params.get("update") {
                    for event in wire::map_session_update(update) {
                        let _ = events.send(event);
                    }
                }
            }
            Incoming::Request { id, method, params } => {
                let cancelled = state.lock().unwrap().cancelled;
                if method != wire::REQUEST_PERMISSION {
                    let _ =
                        client.respond_error(id, -32601, format!("unsupported method: {method}"));
                    continue;
                }
                let key = id_key(&id);
                if cancelled {
                    let _ = client.respond(
                        id,
                        serde_json::json!({ "outcome": { "outcome": "cancelled" } }),
                    );
                    continue;
                }
                let (tool, detail) = wire::permission_tool_and_detail(&params);
                let options = params
                    .get("options")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                state.lock().unwrap().pending_permissions.insert(
                    key.clone(),
                    PendingPermission {
                        rpc_id: id,
                        options,
                    },
                );
                let _ = events.send(ProviderEvent::PermissionRequested {
                    id: key,
                    tool,
                    detail,
                });
            }
        }
    }

    let still_active = {
        let mut guard = state.lock().unwrap();
        let active = guard.turn_active && !guard.cancelled;
        guard.turn_active = false;
        active
    };
    if still_active {
        let _ = events.send(ProviderEvent::TurnFailed {
            message: "ACP agent connection closed".to_owned(),
        });
    }
    let _ = events.send(ProviderEvent::Exited { code: None });
}
