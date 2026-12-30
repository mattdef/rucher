//! Rucher - serveur local, providers et CLI pour piloter des agents de code.

use std::error::Error;
use std::path::PathBuf;

use clap::{CommandFactory, Parser, Subcommand};

mod auth_probe;
mod doctor;
mod http_client;
mod local;
mod logging;
mod setup;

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

pub(crate) fn fail(message: impl Into<String>) -> Box<dyn Error> {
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
        Some(Commands::Serve(args)) => local::cmd_serve(args).await,
        Some(Commands::Attach(args)) => local::cmd_attach(args).await,
        Some(Commands::Pair(args)) => local::cmd_pair(args).await,
        Some(Commands::Doctor(args)) => doctor::cmd_doctor(args).await,
        Some(Commands::Setup(args)) => setup::cmd_setup(args),
        Some(Commands::Completions { shell }) => cmd_completions(shell),
        Some(Commands::Project(args)) => local::cmd_project(args).await,
        None => local::cmd_default().await,
    }
}

fn cmd_completions(shell: clap_complete::Shell) -> Result<(), Box<dyn Error>> {
    let mut command = Cli::command();
    let name = command.get_name().to_owned();
    clap_complete::generate(shell, &mut command, name, &mut std::io::stdout());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::auth_probe::{classify_antigravity_auth, dotenv_has_non_empty_key};
    use super::doctor::{
        AgentReport, AuthReport, ConfigReport, DataDirReport, DetectedProviderReport, DoctorReport,
        ProviderReport, SandboxReport, ToolReport, validate_agents_config,
    };
    use super::http_client::parse_http_response;
    use super::local::probe_existing_server;
    use super::setup::{SetupOutcome, apply_setup, setup_config_toml};
    use super::*;
    use rucher_protocol::RuntimeMode;
    use rucher_providers::{ProviderRegistry, ProvidersConfig};
    use rucher_server::{ServerInfo, write_server_info};
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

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
                agents_error: None,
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
            agents: vec![AgentReport {
                id: "orchestrator".to_owned(),
                name: "Orchestrator".to_owned(),
                delegates: true,
                provider_id: None,
                model_id: None,
                model_variant: None,
                runtime_mode: Some(RuntimeMode::ReadOnly),
                warnings: Vec::new(),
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
        assert!(value["config"]["agentsError"].is_null());
        assert_eq!(value["agents"][0]["id"], "orchestrator");
        assert_eq!(value["agents"][0]["delegates"], true);
        assert_eq!(value["agents"][0]["runtimeMode"], "readOnly");
        assert_eq!(value["providers"][0]["windowsSandbox"]["ready"], true);
        assert_eq!(value["detectedUnconfigured"][0]["id"], "vibe");
        assert_eq!(value["dataDir"]["exists"], true);
        assert_eq!(value["suggestions"][0], "suggestion");
    }

    fn fake_registry() -> ProviderRegistry {
        let config = ProvidersConfig::from_toml_str("[providers.fake]\nenabled = true\n").unwrap();
        ProviderRegistry::from_config(&config).unwrap()
    }

    fn agent_report<'a>(agents: &'a [AgentReport], id: &str) -> &'a AgentReport {
        agents
            .iter()
            .find(|agent| agent.id == id)
            .unwrap_or_else(|| panic!("agent {id} absent du rapport"))
    }

    #[test]
    fn validate_agents_accepts_valid_config_without_warnings() {
        let registry = fake_registry();
        let text = "[agents.explorer]\nprovider = \"fake\"\nmodel = \"fake-fast\"\nvariant = \"x\"\nruntime_mode = \"readOnly\"\ninstructions = \"Consigne de test.\"\n";
        let (error, agents, suggestions) = validate_agents_config(text, Some(&registry));
        assert_eq!(error, None);
        assert_eq!(agents.len(), 10);
        assert!(suggestions.is_empty(), "{suggestions:?}");
        let explorer = agent_report(&agents, "explorer");
        assert_eq!(explorer.provider_id.as_deref(), Some("fake"));
        assert_eq!(explorer.model_id.as_deref(), Some("fake-fast"));
        assert_eq!(explorer.model_variant.as_deref(), Some("x"));
        assert_eq!(explorer.runtime_mode, Some(RuntimeMode::ReadOnly));
        assert!(explorer.warnings.is_empty(), "{:?}", explorer.warnings);
    }

    #[test]
    fn validate_agents_warns_on_unknown_provider() {
        let registry = fake_registry();
        let (error, agents, suggestions) =
            validate_agents_config("[agents.coder]\nprovider = \"nope\"\n", Some(&registry));
        assert_eq!(error, None);
        let coder = agent_report(&agents, "coder");
        assert_eq!(coder.warnings, vec!["provider inconnu: nope"]);
        assert!(
            suggestions
                .iter()
                .any(|s| s.contains("provider inconnu `nope`")),
            "{suggestions:?}"
        );
    }

    #[test]
    fn validate_agents_warns_on_unsupported_mode() {
        // Le provider fake déclare ReadOnly/Auto/FullAccess, pas AutoAcceptEdits.
        let registry = fake_registry();
        let text = "[agents.coder]\nprovider = \"fake\"\nruntime_mode = \"autoAcceptEdits\"\n";
        let (error, agents, suggestions) = validate_agents_config(text, Some(&registry));
        assert_eq!(error, None);
        let coder = agent_report(&agents, "coder");
        assert_eq!(
            coder.warnings,
            vec!["mode AutoAcceptEdits non supporté par le provider fake"]
        );
        assert!(
            suggestions
                .iter()
                .any(|s| s.contains("mode AutoAcceptEdits non supporté par le provider `fake`")),
            "{suggestions:?}"
        );
    }

    #[test]
    fn validate_agents_rejects_custom_agent_without_instructions() {
        let registry = fake_registry();
        let (error, agents, suggestions) = validate_agents_config(
            "[agents.rust-expert]\nprovider = \"fake\"\n",
            Some(&registry),
        );
        assert!(error.is_some(), "{error:?}");
        assert!(agents.is_empty());
        assert!(
            suggestions
                .iter()
                .any(|s| s.contains("instructions obligatoires")),
            "{suggestions:?}"
        );
    }

    #[test]
    fn validate_agents_rejects_invalid_runtime_mode_value() {
        let (error, agents, suggestions) =
            validate_agents_config("[agents.explorer]\nruntime_mode = \"bogus\"\n", None);
        assert!(error.is_some(), "{error:?}");
        assert!(agents.is_empty());
        assert_eq!(
            suggestions,
            vec!["Corriger la section [agents] de config.toml.".to_owned()]
        );
    }

    #[test]
    fn validate_agents_without_registry_skips_provider_checks() {
        let (error, agents, suggestions) =
            validate_agents_config("[agents.coder]\nprovider = \"fake\"\n", None);
        assert_eq!(error, None);
        assert_eq!(agents.len(), 10);
        assert!(suggestions.is_empty(), "{suggestions:?}");
        assert!(agent_report(&agents, "coder").warnings.is_empty());
    }

    #[test]
    fn parses_http_json_response() {
        let (status, body) = parse_http_response(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
        assert_eq!(status, 200);
        assert_eq!(body, json!({}));
    }

    #[test]
    fn parses_chunked_http_json_response() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n{\"a\"\r\n6\r\n:true}\r\n0\r\n\r\n";
        let (status, body) = parse_http_response(raw);
        assert_eq!(status, 200);
        assert_eq!(body, json!({"a": true}));
    }

    #[test]
    fn parses_chunked_response_with_extensions() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n2;foo=bar\r\n{}\r\n0\r\n\r\n";
        let (status, body) = parse_http_response(raw);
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
