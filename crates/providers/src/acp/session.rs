//! Session ACP active et boucle d'événements entrante.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rucher_protocol::{PermissionDecision, SubagentStatus, Usage};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::error::ProviderError;
use crate::jsonrpc_stdio::{Incoming, RpcClient, RpcConnection};
use crate::supervise::SupervisedChild;
use crate::traits::{
    ProviderEvent, ProviderFuture, ProviderSession, StartSessionParams, TurnPrompt,
};

use super::config::apply_acp_config;
use super::support::{
    ResumeOutcome, SessionOpen, auth_required_message, is_auth_required, open_new_session,
    request_authenticate, rpc_error, try_resume_session,
};
use super::{AcpFlavor, wire};

struct PendingPermission {
    rpc_id: Value,
    options: Vec<Value>,
}

struct TrackedSubagent {
    name: String,
    status: SubagentStatus,
    summary: Option<String>,
}

struct AcpState {
    session_id: String,
    cancelled: bool,
    turn_active: bool,
    /// Faux pendant le handshake/chargement pour ignorer les chunks de replay
    /// `session/load` ; activé quand le premier prompt démarre.
    accept_updates: bool,
    pending_permissions: HashMap<String, PendingPermission>,
}

/// Session ACP active ; le protocole est porté par un acteur d'événements.
pub struct AcpSession {
    client: RpcClient,
    events: mpsc::UnboundedSender<ProviderEvent>,
    state: Arc<Mutex<AcpState>>,
    resume_id: String,
    flavor: AcpFlavor,
    supports_images: bool,
    close_session: bool,
    supervisor: tokio::sync::Mutex<Option<SupervisedChild>>,
    event_task: tokio::sync::Mutex<Option<JoinHandle<()>>>,
}

impl AcpSession {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn connect(
        conn: RpcConnection,
        supervisor: Option<SupervisedChild>,
        events: mpsc::UnboundedSender<ProviderEvent>,
        params: &StartSessionParams,
        default_model_id: &str,
        flavor: AcpFlavor,
        auth_method: Option<&str>,
        env_gemini_api_key: bool,
        image_capability: Arc<Mutex<Option<bool>>>,
    ) -> Result<Self, ProviderError> {
        let RpcConnection {
            client,
            mut incoming,
        } = conn;
        let cwd = params.cwd.to_string_lossy().into_owned();

        let init = client
            .request(
                wire::INITIALIZE,
                wire::initialize_params_with(flavor != AcpFlavor::Antigravity),
            )
            .await
            .map_err(|err| rpc_error("initialize", err))?;

        if let Some(method) = auth_method {
            request_authenticate(&client, &init, method).await?;
        }
        let supports_images = wire::supports_images(&init);
        *crate::lock_mutex(&image_capability) = Some(supports_images);
        let load_supported = wire::supports_load_session(&init);
        let resume_supported = wire::supports_session_resume(&init);
        let close_supported =
            wire::supports_session_close(&init) || flavor == AcpFlavor::Antigravity;

        let op = match params.resume_id.clone() {
            Some(resume_id) => {
                match try_resume_session(
                    &client,
                    &init,
                    &resume_id,
                    &cwd,
                    resume_supported,
                    load_supported,
                    flavor,
                    env_gemini_api_key,
                )
                .await?
                {
                    ResumeOutcome::Resumed(setup) => SessionOpen::Resumed { resume_id, setup },
                    ResumeOutcome::NotFound => {
                        // Session provider disparue/non matérialisée (ex. Vibe avant le
                        // premier message, conversation d'une autre surface Antigravity) :
                        // repartir d'une session neuve plutôt que bloquer le thread.
                        tracing::debug!(
                            "ACP reprise de session impossible, création d'une nouvelle session"
                        );
                        open_new_session(&client, &init, &cwd, flavor, env_gemini_api_key).await?
                    }
                }
            }
            None => open_new_session(&client, &init, &cwd, flavor, env_gemini_api_key).await?,
        };
        let (session_id, setup, resumed) = match op {
            SessionOpen::Resumed { resume_id, setup } => (resume_id, setup, true),
            SessionOpen::Created { session_id, setup } => (session_id, setup, false),
        };
        apply_acp_config(
            &client,
            &session_id,
            &setup,
            params,
            default_model_id,
            flavor,
            resumed,
            &events,
        )
        .await?;

        // `session/load` rejoue l'historique de la session via des notifications
        // `session/update` (chunks `agent_message_chunk`/`user_message_chunk`). Ces
        // notifications sont déjà présentes dans le transcript local : on les draine
        // avant de démarrer la boucle d'événements pour ne pas les rejouer comme
        // réponse du nouveau tour. Les requêtes entrantes éventuelles sont conservées.
        let mut deferred_requests = VecDeque::new();
        while let Ok(message) = incoming.try_recv() {
            if matches!(message, Incoming::Request { .. }) {
                deferred_requests.push_back(message);
            }
        }

        let state = Arc::new(Mutex::new(AcpState {
            session_id: session_id.clone(),
            cancelled: false,
            turn_active: false,
            accept_updates: false,
            pending_permissions: HashMap::new(),
        }));
        let task_state = Arc::clone(&state);
        let task_client = client.clone();
        let task_events = events.clone();
        let handle = tokio::spawn(async move {
            acp_event_loop(
                incoming,
                deferred_requests,
                task_client,
                task_events,
                task_state,
                flavor,
            )
            .await;
        });

        Ok(Self {
            client,
            events,
            state,
            resume_id: session_id,
            flavor,
            supports_images,
            close_session: close_supported,
            supervisor: tokio::sync::Mutex::new(supervisor),
            event_task: tokio::sync::Mutex::new(Some(handle)),
        })
    }
}

impl ProviderSession for AcpSession {
    fn resume_id(&self) -> Option<String> {
        Some(self.resume_id.clone())
    }

    fn send_turn(&self, prompt: TurnPrompt) -> ProviderFuture<'_, Result<(), ProviderError>> {
        if prompt.has_images() && !self.supports_images {
            return Box::pin(async {
                Err(ProviderError::Protocol(
                    "l'agent ACP n'annonce pas le support des images (promptCapabilities.image)"
                        .to_owned(),
                ))
            });
        }
        // Construire les paramètres (lecture des images) avant de spawner.
        let peek_session_id = crate::lock_mutex(&self.state).session_id.clone();
        let prompt_params = wire::prompt_params(&peek_session_id, &prompt);
        let client = self.client.clone();
        let events = self.events.clone();
        let state = Arc::clone(&self.state);
        let flavor = self.flavor;
        Box::pin(async move {
            let prompt_params = prompt_params?;
            {
                let mut guard = crate::lock_mutex(&state);
                if guard.cancelled {
                    return Err(ProviderError::SessionClosed);
                }
                if guard.turn_active {
                    return Err(ProviderError::Protocol("tour ACP déjà actif".to_owned()));
                }
                guard.turn_active = true;
                guard.accept_updates = true;
            }
            let task_state = Arc::clone(&state);
            tokio::spawn(async move {
                // Le prompt est l'opération longue du tour : pas de délai client.
                let result = client
                    .request_unbounded(wire::SESSION_PROMPT, prompt_params)
                    .await;
                let cancelled = {
                    let mut guard = crate::lock_mutex(&task_state);
                    guard.turn_active = false;
                    guard.cancelled
                };
                if cancelled {
                    return;
                }
                match result {
                    Ok(response) => {
                        let usage = response
                            .get("usage")
                            .and_then(|usage| serde_json::from_value::<Usage>(usage.clone()).ok())
                            .filter(|usage| usage.input_tokens > 0 || usage.output_tokens > 0);
                        let _ = events.send(ProviderEvent::TurnCompleted { usage });
                    }
                    Err(err) => {
                        let message = if is_auth_required(&err) {
                            format!(
                                "ACP prompt failed: {} ({err})",
                                auth_required_message(flavor)
                            )
                        } else {
                            format!("ACP prompt failed: {err}")
                        };
                        let _ = events.send(ProviderEvent::TurnFailed { message });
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
            let pending = crate::lock_mutex(&state)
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
                let mut guard = crate::lock_mutex(&state);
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
                let mut guard = crate::lock_mutex(&self.state);
                guard.cancelled = true;
                guard.pending_permissions.clear();
                guard.session_id.clone()
            };
            let _ = self.client.notify(
                wire::SESSION_CANCEL,
                wire::session_cancel_params(&session_id),
            );
            if self.close_session {
                // Best-effort : laisse l'agent libérer la session (et flusher son
                // état persisté) avant l'arrêt du processus.
                let _ = self
                    .client
                    .request_timeout(
                        wire::SESSION_CLOSE,
                        wire::session_close_params(&session_id),
                        Duration::from_secs(2),
                    )
                    .await;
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

fn id_key(id: &Value) -> String {
    match id {
        Value::String(value) => value.clone(),
        other => other.to_string(),
    }
}

async fn acp_event_loop(
    mut incoming: mpsc::UnboundedReceiver<Incoming>,
    mut deferred_requests: VecDeque<Incoming>,
    client: RpcClient,
    events: mpsc::UnboundedSender<ProviderEvent>,
    state: Arc<Mutex<AcpState>>,
    flavor: AcpFlavor,
) {
    let mut subagents: HashMap<String, TrackedSubagent> = HashMap::new();
    loop {
        let message = match deferred_requests.pop_front() {
            Some(message) => message,
            None => match incoming.recv().await {
                Some(message) => message,
                None => break,
            },
        };
        match message {
            Incoming::Notification { method, params } => {
                if method != wire::SESSION_UPDATE {
                    continue;
                }
                // `plan` et `available_commands_update` sont acceptées même hors
                // tour (`accept_updates == false`, ex. juste après `session/new`)
                // pour que les commandes annoncées remontent ; les chunks de
                // replay restent ignorés hors tour.
                let update_kind = params
                    .get("update")
                    .and_then(|update| update.get("sessionUpdate"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let always_accepted = matches!(
                    update_kind.as_str(),
                    "plan" | "available_commands_update" | "availableCommandsUpdate"
                );
                let accepted = {
                    let guard = crate::lock_mutex(&state);
                    (guard.accept_updates || always_accepted)
                        && !guard.cancelled
                        && params
                            .get("sessionId")
                            .and_then(Value::as_str)
                            .is_none_or(|id| id == guard.session_id)
                };
                if !accepted {
                    continue;
                }
                if let Some(update) = params.get("update") {
                    if update.get("sessionUpdate").and_then(Value::as_str)
                        == Some("subagent_update")
                    {
                        if let Some(fields) = wire::parse_subagent_update(update) {
                            let entry = subagents.entry(fields.id.clone()).or_insert_with(|| {
                                TrackedSubagent {
                                    name: fields.id.clone(),
                                    status: SubagentStatus::Running,
                                    summary: None,
                                }
                            });
                            if let Some(title) = fields.title {
                                entry.name = title;
                            }
                            if let Some(description) = fields.description {
                                entry.summary = Some(description);
                            }
                            if let Some(error) = fields.error.as_deref() {
                                entry.summary = Some(error.to_owned());
                            } else if let Some(stop_reason) = fields.stop_reason.as_deref()
                                && entry.summary.is_none()
                            {
                                entry.summary = Some(stop_reason.to_owned());
                            }
                            entry.status = wire::subagent_status_for(
                                fields.state.as_deref(),
                                fields.stop_reason.as_deref(),
                                entry.status,
                            );
                            let _ = events.send(ProviderEvent::SubagentUpdated {
                                id: fields.id,
                                name: entry.name.clone(),
                                status: entry.status,
                                summary: entry.summary.clone(),
                            });
                        }
                    } else {
                        for event in wire::map_session_update(update, flavor) {
                            let _ = events.send(event);
                        }
                    }
                }
            }
            Incoming::Request { id, method, params } => {
                let cancelled = crate::lock_mutex(&state).cancelled;
                if method != wire::REQUEST_PERMISSION {
                    tracing::debug!(%method, "ACP: méthode entrante non supportée");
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
                crate::lock_mutex(&state).pending_permissions.insert(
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
        let mut guard = crate::lock_mutex(&state);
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
