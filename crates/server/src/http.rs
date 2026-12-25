use std::net::SocketAddr;
use std::path::{Path, PathBuf};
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
    ActivityListParams, ActivityListResult, AgentRestartSessionParams, AgentRestartSessionResult,
    DiffScope, ErrorCode, FsListParams, FsListResult, FsReadParams, FsWriteParams, FsWriteResult,
    InitializeParams, InitializeResult, Method, NotificationMethod, PROTOCOL_VERSION,
    PermissionRespondParams, PermissionRespondResult, Project, ProjectAddParams, ProjectId,
    ProjectListResult, ProviderListResult, ProviderModelsParams, ProviderModelsResult, Request,
    Response, RpcError, ServerStopping, SettingsDefaults, SettingsGetParams, SettingsResult,
    SettingsUpdateParams, TerminalCloseParams, TerminalCreateParams, TerminalInputParams,
    TerminalListParams, TerminalListResult, TerminalOkResult, TerminalResizeParams,
    ThreadCheckpointDiffParams, ThreadCommitParams, ThreadCommitResult, ThreadCommitsParams,
    ThreadCommitsResult, ThreadCreateParams, ThreadDetail, ThreadDiffParams, ThreadForkParams,
    ThreadGetParams, ThreadId, ThreadListParams, ThreadListResult, ThreadOrganizeParams,
    ThreadPrParams, ThreadPushParams, ThreadQueueEditParams, ThreadQueueParams, ThreadQueueResult,
    ThreadQueueRunParams, ThreadRewindParams, ThreadRollbackParams, ThreadSearchParams,
    ThreadSearchResult, ThreadSendParams, ThreadSendResult, ThreadStopParams, ThreadSummary,
    ThreadUnarchiveParams, ThreadUpdateParams,
};
use rucher_store::StoreError;
use rucher_vcs::VcsError;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::{Semaphore, broadcast, mpsc};
use tokio::task::JoinSet;

use crate::auth::{AuthError, AuthState, PAIRING_TTL_MS, Scopes};
use crate::fs_ops;
use crate::now_ms;
use crate::terminal::TerminalManager;
use crate::{Orchestrator, OrchestratorError, ServerError};

/// État partagé du serveur HTTP/WS.
pub struct AppState {
    pub orchestrator: Orchestrator,
    pub store: rucher_store::Store,
    pub vcs: Arc<rucher_vcs::Vcs>,
    pub registry: Arc<rucher_providers::ProviderRegistry>,
    pub auth: Arc<AuthState>,
    pub terminals: TerminalManager,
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
            terminals: TerminalManager::new(),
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

/// Nombre maximal de requêtes traitées simultanément par connexion WebSocket.
const MAX_IN_FLIGHT_REQUESTS: usize = 64;

async fn connection_loop(socket: WebSocket, state: Arc<AppState>, scopes: Scopes) {
    let (mut sink, mut stream) = socket.split();
    let mut notifications = state.orchestrator.subscribe();
    let mut initialized = false;
    let (responses_tx, mut responses_rx) = mpsc::channel::<Response>(MAX_IN_FLIGHT_REQUESTS);
    let in_flight = Arc::new(Semaphore::new(MAX_IN_FLIGHT_REQUESTS));
    let mut tasks: JoinSet<()> = JoinSet::new();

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
            response = responses_rx.recv() => {
                let Some(response) = response else { break };
                let Ok(payload) = serde_json::to_string(&response) else { continue };
                if sink.send(Message::Text(payload.into())).await.is_err() {
                    break;
                }
            }
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
            incoming = stream.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        let immediate = handle_request_text(
                            &state,
                            scopes,
                            &mut initialized,
                            &in_flight,
                            &responses_tx,
                            &mut tasks,
                            text.as_str(),
                        )
                        .await;
                        if let Some(response) = immediate {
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
    tasks.abort_all();
}

/// Traite un message texte entrant.
///
/// Retourne `Some(response)` pour les réponses immédiates (parse error,
/// `initialize`, erreur de protocole, limite de concurrence). Les autres
/// requêtes sont exécutées dans une tâche dédiée et leur réponse revient par
/// `responses`, sans bloquer les notifications ni les autres requêtes.
#[allow(clippy::too_many_arguments)]
async fn handle_request_text(
    state: &Arc<AppState>,
    scopes: Scopes,
    initialized: &mut bool,
    in_flight: &Arc<Semaphore>,
    responses: &mpsc::Sender<Response>,
    tasks: &mut JoinSet<()>,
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
    if matches!(request.method, Method::Unknown(_)) {
        let error = protocol_error(
            ErrorCode::MethodNotFound,
            format!("méthode inconnue: {}", request.method),
        );
        return Some(Response::err(request.id, error));
    }
    if !*initialized {
        if request.method != Method::Initialize {
            return Some(Response::err(
                request.id,
                protocol_error(
                    ErrorCode::InvalidRequest,
                    "initialize requis avant toute autre méthode",
                ),
            ));
        }
        return Some(match dispatch(state, scopes, &request).await {
            Ok(value) => {
                *initialized = true;
                Response::ok_value(request.id, value)
            }
            Err(error) => Response::err(request.id, error),
        });
    }
    let Ok(permit) = Arc::clone(in_flight).try_acquire_owned() else {
        return Some(Response::err(
            request.id,
            protocol_error(
                ErrorCode::InternalError,
                "trop de requêtes concurrentes sur cette connexion",
            ),
        ));
    };
    let state = Arc::clone(state);
    let responses = responses.clone();
    tasks.spawn(async move {
        let _permit = permit;
        let response = match dispatch(&state, scopes, &request).await {
            Ok(value) => Response::ok_value(request.id, value),
            Err(error) => Response::err(request.id, error),
        };
        let _ = responses.send(response).await;
    });
    None
}

/// Transforme l'échec d'une tâche `spawn_blocking` (panic/annulation) en erreur RPC.
fn blocking_join_error(label: &'static str, err: tokio::task::JoinError) -> RpcError {
    protocol_error(
        ErrorCode::InternalError,
        format!("{label}: tâche bloquante interrompue: {err}"),
    )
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
        StoreError::RunNotFound(id) => {
            protocol_error(ErrorCode::NotFound, format!("run {id} introuvable"))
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
            | DomainError::ThreadNotArchived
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
            | DomainError::RunNotQueued(_)
            | DomainError::MessageNotFound(_)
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

async fn thread_workspace(state: &AppState, thread_id: ThreadId) -> Result<PathBuf, RpcError> {
    let detail = thread_detail(state, thread_id).await?;
    if let Some(worktree) = &detail.summary.worktree {
        return Ok(PathBuf::from(&worktree.path));
    }
    let projections = state.store.load_projections().await.map_err(store_error)?;
    projections
        .projects
        .into_iter()
        .find(|project| project.id == detail.summary.project_id)
        .map(|project| PathBuf::from(project.path))
        .ok_or_else(|| protocol_error(ErrorCode::NotFound, "projet du thread introuvable"))
}

async fn project_for_thread(state: &AppState, detail: &ThreadDetail) -> Result<Project, RpcError> {
    let projections = state.store.load_projections().await.map_err(store_error)?;
    projections
        .projects
        .into_iter()
        .find(|project| project.id == detail.summary.project_id)
        .ok_or_else(|| protocol_error(ErrorCode::NotFound, "projet du thread introuvable"))
}

/// Refuse les opérations dont le répertoire de projet n'existe plus.
fn ensure_project_directory(project: &Project) -> Result<(), RpcError> {
    if Path::new(&project.path).is_dir() {
        Ok(())
    } else {
        Err(protocol_error(
            ErrorCode::InvalidParams,
            format!("répertoire du projet introuvable: {}", project.path),
        ))
    }
}

async fn queue_result(
    state: &AppState,
    thread_id: ThreadId,
) -> Result<ThreadQueueResult, RpcError> {
    let detail = thread_detail(state, thread_id).await?;
    Ok(ThreadQueueResult {
        thread_id,
        turns: detail.queue,
    })
}

async fn settings_result(state: &AppState) -> Result<SettingsResult, RpcError> {
    let defaults = state
        .store
        .get_meta("settings.defaults".to_owned())
        .await
        .map_err(store_error)?
        .and_then(|raw| serde_json::from_str::<SettingsDefaults>(&raw).ok())
        .unwrap_or_default();
    let data_dir = rucher_store::resolve_data_dir()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    let config_path = rucher_store::resolve_config_path()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    Ok(SettingsResult {
        defaults,
        providers: state.registry.list(),
        data_dir,
        config_path,
    })
}

async fn dispatch(
    state: &Arc<AppState>,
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
    let _ = &state.terminals;

    match method {
        Method::Initialize => {
            let params: InitializeParams = parse_params(request)?;
            params.validate()?;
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
            ensure_project_directory(&project)?;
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
            ensure_project_directory(&project)?;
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
            if !info.capabilities.permission_modes.is_empty()
                && !info
                    .capabilities
                    .permission_modes
                    .contains(&params.runtime_mode)
            {
                return Err(protocol_error(
                    ErrorCode::InvalidParams,
                    format!(
                        "mode {:?} non supporté par le provider {}",
                        params.runtime_mode, params.provider_id
                    ),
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
            let worktree = if let Some(reuse_path) = params
                .reuse_worktree_path
                .as_deref()
                .map(str::trim)
                .filter(|path| !path.is_empty())
            {
                if !project.is_git {
                    return Err(protocol_error(
                        ErrorCode::InvalidParams,
                        "worktree indisponible pour un projet local sans Git",
                    ));
                }
                let path = PathBuf::from(reuse_path);
                if !path.is_dir() {
                    return Err(protocol_error(
                        ErrorCode::InvalidParams,
                        format!("worktree introuvable: {reuse_path}"),
                    ));
                }
                let branch = state.vcs.current_branch(&path).await.map_err(vcs_error)?;
                Some(rucher_protocol::WorktreeInfo {
                    path: path.to_string_lossy().into_owned(),
                    branch,
                })
            } else if params.use_worktree {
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
            let params =
                optional_params::<ThreadListParams>(request)?.unwrap_or(ThreadListParams {
                    project_id: None,
                    include_archived: false,
                });
            let mut threads: Vec<ThreadSummary> = state
                .store
                .list_threads(params.include_archived)
                .await
                .map_err(store_error)?
                .into_iter()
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
            let detail = thread_detail(state, params.thread_id).await?;
            let project = project_for_thread(state, &detail).await?;
            ensure_project_directory(&project)?;
            let outcome = state
                .orchestrator
                .send_message_with(
                    params.thread_id,
                    params.content,
                    params.attachments,
                    params.mode,
                )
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
            state.terminals.close_thread(params.thread_id);
            let detail = thread_detail(state, params.thread_id).await?;
            to_value(&detail.summary)
        }
        Method::ThreadUpdate => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadUpdateParams = parse_params(request)?;
            let detail = thread_detail(state, params.thread_id).await?;
            let project = project_for_thread(state, &detail).await?;
            ensure_project_directory(&project)?;
            if let Some(provider_id) = params.provider_id.as_deref() {
                let provider = state.registry.get(provider_id).ok_or_else(|| {
                    protocol_error(
                        ErrorCode::NotFound,
                        format!("provider inconnu: {provider_id}"),
                    )
                })?;
                if !provider.info().available {
                    return Err(protocol_error(
                        ErrorCode::ProviderUnavailable,
                        format!("provider indisponible: {provider_id}"),
                    ));
                }
            }
            if let Some(mode) = params.runtime_mode {
                let provider_id = params
                    .provider_id
                    .clone()
                    .unwrap_or_else(|| detail.summary.provider_id.clone());
                if let Some(provider) = state.registry.get(&provider_id) {
                    let info = provider.info();
                    if !info.capabilities.permission_modes.is_empty()
                        && !info.capabilities.permission_modes.contains(&mode)
                    {
                        return Err(protocol_error(
                            ErrorCode::InvalidParams,
                            format!("mode {mode:?} non supporté par le provider {provider_id}"),
                        ));
                    }
                }
            }
            if params.provider_id.is_some() || params.model_id.is_some() {
                let provider_id = params
                    .provider_id
                    .clone()
                    .unwrap_or_else(|| detail.summary.provider_id.clone());
                let model_id = params
                    .model_id
                    .clone()
                    .unwrap_or_else(|| detail.summary.model_id.clone());
                if let Some(provider) = state.registry.get(&provider_id)
                    && let Ok(models) = provider.list_models(Path::new(&project.path)).await
                    && !models.is_empty()
                {
                    let model = models
                        .iter()
                        .find(|model| model.id == model_id)
                        .ok_or_else(|| {
                            protocol_error(
                                ErrorCode::InvalidParams,
                                format!("modèle inconnu: {model_id}"),
                            )
                        })?;
                    if let Some(variant) = params.model_variant.as_deref()
                        && !variant.trim().is_empty()
                        && !variant.trim().eq_ignore_ascii_case("default")
                        && !model
                            .variants
                            .iter()
                            .any(|candidate| candidate.id == variant.trim())
                    {
                        return Err(protocol_error(
                            ErrorCode::InvalidParams,
                            format!("variant inconnu pour {model_id}: {variant}"),
                        ));
                    }
                }
            }
            let model_variant = match params.model_variant {
                Some(variant) => {
                    let trimmed = variant.trim();
                    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("default") {
                        Some(None)
                    } else {
                        Some(Some(trimmed.to_owned()))
                    }
                }
                None if params.model_id.is_some() => Some(None),
                None => None,
            };
            state
                .orchestrator
                .update_thread(
                    params.thread_id,
                    params.title,
                    params.provider_id,
                    params.model_id,
                    model_variant,
                    params.runtime_mode,
                )
                .await
                .map_err(orchestrator_error)?;
            let detail = thread_detail(state, params.thread_id).await?;
            to_value(&detail)
        }
        Method::ThreadUnarchive => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadUnarchiveParams = parse_params(request)?;
            state
                .orchestrator
                .unarchive_thread(params.thread_id)
                .await
                .map_err(orchestrator_error)?;
            let detail = thread_detail(state, params.thread_id).await?;
            to_value(&detail.summary)
        }
        Method::ThreadOrganize => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadOrganizeParams = parse_params(request)?;
            let snoozed_until = if params.clear_snooze {
                Some(None)
            } else {
                params.snoozed_until.map(Some)
            };
            state
                .orchestrator
                .organize_thread(
                    params.thread_id,
                    params.title,
                    params.pinned,
                    params.settled,
                    snoozed_until,
                    params.mark_read,
                )
                .await
                .map_err(orchestrator_error)?;
            let detail = thread_detail(state, params.thread_id).await?;
            to_value(&detail.summary)
        }
        Method::ThreadQueueList => {
            check_scopes(scopes, Scopes::READ)?;
            let params: ThreadQueueParams = parse_params(request)?;
            to_value(&queue_result(state, params.thread_id).await?)
        }
        Method::ThreadQueueEdit => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadQueueEditParams = parse_params(request)?;
            state
                .orchestrator
                .edit_queued_turn(params.thread_id, params.run_id, params.content)
                .await
                .map_err(orchestrator_error)?;
            to_value(&queue_result(state, params.thread_id).await?)
        }
        Method::ThreadQueueRemove => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadQueueRunParams = parse_params(request)?;
            state
                .orchestrator
                .remove_queued_turn(params.thread_id, params.run_id)
                .await
                .map_err(orchestrator_error)?;
            to_value(&queue_result(state, params.thread_id).await?)
        }
        Method::ThreadQueuePromote => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadQueueRunParams = parse_params(request)?;
            state
                .orchestrator
                .promote_queued_turn(params.thread_id, params.run_id)
                .await
                .map_err(orchestrator_error)?;
            to_value(&queue_result(state, params.thread_id).await?)
        }
        Method::ThreadFork => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadForkParams = parse_params(request)?;
            let source = thread_detail(state, params.thread_id).await?;
            let project = project_for_thread(state, &source).await?;
            ensure_project_directory(&project)?;
            let cut_index = match params.from_message_id {
                Some(message_id) => source
                    .messages
                    .iter()
                    .position(|message| message.id == message_id)
                    .ok_or_else(|| {
                        protocol_error(ErrorCode::NotFound, "message de fork introuvable")
                    })?,
                None => source.messages.len().saturating_sub(1),
            };
            let copied: Vec<rucher_protocol::Message> = source
                .messages
                .iter()
                .take(cut_index + 1)
                .map(|message| rucher_protocol::Message {
                    id: rucher_protocol::MessageId::new(),
                    thread_id: ThreadId::new(),
                    run_id: None,
                    role: message.role,
                    content: message.content.clone(),
                    usage: message.usage,
                    attachments: message.attachments.clone(),
                    created_at: message.created_at,
                })
                .collect();
            let new_thread_id = ThreadId::new();
            let worktree = if params.use_worktree && project.is_git {
                Some(
                    state
                        .vcs
                        .create_worktree(&project, new_thread_id)
                        .await
                        .map_err(vcs_error)?,
                )
            } else {
                source
                    .summary
                    .worktree
                    .clone()
                    .filter(|_| params.use_worktree)
            };
            let conversation_rollback = state
                .registry
                .get(&source.summary.provider_id)
                .map(|provider| provider.info().capabilities.conversation_rollback)
                .unwrap_or(false);
            let config = rucher_core::ThreadConfig {
                project_id: source.summary.project_id,
                title: params
                    .title
                    .filter(|title| !title.trim().is_empty())
                    .unwrap_or_else(|| format!("Fork — {}", source.summary.title)),
                provider_id: source.summary.provider_id.clone(),
                model_id: source.summary.model_id.clone(),
                model_variant: source.summary.model_variant.clone(),
                runtime_mode: source.summary.runtime_mode,
                worktree,
                conversation_rollback,
            };
            if let Err(err) = state
                .orchestrator
                .create_thread_with_id(new_thread_id, config)
                .await
            {
                let _ = state
                    .vcs
                    .remove_worktree(&project, new_thread_id, true)
                    .await;
                return Err(orchestrator_error(err));
            }
            let seeded: Vec<rucher_protocol::Message> = copied
                .into_iter()
                .map(|mut message| {
                    message.thread_id = new_thread_id;
                    message
                })
                .collect();
            if !seeded.is_empty()
                && let Err(err) = state
                    .orchestrator
                    .seed_messages(new_thread_id, seeded)
                    .await
            {
                return Err(orchestrator_error(err));
            }
            let detail = thread_detail(state, new_thread_id).await?;
            to_value(&detail)
        }
        Method::ThreadRewind => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: ThreadRewindParams = parse_params(request)?;
            let detail = thread_detail(state, params.thread_id).await?;
            let target = detail
                .messages
                .iter()
                .find(|message| message.id == params.from_message_id)
                .ok_or_else(|| protocol_error(ErrorCode::NotFound, "message introuvable"))?;
            if params.restore_files {
                let Some(worktree) = detail.summary.worktree.as_ref() else {
                    return Err(protocol_error(
                        ErrorCode::InvalidState,
                        "thread sans worktree Git",
                    ));
                };
                let checkpoint = detail
                    .checkpoints
                    .iter()
                    .filter(|checkpoint| checkpoint.created_at <= target.created_at)
                    .max_by_key(|checkpoint| checkpoint.created_at);
                let Some(checkpoint) = checkpoint else {
                    return Err(protocol_error(
                        ErrorCode::InvalidState,
                        "aucun checkpoint antérieur au message",
                    ));
                };
                state
                    .vcs
                    .restore_checkpoint(Path::new(&worktree.path), &checkpoint.commit)
                    .await
                    .map_err(vcs_error)?;
            }
            if let Some(provider) = state.registry.get(&detail.summary.provider_id)
                && provider.info().capabilities.conversation_rollback
            {
                provider
                    .rollback_conversation(params.thread_id, 1)
                    .await
                    .map_err(|err| protocol_error(ErrorCode::ProviderError, err.to_string()))?;
            }
            state
                .orchestrator
                .rewind_thread(
                    params.thread_id,
                    params.from_message_id,
                    params.restore_files,
                )
                .await
                .map_err(orchestrator_error)?;
            let detail = thread_detail(state, params.thread_id).await?;
            to_value(&detail)
        }
        Method::ThreadSearch => {
            check_scopes(scopes, Scopes::READ)?;
            let params: ThreadSearchParams = parse_params(request)?;
            let result: ThreadSearchResult = state
                .store
                .search_threads(
                    params.query,
                    params.project_id,
                    params.include_archived,
                    params.limit,
                )
                .await
                .map_err(store_error)?;
            to_value(&result)
        }
        Method::ThreadCommits => {
            check_scopes(scopes, Scopes::READ)?;
            let params: ThreadCommitsParams = parse_params(request)?;
            let (_detail, path) = thread_worktree(state, params.thread_id).await?;
            let commits = state
                .vcs
                .list_commits(&path, params.limit.unwrap_or(50))
                .await
                .map_err(vcs_error)?;
            to_value(&ThreadCommitsResult { commits })
        }
        Method::ThreadCheckpointDiff => {
            check_scopes(scopes, Scopes::READ)?;
            let params: ThreadCheckpointDiffParams = parse_params(request)?;
            let (detail, path) = thread_worktree(state, params.thread_id).await?;
            let checkpoint = detail
                .checkpoints
                .iter()
                .find(|checkpoint| checkpoint.id == params.checkpoint_id)
                .ok_or_else(|| protocol_error(ErrorCode::NotFound, "checkpoint introuvable"))?;
            let diff = state
                .vcs
                .diff_revs(&path, &checkpoint.commit, None)
                .await
                .map_err(vcs_error)?;
            to_value(&diff)
        }
        Method::FsList => {
            check_scopes(scopes, Scopes::READ)?;
            let params: FsListParams = parse_params(request)?;
            let root = thread_workspace(state, params.thread_id).await?;
            let entries = tokio::task::spawn_blocking(move || {
                fs_ops::list_entries(&root, params.path.as_deref(), 500)
            })
            .await
            .map_err(|err| blocking_join_error("fs.list", err))?
            .map_err(|err| protocol_error(ErrorCode::InvalidParams, err))?;
            to_value(&FsListResult { entries })
        }
        Method::FsRead => {
            check_scopes(scopes, Scopes::READ)?;
            let params: FsReadParams = parse_params(request)?;
            let root = thread_workspace(state, params.thread_id).await?;
            let file = tokio::task::spawn_blocking(move || {
                fs_ops::read_file(&root, &params.path, 256 * 1024)
            })
            .await
            .map_err(|err| blocking_join_error("fs.read", err))?
            .map_err(|err| protocol_error(ErrorCode::InvalidParams, err))?;
            to_value(&file)
        }
        Method::FsWrite => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: FsWriteParams = parse_params(request)?;
            let root = thread_workspace(state, params.thread_id).await?;
            let path = params.path.clone();
            let hash = tokio::task::spawn_blocking(move || {
                fs_ops::write_file(
                    &root,
                    &params.path,
                    &params.content,
                    params.expected_hash.as_deref(),
                    1024 * 1024,
                )
            })
            .await
            .map_err(|err| blocking_join_error("fs.write", err))?
            .map_err(|err| protocol_error(ErrorCode::InvalidParams, err))?;
            to_value(&FsWriteResult { path, hash })
        }
        Method::TerminalList => {
            check_scopes(scopes, Scopes::READ)?;
            let params: TerminalListParams = parse_params(request)?;
            to_value(&TerminalListResult {
                terminals: state.terminals.list(params.thread_id),
            })
        }
        Method::TerminalCreate => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: TerminalCreateParams = parse_params(request)?;
            let root = thread_workspace(state, params.thread_id).await?;
            let terminals = state.terminals.clone();
            let orchestrator = state.orchestrator.clone();
            let info = tokio::task::spawn_blocking(move || {
                terminals.create(
                    params.thread_id,
                    &root,
                    params.shell,
                    params.cols,
                    params.rows,
                    orchestrator,
                )
            })
            .await
            .map_err(|err| blocking_join_error("terminal.create", err))?
            .map_err(|err| protocol_error(ErrorCode::InternalError, err))?;
            to_value(&info)
        }
        Method::TerminalInput => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: TerminalInputParams = parse_params(request)?;
            let terminals = state.terminals.clone();
            tokio::task::spawn_blocking(move || {
                terminals.input(params.thread_id, &params.terminal_id, &params.data)
            })
            .await
            .map_err(|err| blocking_join_error("terminal.input", err))?
            .map_err(|err| protocol_error(ErrorCode::NotFound, err))?;
            to_value(&TerminalOkResult { ok: true })
        }
        Method::TerminalResize => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: TerminalResizeParams = parse_params(request)?;
            let terminals = state.terminals.clone();
            tokio::task::spawn_blocking(move || {
                terminals.resize(
                    params.thread_id,
                    &params.terminal_id,
                    params.cols,
                    params.rows,
                )
            })
            .await
            .map_err(|err| blocking_join_error("terminal.resize", err))?
            .map_err(|err| protocol_error(ErrorCode::NotFound, err))?;
            to_value(&TerminalOkResult { ok: true })
        }
        Method::TerminalClose => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: TerminalCloseParams = parse_params(request)?;
            let terminals = state.terminals.clone();
            tokio::task::spawn_blocking(move || {
                terminals.close(params.thread_id, &params.terminal_id)
            })
            .await
            .map_err(|err| blocking_join_error("terminal.close", err))?
            .map_err(|err| protocol_error(ErrorCode::NotFound, err))?;
            to_value(&TerminalOkResult { ok: true })
        }
        Method::SettingsGet => {
            check_scopes(scopes, Scopes::READ)?;
            let _params: SettingsGetParams =
                optional_params::<SettingsGetParams>(request)?.unwrap_or_default();
            to_value(&settings_result(state).await?)
        }
        Method::SettingsUpdate => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: SettingsUpdateParams = parse_params(request)?;
            let serialized = serde_json::to_string(&params.defaults).map_err(|err| {
                protocol_error(ErrorCode::InternalError, format!("sérialisation: {err}"))
            })?;
            state
                .store
                .set_meta("settings.defaults".to_owned(), serialized)
                .await
                .map_err(store_error)?;
            to_value(&settings_result(state).await?)
        }
        Method::AgentRestartSession => {
            check_scopes(scopes, Scopes::OPERATE)?;
            let params: AgentRestartSessionParams = parse_params(request)?;
            let _ = thread_detail(state, params.thread_id).await?;
            let key = format!("provider_session:{}", params.thread_id);
            state.store.delete_meta(key).await.map_err(store_error)?;
            to_value(&AgentRestartSessionResult { cleared: true })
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
            let (detail, path) = thread_worktree(state, params.thread_id).await?;
            let diff = match params.scope {
                DiffScope::Uncommitted => state.vcs.diff(&path).await.map_err(vcs_error)?,
                DiffScope::Turn => {
                    let checkpoint = match params.run_id {
                        Some(run_id) => detail
                            .checkpoints
                            .iter()
                            .find(|checkpoint| checkpoint.run_id == run_id)
                            .cloned(),
                        None => detail.checkpoints.last().cloned(),
                    };
                    let Some(checkpoint) = checkpoint else {
                        return Err(protocol_error(
                            ErrorCode::InvalidState,
                            "aucun checkpoint pour ce tour",
                        ));
                    };
                    let index = detail
                        .checkpoints
                        .iter()
                        .position(|item| item.id == checkpoint.id)
                        .unwrap_or(0);
                    if index > 0 {
                        let previous = &detail.checkpoints[index - 1];
                        state
                            .vcs
                            .diff_revs(&path, &previous.commit, Some(&checkpoint.commit))
                            .await
                            .map_err(vcs_error)?
                    } else {
                        state
                            .vcs
                            .diff_commit(&path, &checkpoint.commit)
                            .await
                            .map_err(vcs_error)?
                    }
                }
                DiffScope::Branch => state
                    .vcs
                    .diff_against_base(&path, params.base.as_deref())
                    .await
                    .map_err(vcs_error)?,
                DiffScope::Commit => {
                    let commit = params.commit.as_deref().ok_or_else(|| {
                        protocol_error(ErrorCode::InvalidParams, "hash de commit manquant")
                    })?;
                    state
                        .vcs
                        .diff_commit(&path, commit)
                        .await
                        .map_err(vcs_error)?
                }
            };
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
