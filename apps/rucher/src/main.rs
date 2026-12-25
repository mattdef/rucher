use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use clap::{CommandFactory, Parser, Subcommand};
use rucher_protocol::{Project, ProjectId};
use rucher_providers::{CodexProvider, ProviderRegistry, ProvidersConfig};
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

/// Rucher — serveur local, providers et CLI pour piloter des agents de code.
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
    Doctor,
    /// Génère un script de complétion shell pour rucher.
    Completions {
        /// Shell cible (bash, zsh, fish, powershell, elvish).
        shell: clap_complete::Shell,
    },
    /// Gère les projets (dépôts Git) enregistrés.
    Project(ProjectArgs),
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
    match cli.command {
        Some(Commands::Serve(args)) => cmd_serve(args).await,
        Some(Commands::Attach(args)) => cmd_attach(args).await,
        Some(Commands::Pair(args)) => cmd_pair(args).await,
        Some(Commands::Doctor) => cmd_doctor().await,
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
            if tokio::signal::ctrl_c().await.is_ok() {
                publish_stopping(&signal_orchestrator, Some("signal".to_owned()));
                signal_shutdown.cancel();
            }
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

async fn cmd_doctor() -> Result<(), Box<dyn Error>> {
    let mut suggestions: Vec<String> = Vec::new();
    println!("rucher {}", env!("CARGO_PKG_VERSION"));

    println!("\nOutils :");
    for tool in ["git", "gh"] {
        match Command::new(tool).arg("--version").output() {
            Ok(output) if output.status.success() => {
                let stdout = String::from_utf8_lossy(&output.stdout);
                println!("  {tool}: {}", stdout.lines().next().unwrap_or("").trim());
            }
            _ => {
                println!("  {tool}: introuvable");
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

    println!("\nConfiguration :");
    let config_path = resolve_config_path()?;
    let config_exists = config_path.exists();
    println!(
        "  config: {} ({})",
        config_path.display(),
        if config_exists {
            "présente"
        } else {
            "absente"
        }
    );
    let mut providers_config = ProvidersConfig::default();
    let mut registry_loaded = false;
    if config_exists {
        match std::fs::read_to_string(&config_path) {
            Ok(text) => match ProvidersConfig::from_toml_str(&text) {
                Ok(config) => {
                    providers_config = config;
                    match ProviderRegistry::from_config(&providers_config) {
                        Ok(registry) => {
                            registry_loaded = true;
                            if registry.list().is_empty() {
                                println!("  providers: aucun provider actif dans la config");
                            }
                            for info in registry.list() {
                                println!(
                                    "  provider {} : {} {}",
                                    info.id,
                                    if info.available {
                                        "disponible"
                                    } else {
                                        "indisponible"
                                    },
                                    info.detail.clone().unwrap_or_default()
                                );
                                if !info.available {
                                    suggestions.push(unavailable_provider_suggestion(
                                        &info.id,
                                        info.detail.as_deref(),
                                    ));
                                }
                                diagnose_provider_auth(&info.id, &mut suggestions);
                                if cfg!(windows) && info.id == "codex" && info.available {
                                    let codex = match providers_config.providers.get("codex") {
                                        Some(cfg) => CodexProvider::from_config(cfg),
                                        None => CodexProvider::auto(),
                                    };
                                    match codex.probe_windows_sandbox_readiness().await {
                                        Ok(Some(status)) => {
                                            println!("    sandbox Windows: {status}");
                                            if status != "ready" {
                                                suggestions.push(
                                                    "Sandbox Windows Codex non prêt : configurer le sandbox (windowsSandbox/setupStart) ou utiliser FullAccess pour les threads Codex (mode Auto indisponible).".to_owned(),
                                                );
                                            }
                                        }
                                        Ok(None) => {}
                                        Err(err) => {
                                            println!(
                                                "    sandbox Windows: sonde impossible ({err})"
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            println!("  providers invalides: {err}");
                            suggestions
                                .push("Corriger la section [providers] de config.toml.".to_owned());
                        }
                    }
                }
                Err(err) => {
                    println!("  config invalide: {err}");
                    suggestions.push("Corriger la syntaxe TOML de config.toml.".to_owned());
                }
            },
            Err(err) => {
                println!("  config illisible: {err}");
                suggestions.push("Vérifier les droits de lecture de config.toml.".to_owned());
            }
        }
    } else {
        suggestions.push(format!(
            "Créer {} avec au moins un provider, par exemple :\n       [providers.codex]\n       enabled = true\n       [providers.opencode]\n       enabled = true\n       [providers.vibe]\n       enabled = true",
            config_path.display()
        ));
    }

    // Providers détectés automatiquement mais absents de la config (onboarding).
    let mut detected_any = registry_loaded;
    if !providers_config.providers.contains_key("codex")
        && let Ok(resolved) = rucher_providers::resolve_codex_command(None)
    {
        detected_any = true;
        println!("  codex détecté ({}) mais non configuré", resolved.source);
        suggestions
            .push("[providers.codex] enabled = true pour utiliser le Codex détecté.".to_owned());
    }
    if !providers_config.providers.contains_key("opencode")
        && let Ok(resolved) = rucher_providers::resolve_opencode_command(None)
    {
        detected_any = true;
        println!(
            "  opencode détecté ({}) mais non configuré",
            resolved.source
        );
        suggestions
            .push("[providers.opencode] enabled = true pour utiliser OpenCode détecté.".to_owned());
    }
    if !providers_config.providers.contains_key("vibe")
        && let Ok(resolved) = rucher_providers::resolve_vibe_acp_command(None)
    {
        detected_any = true;
        println!("  vibe détecté ({}) mais non configuré", resolved.source);
        suggestions
            .push("[providers.vibe] enabled = true pour utiliser Mistral Vibe détecté.".to_owned());
    }
    if !detected_any {
        suggestions.push(
            "Installer un agent (Codex CLI, OpenCode, Mistral Vibe) ou activer le provider fake avec RUCHER_FAKE_PROVIDER=1 pour essayer la TUI.".to_owned(),
        );
    }

    let data_dir = resolve_data_dir()?;
    println!(
        "\nDonnées : {} ({})",
        data_dir.display(),
        if data_dir.exists() {
            "présent"
        } else {
            "sera créé au premier démarrage"
        }
    );

    if suggestions.is_empty() {
        println!("\nAucune action requise.");
    } else {
        println!("\nSuggestions :");
        for suggestion in &suggestions {
            println!("  - {suggestion}");
        }
    }
    Ok(())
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
        "fake" => format!(
            "Provider fake indisponible{suffix} : vérifier [providers.fake] / RUCHER_FAKE_PROVIDER."
        ),
        other => {
            format!("Provider {other} indisponible{suffix} : vérifier la commande configurée.")
        }
    }
}

fn diagnose_provider_auth(id: &str, suggestions: &mut Vec<String>) {
    match id {
        "vibe" => {
            if vibe_api_key_available() {
                println!("    auth: MISTRAL_API_KEY détectée");
            } else {
                println!("    auth: MISTRAL_API_KEY absente");
                suggestions.push(
                    "Mistral Vibe : définir MISTRAL_API_KEY dans ~/.vibe/.env (ou lancer `vibe-acp --setup`)."
                        .to_owned(),
                );
            }
        }
        "codex" => {
            let auth = codex_auth_path();
            if auth.is_file() {
                println!("    auth: {} présent", auth.display());
            } else {
                println!("    auth: {} absent", auth.display());
                suggestions.push(
                    "Codex : se connecter avec `codex login` (ou définir OPENAI_API_KEY)."
                        .to_owned(),
                );
            }
        }
        "opencode" => match opencode_auth_status() {
            Some(true) => println!("    auth: identifiants OpenCode détectés"),
            Some(false) => {
                println!("    auth: aucun identifiant OpenCode détecté");
                suggestions.push(
                    "OpenCode : lancer `opencode auth login` pour configurer un fournisseur."
                        .to_owned(),
                );
            }
            None => println!("    auth: non vérifiée (commande `opencode` introuvable)"),
        },
        _ => {}
    }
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
        assert!(matches!(doctor.command, Some(Commands::Doctor)));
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
