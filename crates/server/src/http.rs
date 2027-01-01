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
    AttachmentUploadParams, ConfigGetParams, ConfigUpdateParams, DiffScope, ErrorCode,
    FsDeleteParams, FsDeleteResult, FsListParams, FsListResult, FsMkdirParams, FsMkdirResult,
    FsMoveParams, FsMoveResult, FsReadParams, FsRenameParams, FsRenameResult, FsSearchParams,
    FsWriteParams, FsWriteResult, InitializeParams, InitializeResult, Method, NotificationMethod,
    PROTOCOL_VERSION, PermissionRespondParams, PermissionRespondResult, Project, ProjectAddParams,
    ProjectId, ProjectListResult, ProviderListResult, ProviderModelsParams, ProviderModelsResult,
    Request, Response, RpcError, ServerStopping, SettingsDefaults, SettingsGetParams,
    SettingsResult, SettingsUpdateParams, TerminalCloseParams, TerminalCreateParams,
    TerminalInputParams, TerminalListParams, TerminalListResult, TerminalOkResult,
    TerminalResizeParams, ThreadCheckpointDiffParams, ThreadCommitParams, ThreadCommitResult,
    ThreadCommitsParams, ThreadCommitsResult, ThreadCreateParams, ThreadDetail, ThreadDiffParams,
    ThreadExportParams, ThreadForkParams, ThreadGetParams, ThreadId, ThreadListParams,
    ThreadListResult, ThreadOrganizeParams, ThreadPrParams, ThreadPushParams,
    ThreadQueueEditParams, ThreadQueueParams, ThreadQueueResult, ThreadQueueRunParams,
    ThreadRewindParams, ThreadRollbackParams, ThreadSearchParams, ThreadSearchResult,
    ThreadSendParams, ThreadSendResult, ThreadStopParams, ThreadSummary, ThreadUnarchiveParams,
    ThreadUpdateParams,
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
use crate::registry::SharedRegistry;
use crate::terminal::TerminalManager;
use crate::{Orchestrator, OrchestratorError, ServerError};

mod rpc_review;
mod rpc_setup;
mod rpc_threads;

/// État partagé du serveur HTTP/WS.
pub struct AppState {
    pub orchestrator: Orchestrator,
    pub store: rucher_store::Store,
    pub vcs: Arc<rucher_vcs::Vcs>,
    pub registry: SharedRegistry,
    pub auth: Arc<AuthState>,
    pub terminals: TerminalManager,
    /// Chemin explicite de `config.toml` (défini par le binaire local et les
    /// tests) ; `None` retombe sur `rucher_store::resolve_config_path()`.
    pub config_path: Option<PathBuf>,
}

impl AppState {
    pub fn new(
        orchestrator: Orchestrator,
        store: rucher_store::Store,
        vcs: Arc<rucher_vcs::Vcs>,
        registry: impl Into<SharedRegistry>,
        auth: Arc<AuthState>,
    ) -> Self {
        Self {
            orchestrator,
            store,
            vcs,
            registry: registry.into(),
            auth,
            terminals: TerminalManager::new(),
            config_path: None,
        }
    }

    /// Fixe le chemin de `config.toml` lu/écrit par `config.get`/`config.update`.
    pub fn with_config_path(mut self, path: PathBuf) -> Self {
        self.config_path = Some(path);
        self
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
    match state
        .auth
        .redeem_pairing_code_persisted(&body.code, now_ms())
        .await
    {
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
        Err(AuthError::RandomUnavailable) => http_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "OS randomness unavailable",
        ),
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
    let code = match state.auth.create_pairing_code(now) {
        Ok(code) => code,
        Err(AuthError::RandomUnavailable) => {
            return http_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "OS randomness unavailable",
            );
        }
        Err(_) => {
            return http_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "pairing code generation failed",
            );
        }
    };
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
    ws.max_message_size(MAX_WS_MESSAGE_BYTES)
        .max_frame_size(MAX_WS_MESSAGE_BYTES)
        .on_upgrade(move |socket| connection_loop(socket, state, scopes))
}

/// Taille maximale d'un message WebSocket (16 Mio : images base64 incluses).
const MAX_WS_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

/// Nombre maximal de requêtes traitées simultanément par connexion WebSocket.
const MAX_IN_FLIGHT_REQUESTS: usize = 64;

async fn connection_loop(socket: WebSocket, state: Arc<AppState>, scopes: Scopes) {
    let (mut sink, mut stream) = socket.split();
    // Trames pré-sérialisées une seule fois à la publication (`Orchestrator::
    // publish` / acteur) et partagées entre toutes les connexions WS : aucun
    // `serde_json::to_string` par connexion ici.
    // Pas de filtrage par projet/thread : les notifications ne portent pas
    // toutes un thread (ex. `server.stopping`) et la TUI attend le flux
    // complet ; un filtrage exigerait un changement de protocole. Sur
    // `Lagged`, la connexion est fermée (comportement inchangé) : le client
    // se reconnecte et refait un snapshot complet.
    let mut notifications = state.orchestrator.subscribe_frames();
    let mut initialized = false;
    let (responses_tx, mut responses_rx) = mpsc::channel::<Response>(MAX_IN_FLIGHT_REQUESTS);
    let in_flight = Arc::new(Semaphore::new(MAX_IN_FLIGHT_REQUESTS));
    let mut tasks: JoinSet<()> = JoinSet::new();

    loop {
        tokio::select! {
            outgoing = notifications.recv() => {
                match outgoing {
                    Ok(frame) => {
                        // axum `Utf8Bytes` n'a pas de `From<Arc<str>>` : une
                        // copie mémoire par connexion reste nécessaire côté
                        // transport, mais la sérialisation JSON n'a eu lieu
                        // qu'une fois, à la publication.
                        if sink.send(Message::Text((&*frame).into())).await.is_err() {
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
                        let immediate = handle_request_text(HandleRequestParams {
                            state: &state,
                            scopes,
                            initialized: &mut initialized,
                            in_flight: &in_flight,
                            responses: &responses_tx,
                            tasks: &mut tasks,
                            text: text.as_str(),
                        })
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
/// Paramètres de [`handle_request_text`].
struct HandleRequestParams<'a> {
    state: &'a Arc<AppState>,
    scopes: Scopes,
    initialized: &'a mut bool,
    in_flight: &'a Arc<Semaphore>,
    responses: &'a mpsc::Sender<Response>,
    tasks: &'a mut JoinSet<()>,
    text: &'a str,
}

async fn handle_request_text(params: HandleRequestParams<'_>) -> Option<Response> {
    let HandleRequestParams {
        state,
        scopes,
        initialized,
        in_flight,
        responses,
        tasks,
        text,
    } = params;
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
            | DomainError::RestoreNotPending(_)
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
        OrchestratorError::RestoreFailed(message) => {
            // Échec de restauration (provider ou Git) : le thread est revenu
            // intact au repos, ce n'est ni une indisponibilité provider ni
            // un état de thread invalide.
            protocol_error(ErrorCode::InternalError, message)
        }
        OrchestratorError::RestoreTimeout => {
            protocol_error(ErrorCode::InternalError, "délai de restauration dépassé")
        }
        OrchestratorError::Store(err) => store_error(err),
        OrchestratorError::Closed => {
            protocol_error(ErrorCode::InternalError, "orchestrator arrêté")
        }
    }
}

/// Normalise et valide un `agent_id` RPC : trim, refus du vide, et agent
/// actif connu du catalogue. `None` reste `None`.
fn validated_agent_id(
    state: &AppState,
    agent_id: Option<String>,
) -> Result<Option<String>, RpcError> {
    let Some(agent_id) = agent_id else {
        return Ok(None);
    };
    let agent_id = agent_id.trim();
    if agent_id.is_empty() {
        return Err(protocol_error(
            ErrorCode::InvalidParams,
            "agentId ne doit pas être vide",
        ));
    }
    if state.registry.agents().get(agent_id).is_none() {
        return Err(protocol_error(
            ErrorCode::InvalidParams,
            format!("agent inconnu ou désactivé: {agent_id}"),
        ));
    }
    Ok(Some(agent_id.to_owned()))
}

/// Vrai si le thread est piloté par un agent délégant (orchestrateur) :
/// le rollback conversationnel natif y est inapplicable (un run = plusieurs
/// tours provider), voir la garde des handlers rollback/rewind.
fn agent_delegates(state: &AppState, agent_id: Option<&str>) -> bool {
    let Some(agent_id) = agent_id else {
        return false;
    };
    state
        .registry
        .agents()
        .get(agent_id)
        .is_some_and(|agent| agent.delegates)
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

async fn thread_summary(state: &AppState, thread_id: ThreadId) -> Result<ThreadSummary, RpcError> {
    state
        .store
        .get_thread_summary(thread_id)
        .await
        .map_err(store_error)?
        .ok_or_else(|| {
            protocol_error(
                ErrorCode::NotFound,
                format!("thread {thread_id} introuvable"),
            )
        })
}

/// Garde pure (aucune mutation) miroir de `decide` pour les handlers qui
/// mutent provider/filesystem avant la commande de domaine
/// (`thread.archive`, `thread.rewind`) : le thread doit être actif, sans
/// run actif ni file en attente.
fn ensure_thread_idle(detail: &ThreadDetail) -> Result<(), RpcError> {
    if detail.summary.archived {
        return Err(protocol_error(
            ErrorCode::InvalidState,
            DomainError::ThreadArchived.to_string(),
        ));
    }
    ensure_no_pending_restore(detail)?;
    if detail.summary.active_run.is_some() || !detail.queue.is_empty() {
        return Err(protocol_error(
            ErrorCode::InvalidState,
            DomainError::ThreadBusy.to_string(),
        ));
    }
    Ok(())
}

/// Refuse toute opération pendant une restauration en cours (time travel) :
/// le thread est occupé jusqu'à `RestoreCompleted`/`RestoreFailed`.
fn ensure_no_pending_restore(detail: &ThreadDetail) -> Result<(), RpcError> {
    if detail.summary.pending_restore.is_some() {
        return Err(protocol_error(
            ErrorCode::InvalidState,
            DomainError::ThreadBusy.to_string(),
        ));
    }
    Ok(())
}

/// Résout le dépôt Git d'un thread : son worktree s'il en a un (et qu'il
/// existe), sinon le répertoire du projet quand celui-ci est un dépôt Git
/// (thread créé avec `useWorktree=false`). Les projets locaux sans Git sont
/// refusés avec un message mentionnant toujours le worktree Git.
async fn thread_git_path(
    state: &AppState,
    thread_id: ThreadId,
) -> Result<(rucher_store::ThreadGitInfo, std::path::PathBuf), RpcError> {
    let info = state
        .store
        .thread_git_info(thread_id)
        .await
        .map_err(store_error)?
        .ok_or_else(|| {
            protocol_error(
                ErrorCode::NotFound,
                format!("thread {thread_id} introuvable"),
            )
        })?;
    let worktree_path = info.worktree.as_ref().map(|worktree| worktree.path.clone());
    if let Some(worktree_path) = worktree_path {
        let path = std::path::PathBuf::from(&worktree_path);
        if path.exists() {
            return Ok((info, path));
        }
        return Err(protocol_error(
            ErrorCode::InvalidState,
            format!("worktree Git introuvable: {worktree_path}"),
        ));
    }
    let project = state
        .store
        .get_project(info.project_id)
        .await
        .map_err(store_error)?;
    match project {
        Some(project) if project.is_git && Path::new(&project.path).is_dir() => {
            Ok((info, PathBuf::from(project.path)))
        }
        Some(project) if project.is_git => Err(protocol_error(
            ErrorCode::InvalidState,
            format!(
                "thread sans worktree Git (dépôt Git du projet introuvable: {})",
                project.path
            ),
        )),
        Some(_) => Err(protocol_error(
            ErrorCode::InvalidState,
            "thread sans worktree Git (projet local sans Git)",
        )),
        None => Err(protocol_error(
            ErrorCode::InvalidState,
            "thread sans worktree Git (projet du thread introuvable)",
        )),
    }
}

async fn thread_workspace(state: &AppState, thread_id: ThreadId) -> Result<PathBuf, RpcError> {
    let info = state
        .store
        .thread_workspace_info(thread_id)
        .await
        .map_err(store_error)?
        .ok_or_else(|| {
            protocol_error(
                ErrorCode::NotFound,
                format!("thread {thread_id} introuvable"),
            )
        })?;
    // Aucun accès fichiers/terminal pendant une restauration en cours.
    if info.pending_restore {
        return Err(protocol_error(
            ErrorCode::InvalidState,
            DomainError::ThreadBusy.to_string(),
        ));
    }
    if let Some(worktree_path) = info.worktree_path {
        return Ok(PathBuf::from(worktree_path));
    }
    let project = state
        .store
        .get_project(info.project_id)
        .await
        .map_err(store_error)?
        .ok_or_else(|| protocol_error(ErrorCode::NotFound, "projet du thread introuvable"))?;
    Ok(PathBuf::from(project.path))
}

async fn project_for_thread(state: &AppState, detail: &ThreadDetail) -> Result<Project, RpcError> {
    state
        .store
        .get_project(detail.summary.project_id)
        .await
        .map_err(store_error)?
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
    let turns = state
        .store
        .load_queue(thread_id)
        .await
        .map_err(store_error)?
        .ok_or_else(|| {
            protocol_error(
                ErrorCode::NotFound,
                format!("thread {thread_id} introuvable"),
            )
        })?;
    Ok(ThreadQueueResult { thread_id, turns })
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
    let config_path = match &state.config_path {
        Some(path) => path.to_string_lossy().into_owned(),
        None => rucher_store::resolve_config_path()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default(),
    };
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

    if rpc_threads::handles(method) {
        return rpc_threads::dispatch(state, scopes, request).await;
    }
    if rpc_review::handles(method) {
        return rpc_review::dispatch(state, scopes, request).await;
    }
    if rpc_setup::handles(method) {
        return rpc_setup::dispatch(state, scopes, request).await;
    }
    Err(protocol_error(
        ErrorCode::MethodNotFound,
        format!("méthode inconnue: {method}"),
    ))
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
