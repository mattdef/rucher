//! Adaptateur ACP (Agent Client Protocol) : JSON-RPC 2.0 sur stdio de l'agent.

pub mod wire;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rucher_protocol::{
    ModelInfo, PermissionDecision, ProviderCapabilities, ProviderInfo, RuntimeMode, SubagentStatus,
    Usage,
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
const ANTIGRAVITY_CATALOG_PROBE_TIMEOUT: Duration = Duration::from_secs(60);
const VARIANT_PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const AUTH_BROWSER_TIMEOUT: Duration = Duration::from_secs(120);
/// Variable d'env lue par Antigravity CLI pour désactiver son auto-update.
const AGY_DISABLE_AUTO_UPDATE_ENV: &str = "AGY_CLI_DISABLE_AUTO_UPDATE";

const DEFAULT_ACP_PERMISSION_MODES: &[RuntimeMode] = &[
    RuntimeMode::ReadOnly,
    RuntimeMode::Auto,
    RuntimeMode::FullAccess,
];
const ANTIGRAVITY_PERMISSION_MODES: &[RuntimeMode] = &[
    RuntimeMode::ReadOnly,
    RuntimeMode::AutoAcceptEdits,
    RuntimeMode::Auto,
];
const ANTIGRAVITY_BYPASS_PERMISSION_MODES: &[RuntimeMode] = &[
    RuntimeMode::ReadOnly,
    RuntimeMode::AutoAcceptEdits,
    RuntimeMode::Auto,
    RuntimeMode::FullAccess,
];

/// Particularités protocolaires d'un agent ACP donné.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AcpFlavor {
    Generic,
    Vibe,
    OpenCode,
    Antigravity,
}

#[derive(Debug, Clone, Copy)]
struct AcpProfile {
    flavor: AcpFlavor,
    resume: bool,
    dynamic_models: bool,
    permission_modes: &'static [RuntimeMode],
    subagents: bool,
}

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
    flavor: AcpFlavor,
    extra_env: Vec<(String, String)>,
    auth_method: Option<String>,
    catalog: Arc<tokio::sync::Mutex<CatalogCache>>,
}

impl AcpProvider {
    pub fn new(command: impl Into<String>, args: Vec<String>) -> Self {
        Self::with_profile(
            AcpProfile {
                flavor: AcpFlavor::Generic,
                resume: true,
                dynamic_models: false,
                permission_modes: DEFAULT_ACP_PERMISSION_MODES,
                subagents: true,
            },
            "acp",
            "ACP agent",
            "acp",
            command,
            args,
            Vec::new(),
        )
    }

    /// Provider Mistral Vibe (`vibe-acp`), avec reprise `session/load` (Vibe >= 3).
    pub fn vibe(command: impl Into<String>, args: Vec<String>) -> Self {
        Self::with_profile(
            AcpProfile {
                flavor: AcpFlavor::Vibe,
                resume: true,
                dynamic_models: true,
                permission_modes: DEFAULT_ACP_PERMISSION_MODES,
                subagents: true,
            },
            "vibe",
            "Mistral Vibe",
            "vibe",
            command,
            args,
            Vec::new(),
        )
    }

    /// Provider OpenCode (`opencode acp`), avec reprise `session/load` et catalogue dynamique.
    pub fn opencode(command: impl Into<String>, mut args: Vec<String>) -> Self {
        if args.is_empty() {
            args.push("acp".to_owned());
        }
        Self::with_profile(
            AcpProfile {
                flavor: AcpFlavor::OpenCode,
                resume: true,
                dynamic_models: true,
                permission_modes: DEFAULT_ACP_PERMISSION_MODES,
                subagents: true,
            },
            "opencode",
            "OpenCode",
            "opencode",
            command,
            args,
            Vec::new(),
        )
    }

    /// Provider Google Antigravity (`agy acp`).
    ///
    /// `args` vide → `["acp"]` ; un `args` explicite remplace le défaut (il doit
    /// commencer par `"acp"`, ex. `["acp", "--sandbox"]`).
    ///
    /// Modes exposés en repli sûr : `ReadOnly` → `plan`, `AutoAcceptEdits` →
    /// `accept-edits`, `Auto` → `auto` sinon `default` (approbations conservées).
    /// `FullAccess` n'est proposé que si `--dangerously-skip-permissions` figure
    /// explicitement dans `args`.
    ///
    /// `AGY_CLI_DISABLE_AUTO_UPDATE=true` est posé sur les processus `agy`
    /// (sauf si la variable est déjà définie dans l'environnement du serveur).
    pub fn antigravity(command: impl Into<String>, mut args: Vec<String>) -> Self {
        if args.is_empty() {
            args.push("acp".to_owned());
        }
        let bypass_permissions = args
            .iter()
            .any(|arg| arg == "--dangerously-skip-permissions");
        let profile = AcpProfile {
            flavor: AcpFlavor::Antigravity,
            resume: true,
            dynamic_models: true,
            permission_modes: if bypass_permissions {
                ANTIGRAVITY_BYPASS_PERMISSION_MODES
            } else {
                ANTIGRAVITY_PERMISSION_MODES
            },
            subagents: false,
        };
        let mut provider = Self::with_profile(
            profile,
            "antigravity",
            "Google Antigravity",
            "antigravity",
            command,
            args,
            Vec::new(),
        );
        if std::env::var_os(AGY_DISABLE_AUTO_UPDATE_ENV).is_none() {
            provider
                .extra_env
                .push((AGY_DISABLE_AUTO_UPDATE_ENV.to_owned(), "true".to_owned()));
        }
        provider
    }

    /// Force la méthode `authenticate` ACP appelée après `initialize` (méthode
    /// `agent` non terminale annoncée par l'agent). `None` ou vide = laisser
    /// l'agent utiliser ses credentials en cache.
    #[must_use]
    pub fn with_auth_method(mut self, method: Option<String>) -> Self {
        self.auth_method = method
            .map(|method| method.trim().to_owned())
            .filter(|method| !method.is_empty());
        self
    }

    /// Renseigne le détail (`source: …`) quand le binaire est disponible.
    #[must_use]
    pub(crate) fn with_source(mut self, source: &str) -> Self {
        if self.info.available {
            self.info.detail = Some(format!("source: {source}"));
        }
        self
    }

    #[allow(clippy::too_many_arguments)]
    fn with_profile(
        profile: AcpProfile,
        id: &str,
        name: &str,
        model_prefix: &str,
        command: impl Into<String>,
        args: Vec<String>,
        extra_env: Vec<(String, String)>,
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
                resume: profile.resume,
                permission_modes: profile.permission_modes.to_vec(),
                steering: false,
                conversation_rollback: false,
                subagents: profile.subagents,
            },
        };
        Self {
            command,
            args,
            info,
            default_model_id,
            dynamic_models: profile.dynamic_models,
            flavor: profile.flavor,
            extra_env,
            auth_method: None,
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
        let flavor = self.flavor;
        let extra_env = self.extra_env.clone();
        let auth_method = self.auth_method.clone();
        let env_gemini_api_key = env_gemini_api_key_present();
        Box::pin(async move {
            if !info.available {
                return Err(ProviderError::Unavailable(
                    info.detail
                        .unwrap_or_else(|| format!("ACP indisponible: {command}")),
                ));
            }
            let (stderr_tx, mut stderr_rx) = mpsc::unbounded_channel::<String>();
            let (supervisor, pipes) = SupervisedChild::spawn_with_stderr_sink_and_env(
                &command,
                &args,
                Some(params.cwd.as_path()),
                Some(stderr_tx),
                &extra_env,
            )
            .await?;
            let stderr_events = events.clone();
            tokio::spawn(async move {
                while let Some(line) = stderr_rx.recv().await {
                    let _ = stderr_events.send(ProviderEvent::Stderr(line));
                }
            });
            let conn = spawn_jsonrpc(pipes.stdout, pipes.stdin);
            let session = AcpSession::connect(
                conn,
                Some(supervisor),
                events,
                &params,
                &default_model_id,
                flavor,
                auth_method.as_deref(),
                env_gemini_api_key,
            )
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
        let flavor = self.flavor;
        let extra_env = self.extra_env.clone();
        let auth_method = self.auth_method.clone();
        let env_gemini_api_key = env_gemini_api_key_present();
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
            let probe_timeout = match flavor {
                AcpFlavor::Antigravity => ANTIGRAVITY_CATALOG_PROBE_TIMEOUT,
                _ => CATALOG_PROBE_TIMEOUT,
            };
            let probed = match tokio::time::timeout(
                probe_timeout,
                probe_catalog(
                    &command,
                    &args,
                    &cwd,
                    flavor,
                    &extra_env,
                    auth_method.as_deref(),
                    env_gemini_api_key,
                ),
            )
            .await
            {
                Ok(result) => result?,
                Err(_) => {
                    return Err(ProviderError::Protocol(format!(
                        "catalogue ACP timeout après {}s",
                        probe_timeout.as_secs()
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
    close_session: bool,
    supervisor: tokio::sync::Mutex<Option<SupervisedChild>>,
    event_task: tokio::sync::Mutex<Option<JoinHandle<()>>>,
}

impl AcpSession {
    #[allow(clippy::too_many_arguments)]
    async fn connect(
        conn: RpcConnection,
        supervisor: Option<SupervisedChild>,
        events: mpsc::UnboundedSender<ProviderEvent>,
        params: &StartSessionParams,
        default_model_id: &str,
        flavor: AcpFlavor,
        auth_method: Option<&str>,
        env_gemini_api_key: bool,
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
            close_session: close_supported,
            supervisor: tokio::sync::Mutex::new(supervisor),
            event_task: tokio::sync::Mutex::new(Some(handle)),
        })
    }
}

enum ResumeOutcome {
    Resumed(Value),
    NotFound,
}

enum SessionOpen {
    Resumed { resume_id: String, setup: Value },
    Created { session_id: String, setup: Value },
}

fn is_auth_required(err: &JsonRpcError) -> bool {
    // `JsonRpcError::closed()` utilise aussi -32000 : ne pas confondre une
    // connexion morte avec une authentification requise.
    err.code == -32000 && err.message != "connection closed"
}

fn is_transport_failure(err: &JsonRpcError) -> bool {
    err.message == "connection closed" || err.code == -32001
}

fn env_gemini_api_key_present() -> bool {
    std::env::var("GEMINI_API_KEY").is_ok_and(|value| !value.trim().is_empty())
}

fn auth_required_message(flavor: AcpFlavor) -> String {
    match flavor {
        AcpFlavor::Antigravity => {
            "Authentification Antigravity requise : exécutez `agy login` (ou `agy acp --login`, ou `agy login --no-browser` en SSH) dans un terminal puis relancez le tour, ou définissez GEMINI_API_KEY pour utiliser une clé API.".to_owned()
        }
        _ => "Authentification requise par l'agent ACP (voir l'authentification du provider).".to_owned(),
    }
}

fn auth_required_error(what: &str, err: &JsonRpcError, flavor: AcpFlavor) -> ProviderError {
    ProviderError::Protocol(format!(
        "ACP {what}: {} ({err})",
        auth_required_message(flavor)
    ))
}

/// Appelle `authenticate` pour une méthode `agent` (jamais `terminal`) annoncée
/// par l'agent. Un navigateur peut être ouvert pour `oauth-personal`.
async fn request_authenticate(
    client: &RpcClient,
    init: &Value,
    method: &str,
) -> Result<(), ProviderError> {
    let agent_methods = wire::auth_method_ids(init, true);
    if !agent_methods.iter().any(|candidate| candidate == method) {
        let all_methods = wire::auth_method_ids(init, false);
        let terminal_hint = if all_methods.iter().any(|candidate| candidate == method) {
            " (méthode interactive `terminal` à lancer hors Rucher, ex. `agy acp --login`)"
        } else {
            ""
        };
        let available = if agent_methods.is_empty() {
            "aucune méthode agent annoncée".to_owned()
        } else {
            agent_methods.join(", ")
        };
        return Err(ProviderError::Protocol(format!(
            "ACP authenticate: méthode `{method}` indisponible{terminal_hint} (disponibles: {available})"
        )));
    }
    let params = wire::authenticate_params(method);
    let result = if method == "oauth-personal" {
        client
            .request_timeout(wire::AUTHENTICATE, params, AUTH_BROWSER_TIMEOUT)
            .await
    } else {
        client.request(wire::AUTHENTICATE, params).await
    };
    result.map(|_| ()).map_err(|err| {
        if is_auth_required(&err) {
            auth_required_error("authenticate", &err, AcpFlavor::Antigravity)
        } else {
            rpc_error("authenticate", err)
        }
    })
}

/// Après un refus `-32000` d'Antigravity, si `GEMINI_API_KEY` est présente dans
/// l'environnement du processus (héritée par `agy`, jamais passée en JSON),
/// tente `authenticate("gemini-api-key")`. Retourne vrai si l'authentification
/// a été réalisée.
async fn authenticate_from_env_if_available(
    client: &RpcClient,
    init: &Value,
    env_gemini_api_key: bool,
) -> Result<bool, ProviderError> {
    if !env_gemini_api_key {
        return Ok(false);
    }
    let methods = wire::auth_method_ids(init, true);
    if !methods.is_empty() && !methods.iter().any(|method| method == "gemini-api-key") {
        return Ok(false);
    }
    request_authenticate(client, init, "gemini-api-key").await?;
    Ok(true)
}

/// Envoie `session/new` ; sur `-32000` Antigravity, tente l'auth par clé API
/// d'environnement puis rejoue la requête une seule fois.
async fn request_session_new(
    client: &RpcClient,
    init: &Value,
    cwd: &str,
    flavor: AcpFlavor,
    env_gemini_api_key: bool,
) -> Result<Value, ProviderError> {
    match client
        .request(wire::SESSION_NEW, wire::session_new_params(cwd))
        .await
    {
        Ok(created) => Ok(created),
        Err(err) if is_auth_required(&err) && flavor == AcpFlavor::Antigravity => {
            if authenticate_from_env_if_available(client, init, env_gemini_api_key).await? {
                client
                    .request(wire::SESSION_NEW, wire::session_new_params(cwd))
                    .await
                    .map_err(|err| {
                        if is_auth_required(&err) {
                            auth_required_error("session/new", &err, flavor)
                        } else {
                            rpc_error("session/new", err)
                        }
                    })
            } else {
                Err(auth_required_error("session/new", &err, flavor))
            }
        }
        Err(err) => Err(rpc_error("session/new", err)),
    }
}

async fn open_new_session(
    client: &RpcClient,
    init: &Value,
    cwd: &str,
    flavor: AcpFlavor,
    env_gemini_api_key: bool,
) -> Result<SessionOpen, ProviderError> {
    let created = request_session_new(client, init, cwd, flavor, env_gemini_api_key).await?;
    let session_id = wire::extract_session_id(&created)
        .ok_or_else(|| ProviderError::Protocol("ACP session/new sans sessionId".to_owned()))?;
    Ok(SessionOpen::Created {
        session_id,
        setup: created,
    })
}

/// Tente de reprendre une session : `session/resume` (sans replay d'historique)
/// si annoncé, puis `session/load` si annoncé, puis `NotFound` (repli
/// `session/new`). Une authentification requise ou une connexion morte n'est
/// jamais convertie en repli silencieux.
#[allow(clippy::too_many_arguments)]
async fn try_resume_session(
    client: &RpcClient,
    init: &Value,
    resume_id: &str,
    cwd: &str,
    resume_supported: bool,
    load_supported: bool,
    flavor: AcpFlavor,
    env_gemini_api_key: bool,
) -> Result<ResumeOutcome, ProviderError> {
    let mut methods: Vec<&'static str> = Vec::new();
    if resume_supported {
        methods.push(wire::SESSION_RESUME);
    }
    if load_supported {
        methods.push(wire::SESSION_LOAD);
    }
    for method in methods {
        tracing::debug!(method, resume_id, "ACP tentative de reprise de session");
        let params = || {
            if method == wire::SESSION_RESUME {
                wire::session_resume_params(resume_id, cwd)
            } else {
                wire::session_load_params(resume_id, cwd)
            }
        };
        let mut result = client.request(method, params()).await;
        if let Err(err) = &result
            && is_auth_required(err)
            && flavor == AcpFlavor::Antigravity
            && authenticate_from_env_if_available(client, init, env_gemini_api_key).await?
        {
            result = client.request(method, params()).await;
        }
        match result {
            Ok(setup) => return Ok(ResumeOutcome::Resumed(setup)),
            Err(err) if is_auth_required(&err) => {
                return Err(auth_required_error(method, &err, flavor));
            }
            Err(err) if is_transport_failure(&err) => {
                return Err(rpc_error(method, err));
            }
            Err(err) => {
                tracing::debug!(%err, method, "ACP reprise de session échouée");
            }
        }
    }
    Ok(ResumeOutcome::NotFound)
}

impl ProviderSession for AcpSession {
    fn resume_id(&self) -> Option<String> {
        Some(self.resume_id.clone())
    }

    fn send_turn(&self, prompt: String) -> ProviderFuture<'_, Result<(), ProviderError>> {
        let client = self.client.clone();
        let events = self.events.clone();
        let state = Arc::clone(&self.state);
        let flavor = self.flavor;
        Box::pin(async move {
            let session_id = {
                let mut guard = crate::lock_mutex(&state);
                if guard.cancelled {
                    return Err(ProviderError::SessionClosed);
                }
                if guard.turn_active {
                    return Err(ProviderError::Protocol("tour ACP déjà actif".to_owned()));
                }
                guard.turn_active = true;
                guard.accept_updates = true;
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

fn rpc_error(what: &str, err: JsonRpcError) -> ProviderError {
    ProviderError::Protocol(format!("ACP {what}: {err}"))
}

/// Applique modèle, variant puis mode au moyen de `session/set_config_option`.
///
/// `allow_missing_options` : sur une reprise réussie (`session/resume` ou
/// `session/load`) dont la réponse ne contient pas `configOptions`, la
/// configuration persistée côté agent est conservée au lieu d'échouer.
#[allow(clippy::too_many_arguments)]
async fn apply_acp_config(
    client: &RpcClient,
    session_id: &str,
    initial: &Value,
    params: &StartSessionParams,
    default_model_id: &str,
    flavor: AcpFlavor,
    allow_missing_options: bool,
    events: &mpsc::UnboundedSender<ProviderEvent>,
) -> Result<(), ProviderError> {
    let mut options = initial.clone();
    let has_options = options
        .get("configOptions")
        .and_then(Value::as_array)
        .is_some_and(|entries| !entries.is_empty());
    if allow_missing_options && !has_options {
        tracing::debug!(
            "ACP: réponse de reprise sans configOptions, configuration conservée côté agent"
        );
        return Ok(());
    }
    let select_model = !params.model_id.trim().is_empty() && params.model_id != default_model_id;
    if select_model {
        let option = wire::model_option(&options).ok_or_else(|| {
            ProviderError::Protocol(format!(
                "ACP: option modèle absente des configOptions (demandé: {})",
                params.model_id
            ))
        })?;
        let current = option.get("currentValue").and_then(Value::as_str);
        if current != Some(params.model_id.as_str()) {
            let config_id = wire::config_option_id(option)
                .ok_or_else(|| {
                    ProviderError::Protocol("ACP: option modèle sans identifiant".to_owned())
                })?
                .to_owned();
            let known = wire::select_options(option)
                .into_iter()
                .any(|entry| entry.get("value").and_then(Value::as_str) == Some(&params.model_id));
            if !known {
                return Err(ProviderError::Protocol(format!(
                    "ACP modèle inconnu: {}",
                    params.model_id
                )));
            }
            let response = client
                .request(
                    wire::SESSION_SET_CONFIG_OPTION,
                    wire::session_set_config_option_params(
                        session_id,
                        &config_id,
                        &params.model_id,
                    ),
                )
                .await
                .map_err(|err| rpc_error("session/set_config_option(model)", err))?;
            if response.get("configOptions").is_some() {
                options = response;
            }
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

    match flavor {
        AcpFlavor::Antigravity => {
            let selection = wire::select_antigravity_mode(&options, params.runtime_mode)
                .map_err(ProviderError::Protocol)?;
            if let Some(value) = selection.value {
                client
                    .request(
                        wire::SESSION_SET_CONFIG_OPTION,
                        wire::session_set_config_option_params(
                            session_id,
                            &selection.config_id,
                            &value,
                        ),
                    )
                    .await
                    .map_err(|err| rpc_error("session/set_config_option(mode)", err))?;
            }
            if let Some(warning) = selection.warning {
                let _ = events.send(ProviderEvent::Stderr(warning));
            }
        }
        _ => {
            if let Some(mode) = wire::select_mode_value(&options, params.runtime_mode) {
                let _ = client
                    .request(
                        wire::SESSION_SET_CONFIG_OPTION,
                        wire::session_set_config_option_params(session_id, "mode", &mode),
                    )
                    .await;
            }
        }
    }
    Ok(())
}

/// Lance une session ACP éphémère pour lire le catalogue de modèles/variants.
async fn probe_catalog(
    command: &str,
    args: &[String],
    cwd: &Path,
    flavor: AcpFlavor,
    extra_env: &[(String, String)],
    auth_method: Option<&str>,
    env_gemini_api_key: bool,
) -> Result<Vec<ModelInfo>, ProviderError> {
    let (supervisor, pipes) =
        SupervisedChild::spawn_with_stderr_sink_and_env(command, args, Some(cwd), None, extra_env)
            .await?;
    let RpcConnection {
        client,
        incoming: _incoming,
    } = spawn_jsonrpc(pipes.stdout, pipes.stdin);
    let result = probe_catalog_session(&client, cwd, flavor, auth_method, env_gemini_api_key).await;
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
    flavor: AcpFlavor,
    auth_method: Option<&str>,
    env_gemini_api_key: bool,
) -> Result<(Vec<ModelInfo>, Option<String>), ProviderError> {
    let cwd = cwd.to_string_lossy().into_owned();
    let init = client
        .request(
            wire::INITIALIZE,
            wire::initialize_params_with(flavor != AcpFlavor::Antigravity),
        )
        .await
        .map_err(|err| rpc_error("initialize", err))?;
    if let Some(method) = auth_method {
        request_authenticate(client, &init, method).await?;
    }
    let created = request_session_new(client, &init, &cwd, flavor, env_gemini_api_key).await?;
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
        let response = if flavor == AcpFlavor::Antigravity {
            match client
                .request_timeout(
                    wire::SESSION_SET_CONFIG_OPTION,
                    wire::session_set_config_option_params(&session_id, &config_id, &model.id),
                    VARIANT_PROBE_TIMEOUT,
                )
                .await
            {
                Ok(response) => response,
                Err(err) => {
                    tracing::debug!(
                        %err,
                        model = %model.id,
                        "ACP: échec de sonde des variants pour un modèle, ignoré"
                    );
                    continue;
                }
            }
        } else {
            client
                .request(
                    wire::SESSION_SET_CONFIG_OPTION,
                    wire::session_set_config_option_params(&session_id, &config_id, &model.id),
                )
                .await
                .map_err(|err| rpc_error("session/set_config_option(model)", err))?
        };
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
                let accepted = {
                    let guard = crate::lock_mutex(&state);
                    guard.accept_updates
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
