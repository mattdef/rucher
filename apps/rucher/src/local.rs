//! Serveur local embarqué, commandes `serve`/`attach`/`pair`/`project` et jetons mémorisés.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rucher_protocol::{NotificationsConfig, Project, ProjectId, RucherError};
use rucher_providers::{AgentCatalog, AgentsConfig, ProviderRegistry, ProvidersConfig};
use rucher_server::{
    AppState, AuthState, EffectWorker, InstanceLock, Orchestrator, ProviderRuntime, ServerInfo,
    SharedRegistry, VcsExecutor, WorkerConfig, now_ms, publish_stopping, read_server_info,
    serve_with_shutdown, server_json_path, spawn_webhook_dispatcher, write_server_info,
};
use rucher_store::{Store, StoreError, database_path, resolve_config_path, resolve_data_dir};
use rucher_vcs::Vcs;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::http_client::{http_get_json, http_post_json};
use super::{AttachArgs, PairArgs, ProjectAction, ProjectArgs, ServeArgs, fail};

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
) -> Result<(Option<String>, Option<u16>), RucherError> {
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
    webhook_handle: Option<tokio::task::JoinHandle<()>>,
    _lock: InstanceLock,
}

async fn start_local_server(
    data_dir: PathBuf,
    host: String,
    port: u16,
) -> Result<LocalServer, RucherError> {
    let lock = InstanceLock::acquire(&data_dir)?;
    let config_path = resolve_config_path()?;
    // Le fichier de configuration est lu une seule fois et parsé pour les
    // sections `[providers]` comme `[agents.<id>]`.
    let (providers_config, agents_config, notifications_config) = if config_path.exists() {
        let source = std::fs::read_to_string(&config_path)?;
        let notifications_config =
            NotificationsConfig::from_toml_str(&source).unwrap_or_else(|err| {
                eprintln!("notifications invalides: {err}");
                NotificationsConfig::default()
            });
        (
            ProvidersConfig::from_toml_str(&source)?,
            AgentsConfig::from_toml_str(&source)?,
            notifications_config,
        )
    } else {
        (
            ProvidersConfig::default(),
            AgentsConfig::default(),
            NotificationsConfig::default(),
        )
    };
    let base_dir = config_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let agent_catalog = AgentCatalog::from_configs(&agents_config.agents, base_dir)?;
    let mut registry = ProviderRegistry::from_config(&providers_config)?;
    registry.set_agents(agent_catalog);
    let registry = Arc::new(registry);
    if registry.is_empty() {
        eprintln!(
            "Aucun provider actif : configurez {} ou définissez RUCHER_FAKE_PROVIDER=1.",
            config_path.display()
        );
    }
    // Un seul registre partageable, cloné vers le superviseur, l'exécuteur
    // VCS et l'état HTTP : `config.update` le remplace à chaud pour tous.
    let shared_registry = SharedRegistry::new(registry);

    let store = Store::open(database_path(&data_dir))?;
    let vcs = Arc::new(Vcs::new(data_dir.join("worktrees")));
    let orchestrator = Orchestrator::start(store.clone())
        .await
        .map_err(|err| RucherError::msg(err.to_string()))?;
    let webhook_handle =
        spawn_webhook_dispatcher(orchestrator.clone(), store.clone(), notifications_config);
    let runtime = Arc::new(ProviderRuntime::new(
        shared_registry.clone(),
        orchestrator.clone(),
        store.clone(),
    ));
    let vcs_executor = Arc::new(
        VcsExecutor::new(vcs.clone(), orchestrator.clone(), store.clone())
            .with_registry(shared_registry.clone()),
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

    let (auth, admin_token) = AuthState::new_persistent(store.clone()).await?;
    let state = Arc::new(
        AppState::new(
            orchestrator.clone(),
            store,
            vcs,
            shared_registry,
            Arc::new(auth),
        )
        .with_config_path(config_path.clone()),
    );

    let listener = match TcpListener::bind((host.as_str(), port)).await {
        Ok(listener) => listener,
        Err(err) if port != 0 && err.kind() == std::io::ErrorKind::AddrInUse => {
            TcpListener::bind((host.as_str(), 0)).await?
        }
        Err(err) => return Err(err.into()),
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
        webhook_handle,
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

    async fn run(self) -> Result<(), RucherError> {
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
            webhook_handle,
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
        if let Some(webhook_handle) = webhook_handle {
            webhook_handle.abort();
        }
        let _ = orchestrator.shutdown().await;
        let _ = std::fs::remove_file(&info_path);
        drop(_lock);
        serve_result?;
        Ok(())
    }
}

pub(super) async fn cmd_default() -> Result<(), RucherError> {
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

pub(super) async fn cmd_serve(args: ServeArgs) -> Result<(), RucherError> {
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
pub(super) async fn probe_existing_server(info_path: &Path) -> Option<(String, String)> {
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

pub(super) async fn cmd_pair(args: PairArgs) -> Result<(), RucherError> {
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

pub(super) async fn cmd_attach(args: AttachArgs) -> Result<(), RucherError> {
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

fn tokens_path() -> Result<PathBuf, RucherError> {
    Ok(resolve_data_dir()?.join("tokens.json"))
}

fn load_stored_token(addr: &str) -> Result<Option<String>, RucherError> {
    let path = tokens_path()?;
    if !path.exists() {
        return Ok(None);
    }
    let map: std::collections::BTreeMap<String, String> =
        serde_json::from_str(&std::fs::read_to_string(&path)?).unwrap_or_default();
    Ok(map.get(addr).cloned())
}

fn save_stored_token(addr: &str, token: &str) -> Result<(), RucherError> {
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

pub(super) async fn cmd_project(args: ProjectArgs) -> Result<(), RucherError> {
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
            let projects = store
                .list_projects()
                .await
                .map_err(|err| fail(err.to_string()))?;
            if projects.is_empty() {
                println!("Aucun projet enregistré.");
            }
            for project in projects {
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
