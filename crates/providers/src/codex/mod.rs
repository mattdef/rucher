//! Adaptateur Codex app-server : JSON-RPC 2.0 sur stdio de `codex app-server`.

pub mod wire;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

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

/// Provider Codex app-server (`codex app-server` par défaut).
pub struct CodexProvider {
    command: String,
    args: Vec<String>,
    info: ProviderInfo,
}

impl CodexProvider {
    pub fn new(command: impl Into<String>, mut args: Vec<String>) -> Self {
        let command = command.into();
        if args.is_empty() {
            args.push("app-server".to_owned());
        }
        let available = command_exists(&command);
        let detail = (!available).then(|| format!("binaire introuvable: {command}"));
        let info = ProviderInfo {
            id: "codex".to_owned(),
            name: "Codex app-server".to_owned(),
            available,
            detail,
            capabilities: ProviderCapabilities {
                models: vec![ModelInfo::new("codex-default", "Codex (défaut)")],
                resume: true,
                permission_modes: vec![
                    RuntimeMode::ReadOnly,
                    RuntimeMode::Auto,
                    RuntimeMode::FullAccess,
                ],
                steering: false,
                conversation_rollback: false,
            },
        };
        Self {
            command,
            args,
            info,
        }
    }

    /// Construit depuis `[providers.codex]` ; commande par défaut `codex app-server`.
    pub fn from_config(config: &ProviderConfig) -> Self {
        Self::new(
            config.command.clone().unwrap_or_else(|| "codex".to_owned()),
            config.args.clone(),
        )
    }

    /// Commande et arguments effectivement lancés (diagnostic/doctor).
    pub fn command_line(&self) -> (&str, &[String]) {
        (&self.command, &self.args)
    }
}

impl Provider for CodexProvider {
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
        Box::pin(async move {
            if !info.available {
                return Err(ProviderError::Unavailable(
                    info.detail
                        .unwrap_or_else(|| format!("Codex indisponible: {command}")),
                ));
            }
            let (supervisor, pipes) =
                SupervisedChild::spawn(&command, &args, Some(params.cwd.as_path())).await?;
            let conn = spawn_jsonrpc(pipes.stdout, pipes.stdin);
            let session = CodexSession::connect(conn, Some(supervisor), events, &params).await?;
            Ok(Box::new(session) as Box<dyn ProviderSession>)
        })
    }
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
    async fn connect(
        conn: RpcConnection,
        supervisor: Option<SupervisedChild>,
        events: mpsc::UnboundedSender<ProviderEvent>,
        params: &StartSessionParams,
    ) -> Result<Self, ProviderError> {
        let RpcConnection { client, incoming } = conn;
        let cwd = params.cwd.to_string_lossy().into_owned();

        client
            .request(wire::INITIALIZE, wire::initialize_params())
            .await
            .map_err(|err| rpc_error("initialize", err))?;
        let _ = client.notify(wire::INITIALIZED, serde_json::json!({}));

        let thread_id = if let Some(resume_id) = params.resume_id.clone() {
            let result = client
                .request(
                    wire::THREAD_RESUME,
                    wire::thread_resume_params(
                        &resume_id,
                        &cwd,
                        &params.model_id,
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
                    wire::thread_start_params(&cwd, &params.model_id, params.runtime_mode),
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

    fn send_turn(&self, prompt: String) -> ProviderFuture<'_, Result<(), ProviderError>> {
        let client = self.client.clone();
        let events = self.events.clone();
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            let thread_id = {
                let mut guard = state.lock().unwrap();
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
                let result = client
                    .request(
                        wire::TURN_START,
                        wire::turn_start_params(&thread_id, &prompt),
                    )
                    .await;
                match result {
                    Ok(value) => {
                        if let Some(turn_id) = wire::extract_turn_id(&value) {
                            let mut guard = task_state.lock().unwrap();
                            if guard.turn_id.is_none() {
                                guard.turn_id = Some(turn_id);
                            }
                        }
                    }
                    Err(err) => {
                        let cancelled = {
                            let mut guard = task_state.lock().unwrap();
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
            let rpc_id = state
                .lock()
                .unwrap()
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
                let mut guard = state.lock().unwrap();
                if guard.cancelled {
                    return Ok(());
                }
                guard.cancelled = true;
                guard.pending_permissions.clear();
                (guard.thread_id.clone(), guard.turn_id.clone())
            };
            let params = wire::turn_interrupt_params(&thread_id, turn_id.as_deref());
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                client.request(wire::TURN_INTERRUPT, params),
            )
            .await;
            Ok(())
        })
    }

    fn shutdown(&self) -> ProviderFuture<'_, Result<(), ProviderError>> {
        Box::pin(async move {
            {
                let mut guard = self.state.lock().unwrap();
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
                let cancelled = state.lock().unwrap().cancelled;
                if cancelled {
                    continue;
                }
                if method == wire::TURN_STARTED
                    && let Some(turn_id) = params
                        .pointer("/turn/id")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                {
                    let mut guard = state.lock().unwrap();
                    if guard.turn_id.is_none() {
                        guard.turn_id = Some(turn_id);
                    }
                }
                let terminal = method == wire::TURN_COMPLETED || method == wire::ERROR_NOTIFICATION;
                for event in wire::map_notification(&method, &params) {
                    let _ = events.send(event);
                }
                if terminal {
                    let mut guard = state.lock().unwrap();
                    guard.turn_active = false;
                    drop(guard);
                    break;
                }
            }
            Incoming::Request { id, method, params } => {
                let cancelled = state.lock().unwrap().cancelled;
                if wire::is_approval_request(&method) {
                    if cancelled {
                        let _ =
                            client.respond(id, wire::approval_response(PermissionDecision::Deny));
                        continue;
                    }
                    let key = id_key(&id);
                    let (tool, detail) = wire::approval_tool_and_detail(&method, &params);
                    state
                        .lock()
                        .unwrap()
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
        let mut guard = state.lock().unwrap();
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
