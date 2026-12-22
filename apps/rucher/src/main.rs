use std::error::Error;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use clap::{Parser, Subcommand};
use rucher_providers::{ProviderRegistry, ProvidersConfig};
use rucher_server::{
    AppState, AuthState, EffectWorker, InstanceLock, Orchestrator, ProviderRuntime, ServerInfo,
    VcsExecutor, WorkerConfig, publish_stopping, read_server_info, serve_with_shutdown,
    server_json_path, write_server_info,
};
use rucher_store::{Store, database_path, resolve_config_path, resolve_data_dir};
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
    /// Diagnostique l'installation (outils, config, providers).
    Doctor,
}

#[derive(Debug, clap::Args)]
struct ServeArgs {
    #[arg(long, default_value = "127.0.0.1")]
    host: String,
    #[arg(long, default_value_t = 7878)]
    port: u16,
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
        Some(Commands::Doctor) => cmd_doctor(),
        None => cmd_default().await,
    }
}

async fn cmd_default() -> Result<(), Box<dyn Error>> {
    let data_dir = resolve_data_dir()?;
    let info_path = server_json_path(&data_dir);
    let mut spawned: Option<std::process::Child> = None;
    if !info_path.exists() {
        let exe = std::env::current_exe()?;
        let child = std::process::Command::new(exe).arg("serve").spawn()?;
        spawned = Some(child);
        for _ in 0..60 {
            if info_path.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    let result = async {
        if !info_path.exists() {
            return Err(fail("serveur local introuvable après démarrage"));
        }
        let info = read_server_info(&info_path)?;
        let addr = format!("127.0.0.1:{}", info.port);
        rucher_tui::run_attach(&addr, &info.admin_token).await
    }
    .await;
    if let Some(mut child) = spawned {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

async fn cmd_serve(args: ServeArgs) -> Result<(), Box<dyn Error>> {
    let data_dir = match args.data_dir {
        Some(path) => path,
        None => resolve_data_dir()?,
    };
    let _lock = InstanceLock::acquire(&data_dir)?;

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

    let (auth, admin_token) = AuthState::new();
    let state = Arc::new(AppState::new(
        orchestrator.clone(),
        store,
        vcs,
        registry,
        Arc::new(auth),
    ));

    let listener = match TcpListener::bind((args.host.as_str(), args.port)).await {
        Ok(listener) => listener,
        Err(err) if args.port != 0 && err.kind() == std::io::ErrorKind::AddrInUse => {
            TcpListener::bind((args.host.as_str(), 0)).await?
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
            admin_token,
        },
    )?;
    println!(
        "Rucher écoute sur http://{addr} (ws://{addr}/ws) — données : {}",
        data_dir.display()
    );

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
    serve_result?;
    Ok(())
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
    let text = String::from_utf8_lossy(&buffer);
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(0);
    let body = text.split("\r\n\r\n").nth(1).unwrap_or("");
    let json = serde_json::from_str(body).unwrap_or(Value::Null);
    Ok((status, json))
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
        body["token"]
            .as_str()
            .ok_or_else(|| fail("réponse sans jeton"))?
            .to_owned()
    } else if let Some(token) = args.token {
        token
    } else {
        return Err(fail("--token ou --pair <code> est requis"));
    };

    let _ = &token;
    rucher_tui::run_attach(&args.address, &token).await
}

fn cmd_doctor() -> Result<(), Box<dyn Error>> {
    println!("rucher {}", env!("CARGO_PKG_VERSION"));
    for tool in ["git", "gh"] {
        match Command::new(tool).arg("--version").output() {
            Ok(output) if output.status.success() => {
                let stdout = String::from_utf8_lossy(&output.stdout);
                println!("{tool}: {}", stdout.lines().next().unwrap_or("").trim());
            }
            _ => println!("{tool}: introuvable"),
        }
    }
    let config_path = resolve_config_path()?;
    println!(
        "config: {} ({})",
        config_path.display(),
        if config_path.exists() {
            "présente"
        } else {
            "absente"
        }
    );
    if config_path.exists() {
        match std::fs::read_to_string(&config_path) {
            Ok(text) => match ProvidersConfig::from_toml_str(&text) {
                Ok(config) => match ProviderRegistry::from_config(&config) {
                    Ok(registry) => {
                        for info in registry.list() {
                            println!(
                                "provider {} : {} {}",
                                info.id,
                                if info.available {
                                    "disponible"
                                } else {
                                    "indisponible"
                                },
                                info.detail.unwrap_or_default()
                            );
                        }
                    }
                    Err(err) => println!("providers invalides: {err}"),
                },
                Err(err) => println!("config invalide: {err}"),
            },
            Err(err) => println!("config illisible: {err}"),
        }
    }
    let data_dir = resolve_data_dir()?;
    println!(
        "données: {} ({})",
        data_dir.display(),
        if data_dir.exists() {
            "présent"
        } else {
            "absent"
        }
    );
    Ok(())
}
