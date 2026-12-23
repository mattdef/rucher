use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, State};
use axum::http::header::AUTHORIZATION;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response as AxumResponse};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use rucher_core::DomainError;
use rucher_protocol::{
    ActivityListParams, ActivityListResult, ErrorCode, InitializeParams, InitializeResult, Method,
    NotificationMethod, PROTOCOL_VERSION, PermissionRespondParams, PermissionRespondResult,
    Project, ProjectAddParams, ProjectId, ProjectListResult, ProviderListResult,
    ProviderModelsParams, ProviderModelsResult, Request, Response, RpcError, ServerStopping,
    ThreadCommitParams, ThreadCommitResult, ThreadCreateParams, ThreadDetail, ThreadDiffParams,
    ThreadGetParams, ThreadId, ThreadListParams, ThreadListResult, ThreadPrParams,
    ThreadPushParams, ThreadRollbackParams, ThreadSendParams, ThreadSendResult, ThreadStopParams,
    ThreadSummary,
};
use rucher_store::StoreError;
use rucher_vcs::VcsError;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::auth::{AuthError, AuthState, PAIRING_TTL_MS, Scopes};
use crate::now_ms;
use crate::{Orchestrator, OrchestratorError, ServerError};

/// État partagé du serveur HTTP/WS.
pub struct AppState {
    pub orchestrator: Orchestrator,
    pub store: rucher_store::Store,
    pub vcs: Arc<rucher_vcs::Vcs>,
    pub registry: Arc<rucher_providers::ProviderRegistry>,
    pub auth: Arc<AuthState>,
}

impl AppState {
    pub fn new(
        orchestrator: Orchestrator,
        store: rucher_store::Store,
        vcs: Arc<rucher_vcs::Vcs>,
        registry: Arc<rucher_providers::ProviderRegistry>,
        auth: Arc<AuthState>,
    ) -> Self {
        Self {
            orchestrator,
            store,
            vcs,
            registry,
            auth,
        }
    }
}

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/pair/redeem", post(pair_redeem))
        .route("/admin/pairing-codes", post(admin_pairing_codes))
        .route("/ws", get(ws_handler))
        .with_state(state)
}

pub async fn serve(
    listener: tokio::net::TcpListener,
    state: Arc<AppState>,
) -> Result<(), ServerError> {
    serve_with_shutdown(listener, state, std::future::pending()).await
}

/// Sert jusqu'à ce que `shutdown` se résolve (arrêt gracieux HTTP/WS).
pub async fn serve_with_shutdown<F>(
    listener: tokio::net::TcpListener,
    state: Arc<AppState>,
    shutdown: F,
) -> Result<(), ServerError>
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    axum::serve(
        listener,
        router(state).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await?;
    Ok(())
}

async fn health() -> Json<Value> {
    Json(json!({
        "status": "ok",
        "name": "rucher",
        "version": env!("CARGO_PKG_VERSION"),
    }))
}

#[derive(serde::Deserialize)]
struct RedeemBody {
    code: String,
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|token| !token.is_empty())
}

fn http_error(status: StatusCode, message: impl Into<String>) -> AxumResponse {
    (status, Json(json!({ "error": message.into() }))).into_response()
}

async fn pair_redeem(
    State(state): State<Arc<AppState>>,
    Json(body): Json<RedeemBody>,
) -> AxumResponse {
    match state.auth.redeem_pairing_code(&body.code, now_ms()) {
        Ok(token) => (
            StatusCode::OK,
            Json(json!({ "token": token, "scopes": ["read", "operate"] })),
        )
            .into_response(),
        Err(AuthError::RateLimited) => {
            http_error(StatusCode::TOO_MANY_REQUESTS, "too many pairing attempts")
        }
        Err(AuthError::InvalidPairingCode) | Err(AuthError::Unauthorized) => {
            http_error(StatusCode::UNAUTHORIZED, "invalid or expired pairing code")
        }
    }
}

async fn admin_pairing_codes(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> AxumResponse {
    if !peer.ip().is_loopback() {
        return http_error(
            StatusCode::FORBIDDEN,
            "admin endpoints are restricted to loopback",
        );
    }
    let Some(scopes) = bearer_token(&headers).and_then(|token| state.auth.authenticate(token))
    else {
        return http_error(StatusCode::UNAUTHORIZED, "admin token required");
    };
    if !scopes.can(Scopes::ADMIN) {
        return http_error(StatusCode::FORBIDDEN, "admin scope required");
    }
    let now = now_ms();
    let code = state.auth.create_pairing_code(now);
    (
        StatusCode::OK,
        Json(json!({ "code": code, "expiresAt": now + PAIRING_TTL_MS })),
    )
        .into_response()
}

async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> AxumResponse {
    let Some(scopes) = bearer_token(&headers).and_then(|token| state.auth.authenticate(token))
    else {
        return http_error(StatusCode::UNAUTHORIZED, "valid bearer token required");
    };
    ws.max_message_size(2 * 1024 * 1024)
        .max_frame_size(2 * 1024 * 1024)
        .on_upgrade(move |socket| connection_loop(socket, state, scopes))
}

async fn connection_loop(socket: WebSocket, state: Arc<AppState>, scopes: Scopes) {
    let (mut sink, mut stream) = socket.split();
    let mut notifications = state.orchestrator.subscribe();
    let mut initialized = false;

    loop {
        tokio::select! {
            outgoing = notifications.recv() => {
                match outgoing {
                    Ok(notification) => {
                        let Ok(text) = serde_json::to_string(&notification) else { continue };
                        if sink.send(Message::Text(text.into())).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        // Client trop lent : on ferme plutôt que d'accumuler.
                        break;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = stream.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        if let Some(response) = process_incoming(&state, &mut initialized, scopes, text.as_str()).await {
                            let Ok(payload) = serde_json::to_string(&response) else { continue };
                            if sink.send(Message::Text(payload.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        if sink.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }
}

async fn process_incoming(
    state: &Arc<AppState>,
    initialized: &mut bool,
    scopes: Scopes,
    text: &str,
) -> Option<Response> {
    let request: Request = match serde_json::from_str(text) {
        Ok(request) => request,
        Err(err) => {
            return Some(Response::err(
                rucher_protocol::RequestId::new(0),
                RpcError::new(ErrorCode::ParseError, format!("invalid request: {err}")),
            ));
        }
    };
    let id = request.id;
    let result = dispatch(state, initialized, scopes, &request).await;
    Some(match result {
        Ok(value) => Response::ok_value(id, value),
        Err(error) => Response::err(id, error),
    })
}

fn protocol_error(code: ErrorCode, message: impl Into<String>) -> RpcError {
    RpcError::new(code, message)
}

fn check_scopes(scopes: Scopes, needed: Scopes) -> Result<(), RpcError> {
    if scopes.can(needed) {
        Ok(())
    } else {
        Err(protocol_error(
            ErrorCode::Forbidden,
            "insufficient scope for this method",
        ))
    }
}

fn parse_params<T: DeserializeOwned>(request: &Request) -> Result<T, RpcError> {
    request
        .params_as::<T>()
        .map_err(|err| protocol_error(ErrorCode::InvalidParams, format!("invalid params: {err}")))
}

fn optional_params<T: DeserializeOwned>(request: &Request) -> Result<Option<T>, RpcError> {
    request
        .params_as_optional::<T>()
        .map_err(|err| protocol_error(ErrorCode::InvalidParams, format!("invalid params: {err}")))
}

fn to_value<T: Serialize>(value: &T) -> Result<Value, RpcError> {
    serde_json::to_value(value)
        .map_err(|err| protocol_error(ErrorCode::InternalError, format!("serialize: {err}")))
}

fn store_error(err: StoreError) -> RpcError {
    match err {
        StoreError::ThreadNotFound(id) => {
            protocol_error(ErrorCode::NotFound, format!("thread {id} introuvable"))
        }
        StoreError::ProjectAlreadyExists(path) => protocol_error(
            ErrorCode::Conflict,
            format!("projet déjà enregistré: {path}"),
        ),
        other => protocol_error(ErrorCode::StorageError, other.to_string()),
    }
}

fn vcs_error(err: VcsError) -> RpcError {
    match err {
        VcsError::NotARepo(path) => protocol_error(
            ErrorCode::InvalidParams,
            format!("dépôt Git introuvable: {path}"),
        ),
        VcsError::NotADirectory(path) => protocol_error(
            ErrorCode::InvalidParams,
            format!("répertoire introuvable ou invalide: {path}"),
        ),
        VcsError::DirtyWorktree => {
            protocol_error(ErrorCode::Conflict, "worktree sale : forcer la suppression")
        }
        VcsError::NothingToCommit => {
            protocol_error(ErrorCode::InvalidState, "aucune modification à committer")
        }
        VcsError::GhUnavailable => {
            protocol_error(ErrorCode::ProviderUnavailable, "gh CLI indisponible")
        }
        other => protocol_error(ErrorCode::VcsError, other.to_string()),
    }
}

fn orchestrator_error(err: OrchestratorError) -> RpcError {
    match err {
        OrchestratorError::Domain(domain) => match domain {
            DomainError::ThreadAlreadyExists => {
                protocol_error(ErrorCode::Conflict, domain.to_string())
            }
            DomainError::ThreadNotCreated
            | DomainError::ThreadArchived
            | DomainError::ThreadBusy
            | DomainError::RollbackUnsupported
            | DomainError::NoActiveRun
            | DomainError::RunNotActive(_)
            | DomainError::RunNotCompleted(_) => {
                protocol_error(ErrorCode::InvalidState, domain.to_string())
            }
            DomainError::InvalidConfig(_) | DomainError::EmptyMessage => {
                protocol_error(ErrorCode::InvalidParams, domain.to_string())
            }
            DomainError::RunNotFound(_)
            | DomainError::PermissionNotPending(_)
            | DomainError::CheckpointNotFound(_) => {
                protocol_error(ErrorCode::NotFound, domain.to_string())
            }
        },
        OrchestratorError::ThreadNotFound(id) => {
            protocol_error(ErrorCode::NotFound, format!("thread {id} introuvable"))
        }
        OrchestratorError::Store(err) => store_error(err),
        OrchestratorError::Closed => {
            protocol_error(ErrorCode::InternalError, "orchestrator arrêté")
        }
    }
}

async fn thread_detail(state: &AppState, thread_id: ThreadId) -> Result<ThreadDetail, RpcError> {
    state
        .store
        .load_thread_detail(thread_id)
        .await
        .map_err(store_error)?
        .ok_or_else(|| {
            protocol_error(
                ErrorCode::NotFound,
                format!("thread {thread_id} introuvable"),
            )
        })
}

async fn thread_worktree(
    state: &AppState,
    thread_id: ThreadId,
) -> Result<(ThreadDetail, std::path::PathBuf), RpcError> {
    let detail = thread_detail(state, thread_id).await?;
    let path = detail
        .summary
        .worktree
        .as_ref()
        .map(|worktree| std::path::PathBuf::from(&worktree.path))
        .ok_or_else(|| {
            protocol_error(
                ErrorCode::InvalidState,
                "thread sans worktree Git (projet local ou worktree désactivé)",
            )
        })?;
    Ok((detail, path))
}

async fn dispatch(
    state: &Arc<AppState>,
    initialized: &mut bool,
    scopes: Scopes,
    request: &Request,
) -> Result<Value, RpcError> {
    let method = &request.method;
    if matches!(method, Method::Unknown(_)) {
        return Err(protocol_error(
            ErrorCode::MethodNotFound,
            format!("méthode inconnue: {method}"),
        ));
    }
    if !*initialized && *method != Method::Initialize {
        return Err(protocol_error(
            ErrorCode::InvalidRequest,
            "initialize requis avant toute autre méthode",
        ));
    }

    match method {
        Method::Initialize => {
            let params: InitializeParams = parse_params(request)?;
            params.validate()?;
            *initialized = true;
            to_value(&InitializeResult {
                protocol_version: PROTOCOL_VERSION,
                server_name: "rucher".to_owned(),
                server_version: env!("CARGO_PKG_VERSION").to_owned(),
            })
        }
        Method::ProviderList => {
            check_scopes(scopes, Scopes::READ)?;
            to_value(&ProviderListResult {
                providers: state.registry.list(),
            })
        }
        Method::ProviderModels => {
            check_scopes(scopes, Scopes::READ)?;
            let params: ProviderModelsParams = parse_params(request)?;
            let projections = state.store.load_projections().await.map_err(store_error)?;
            let project = projections
                .projects
                .into_iter()
                .find(|project| project.id == params.project_id)
                .ok_or_else(|| {
                    protocol_error(
                        ErrorCode::NotFound,
                        format!("projet {} introuvable", params.project_id),
                    )
                })?;
            let provider = state.registry.get(&params.provider_id).ok_or_else(|| {
                protocol_error(
                    ErrorCode::NotFound,
                    format!("provider inconnu: {}", params.provider_id),
                )
            })?;
            let info = provider.info();
            if !info.available {
                return Err(protocol_error(
                    ErrorCode::ProviderUnavailable,
                    format!("provider indisponible: {}", params.provider_id),
                ));
            }
            let models = provider
                .list_models(Path::new(&project.path))
                .await
                .map_err(|err| match err {
                    rucher_providers::ProviderError::Unavailable(_) => {
                        protocol_error(ErrorCode::ProviderUnavailable, err.to_string())
                    }
                    other => protocol_error(ErrorCode::ProviderError, other.to_string()),
                })?;
            to_value(&ProviderModelsResult { models })
        }
        Method::ProjectList => {
            check_scopes(scopes, Scopes::READ)?;
            let projections = state.store.load_projections().await.map_err(store_error)?;
            to_value(&ProjectListResult {
                projects: projections.projects,
            })
        }
        Method::ProjectAdd => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ProjectAddParams = parse_params(request)?;
            let resolved = state
                .vcs
                .resolve_project(Path::new(&params.path))
                .await
                .map_err(vcs_error)?;
            let root = resolved.path;
            let root_path = root.to_string_lossy().into_owned();
            if let Some(existing) = state
                .store
                .find_project_by_path(root_path.clone())
                .await
                .map_err(store_error)?
            {
                return to_value(&existing);
            }
            let project = Project {
                id: ProjectId::new(),
                name: root
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("project")
                    .to_owned(),
                path: root_path,
                created_at: now_ms(),
                is_git: resolved.is_git,
            };
            match state.store.insert_project(project.clone()).await {
                Ok(()) => to_value(&project),
                Err(StoreError::ProjectAlreadyExists(_)) => {
                    let existing = state
                        .store
                        .find_project_by_path(project.path.clone())
                        .await
                        .map_err(store_error)?
                        .ok_or_else(|| {
                            store_error(StoreError::ProjectAlreadyExists(project.path))
                        })?;
                    to_value(&existing)
                }
                Err(err) => Err(store_error(err)),
            }
        }
        Method::ThreadCreate => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadCreateParams = parse_params(request)?;
            let projections = state.store.load_projections().await.map_err(store_error)?;
            let project = projections
                .projects
                .into_iter()
                .find(|project| project.id == params.project_id)
                .ok_or_else(|| {
                    protocol_error(
                        ErrorCode::NotFound,
                        format!("projet {} introuvable", params.project_id),
                    )
                })?;
            let provider = state.registry.get(&params.provider_id).ok_or_else(|| {
                protocol_error(
                    ErrorCode::NotFound,
                    format!("provider inconnu: {}", params.provider_id),
                )
            })?;
            let info = provider.info();
            if !info.available {
                return Err(protocol_error(
                    ErrorCode::ProviderUnavailable,
                    format!("provider indisponible: {}", params.provider_id),
                ));
            }
            let model_variant = match params.model_variant.clone() {
                Some(variant) if variant.trim().is_empty() => {
                    return Err(protocol_error(
                        ErrorCode::InvalidParams,
                        "variant de modèle vide",
                    ));
                }
                Some(variant) if variant.trim().eq_ignore_ascii_case("default") => None,
                Some(variant) => Some(variant.trim().to_owned()),
                None => None,
            };
            let catalog = match provider.list_models(Path::new(&project.path)).await {
                Ok(models) if !models.is_empty() => Some(models),
                Ok(_) => None,
                Err(err) => {
                    tracing::warn!(
                        provider = %params.provider_id,
                        error = %err,
                        "catalogue modèles indisponible pour thread.create"
                    );
                    None
                }
            };
            if let Some(models) = catalog {
                let model = models
                    .iter()
                    .find(|model| model.id == params.model_id)
                    .ok_or_else(|| {
                        protocol_error(
                            ErrorCode::InvalidParams,
                            format!("modèle inconnu: {}", params.model_id),
                        )
                    })?;
                if let Some(variant) = model_variant.as_deref()
                    && !model
                        .variants
                        .iter()
                        .any(|candidate| candidate.id == variant)
                {
                    return Err(protocol_error(
                        ErrorCode::InvalidParams,
                        format!("variant inconnu pour {}: {variant}", params.model_id),
                    ));
                }
            } else if !info.capabilities.models.is_empty()
                && !info
                    .capabilities
                    .models
                    .iter()
                    .any(|model| model.id == params.model_id)
            {
                return Err(protocol_error(
                    ErrorCode::InvalidParams,
                    format!("modèle inconnu: {}", params.model_id),
                ));
            }
            let thread_id = ThreadId::new();
            let worktree = if params.use_worktree {
                if !project.is_git {
                    return Err(protocol_error(
                        ErrorCode::InvalidParams,
                        "worktree indisponible pour un projet local sans Git (useWorktree=false)",
                    ));
                }
                Some(
                    state
                        .vcs
                        .create_worktree(&project, thread_id)
                        .await
                        .map_err(vcs_error)?,
                )
            } else {
                None
            };
            let config = rucher_core::ThreadConfig {
                project_id: params.project_id,
                title: params
                    .title
                    .filter(|title| !title.trim().is_empty())
                    .unwrap_or_else(|| "Nouveau thread".to_owned()),
                provider_id: params.provider_id,
                model_id: params.model_id,
                model_variant,
                runtime_mode: params.runtime_mode,
                worktree,
                conversation_rollback: info.capabilities.conversation_rollback,
            };
            if let Err(err) = state
                .orchestrator
                .create_thread_with_id(thread_id, config)
                .await
            {
                let _ = state.vcs.remove_worktree(&project, thread_id, true).await;
                return Err(orchestrator_error(err));
            }
            let detail = thread_detail(state, thread_id).await?;
            to_value(&detail)
        }
        Method::ThreadList => {
            check_scopes(scopes, Scopes::READ)?;
            let params = optional_params::<ThreadListParams>(request)?
                .unwrap_or(ThreadListParams { project_id: None });
            let projections = state.store.load_projections().await.map_err(store_error)?;
            let mut threads: Vec<ThreadSummary> = projections
                .threads
                .into_iter()
                .map(|detail| detail.summary)
                .filter(|summary| {
                    params
                        .project_id
                        .is_none_or(|project_id| summary.project_id == project_id)
                })
                .collect();
            threads.sort_by_key(|summary| std::cmp::Reverse(summary.updated_at));
            to_value(&ThreadListResult { threads })
        }
        Method::ThreadGet => {
            check_scopes(scopes, Scopes::READ)?;
            let params: ThreadGetParams = parse_params(request)?;
            let detail = thread_detail(state, params.thread_id).await?;
            to_value(&detail)
        }
        Method::ThreadSend => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadSendParams = parse_params(request)?;
            let outcome = state
                .orchestrator
                .send_message(params.thread_id, params.content)
                .await
                .map_err(orchestrator_error)?;
            to_value(&ThreadSendResult {
                thread_id: params.thread_id,
                queued: outcome.queued,
            })
        }
        Method::ThreadStop => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadStopParams = parse_params(request)?;
            state
                .orchestrator
                .stop(params.thread_id)
                .await
                .map_err(orchestrator_error)?;
            let detail = thread_detail(state, params.thread_id).await?;
            to_value(&detail.summary)
        }
        Method::ThreadRollback => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadRollbackParams = parse_params(request)?;
            state
                .orchestrator
                .rollback(params.thread_id, params.checkpoint_id)
                .await
                .map_err(orchestrator_error)?;
            let detail = thread_detail(state, params.thread_id).await?;
            to_value(&detail.summary)
        }
        Method::ThreadArchive => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: rucher_protocol::ThreadArchiveParams = parse_params(request)?;
            let detail = thread_detail(state, params.thread_id).await?;
            if detail.summary.active_run.is_some() {
                return Err(protocol_error(
                    ErrorCode::InvalidState,
                    "thread occupé par un run actif",
                ));
            }
            if let Some(worktree) = &detail.summary.worktree {
                let projections = state.store.load_projections().await.map_err(store_error)?;
                let project = projections
                    .projects
                    .into_iter()
                    .find(|project| project.id == detail.summary.project_id)
                    .ok_or_else(|| {
                        protocol_error(ErrorCode::NotFound, "projet du thread introuvable")
                    })?;
                state
                    .vcs
                    .remove_worktree(&project, params.thread_id, params.force)
                    .await
                    .map_err(vcs_error)?;
                let _ = worktree;
            }
            state
                .orchestrator
                .archive_thread(params.thread_id)
                .await
                .map_err(orchestrator_error)?;
            let detail = thread_detail(state, params.thread_id).await?;
            to_value(&detail.summary)
        }
        Method::PermissionRespond => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: PermissionRespondParams = parse_params(request)?;
            state
                .orchestrator
                .respond_permission(params.thread_id, params.permission_id, params.decision)
                .await
                .map_err(orchestrator_error)?;
            to_value(&PermissionRespondResult {
                permission_id: params.permission_id,
                decision: params.decision,
            })
        }
        Method::ThreadDiff => {
            check_scopes(scopes, Scopes::READ)?;
            let params: ThreadDiffParams = parse_params(request)?;
            let (_detail, path) = thread_worktree(state, params.thread_id).await?;
            let diff = state.vcs.diff(&path).await.map_err(vcs_error)?;
            to_value(&diff)
        }
        Method::ThreadCommit => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadCommitParams = parse_params(request)?;
            let message = params.message.trim();
            if message.is_empty() {
                return Err(protocol_error(ErrorCode::InvalidParams, "message vide"));
            }
            let (_detail, path) = thread_worktree(state, params.thread_id).await?;
            let result: ThreadCommitResult = state
                .vcs
                .commit_all(&path, message)
                .await
                .map_err(vcs_error)?;
            to_value(&result)
        }
        Method::ThreadPush => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadPushParams = parse_params(request)?;
            let (_detail, path) = thread_worktree(state, params.thread_id).await?;
            let result = state.vcs.push(&path).await.map_err(vcs_error)?;
            to_value(&result)
        }
        Method::ThreadPr => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadPrParams = parse_params(request)?;
            let (_detail, path) = thread_worktree(state, params.thread_id).await?;
            let result = state
                .vcs
                .create_pr(
                    &path,
                    params.title.as_deref(),
                    params.body.as_deref(),
                    params.draft,
                )
                .await
                .map_err(vcs_error)?;
            to_value(&result)
        }
        Method::ActivityList => {
            check_scopes(scopes, Scopes::READ)?;
            let params = optional_params::<ActivityListParams>(request)?.unwrap_or_default();
            let entries = state
                .store
                .list_activity(params.thread_id, params.limit)
                .await
                .map_err(store_error)?;
            to_value(&ActivityListResult { entries })
        }
        Method::Unknown(_) => unreachable!("déjà traité"),
    }
}

/// Notifie les clients connectés de l'arrêt prochain du serveur.
pub fn publish_stopping(orchestrator: &Orchestrator, reason: Option<String>) {
    if let Ok(notification) = rucher_protocol::Notification::new(
        NotificationMethod::ServerStopping,
        &ServerStopping { reason },
    ) {
        orchestrator.publish(notification);
    }
}
