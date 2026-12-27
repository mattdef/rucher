use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::{CommandFactory, Parser, Subcommand};
use rucher_protocol::{Project, ProjectId};
use rucher_providers::{CodexProvider, ProviderConfig, ProviderRegistry, ProvidersConfig};
use rucher_server::{
    AppState, AuthState, EffectWorker, InstanceLock, Orchestrator, ProviderRuntime, ServerInfo,
    VcsExecutor, WorkerConfig, now_ms, publish_stopping, read_server_info, serve_with_shutdown,
    server_json_path, write_server_info,
};
use rucher_store::{Store, StoreError, database_path, resolve_config_path, resolve_data_dir};
use rucher_vcs::Vcs;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

mod logging;

/// Rucher - serveur local, providers et CLI pour piloter des agents de code.
#[derive(Debug, Parser)]
#[command(name = "rucher", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Démarre le serveur local (HTTP + WebSocket JSON-RPC).
    Serve(ServeArgs),
    /// Se connecte à un serveur, s'initialise et affiche l'état.
    Attach(AttachArgs),
    /// Génère un code de pairing à usage unique sur le serveur local.
    Pair(PairArgs),
    /// Diagnostique l'installation (outils, config, auth, providers, suggestions).
    Doctor(DoctorArgs),
    /// Configure automatiquement Rucher avec les agents détectés.
    Setup(SetupArgs),
    /// Génère un script de complétion shell pour rucher.
    Completions {
        /// Shell cible (bash, zsh, fish, powershell, elvish).
        shell: clap_complete::Shell,
    },
    /// Gère les projets (dépôts Git) enregistrés.
    Project(ProjectArgs),
}

#[derive(Debug, clap::Args)]
struct DoctorArgs {
    /// Affiche le diagnostic au format JSON (stdout contient uniquement du JSON).
    #[arg(long)]
    json: bool,
}

#[derive(Debug, clap::Args)]
struct SetupArgs {
    /// Affiche le chemin cible et le TOML qui serait écrit sans rien modifier.
    #[arg(long)]
    dry_run: bool,
    /// Remplace une configuration existante.
    #[arg(long)]
    force: bool,
}

#[derive(Debug, clap::Args)]
struct ProjectArgs {
    #[command(subcommand)]
    action: ProjectAction,
}

#[derive(Debug, clap::Subcommand)]
enum ProjectAction {
    /// Enregistre un dépôt Git comme projet (idempotent par chemin).
    Add {
        path: PathBuf,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Liste les projets enregistrés.
    List {
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
}

#[derive(Debug, clap::Args)]
struct ServeArgs {
    /// Défaut : config.toml [server].host puis 127.0.0.1
    #[arg(long)]
    host: Option<String>,
    /// Défaut : config.toml [server].port puis 7878
    #[arg(long)]
    port: Option<u16>,
    #[arg(long)]
    data_dir: Option<PathBuf>,
    /// Fichier de log à rotation quotidienne (UTC, 14 fichiers conservés) ;
    /// défaut : stderr. Surchargé par RUCHER_LOG_FILE si absent.
    #[arg(long)]
    log_file: Option<PathBuf>,
    /// Filtre de log (ex. info, debug, rucher_server=debug) ; défaut : info.
    /// Surchargé par RUCHER_LOG / RUST_LOG si absent.
    #[arg(long)]
    log_level: Option<String>,
}

#[derive(Debug, clap::Args)]
struct AttachArgs {
    /// Adresse du serveur, ex. 127.0.0.1:7878
    address: String,
    #[arg(long)]
    token: Option<String>,
    #[arg(long)]
    pair: Option<String>,
}

#[derive(Debug, clap::Args)]
struct PairArgs {
    #[arg(long)]
    data_dir: Option<PathBuf>,
}

fn fail(message: impl Into<String>) -> Box<dyn Error> {
    Box::new(std::io::Error::other(message.into()))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let cli = Cli::parse();
    let _log_guard = match &cli.command {
        Some(Commands::Serve(args)) => {
            logging::init_serve(args.log_file.as_deref(), args.log_level.as_deref())
                .map_err(fail)?
        }
        _ => logging::init_from_env().map_err(fail)?,
    };
    match cli.command {
        Some(Commands::Serve(args)) => cmd_serve(args).await,
        Some(Commands::Attach(args)) => cmd_attach(args).await,
        Some(Commands::Pair(args)) => cmd_pair(args).await,
        Some(Commands::Doctor(args)) => cmd_doctor(args).await,
        Some(Commands::Setup(args)) => cmd_setup(args),
        Some(Commands::Completions { shell }) => cmd_completions(shell),
        Some(Commands::Project(args)) => cmd_project(args).await,
        None => cmd_default().await,
    }
}

fn cmd_completions(shell: clap_complete::Shell) -> Result<(), Box<dyn Error>> {
    let mut command = Cli::command();
    let name = command.get_name().to_owned();
    clap_complete::generate(shell, &mut command, name, &mut std::io::stdout());
    Ok(())
}

#[derive(Debug, Default, serde::Deserialize)]
struct ServerSection {
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    port: Option<u16>,
}

#[derive(Debug, Default, serde::Deserialize)]
struct FileConfig {
    #[serde(default)]
    server: ServerSection,
}

fn load_server_defaults(
    path: &std::path::Path,
) -> Result<(Option<String>, Option<u16>), Box<dyn Error>> {
    if !path.exists() {
        return Ok((None, None));
    }
    let config: FileConfig = toml::from_str(&std::fs::read_to_string(path)?)
        .map_err(|err| fail(format!("config invalide: {err}")))?;
    Ok((config.server.host, config.server.port))
}

struct LocalServer {
    addr: std::net::SocketAddr,
    listener: TcpListener,
    state: Arc<AppState>,
    orchestrator: Orchestrator,
    provider_handles: rucher_server::WorkerHandles,
    vcs_handles: rucher_server::WorkerHandles,
    shutdown: CancellationToken,
    admin_token: String,
    info_path: PathBuf,
    _lock: InstanceLock,
}

async fn start_local_server(
    data_dir: PathBuf,
    host: String,
    port: u16,
) -> Result<LocalServer, Box<dyn Error>> {
    let lock = InstanceLock::acquire(&data_dir)?;
    let config_path = resolve_config_path()?;
    let providers_config = if config_path.exists() {
        ProvidersConfig::from_toml_str(&std::fs::read_to_string(&config_path)?)?
    } else {
        ProvidersConfig::default()
    };
    let registry = Arc::new(ProviderRegistry::from_config(&providers_config)?);
    if registry.is_empty() {
        eprintln!(
            "Aucun provider actif : configurez {} ou définissez RUCHER_FAKE_PROVIDER=1.",
            config_path.display()
        );
    }

    let store = Store::open(database_path(&data_dir))?;
    let vcs = Arc::new(Vcs::new(data_dir.join("worktrees")));
    let orchestrator = Orchestrator::start(store.clone()).await?;
    let runtime = Arc::new(ProviderRuntime::new(
        registry.clone(),
        orchestrator.clone(),
        store.clone(),
    ));
    let vcs_executor = Arc::new(
        VcsExecutor::new(vcs.clone(), orchestrator.clone(), store.clone())
            .with_registry(registry.clone()),
    );
    let shutdown = CancellationToken::new();
    let provider_worker = Arc::new(EffectWorker::new(
        store.clone(),
        runtime,
        WorkerConfig::default(),
    ));
    let vcs_worker = Arc::new(EffectWorker::new(
        store.clone(),
        vcs_executor,
        WorkerConfig::default(),
    ));
    let provider_handles =
        provider_worker.spawn_for(&[rucher_store::Lane::Provider], shutdown.clone());
    let vcs_handles = vcs_worker.spawn_for(&[rucher_store::Lane::Vcs], shutdown.clone());

    let (auth, admin_token) = AuthState::new()?;
    let state = Arc::new(AppState::new(
        orchestrator.clone(),
        store,
        vcs,
        registry,
        Arc::new(auth),
    ));

    let listener = match TcpListener::bind((host.as_str(), port)).await {
        Ok(listener) => listener,
        Err(err) if port != 0 && err.kind() == std::io::ErrorKind::AddrInUse => {
            TcpListener::bind((host.as_str(), 0)).await?
        }
        Err(err) => return Err(Box::new(err)),
    };
    let addr = listener.local_addr()?;
    let info_path = server_json_path(&data_dir);
    write_server_info(
        &info_path,
        &ServerInfo {
            port: addr.port(),
            pid: std::process::id(),
            admin_token: admin_token.clone(),
        },
    )?;
    Ok(LocalServer {
        addr,
        listener,
        state,
        orchestrator,
        provider_handles,
        vcs_handles,
        shutdown,
        admin_token,
        info_path,
        _lock: lock,
    })
}

impl LocalServer {
    fn port(&self) -> u16 {
        self.addr.port()
    }

    fn cancellation(&self) -> CancellationToken {
        self.shutdown.clone()
    }

    async fn run(self) -> Result<(), Box<dyn Error>> {
        println!(
            "Rucher écoute sur http://{} (ws://{}/ws)",
            self.addr, self.addr
        );
        tracing::info!(address = %self.addr, "serveur Rucher démarré");
        let LocalServer {
            listener,
            state,
            orchestrator,
            provider_handles,
            vcs_handles,
            shutdown,
            info_path,
            _lock,
            ..
        } = self;
        let signal_orchestrator = orchestrator.clone();
        let signal_shutdown = shutdown.clone();
        tokio::spawn(async move {
            #[cfg(unix)]
            {
                use tokio::signal::unix::{SignalKind, signal};
                match signal(SignalKind::terminate()) {
                    Ok(mut terminate) => {
                        tokio::select! {
                            _ = tokio::signal::ctrl_c() => {}
                            _ = terminate.recv() => {}
                        }
                    }
                    Err(_) => {
                        let _ = tokio::signal::ctrl_c().await;
                    }
                }
            }
            #[cfg(not(unix))]
            {
                let _ = tokio::signal::ctrl_c().await;
            }
            tracing::info!("signal d'arrêt reçu");
            publish_stopping(&signal_orchestrator, Some("signal".to_owned()));
            signal_shutdown.cancel();
        });
        let wait_shutdown = {
            let token = shutdown.clone();
            async move { token.cancelled().await }
        };
        let serve_result = serve_with_shutdown(listener, state, wait_shutdown).await;
        provider_handles.shutdown().await;
        vcs_handles.shutdown().await;
        let _ = orchestrator.shutdown().await;
        let _ = std::fs::remove_file(&info_path);
        drop(_lock);
        serve_result?;
        Ok(())
    }
}

async fn cmd_default() -> Result<(), Box<dyn Error>> {
    let data_dir = resolve_data_dir()?;
    let info_path = server_json_path(&data_dir);
    if info_path.exists()
        && let Some((addr, token)) = probe_existing_server(&info_path).await
    {
        return rucher_tui::run_attach(&addr, &token).await;
    }
    let (cfg_host, cfg_port) = load_server_defaults(&resolve_config_path()?)?;
    let server = start_local_server(
        data_dir,
        cfg_host.unwrap_or_else(|| "127.0.0.1".to_owned()),
        cfg_port.unwrap_or(7878),
    )
    .await?;
    let addr = format!("127.0.0.1:{}", server.port());
    let token = server.admin_token.clone();
    let cancel = server.cancellation();
    let handle = tokio::spawn(async move {
        if let Err(err) = server.run().await {
            eprintln!("serveur local arrêté: {err}");
        }
    });
    let result = rucher_tui::run_attach(&addr, &token).await;
    cancel.cancel();
    let _ = handle.await;
    result
}

async fn cmd_serve(args: ServeArgs) -> Result<(), Box<dyn Error>> {
    let data_dir = match args.data_dir {
        Some(path) => path,
        None => resolve_data_dir()?,
    };
    let (cfg_host, cfg_port) = load_server_defaults(&resolve_config_path()?)?;
    let host = args
        .host
        .or(cfg_host)
        .unwrap_or_else(|| "127.0.0.1".to_owned());
    let port = args.port.or(cfg_port).unwrap_or(7878);
    start_local_server(data_dir, host, port).await?.run().await
}
fn parse_http_response(buffer: &[u8]) -> (u16, Value) {
    let text = String::from_utf8_lossy(buffer);
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(0);
    let body = text.split("\r\n\r\n").nth(1).unwrap_or("");
    let json = serde_json::from_str(body).unwrap_or(Value::Null);
    (status, json)
}

async fn http_post_json(
    addr: &str,
    path: &str,
    bearer: Option<&str>,
    body: Option<&Value>,
) -> Result<(u16, Value), Box<dyn Error>> {
    let mut stream = TcpStream::connect(addr).await?;
    let body_text = body.map(Value::to_string).unwrap_or_default();
    let mut request = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        body_text.len()
    );
    if let Some(token) = bearer {
        request.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(&body_text);
    stream.write_all(request.as_bytes()).await?;
    let mut buffer = Vec::new();
    stream.read_to_end(&mut buffer).await?;
    Ok(parse_http_response(&buffer))
}

async fn http_get_json(addr: &str, path: &str) -> Result<(u16, Value), Box<dyn Error>> {
    let mut stream = TcpStream::connect(addr).await?;
    let request = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await?;
    let mut buffer = Vec::new();
    stream.read_to_end(&mut buffer).await?;
    Ok(parse_http_response(&buffer))
}

async fn server_is_alive(addr: &str) -> bool {
    matches!(
        tokio::time::timeout(Duration::from_secs(1), http_get_json(addr, "/health")).await,
        Ok(Ok((200, body)))
            if body.get("name").and_then(Value::as_str) == Some("rucher")
    )
}

/// Retourne `(adresse, jeton)` si le serveur décrit par `server.json` répond.
///
/// Sinon, supprime le fichier devenu obsolète pour permettre un démarrage local.
async fn probe_existing_server(info_path: &Path) -> Option<(String, String)> {
    let info = match read_server_info(info_path) {
        Ok(info) => info,
        Err(err) => {
            eprintln!("server.json invalide ({err}) : suppression.");
            let _ = std::fs::remove_file(info_path);
            return None;
        }
    };
    let addr = format!("127.0.0.1:{}", info.port);
    if server_is_alive(&addr).await {
        return Some((addr, info.admin_token));
    }
    eprintln!("Serveur Rucher introuvable sur {addr} : suppression de server.json obsolète.");
    let _ = std::fs::remove_file(info_path);
    None
}

async fn cmd_pair(args: PairArgs) -> Result<(), Box<dyn Error>> {
    let data_dir = match args.data_dir {
        Some(path) => path,
        None => resolve_data_dir()?,
    };
    let info = read_server_info(&server_json_path(&data_dir))?;
    let addr = format!("127.0.0.1:{}", info.port);
    let (status, body) =
        http_post_json(&addr, "/admin/pairing-codes", Some(&info.admin_token), None).await?;
    if status != 200 {
        return Err(fail(format!(
            "échec création du code de pairing (HTTP {status}) : {body}"
        )));
    }
    let code = body["code"]
        .as_str()
        .ok_or_else(|| fail("réponse sans code de pairing"))?;
    println!("Code de pairing : {code}");
    println!(
        "Valable 5 minutes, usage unique. Exemple : rucher attach 127.0.0.1:{} --pair {code}",
        info.port
    );
    Ok(())
}

async fn cmd_attach(args: AttachArgs) -> Result<(), Box<dyn Error>> {
    let token = if let Some(code) = args.pair {
        let (status, body) = http_post_json(
            &args.address,
            "/pair/redeem",
            None,
            Some(&json!({ "code": code })),
        )
        .await?;
        if status != 200 {
            return Err(fail(format!("pairing refusé (HTTP {status}) : {body}")));
        }
        let token = body["token"]
            .as_str()
            .ok_or_else(|| fail("réponse sans jeton"))?
            .to_owned();
        save_stored_token(&args.address, &token)?;
        token
    } else if let Some(token) = args.token {
        token
    } else if let Some(token) = load_stored_token(&args.address)? {
        token
    } else {
        return Err(fail(
            "--token ou --pair <code> est requis (aucun jeton mémorisé)",
        ));
    };

    rucher_tui::run_attach(&args.address, &token).await
}

fn tokens_path() -> Result<PathBuf, Box<dyn Error>> {
    Ok(resolve_data_dir()?.join("tokens.json"))
}

fn load_stored_token(addr: &str) -> Result<Option<String>, Box<dyn Error>> {
    let path = tokens_path()?;
    if !path.exists() {
        return Ok(None);
    }
    let map: std::collections::BTreeMap<String, String> =
        serde_json::from_str(&std::fs::read_to_string(&path)?).unwrap_or_default();
    Ok(map.get(addr).cloned())
}

fn save_stored_token(addr: &str, token: &str) -> Result<(), Box<dyn Error>> {
    let path = tokens_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut map: std::collections::BTreeMap<String, String> = if path.exists() {
        serde_json::from_str(&std::fs::read_to_string(&path)?).unwrap_or_default()
    } else {
        std::collections::BTreeMap::new()
    };
    map.insert(addr.to_owned(), token.to_owned());
    let text = serde_json::to_string_pretty(&map)?;
    rucher_server::write_private_file(&path, text.as_bytes())?;
    Ok(())
}

async fn cmd_project(args: ProjectArgs) -> Result<(), Box<dyn Error>> {
    match args.action {
        ProjectAction::Add { path, data_dir } => {
            let data_dir = match data_dir {
                Some(path) => path,
                None => resolve_data_dir()?,
            };
            let vcs = Vcs::new(data_dir.join("worktrees"));
            let resolved = vcs
                .resolve_project(&path)
                .await
                .map_err(|err| fail(format!("répertoire invalide: {err}")))?;
            let root = resolved.path;
            let root_path = root.to_string_lossy().into_owned();
            let store = Store::open(database_path(&data_dir))?;
            if let Some(existing) = store
                .find_project_by_path(root_path.clone())
                .await
                .map_err(|err| fail(err.to_string()))?
            {
                let kind = if existing.is_git {
                    "dépôt Git"
                } else {
                    "répertoire local"
                };
                println!(
                    "Projet déjà enregistré ({kind}) : {} ({})",
                    existing.name, existing.path
                );
                return Ok(());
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
            match store.insert_project(project.clone()).await {
                Ok(()) => {
                    let kind = if project.is_git {
                        "dépôt Git"
                    } else {
                        "répertoire local"
                    };
                    println!(
                        "Projet ajouté ({kind}) : {} ({}) [{}]",
                        project.name, project.path, project.id
                    );
                    Ok(())
                }
                Err(StoreError::ProjectAlreadyExists(_)) => {
                    println!("Projet déjà enregistré : {}", project.path);
                    Ok(())
                }
                Err(err) => Err(fail(format!("insertion projet échouée: {err}"))),
            }
        }
        ProjectAction::List { data_dir } => {
            let data_dir = match data_dir {
                Some(path) => path,
                None => resolve_data_dir()?,
            };
            let store = Store::open(database_path(&data_dir))?;
            let projections = store
                .load_projections()
                .await
                .map_err(|err| fail(err.to_string()))?;
            if projections.projects.is_empty() {
                println!("Aucun projet enregistré.");
            }
            for project in projections.projects {
                let kind = if project.is_git { "git" } else { "local" };
                println!(
                    "{}\t{}\t{}\t{}",
                    project.id, project.name, project.path, kind
                );
            }
            Ok(())
        }
    }
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct DoctorReport {
    version: String,
    tools: Vec<ToolReport>,
    config: ConfigReport,
    providers: Vec<ProviderReport>,
    detected_unconfigured: Vec<DetectedProviderReport>,
    data_dir: DataDirReport,
    suggestions: Vec<String>,
}

#[derive(Debug, serde::Serialize)]
struct ToolReport {
    name: String,
    available: bool,
    version: Option<String>,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ConfigReport {
    path: String,
    exists: bool,
    read_error: Option<String>,
    parse_error: Option<String>,
    providers_error: Option<String>,
    registry_loaded: bool,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderReport {
    id: String,
    available: bool,
    detail: Option<String>,
    auth: Option<AuthReport>,
    windows_sandbox: Option<SandboxReport>,
}

#[derive(Debug, serde::Serialize)]
struct AuthReport {
    /// `ok`, `missing` ou `unchecked`.
    status: String,
    ok: Option<bool>,
    detail: String,
}

#[derive(Debug, serde::Serialize)]
struct SandboxReport {
    status: Option<String>,
    ready: bool,
    error: Option<String>,
}

#[derive(Debug, serde::Serialize)]
struct DetectedProviderReport {
    id: String,
    program: String,
    source: String,
    suggestion: String,
}

#[derive(Debug, serde::Serialize)]
struct DataDirReport {
    path: String,
    exists: bool,
}

async fn cmd_doctor(args: DoctorArgs) -> Result<(), Box<dyn Error>> {
    let config_path = resolve_config_path()?;
    let report = build_doctor_report(&config_path).await?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        render_doctor_text(&report);
    }
    Ok(())
}

async fn build_doctor_report(config_path: &Path) -> Result<DoctorReport, Box<dyn Error>> {
    let mut suggestions: Vec<String> = Vec::new();

    let mut tools = Vec::new();
    for tool in ["git", "gh"] {
        match Command::new(tool).arg("--version").output() {
            Ok(output) if output.status.success() => {
                let stdout = String::from_utf8_lossy(&output.stdout);
                let version = stdout.lines().next().unwrap_or("").trim().to_owned();
                tools.push(ToolReport {
                    name: tool.to_owned(),
                    available: true,
                    version: Some(version),
                });
            }
            _ => {
                tools.push(ToolReport {
                    name: tool.to_owned(),
                    available: false,
                    version: None,
                });
                if tool == "git" {
                    suggestions.push(
                        "Installer git (requis pour les worktrees, diffs et commits).".to_owned(),
                    );
                } else {
                    suggestions.push(
                        "Installer GitHub CLI (`gh`) pour créer des PR ; le reste fonctionne sans."
                            .to_owned(),
                    );
                }
            }
        }
    }

    let config_exists = config_path.exists();
    let mut config_report = ConfigReport {
        path: config_path.display().to_string(),
        exists: config_exists,
        read_error: None,
        parse_error: None,
        providers_error: None,
        registry_loaded: false,
    };
    let mut providers_config = ProvidersConfig::default();
    let mut providers = Vec::new();
    if config_exists {
        match std::fs::read_to_string(config_path) {
            Ok(text) => match ProvidersConfig::from_toml_str(&text) {
                Ok(config) => {
                    providers_config = config;
                    match ProviderRegistry::from_config(&providers_config) {
                        Ok(registry) => {
                            config_report.registry_loaded = true;
                            for info in registry.list() {
                                let mut report = ProviderReport {
                                    id: info.id.clone(),
                                    available: info.available,
                                    detail: info.detail.clone(),
                                    auth: None,
                                    windows_sandbox: None,
                                };
                                if !info.available {
                                    suggestions.push(unavailable_provider_suggestion(
                                        &info.id,
                                        info.detail.as_deref(),
                                    ));
                                }
                                let (auth, auth_suggestion) = diagnose_provider_auth(
                                    &info.id,
                                    providers_config.providers.get(&info.id),
                                );
                                report.auth = auth;
                                if let Some(suggestion) = auth_suggestion {
                                    suggestions.push(suggestion);
                                }
                                if cfg!(windows) && info.id == "codex" && info.available {
                                    let codex = match providers_config.providers.get("codex") {
                                        Some(cfg) => CodexProvider::from_config(cfg),
                                        None => CodexProvider::auto(),
                                    };
                                    match codex.probe_windows_sandbox_readiness().await {
                                        Ok(Some(status)) => {
                                            let ready = status == "ready";
                                            report.windows_sandbox = Some(SandboxReport {
                                                status: Some(status),
                                                ready,
                                                error: None,
                                            });
                                            if !ready {
                                                suggestions.push(
                                                    "Sandbox Windows Codex non prêt : configurer le sandbox (windowsSandbox/setupStart) ou utiliser FullAccess pour les threads Codex (mode Auto indisponible).".to_owned(),
                                                );
                                            }
                                        }
                                        Ok(None) => {}
                                        Err(err) => {
                                            report.windows_sandbox = Some(SandboxReport {
                                                status: None,
                                                ready: false,
                                                error: Some(err.to_string()),
                                            });
                                        }
                                    }
                                }
                                providers.push(report);
                            }
                        }
                        Err(err) => {
                            config_report.providers_error = Some(err.to_string());
                            suggestions
                                .push("Corriger la section [providers] de config.toml.".to_owned());
                        }
                    }
                }
                Err(err) => {
                    config_report.parse_error = Some(err.to_string());
                    suggestions.push("Corriger la syntaxe TOML de config.toml.".to_owned());
                }
            },
            Err(err) => {
                config_report.read_error = Some(err.to_string());
                suggestions.push("Vérifier les droits de lecture de config.toml.".to_owned());
            }
        }
    } else {
        suggestions.push(format!(
            "Créer {} avec au moins un provider, par exemple :\n       [providers.codex]\n       enabled = true\n       [providers.opencode]\n       enabled = true\n       [providers.vibe]\n       enabled = true\n       [providers.antigravity]\n       enabled = true",
            config_path.display()
        ));
    }

    // Providers détectés automatiquement mais absents de la config (onboarding).
    let mut detected_any = config_report.registry_loaded;
    let mut detected_unconfigured = Vec::new();
    if !providers_config.providers.contains_key("codex")
        && let Ok(resolved) = rucher_providers::resolve_codex_command(None)
    {
        detected_any = true;
        let suggestion =
            "[providers.codex] enabled = true pour utiliser le Codex détecté.".to_owned();
        suggestions.push(suggestion.clone());
        detected_unconfigured.push(DetectedProviderReport {
            id: "codex".to_owned(),
            program: resolved.program,
            source: resolved.source.to_owned(),
            suggestion,
        });
    }
    if !providers_config.providers.contains_key("opencode")
        && let Ok(resolved) = rucher_providers::resolve_opencode_command(None)
    {
        detected_any = true;
        let suggestion =
            "[providers.opencode] enabled = true pour utiliser OpenCode détecté.".to_owned();
        suggestions.push(suggestion.clone());
        detected_unconfigured.push(DetectedProviderReport {
            id: "opencode".to_owned(),
            program: resolved.program,
            source: resolved.source.to_owned(),
            suggestion,
        });
    }
    if !providers_config.providers.contains_key("vibe")
        && let Ok(resolved) = rucher_providers::resolve_vibe_acp_command(None)
    {
        detected_any = true;
        let suggestion =
            "[providers.vibe] enabled = true pour utiliser Mistral Vibe détecté.".to_owned();
        suggestions.push(suggestion.clone());
        detected_unconfigured.push(DetectedProviderReport {
            id: "vibe".to_owned(),
            program: resolved.program,
            source: resolved.source.to_owned(),
            suggestion,
        });
    }
    if !providers_config.providers.contains_key("antigravity")
        && let Ok(resolved) = rucher_providers::resolve_antigravity_command(None)
    {
        detected_any = true;
        let suggestion =
            "[providers.antigravity] enabled = true pour utiliser Google Antigravity détecté."
                .to_owned();
        suggestions.push(suggestion.clone());
        detected_unconfigured.push(DetectedProviderReport {
            id: "antigravity".to_owned(),
            program: resolved.program,
            source: resolved.source.to_owned(),
            suggestion,
        });
    }
    if !detected_any {
        suggestions.push(
            "Installer un agent (Codex CLI, OpenCode, Mistral Vibe, Google Antigravity) ou activer le provider fake avec RUCHER_FAKE_PROVIDER=1 pour essayer la TUI.".to_owned(),
        );
    }

    let data_dir = resolve_data_dir()?;
    let data_dir_report = DataDirReport {
        path: data_dir.display().to_string(),
        exists: data_dir.exists(),
    };

    Ok(DoctorReport {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        tools,
        config: config_report,
        providers,
        detected_unconfigured,
        data_dir: data_dir_report,
        suggestions,
    })
}

fn render_doctor_text(report: &DoctorReport) {
    println!("rucher {}", report.version);

    println!("\nOutils :");
    for tool in &report.tools {
        if tool.available {
            println!(
                "  {}: {}",
                tool.name,
                tool.version.as_deref().unwrap_or("").trim()
            );
        } else {
            println!("  {}: introuvable", tool.name);
        }
    }

    println!("\nConfiguration :");
    println!(
        "  config: {} ({})",
        report.config.path,
        if report.config.exists {
            "présente"
        } else {
            "absente"
        }
    );
    if let Some(err) = &report.config.read_error {
        println!("  config illisible: {err}");
    }
    if let Some(err) = &report.config.parse_error {
        println!("  config invalide: {err}");
    }
    if let Some(err) = &report.config.providers_error {
        println!("  providers invalides: {err}");
    }
    if report.config.registry_loaded && report.providers.is_empty() {
        println!("  providers: aucun provider actif dans la config");
    }
    for provider in &report.providers {
        println!(
            "  provider {} : {} {}",
            provider.id,
            if provider.available {
                "disponible"
            } else {
                "indisponible"
            },
            provider.detail.clone().unwrap_or_default()
        );
        if let Some(auth) = &provider.auth {
            println!("    auth: {}", auth.detail);
        }
        if let Some(sandbox) = &provider.windows_sandbox {
            if let Some(status) = &sandbox.status {
                println!("    sandbox Windows: {status}");
            } else if let Some(err) = &sandbox.error {
                println!("    sandbox Windows: sonde impossible ({err})");
            }
        }
    }
    for detected in &report.detected_unconfigured {
        println!(
            "  {} détecté ({}) mais non configuré",
            detected.id, detected.source
        );
    }

    println!(
        "\nDonnées : {} ({})",
        report.data_dir.path,
        if report.data_dir.exists {
            "présent"
        } else {
            "sera créé au premier démarrage"
        }
    );

    if report.suggestions.is_empty() {
        println!("\nAucune action requise.");
    } else {
        println!("\nSuggestions :");
        for suggestion in &report.suggestions {
            println!("  - {suggestion}");
        }
    }
}

fn unavailable_provider_suggestion(id: &str, detail: Option<&str>) -> String {
    let suffix = detail.map(|d| format!(" ({d})")).unwrap_or_default();
    match id {
        "codex" => format!(
            "Codex introuvable{suffix} : installer Codex CLI ou renseigner [providers.codex] command."
        ),
        "opencode" => format!(
            "OpenCode introuvable{suffix} : installer avec `npm install -g @opencode/cli` ou renseigner [providers.opencode] command."
        ),
        "vibe" => format!(
            "Mistral Vibe introuvable{suffix} : installer avec `uv tool install mistral-vibe` ou renseigner [providers.vibe] command."
        ),
        "antigravity" => format!(
            "Antigravity CLI (agy) introuvable{suffix} : installer avec `irm https://antigravity.google/cli/install.ps1 | iex` (Windows PowerShell) ou `curl -fsSL https://antigravity.google/cli/install.sh | bash` (macOS/Linux), rouvrir un terminal puis vérifier `agy acp --help` (ACP >= 1.5.0) ; ou renseigner [providers.antigravity] command."
        ),
        "fake" => format!(
            "Provider fake indisponible{suffix} : vérifier [providers.fake] / RUCHER_FAKE_PROVIDER."
        ),
        other => {
            format!("Provider {other} indisponible{suffix} : vérifier la commande configurée.")
        }
    }
}

fn diagnose_provider_auth(
    id: &str,
    config: Option<&ProviderConfig>,
) -> (Option<AuthReport>, Option<String>) {
    match id {
        "vibe" => {
            if vibe_api_key_available() {
                (
                    Some(AuthReport {
                        status: "ok".to_owned(),
                        ok: Some(true),
                        detail: "MISTRAL_API_KEY détectée".to_owned(),
                    }),
                    None,
                )
            } else {
                (
                    Some(AuthReport {
                        status: "missing".to_owned(),
                        ok: Some(false),
                        detail: "MISTRAL_API_KEY absente".to_owned(),
                    }),
                    Some(
                        "Mistral Vibe : définir MISTRAL_API_KEY dans ~/.vibe/.env (ou lancer `vibe-acp --setup`)."
                            .to_owned(),
                    ),
                )
            }
        }
        "codex" => {
            let auth = codex_auth_path();
            if auth.is_file() {
                (
                    Some(AuthReport {
                        status: "ok".to_owned(),
                        ok: Some(true),
                        detail: format!("{} présent", auth.display()),
                    }),
                    None,
                )
            } else {
                (
                    Some(AuthReport {
                        status: "missing".to_owned(),
                        ok: Some(false),
                        detail: format!("{} absent", auth.display()),
                    }),
                    Some(
                        "Codex : se connecter avec `codex login` (ou définir OPENAI_API_KEY)."
                            .to_owned(),
                    ),
                )
            }
        }
        "opencode" => match opencode_auth_status() {
            Some(true) => (
                Some(AuthReport {
                    status: "ok".to_owned(),
                    ok: Some(true),
                    detail: "identifiants OpenCode détectés".to_owned(),
                }),
                None,
            ),
            Some(false) => (
                Some(AuthReport {
                    status: "missing".to_owned(),
                    ok: Some(false),
                    detail: "aucun identifiant OpenCode détecté".to_owned(),
                }),
                Some(
                    "OpenCode : lancer `opencode auth login` pour configurer un fournisseur."
                        .to_owned(),
                ),
            ),
            None => (
                Some(AuthReport {
                    status: "unchecked".to_owned(),
                    ok: None,
                    detail: "non vérifiée (commande `opencode` introuvable)".to_owned(),
                }),
                None,
            ),
        },
        "antigravity" => antigravity_auth_status(config),
        _ => (None, None),
    }
}

/// Exécute une commande courte avec un délai borné (onboarding : sondes d'auth
/// qui ne doivent jamais bloquer `rucher doctor`/`setup`).
fn run_command_bounded(
    program: &str,
    args: &[&str],
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> Option<std::process::Output> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in extra_env {
        command.env(key, value);
    }
    let mut child = command.spawn().ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    child.wait_with_output().ok()
}

/// `GEMINI_API_KEY` non vide dans l'environnement du processus (seule source
/// lue par `agy` pour la méthode ACP `gemini-api-key` : ni `.env` ni `GOOGLE_API_KEY`).
fn gemini_api_key_in_env() -> bool {
    std::env::var("GEMINI_API_KEY").is_ok_and(|value| !value.trim().is_empty())
}

fn antigravity_adc_enabled() -> bool {
    if std::env::var("AGY_ADC_AUTH")
        .is_ok_and(|value| value.eq_ignore_ascii_case("true") || value == "1")
    {
        return true;
    }
    let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) else {
        return false;
    };
    let path = PathBuf::from(home)
        .join(".gemini")
        .join("config")
        .join("config.json");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| {
            value
                .pointer("/userSettings/enableAdc")
                .and_then(Value::as_bool)
        })
        == Some(true)
}

/// Classifie les signaux d'authentification Antigravity (fonction pure, testée).
///
/// Un code de sortie `--status` inconnu (ex. 2 sur une version sans ce flag)
/// n'est jamais classé « non authentifié » : il reste `unchecked`.
fn classify_antigravity_auth(
    gemini_key: bool,
    adc_enabled: bool,
    adc_project: bool,
    program_found: bool,
    login_exit: Option<i32>,
) -> (AuthReport, Option<String>) {
    if gemini_key {
        return (
            AuthReport {
                status: "ok".to_owned(),
                ok: Some(true),
                detail: "GEMINI_API_KEY présente dans l'environnement".to_owned(),
            },
            None,
        );
    }
    if adc_enabled && adc_project {
        return (
            AuthReport {
                status: "ok".to_owned(),
                ok: Some(true),
                detail: "ADC Antigravity activée (AGY_ADC_AUTH / config.json)".to_owned(),
            },
            None,
        );
    }
    if adc_enabled {
        return (
            AuthReport {
                status: "unchecked".to_owned(),
                ok: None,
                detail: "ADC activée mais GOOGLE_CLOUD_PROJECT absent".to_owned(),
            },
            Some(
                "Antigravity : définir GOOGLE_CLOUD_PROJECT (et GOOGLE_CLOUD_LOCATION) pour l'auth ADC."
                    .to_owned(),
            ),
        );
    }
    if !program_found {
        return (
            AuthReport {
                status: "unchecked".to_owned(),
                ok: None,
                detail: "non vérifiée (commande `agy` introuvable)".to_owned(),
            },
            None,
        );
    }
    match login_exit {
        Some(0) => (
            AuthReport {
                status: "ok".to_owned(),
                ok: Some(true),
                detail: "authentifié (agy login --status)".to_owned(),
            },
            None,
        ),
        Some(1) => (
            AuthReport {
                status: "missing".to_owned(),
                ok: Some(false),
                detail: "non authentifié (agy login --status)".to_owned(),
            },
            Some(
                "Antigravity : exécuter `agy login` (ou `agy acp --login` / `agy login --no-browser` en SSH), ou définir GEMINI_API_KEY."
                    .to_owned(),
            ),
        ),
        Some(code) => (
            AuthReport {
                status: "unchecked".to_owned(),
                ok: None,
                detail: format!("statut non vérifié (agy login --status code {code})"),
            },
            Some(
                "Antigravity : lancer `agy login` puis vérifier avec `rucher doctor` (ACP requiert agy >= 1.5.0)."
                    .to_owned(),
            ),
        ),
        None => (
            AuthReport {
                status: "unchecked".to_owned(),
                ok: None,
                detail: "statut non vérifié (`agy login --status` timeout ou erreur)".to_owned(),
            },
            Some(
                "Antigravity : vérifier `agy --version` puis lancer `agy login` si nécessaire."
                    .to_owned(),
            ),
        ),
    }
}

fn antigravity_auth_status(
    config: Option<&ProviderConfig>,
) -> (Option<AuthReport>, Option<String>) {
    let gemini_key = gemini_api_key_in_env();
    let adc_enabled = antigravity_adc_enabled();
    let adc_project =
        std::env::var("GOOGLE_CLOUD_PROJECT").is_ok_and(|value| !value.trim().is_empty());
    let configured = config
        .and_then(|config| config.command.as_deref())
        .map(str::trim)
        .filter(|command| !command.is_empty() && !command.eq_ignore_ascii_case("auto"));
    let resolved = rucher_providers::resolve_antigravity_command(configured);
    let (program_found, program) = match resolved {
        Ok(resolved) => (true, Some(resolved.program)),
        Err(_) => (false, None),
    };
    let mut report =
        classify_antigravity_auth(gemini_key, adc_enabled, adc_project, program_found, None);
    // Sondage borné uniquement si aucun signal rapide ne conclut déjà.
    if !gemini_key
        && !adc_enabled
        && program_found
        && let Some(program) = program
    {
        let login_exit = run_command_bounded(
            &program,
            &["login", "--status"],
            &[("AGY_CLI_DISABLE_AUTO_UPDATE", "true")],
            Duration::from_secs(5),
        )
        .and_then(|output| output.status.code());
        report = classify_antigravity_auth(
            gemini_key,
            adc_enabled,
            adc_project,
            program_found,
            login_exit,
        );
    }
    (Some(report.0), report.1)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SetupProvider {
    id: &'static str,
    program: String,
    source: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SetupOutcome {
    Written,
    WouldWrite,
    AlreadyExists,
}

fn detect_setup_providers() -> Vec<SetupProvider> {
    let mut detected = Vec::new();
    if let Ok(resolved) = rucher_providers::resolve_codex_command(None) {
        detected.push(SetupProvider {
            id: "codex",
            program: resolved.program,
            source: resolved.source,
        });
    }
    if let Ok(resolved) = rucher_providers::resolve_opencode_command(None) {
        detected.push(SetupProvider {
            id: "opencode",
            program: resolved.program,
            source: resolved.source,
        });
    }
    if let Ok(resolved) = rucher_providers::resolve_vibe_acp_command(None) {
        detected.push(SetupProvider {
            id: "vibe",
            program: resolved.program,
            source: resolved.source,
        });
    }
    if let Ok(resolved) = rucher_providers::resolve_antigravity_command(None) {
        detected.push(SetupProvider {
            id: "antigravity",
            program: resolved.program,
            source: resolved.source,
        });
    }
    detected
}

fn setup_config_toml(ids: &[&str]) -> String {
    let mut output = String::new();
    output.push_str("# Configuration Rucher générée par `rucher setup`.\n");
    output.push_str("# Chaque section active un agent de code détecté sur cette machine.\n");
    output.push_str(
        "# Pour désactiver un provider, passer enabled à false ou supprimer sa section.\n",
    );
    for id in ids {
        let (section, label) = match *id {
            "codex" => ("codex", "Codex CLI"),
            "opencode" => ("opencode", "OpenCode"),
            "vibe" => ("vibe", "Mistral Vibe (vibe-acp)"),
            "antigravity" => ("antigravity", "Google Antigravity (agy acp)"),
            other => (other, other),
        };
        output.push_str(&format!(
            "\n# {label}\n[providers.{section}]\nenabled = true\n"
        ));
    }
    output
}

fn apply_setup(
    path: &Path,
    toml_text: &str,
    dry_run: bool,
    force: bool,
) -> Result<SetupOutcome, Box<dyn Error>> {
    if path.exists() && !force {
        return Ok(SetupOutcome::AlreadyExists);
    }
    if dry_run {
        return Ok(SetupOutcome::WouldWrite);
    }
    write_config_atomic(path, toml_text)?;
    Ok(SetupOutcome::Written)
}

fn write_config_atomic(path: &Path, content: &str) -> Result<(), Box<dyn Error>> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(|err| {
        fail(format!(
            "création du répertoire {} impossible: {err}",
            parent.display()
        ))
    })?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            fail(format!(
                "chemin de configuration invalide: {}",
                path.display()
            ))
        })?;
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temp_path = parent.join(format!(".{file_name}.tmp-{}-{unique}", std::process::id()));
    std::fs::write(&temp_path, content).map_err(|err| {
        fail(format!(
            "écriture de {} impossible: {err}",
            temp_path.display()
        ))
    })?;
    if let Err(err) = std::fs::rename(&temp_path, path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(fail(format!(
            "écriture de {} impossible: {err}",
            path.display()
        )));
    }
    Ok(())
}

fn cmd_setup(args: SetupArgs) -> Result<(), Box<dyn Error>> {
    let detected = detect_setup_providers();
    if detected.is_empty() {
        println!("Aucun agent détecté (Codex CLI, OpenCode, Mistral Vibe, Google Antigravity).");
        println!("Rien n'a été écrit.");
        println!("\nInstallez au moins un agent, puis relancez `rucher setup` :");
        println!("  - Codex CLI : installer Codex CLI (npm install -g @openai/codex)");
        println!("  - OpenCode : npm install -g @opencode/cli");
        println!("  - Mistral Vibe : uv tool install mistral-vibe");
        println!(
            "  - Google Antigravity : irm https://antigravity.google/cli/install.ps1 | iex (Windows) ou curl -fsSL https://antigravity.google/cli/install.sh | bash"
        );
        return Ok(());
    }
    let config_path = resolve_config_path()?;
    let ids: Vec<&str> = detected.iter().map(|provider| provider.id).collect();
    let toml_text = setup_config_toml(&ids);
    match apply_setup(&config_path, &toml_text, args.dry_run, args.force)? {
        SetupOutcome::AlreadyExists => {
            println!("Configuration déjà présente : {}", config_path.display());
            println!(
                "Rien n'a été modifié. Utilisez `rucher setup --force` pour la remplacer, ou éditez-la manuellement."
            );
        }
        SetupOutcome::WouldWrite => {
            println!("Configuration cible : {}\n", config_path.display());
            print!("{toml_text}");
        }
        SetupOutcome::Written => {
            println!("Configuration écrite : {}", config_path.display());
        }
    }
    println!("\nAgents détectés :");
    for provider in &detected {
        println!(
            "  - {} ({}, {})",
            provider.id, provider.source, provider.program
        );
    }
    print_setup_next_steps(&detected);
    Ok(())
}

fn print_setup_next_steps(detected: &[SetupProvider]) {
    println!("\nProchaines étapes :");
    for provider in detected {
        match provider.id {
            "codex" => {
                let auth = codex_auth_path();
                if auth.is_file() {
                    println!("  - Codex : authentifié ({})", auth.display());
                } else {
                    println!(
                        "  - Codex : se connecter avec `codex login` (ou définir OPENAI_API_KEY)."
                    );
                }
                if cfg!(windows) {
                    println!(
                        "    Windows : vérifier la sandbox Codex ; si elle n'est pas prête, la configurer ou utiliser FullAccess pour les threads Codex (mode Auto indisponible)."
                    );
                }
            }
            "opencode" => match opencode_auth_status() {
                Some(true) => println!("  - OpenCode : identifiants détectés."),
                Some(false) => println!("  - OpenCode : lancer `opencode auth login`."),
                None => {
                    println!("  - OpenCode : lancer `opencode auth login` (statut non vérifié).")
                }
            },
            "vibe" => {
                if vibe_api_key_available() {
                    println!("  - Mistral Vibe : MISTRAL_API_KEY détectée.");
                } else {
                    println!(
                        "  - Mistral Vibe : définir MISTRAL_API_KEY dans ~/.vibe/.env (ou lancer `vibe-acp --setup`)."
                    );
                }
            }
            "antigravity" => {
                let (auth, suggestion) = antigravity_auth_status(None);
                match auth {
                    Some(report) if report.status == "ok" => {
                        println!("  - Google Antigravity : {}.", report.detail);
                    }
                    Some(report) => {
                        println!("  - Google Antigravity : {}.", report.detail);
                        if let Some(suggestion) = suggestion {
                            println!("    {suggestion}");
                        } else {
                            println!(
                                "    Se connecter avec `agy login` (ou définir GEMINI_API_KEY)."
                            );
                        }
                    }
                    None => println!("  - Google Antigravity : détecté."),
                }
                println!(
                    "    Mode Auto : repli sur default (approbations demandées) si le sandbox OS n'est pas disponible ; FullAccess requiert args = [\"acp\", \"--dangerously-skip-permissions\"]."
                );
            }
            other => println!("  - {other} : détecté."),
        }
    }
    println!("  - Vérifier l'installation : `rucher doctor`");
    println!(
        "  - Relancer le serveur `rucher` s'il tournait déjà (la config est lue au démarrage)"
    );
    println!("  - Lancer la TUI : `rucher`");
}

/// Vrai si un fichier `.env` contient `KEY=valeur` non vide (guillemets/export tolérés).
fn dotenv_has_non_empty_key(content: &str, key: &str) -> bool {
    content.lines().any(|line| {
        let line = line.trim();
        let line = line.strip_prefix("export ").unwrap_or(line);
        line.split_once('=').is_some_and(|(name, value)| {
            name.trim() == key && !value.trim().trim_matches(['"', '\'']).is_empty()
        })
    })
}

fn vibe_api_key_available() -> bool {
    if std::env::var("MISTRAL_API_KEY").is_ok_and(|value| !value.trim().is_empty()) {
        return true;
    }
    let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) else {
        return false;
    };
    std::fs::read_to_string(PathBuf::from(home).join(".vibe").join(".env"))
        .is_ok_and(|content| dotenv_has_non_empty_key(&content, "MISTRAL_API_KEY"))
}

fn codex_auth_path() -> PathBuf {
    if let Some(home) = std::env::var_os("CODEX_HOME") {
        return PathBuf::from(home).join("auth.json");
    }
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|home| PathBuf::from(home).join(".codex").join("auth.json"))
        .unwrap_or_else(|| PathBuf::from(".codex/auth.json"))
}

fn opencode_auth_status() -> Option<bool> {
    let program = rucher_providers::resolve_opencode_command(None)
        .map(|resolved| resolved.program)
        .unwrap_or_else(|_| "opencode".to_owned());
    let output = Command::new(program).args(["auth", "list"]).output().ok()?;
    if !output.status.success() {
        return Some(false);
    }
    Some(
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .any(|line| !line.trim().is_empty()),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    fn temp_path() -> PathBuf {
        std::env::temp_dir().join(format!(
            "rucher-test-{}-{}.json",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::SeqCst)
        ))
    }

    #[test]
    fn dotenv_key_detection_handles_quotes_export_and_empty_values() {
        assert!(dotenv_has_non_empty_key(
            "MISTRAL_API_KEY=abc123",
            "MISTRAL_API_KEY"
        ));
        assert!(dotenv_has_non_empty_key(
            "export MISTRAL_API_KEY=\"abc\"",
            "MISTRAL_API_KEY"
        ));
        assert!(dotenv_has_non_empty_key(
            "# commentaire\nOTHER=1\nMISTRAL_API_KEY='x'\n",
            "MISTRAL_API_KEY"
        ));
        assert!(!dotenv_has_non_empty_key(
            "MISTRAL_API_KEY=\n",
            "MISTRAL_API_KEY"
        ));
        assert!(!dotenv_has_non_empty_key(
            "MISTRAL_API_KEY=\"\"",
            "MISTRAL_API_KEY"
        ));
        assert!(!dotenv_has_non_empty_key(
            "OTHER_KEY=abc",
            "MISTRAL_API_KEY"
        ));
    }

    #[test]
    fn cli_parses_completions_and_doctor_subcommands() {
        let cli = Cli::try_parse_from(["rucher", "completions", "bash"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Commands::Completions {
                shell: clap_complete::Shell::Bash
            })
        ));
        let doctor = Cli::try_parse_from(["rucher", "doctor"]).unwrap();
        assert!(matches!(
            doctor.command,
            Some(Commands::Doctor(DoctorArgs { json: false }))
        ));
        let serve = Cli::try_parse_from([
            "rucher",
            "serve",
            "--log-file",
            "logs/rucher.log",
            "--log-level",
            "debug",
        ])
        .unwrap();
        match serve.command {
            Some(Commands::Serve(args)) => {
                assert_eq!(args.log_file, Some(PathBuf::from("logs/rucher.log")));
                assert_eq!(args.log_level.as_deref(), Some("debug"));
            }
            other => panic!("commande serve attendue: {other:?}"),
        }
    }

    #[test]
    fn cli_parses_doctor_json_and_setup_flags() {
        let doctor = Cli::try_parse_from(["rucher", "doctor", "--json"]).unwrap();
        assert!(matches!(
            doctor.command,
            Some(Commands::Doctor(DoctorArgs { json: true }))
        ));
        let setup = Cli::try_parse_from(["rucher", "setup"]).unwrap();
        assert!(matches!(
            setup.command,
            Some(Commands::Setup(SetupArgs {
                dry_run: false,
                force: false
            }))
        ));
        let setup = Cli::try_parse_from(["rucher", "setup", "--dry-run", "--force"]).unwrap();
        assert!(matches!(
            setup.command,
            Some(Commands::Setup(SetupArgs {
                dry_run: true,
                force: true
            }))
        ));
    }

    fn temp_setup_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rucher-test-setup-{}-{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn setup_toml_enables_only_provided_ids() {
        let toml_text = setup_config_toml(&["codex", "vibe"]);
        assert!(toml_text.contains("# Configuration Rucher"));
        assert!(toml_text.contains("[providers.codex]\nenabled = true"));
        assert!(toml_text.contains("[providers.vibe]\nenabled = true"));
        assert!(!toml_text.contains("[providers.opencode]"));
        let parsed = ProvidersConfig::from_toml_str(&toml_text).unwrap();
        assert_eq!(
            parsed.providers.get("codex").and_then(|cfg| cfg.enabled),
            Some(true)
        );
        assert_eq!(
            parsed.providers.get("vibe").and_then(|cfg| cfg.enabled),
            Some(true)
        );
        assert!(!parsed.providers.contains_key("opencode"));
    }

    #[test]
    fn setup_toml_enables_antigravity_with_expected_label() {
        let toml_text = setup_config_toml(&["codex", "antigravity"]);
        assert!(toml_text.contains("# Google Antigravity (agy acp)"));
        assert!(toml_text.contains("[providers.antigravity]\nenabled = true"));
        let parsed = ProvidersConfig::from_toml_str(&toml_text).unwrap();
        assert_eq!(
            parsed
                .providers
                .get("antigravity")
                .and_then(|cfg| cfg.enabled),
            Some(true)
        );
        assert!(!parsed.providers.contains_key("vibe"));
    }

    #[test]
    fn antigravity_auth_classification_covers_signals() {
        let (report, suggestion) = classify_antigravity_auth(true, false, false, false, None);
        assert_eq!(report.status, "ok");
        assert_eq!(report.ok, Some(true));
        assert!(suggestion.is_none());

        let (report, _) = classify_antigravity_auth(false, true, true, false, None);
        assert_eq!(report.status, "ok");
        assert!(report.detail.contains("ADC"));

        let (report, suggestion) = classify_antigravity_auth(false, true, false, false, None);
        assert_eq!(report.status, "unchecked");
        assert!(suggestion.unwrap().contains("GOOGLE_CLOUD_PROJECT"));

        let (report, _) = classify_antigravity_auth(false, false, false, false, None);
        assert_eq!(report.status, "unchecked");
        assert!(report.detail.contains("introuvable"));

        let (report, _) = classify_antigravity_auth(false, false, false, true, Some(0));
        assert_eq!(report.status, "ok");
        assert_eq!(report.ok, Some(true));

        let (report, suggestion) = classify_antigravity_auth(false, false, false, true, Some(1));
        assert_eq!(report.status, "missing");
        assert_eq!(report.ok, Some(false));
        assert!(suggestion.unwrap().contains("agy login"));

        // Code inattendu (ex. 2 = flag --status inconnu) : jamais « missing ».
        let (report, suggestion) = classify_antigravity_auth(false, false, false, true, Some(2));
        assert_eq!(report.status, "unchecked");
        assert!(report.ok.is_none());
        assert!(report.detail.contains("code 2"));
        assert!(suggestion.is_some());

        let (report, _) = classify_antigravity_auth(false, false, false, true, None);
        assert_eq!(report.status, "unchecked");
        assert!(report.ok.is_none());
    }

    #[test]
    fn apply_setup_writes_then_skips_without_force_and_overwrites_with_force() {
        let dir = temp_setup_dir();
        let path = dir.join("nested").join("config.toml");
        let first = setup_config_toml(&["codex"]);
        assert_eq!(
            apply_setup(&path, &first, false, false).unwrap(),
            SetupOutcome::Written
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), first);

        let second = setup_config_toml(&["codex", "opencode"]);
        assert_eq!(
            apply_setup(&path, &second, false, false).unwrap(),
            SetupOutcome::AlreadyExists
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), first);

        assert_eq!(
            apply_setup(&path, &second, false, true).unwrap(),
            SetupOutcome::Written
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), second);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn apply_setup_dry_run_writes_nothing() {
        let dir = temp_setup_dir();
        let path = dir.join("config.toml");
        let toml_text = setup_config_toml(&["codex", "opencode"]);

        assert_eq!(
            apply_setup(&path, &toml_text, true, false).unwrap(),
            SetupOutcome::WouldWrite
        );
        assert!(!path.exists());

        assert_eq!(
            apply_setup(&path, &toml_text, false, false).unwrap(),
            SetupOutcome::Written
        );
        let original = std::fs::read_to_string(&path).unwrap();
        let replacement = setup_config_toml(&["vibe"]);
        assert_eq!(
            apply_setup(&path, &replacement, true, true).unwrap(),
            SetupOutcome::WouldWrite
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        assert_eq!(
            apply_setup(&path, &replacement, true, false).unwrap(),
            SetupOutcome::AlreadyExists
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn doctor_report_serializes_expected_fields() {
        let report = DoctorReport {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            tools: vec![ToolReport {
                name: "git".to_owned(),
                available: true,
                version: Some("git version 2".to_owned()),
            }],
            config: ConfigReport {
                path: "config.toml".to_owned(),
                exists: false,
                read_error: None,
                parse_error: None,
                providers_error: None,
                registry_loaded: false,
            },
            providers: vec![ProviderReport {
                id: "codex".to_owned(),
                available: true,
                detail: Some("ok".to_owned()),
                auth: Some(AuthReport {
                    status: "ok".to_owned(),
                    ok: Some(true),
                    detail: "auth ok".to_owned(),
                }),
                windows_sandbox: Some(SandboxReport {
                    status: Some("ready".to_owned()),
                    ready: true,
                    error: None,
                }),
            }],
            detected_unconfigured: vec![DetectedProviderReport {
                id: "vibe".to_owned(),
                program: "vibe-acp".to_owned(),
                source: "path".to_owned(),
                suggestion: "enable".to_owned(),
            }],
            data_dir: DataDirReport {
                path: "data".to_owned(),
                exists: true,
            },
            suggestions: vec!["suggestion".to_owned()],
        };
        let value = serde_json::to_value(&report).unwrap();
        assert_eq!(value["version"], env!("CARGO_PKG_VERSION"));
        assert!(value["tools"].is_array());
        assert_eq!(value["config"]["exists"], false);
        assert_eq!(value["providers"][0]["windowsSandbox"]["ready"], true);
        assert_eq!(value["detectedUnconfigured"][0]["id"], "vibe");
        assert_eq!(value["dataDir"]["exists"], true);
        assert_eq!(value["suggestions"][0], "suggestion");
    }

    #[test]
    fn parses_http_json_response() {
        let (status, body) = parse_http_response(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
        assert_eq!(status, 200);
        assert_eq!(body, json!({}));
    }

    #[tokio::test]
    async fn probe_existing_server_removes_stale_info() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let path = temp_path();
        write_server_info(
            &path,
            &ServerInfo {
                port,
                pid: 999_999,
                admin_token: "t".to_owned(),
            },
        )
        .unwrap();
        assert!(probe_existing_server(&path).await.is_none());
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn probe_existing_server_accepts_live_health() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buffer = [0u8; 1024];
            let _ = stream.read(&mut buffer).await;
            let body = r#"{"status":"ok","name":"rucher","version":"0.1.0"}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
        });
        let path = temp_path();
        write_server_info(
            &path,
            &ServerInfo {
                port: addr.port(),
                pid: std::process::id(),
                admin_token: "tok".to_owned(),
            },
        )
        .unwrap();
        let found = probe_existing_server(&path).await;
        server.await.unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(
            found,
            Some((format!("127.0.0.1:{}", addr.port()), "tok".to_owned()))
        );
    }
}
