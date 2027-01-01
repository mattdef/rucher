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
    use super::auth_probe::{
        classify_antigravity_auth, classify_claude_auth, classify_copilot_auth,
        classify_deepseek_auth, classify_grok_auth, classify_kimi_auth, classify_muse_auth,
        classify_zcode_auth, copilot_config_has_login, dotenv_has_non_empty_key,
        kimi_config_has_provider_credentials, muse_auth_file_has_provider,
    };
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
    use std::path::Path;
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
    fn setup_toml_enables_claude_with_expected_label() {
        let toml_text = setup_config_toml(&["codex", "claude"]);
        assert!(toml_text.contains("# Claude CLI"));
        assert!(toml_text.contains("[providers.claude]\nenabled = true"));
        let parsed = ProvidersConfig::from_toml_str(&toml_text).unwrap();
        assert_eq!(
            parsed.providers.get("claude").and_then(|cfg| cfg.enabled),
            Some(true)
        );
        assert!(!parsed.providers.contains_key("vibe"));
    }

    #[test]
    fn setup_toml_enables_deepseek_with_expected_label() {
        let toml_text = setup_config_toml(&["codex", "deepseek"]);
        assert!(toml_text.contains("# DeepSeek Harness (dsh --profile acp)"));
        assert!(toml_text.contains("[providers.deepseek]\nenabled = true"));
        let parsed = ProvidersConfig::from_toml_str(&toml_text).unwrap();
        assert_eq!(
            parsed.providers.get("deepseek").and_then(|cfg| cfg.enabled),
            Some(true)
        );
        assert!(!parsed.providers.contains_key("vibe"));
    }

    #[test]
    fn setup_toml_enables_grok_with_expected_label() {
        let toml_text = setup_config_toml(&["codex", "grok"]);
        assert!(toml_text.contains("# Grok Build (grok agent stdio)"));
        assert!(toml_text.contains("[providers.grok]\nenabled = true"));
        let parsed = ProvidersConfig::from_toml_str(&toml_text).unwrap();
        assert_eq!(
            parsed.providers.get("grok").and_then(|cfg| cfg.enabled),
            Some(true)
        );
        assert!(!parsed.providers.contains_key("vibe"));
    }

    #[test]
    fn setup_toml_enables_kimi_with_expected_label() {
        let toml_text = setup_config_toml(&["codex", "kimi"]);
        assert!(toml_text.contains("# Kimi Code (kimi acp)"));
        assert!(toml_text.contains("[providers.kimi]\nenabled = true"));
        let parsed = ProvidersConfig::from_toml_str(&toml_text).unwrap();
        assert_eq!(
            parsed.providers.get("kimi").and_then(|cfg| cfg.enabled),
            Some(true)
        );
        assert!(!parsed.providers.contains_key("vibe"));
    }

    #[test]
    fn grok_auth_classification_covers_signals() {
        // Variable d'environnement : ok, même sans binaire `grok`.
        let (report, suggestion) = classify_grok_auth(true, false, false);
        assert_eq!(report.status, "ok");
        assert_eq!(report.ok, Some(true));
        assert!(report.detail.contains("XAI_API_KEY"));
        assert!(suggestion.is_none());

        // Fichier d'auth en cache non vide : ok.
        let (report, suggestion) = classify_grok_auth(false, true, false);
        assert_eq!(report.status, "ok");
        assert_eq!(report.ok, Some(true));
        assert!(report.detail.contains("auth.json"));
        assert!(suggestion.is_none());

        // `grok` introuvable et aucun signal : unchecked.
        let (report, suggestion) = classify_grok_auth(false, false, false);
        assert_eq!(report.status, "unchecked");
        assert!(report.ok.is_none());
        assert!(report.detail.contains("introuvable"));
        assert!(suggestion.is_none());

        // Aucun signal alors que `grok` est présent : missing + suggestion.
        let (report, suggestion) = classify_grok_auth(false, false, true);
        assert_eq!(report.status, "missing");
        assert_eq!(report.ok, Some(false));
        assert!(report.detail.contains("aucun identifiant Grok"));
        let suggestion = suggestion.unwrap();
        assert!(suggestion.contains("grok login"), "{suggestion}");
        assert!(suggestion.contains("--device-auth"), "{suggestion}");
        assert!(suggestion.contains("XAI_API_KEY"), "{suggestion}");
    }

    #[test]
    fn kimi_auth_classification_covers_signals() {
        // Paire d'env modèle : ok, même sans binaire `kimi`.
        let (report, suggestion) = classify_kimi_auth(true, false, false, false);
        assert_eq!(report.status, "ok");
        assert_eq!(report.ok, Some(true));
        assert!(report.detail.contains("KIMI_MODEL_NAME"));
        assert!(suggestion.is_none());

        // Credentials OAuth : ok.
        let (report, suggestion) = classify_kimi_auth(false, true, false, false);
        assert_eq!(report.status, "ok");
        assert!(report.detail.contains("credentials"));
        assert!(suggestion.is_none());

        // Provider configuré dans config.toml : ok.
        let (report, suggestion) = classify_kimi_auth(false, false, true, false);
        assert_eq!(report.status, "ok");
        assert!(report.detail.contains("config.toml"));
        assert!(suggestion.is_none());

        // `kimi` introuvable et aucun signal : unchecked.
        let (report, suggestion) = classify_kimi_auth(false, false, false, false);
        assert_eq!(report.status, "unchecked");
        assert!(report.ok.is_none());
        assert!(report.detail.contains("introuvable"));
        assert!(suggestion.is_none());

        // Aucun signal alors que `kimi` est présent : missing + suggestion.
        // `KIMI_API_KEY` seul n'est jamais présenté comme suffisant.
        let (report, suggestion) = classify_kimi_auth(false, false, false, true);
        assert_eq!(report.status, "missing");
        assert_eq!(report.ok, Some(false));
        assert!(report.detail.contains("aucun identifiant Kimi Code"));
        let suggestion = suggestion.unwrap();
        assert!(suggestion.contains("kimi login"), "{suggestion}");
        assert!(suggestion.contains("config.toml"), "{suggestion}");
        assert!(suggestion.contains("KIMI_MODEL_NAME"), "{suggestion}");
        assert!(suggestion.contains("KIMI_MODEL_API_KEY"), "{suggestion}");

        // Détection config.toml : api_key / api_key_env non vides seulement.
        assert!(kimi_config_has_provider_credentials(
            "[providers.x]\napi_key = \"secret\"\n"
        ));
        assert!(kimi_config_has_provider_credentials(
            "[providers.x]\napi_key_env = \"MA_CLE\"\n"
        ));
        assert!(!kimi_config_has_provider_credentials(
            "[providers.x]\napi_key = \"\"\n"
        ));
        assert!(!kimi_config_has_provider_credentials(
            "[model]\nname = \"x\"\n"
        ));
        assert!(!kimi_config_has_provider_credentials("pas du toml ["));
    }

    #[test]
    fn setup_toml_enables_muse_with_expected_label() {
        let toml_text = setup_config_toml(&["codex", "muse"]);
        assert!(toml_text.contains("# Muse Code (muse acp)"));
        assert!(toml_text.contains("[providers.muse]\nenabled = true"));
        let parsed = ProvidersConfig::from_toml_str(&toml_text).unwrap();
        assert_eq!(
            parsed.providers.get("muse").and_then(|cfg| cfg.enabled),
            Some(true)
        );
        assert!(!parsed.providers.contains_key("vibe"));
    }

    #[test]
    fn setup_toml_enables_copilot_with_expected_label() {
        let toml_text = setup_config_toml(&["codex", "copilot"]);
        assert!(toml_text.contains("# GitHub Copilot (copilot --acp --stdio)"));
        assert!(toml_text.contains("[providers.copilot]\nenabled = true"));
        let parsed = ProvidersConfig::from_toml_str(&toml_text).unwrap();
        assert_eq!(
            parsed.providers.get("copilot").and_then(|cfg| cfg.enabled),
            Some(true)
        );
        assert!(!parsed.providers.contains_key("vibe"));
    }

    #[test]
    fn muse_auth_classification_covers_signals() {
        let (report, suggestion) = classify_muse_auth(true, false, false);
        assert_eq!(report.status, "ok");
        assert_eq!(report.ok, Some(true));
        assert!(report.detail.contains("META_API_KEY"));
        assert!(suggestion.is_none());

        let (report, suggestion) = classify_muse_auth(false, true, false);
        assert_eq!(report.status, "ok");
        assert!(report.detail.contains("auth.json"));
        assert!(suggestion.is_none());

        let (report, suggestion) = classify_muse_auth(false, false, false);
        assert_eq!(report.status, "unchecked");
        assert!(report.ok.is_none());
        assert!(report.detail.contains("introuvable"));
        assert!(suggestion.is_none());

        let (report, suggestion) = classify_muse_auth(false, false, true);
        assert_eq!(report.status, "missing");
        assert_eq!(report.ok, Some(false));
        assert!(report.detail.contains("aucun identifiant Muse Code"));
        let suggestion = suggestion.unwrap();
        assert!(suggestion.contains("muse login"), "{suggestion}");
        assert!(suggestion.contains("muse auth set"), "{suggestion}");
        assert!(suggestion.contains("META_API_KEY"), "{suggestion}");

        // auth.json : providers non vide compte ; vidé après logout non.
        assert!(muse_auth_file_has_provider(
            r#"{"schema_version":1,"providers":{"meta":{"api_key":"x"}}}"#
        ));
        assert!(!muse_auth_file_has_provider(
            r#"{"schema_version":1,"providers":{}}"#
        ));
        assert!(!muse_auth_file_has_provider(r#"{"schema_version":1}"#));
        assert!(!muse_auth_file_has_provider("pas du json"));
    }

    #[test]
    fn copilot_auth_classification_covers_signals() {
        let (report, suggestion) = classify_copilot_auth(true, false, false);
        assert_eq!(report.status, "ok");
        assert_eq!(report.ok, Some(true));
        assert!(report.detail.contains("COPILOT_GITHUB_TOKEN"));
        assert!(suggestion.is_none());

        let (report, suggestion) = classify_copilot_auth(false, true, false);
        assert_eq!(report.status, "ok");
        assert!(report.detail.contains("config.json"));
        assert!(suggestion.is_none());

        let (report, suggestion) = classify_copilot_auth(false, false, false);
        assert_eq!(report.status, "unchecked");
        assert!(report.ok.is_none());
        assert!(report.detail.contains("introuvable"));
        assert!(suggestion.is_none());

        let (report, suggestion) = classify_copilot_auth(false, false, true);
        assert_eq!(report.status, "missing");
        assert_eq!(report.ok, Some(false));
        assert!(report.detail.contains("aucun identifiant GitHub Copilot"));
        let suggestion = suggestion.unwrap();
        assert!(suggestion.contains("copilot login"), "{suggestion}");
        assert!(suggestion.contains("--device-code"), "{suggestion}");
        assert!(suggestion.contains("COPILOT_GITHUB_TOKEN"), "{suggestion}");
        assert!(suggestion.contains("gh auth login"), "{suggestion}");

        // config.json : loggedInUsers non vide ou copilot_tokens non vide.
        assert!(copilot_config_has_login(
            r#"{"loggedInUsers":[{"login":"moi"}]}"#
        ));
        assert!(copilot_config_has_login(
            r#"{"copilot_tokens":{"github.com":"x"}}"#
        ));
        assert!(!copilot_config_has_login(r#"{"loggedInUsers":[]}"#));
        assert!(!copilot_config_has_login(r#"{"copilot_tokens":{}}"#));
        assert!(!copilot_config_has_login("{}"));
        assert!(!copilot_config_has_login("pas du json"));
    }

    #[test]
    fn setup_toml_enables_zcode_with_expected_label() {
        let toml_text = setup_config_toml(&["codex", "zcode"]);
        assert!(toml_text.contains("# Z.ai ZCode (zcode-acp-server)"));
        assert!(toml_text.contains("[providers.zcode]\nenabled = true"));
        let parsed = ProvidersConfig::from_toml_str(&toml_text).unwrap();
        assert_eq!(
            parsed.providers.get("zcode").and_then(|cfg| cfg.enabled),
            Some(true)
        );
        assert!(!parsed.providers.contains_key("vibe"));
    }

    #[test]
    fn zcode_auth_classification_covers_signals() {
        // Credentials Desktop/CLI dans ~/.zcode : ok, même sans pont.
        let (report, suggestion) = classify_zcode_auth(true, false, false);
        assert_eq!(report.status, "ok");
        assert_eq!(report.ok, Some(true));
        assert!(report.detail.contains(".zcode"));
        assert!(suggestion.is_none());

        // Compte privé du pont (zcode-acp setup) : ok.
        let (report, suggestion) = classify_zcode_auth(false, true, false);
        assert_eq!(report.status, "ok");
        assert!(report.detail.contains("acp-accounts.json"));
        assert!(suggestion.is_none());

        // Pont introuvable et aucun credential : unchecked.
        let (report, suggestion) = classify_zcode_auth(false, false, false);
        assert_eq!(report.status, "unchecked");
        assert!(report.ok.is_none());
        assert!(report.detail.contains("zcode-acp-server"));
        assert!(suggestion.is_none());

        // Aucun signal alors que le pont est présent : missing + suggestion.
        let (report, suggestion) = classify_zcode_auth(false, false, true);
        assert_eq!(report.status, "missing");
        assert_eq!(report.ok, Some(false));
        assert!(report.detail.contains("aucun identifiant ZCode"));
        let suggestion = suggestion.unwrap();
        assert!(suggestion.contains("zcode-acp setup"), "{suggestion}");
        assert!(suggestion.contains("~/.zcode"), "{suggestion}");
        assert!(
            suggestion.contains("npm install -g zcode-acp-server"),
            "{suggestion}"
        );
    }

    #[test]
    fn deepseek_auth_classification_covers_signals() {
        // Variable d'environnement : ok, même sans binaire `dsh`.
        let (report, suggestion) = classify_deepseek_auth(true, false, false, false);
        assert_eq!(report.status, "ok");
        assert_eq!(report.ok, Some(true));
        assert!(report.detail.contains("DEEPSEEK_API_KEY"));
        assert!(suggestion.is_none());

        // Clé dans $DSH_HOME/.env : ok.
        let (report, suggestion) = classify_deepseek_auth(false, true, false, false);
        assert_eq!(report.status, "ok");
        assert_eq!(report.ok, Some(true));
        assert!(report.detail.contains(".env"));
        assert!(suggestion.is_none());

        // Store de credentials non vide : ok.
        let (report, suggestion) = classify_deepseek_auth(false, false, true, false);
        assert_eq!(report.status, "ok");
        assert_eq!(report.ok, Some(true));
        assert!(report.detail.contains(".credentials.yaml"));
        assert!(suggestion.is_none());

        // `dsh` introuvable et aucun identifiant : unchecked.
        let (report, suggestion) = classify_deepseek_auth(false, false, false, false);
        assert_eq!(report.status, "unchecked");
        assert!(report.ok.is_none());
        assert!(report.detail.contains("introuvable"));
        assert!(suggestion.is_none());

        // Aucun signal alors que `dsh` est présent : missing + suggestion.
        let (report, suggestion) = classify_deepseek_auth(false, false, false, true);
        assert_eq!(report.status, "missing");
        assert_eq!(report.ok, Some(false));
        assert!(report.detail.contains("aucun identifiant DeepSeek Harness"));
        let suggestion = suggestion.unwrap();
        assert!(suggestion.contains("DEEPSEEK_API_KEY"), "{suggestion}");
        assert!(suggestion.contains("dsh web"), "{suggestion}");
    }

    #[test]
    fn claude_auth_classification_covers_signals() {
        // Signaux d'environnement : chacun des trois jetons non vides suffit
        // (ok, même sans binaire `claude`).
        for (api_key, auth_token, oauth_token) in [
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ] {
            let (report, suggestion) =
                classify_claude_auth(api_key, auth_token, oauth_token, false, None);
            assert_eq!(report.status, "ok");
            assert_eq!(report.ok, Some(true));
            assert!(suggestion.is_none());
        }

        // `claude` introuvable et aucune variable : unchecked.
        let (report, _) = classify_claude_auth(false, false, false, false, None);
        assert_eq!(report.status, "unchecked");
        assert!(report.detail.contains("introuvable"));

        // `claude auth status` exit 0 : authentifié.
        let (report, _) = classify_claude_auth(false, false, false, true, Some(0));
        assert_eq!(report.status, "ok");
        assert_eq!(report.ok, Some(true));

        // Exit 1 : non authentifié, avec suggestion actionnable.
        let (report, suggestion) = classify_claude_auth(false, false, false, true, Some(1));
        assert_eq!(report.status, "missing");
        assert_eq!(report.ok, Some(false));
        let suggestion = suggestion.unwrap();
        assert!(suggestion.contains("claude auth login"), "{suggestion}");
        assert!(suggestion.contains("ANTHROPIC_API_KEY"), "{suggestion}");

        // Autre code : jamais « missing ».
        let (report, suggestion) = classify_claude_auth(false, false, false, true, Some(2));
        assert_eq!(report.status, "unchecked");
        assert!(report.ok.is_none());
        assert!(report.detail.contains("code 2"));
        assert!(suggestion.is_some());

        // Timeout / erreur de lancement (None) : unchecked.
        let (report, _) = classify_claude_auth(false, false, false, true, None);
        assert_eq!(report.status, "unchecked");
        assert!(report.ok.is_none());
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
        let (error, agents, suggestions) =
            validate_agents_config(text, Some(&registry), Path::new("."));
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
        let (error, agents, suggestions) = validate_agents_config(
            "[agents.coder]\nprovider = \"nope\"\n",
            Some(&registry),
            Path::new("."),
        );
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
        let (error, agents, suggestions) =
            validate_agents_config(text, Some(&registry), Path::new("."));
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
            Path::new("."),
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
        let (error, agents, suggestions) = validate_agents_config(
            "[agents.explorer]\nruntime_mode = \"bogus\"\n",
            None,
            Path::new("."),
        );
        assert!(error.is_some(), "{error:?}");
        assert!(agents.is_empty());
        assert_eq!(
            suggestions,
            vec!["Corriger la section [agents] de config.toml.".to_owned()]
        );
    }

    #[test]
    fn validate_agents_accepts_instructions_file() {
        let instructions_path = temp_path();
        std::fs::write(&instructions_path, "Consigne fichier doctor.\n").unwrap();
        let base_dir = instructions_path.parent().unwrap();
        let file_name = instructions_path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let registry = fake_registry();
        let text =
            format!("[agents.coder]\nprovider = \"fake\"\ninstructions_file = \"{file_name}\"\n");
        let (error, agents, suggestions) = validate_agents_config(&text, Some(&registry), base_dir);
        let _ = std::fs::remove_file(&instructions_path);
        assert_eq!(error, None);
        assert_eq!(agents.len(), 10);
        assert!(suggestions.is_empty(), "{suggestions:?}");
        assert!(agent_report(&agents, "coder").warnings.is_empty());
    }

    #[test]
    fn validate_agents_rejects_missing_instructions_file() {
        let (error, agents, suggestions) = validate_agents_config(
            "[agents.coder]\ninstructions_file = \"inexistant-doctor.md\"\n",
            None,
            Path::new("."),
        );
        let error = error.expect("agents_error attendu pour un fichier manquant");
        assert!(error.contains("coder"), "{error}");
        assert!(error.contains("inexistant-doctor.md"), "{error}");
        assert!(agents.is_empty());
        assert!(
            suggestions.iter().any(|s| s.contains("[agents]")),
            "{suggestions:?}"
        );
    }

    #[test]
    fn validate_agents_without_registry_skips_provider_checks() {
        let (error, agents, suggestions) = validate_agents_config(
            "[agents.coder]\nprovider = \"fake\"\n",
            None,
            Path::new("."),
        );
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
