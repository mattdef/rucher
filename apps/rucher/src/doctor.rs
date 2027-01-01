//! Commande `rucher doctor` : rapport structuré et rendu texte.

use std::error::Error;
use std::path::Path;
use std::process::Command;

use rucher_protocol::RuntimeMode;
use rucher_providers::{
    AgentCatalog, AgentsConfig, CodexProvider, ProviderRegistry, ProvidersConfig,
};
use rucher_store::{resolve_config_path, resolve_data_dir};

use super::DoctorArgs;
use super::auth_probe::diagnose_provider_auth;

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DoctorReport {
    pub(super) version: String,
    pub(super) tools: Vec<ToolReport>,
    pub(super) config: ConfigReport,
    pub(super) providers: Vec<ProviderReport>,
    pub(super) agents: Vec<AgentReport>,
    pub(super) detected_unconfigured: Vec<DetectedProviderReport>,
    pub(super) data_dir: DataDirReport,
    pub(super) suggestions: Vec<String>,
}

#[derive(Debug, serde::Serialize)]
pub(super) struct ToolReport {
    pub(super) name: String,
    pub(super) available: bool,
    pub(super) version: Option<String>,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ConfigReport {
    pub(super) path: String,
    pub(super) exists: bool,
    pub(super) read_error: Option<String>,
    pub(super) parse_error: Option<String>,
    pub(super) providers_error: Option<String>,
    pub(super) agents_error: Option<String>,
    pub(super) registry_loaded: bool,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AgentReport {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) delegates: bool,
    pub(super) provider_id: Option<String>,
    pub(super) model_id: Option<String>,
    pub(super) model_variant: Option<String>,
    pub(super) runtime_mode: Option<RuntimeMode>,
    pub(super) warnings: Vec<String>,
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProviderReport {
    pub(super) id: String,
    pub(super) available: bool,
    pub(super) detail: Option<String>,
    pub(super) auth: Option<AuthReport>,
    pub(super) windows_sandbox: Option<SandboxReport>,
}

#[derive(Debug, serde::Serialize)]
pub(super) struct AuthReport {
    /// `ok`, `missing` ou `unchecked`.
    pub(super) status: String,
    pub(super) ok: Option<bool>,
    pub(super) detail: String,
}

#[derive(Debug, serde::Serialize)]
pub(super) struct SandboxReport {
    pub(super) status: Option<String>,
    pub(super) ready: bool,
    pub(super) error: Option<String>,
}

#[derive(Debug, serde::Serialize)]
pub(super) struct DetectedProviderReport {
    pub(super) id: String,
    pub(super) program: String,
    pub(super) source: String,
    pub(super) suggestion: String,
}

#[derive(Debug, serde::Serialize)]
pub(super) struct DataDirReport {
    pub(super) path: String,
    pub(super) exists: bool,
}

pub(super) async fn cmd_doctor(args: DoctorArgs) -> Result<(), Box<dyn Error>> {
    let config_path = resolve_config_path()?;
    let report = build_doctor_report(&config_path).await?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        render_doctor_text(&report);
    }
    Ok(())
}

/// Valide la section `[agents.*]` du texte de configuration, indépendamment
/// de `[providers]` : retourne `(agents_error, agents, suggestions)`.
/// Les contrôles provider/mode ne sont faits que si un registre est fourni
/// (modèles/variants non validés : catalogues dynamiques non sondés).
pub(super) fn validate_agents_config(
    text: &str,
    registry: Option<&ProviderRegistry>,
    base_dir: &Path,
) -> (Option<String>, Vec<AgentReport>, Vec<String>) {
    let agents_config = match AgentsConfig::from_toml_str(text) {
        Ok(config) => config,
        Err(err) => {
            return (
                Some(err.to_string()),
                Vec::new(),
                vec!["Corriger la section [agents] de config.toml.".to_owned()],
            );
        }
    };
    let catalog = match AgentCatalog::from_configs(&agents_config.agents, base_dir) {
        Ok(catalog) => catalog,
        Err(err) => {
            return (
                Some(err.to_string()),
                Vec::new(),
                vec![
                    "Corriger la section [agents] de config.toml (agents personnalisés : id et instructions obligatoires, ou instructions_file non vide)."
                        .to_owned(),
                ],
            );
        }
    };

    let mut reports = Vec::new();
    let mut suggestions = Vec::new();
    for agent in catalog.iter() {
        let id = agent.id.as_str();
        let mut warnings = Vec::new();
        if let Some(registry) = registry
            && let Some(provider_id) = agent.provider_id.as_deref()
        {
            match registry.get(provider_id) {
                None => {
                    warnings.push(format!("provider inconnu: {provider_id}"));
                    suggestions.push(format!(
                        "Agent `{id}` : provider inconnu `{provider_id}` (corriger [agents.{id}].provider ou [providers.{provider_id}])."
                    ));
                }
                Some(provider) => {
                    let info = provider.info();
                    if !info.available {
                        warnings.push(format!("provider indisponible: {provider_id}"));
                        suggestions.push(format!(
                            "Agent `{id}` : provider `{provider_id}` indisponible (vérifier [providers.{provider_id}] / l'installation)."
                        ));
                    } else if let Some(mode) = agent.runtime_mode
                        && !info.capabilities.permission_modes.is_empty()
                        && !info.capabilities.permission_modes.contains(&mode)
                    {
                        warnings.push(format!(
                            "mode {mode:?} non supporté par le provider {provider_id}"
                        ));
                        suggestions.push(format!(
                            "Agent `{id}` : mode {mode:?} non supporté par le provider `{provider_id}` (modifier [agents.{id}].runtime_mode)."
                        ));
                    }
                }
            }
        }
        reports.push(AgentReport {
            id: agent.id.clone(),
            name: agent.name.clone(),
            delegates: agent.delegates,
            provider_id: agent.provider_id.clone(),
            model_id: agent.model_id.clone(),
            model_variant: agent.model_variant.clone(),
            runtime_mode: agent.runtime_mode,
            warnings,
        });
    }
    (None, reports, suggestions)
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
        agents_error: None,
        registry_loaded: false,
    };
    let mut providers_config = ProvidersConfig::default();
    let mut providers = Vec::new();
    let mut agents: Vec<AgentReport> = Vec::new();
    if config_exists {
        match std::fs::read_to_string(config_path) {
            Ok(text) => {
                let mut agents_registry: Option<ProviderRegistry> = None;
                match ProvidersConfig::from_toml_str(&text) {
                    Ok(config) => {
                        providers_config = config;
                        match ProviderRegistry::from_config(&providers_config) {
                            Ok(registry) => {
                                config_report.registry_loaded = true;
                                agents_registry = Some(registry.clone());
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
                                suggestions.push(
                                    "Corriger la section [providers] de config.toml.".to_owned(),
                                );
                            }
                        }
                    }
                    Err(err) => {
                        config_report.parse_error = Some(err.to_string());
                        suggestions.push("Corriger la syntaxe TOML de config.toml.".to_owned());
                    }
                }
                // Validation `[agents.*]` indépendante de `[providers]` :
                // faite dès que le fichier a pu être lu, avec le registre
                // seulement s'il a été construit avec succès.
                let base_dir = config_path
                    .parent()
                    .filter(|parent| !parent.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
                let (agents_error, agent_reports, agent_suggestions) =
                    validate_agents_config(&text, agents_registry.as_ref(), base_dir);
                config_report.agents_error = agents_error;
                agents = agent_reports;
                suggestions.extend(agent_suggestions);
            }
            Err(err) => {
                config_report.read_error = Some(err.to_string());
                suggestions.push("Vérifier les droits de lecture de config.toml.".to_owned());
            }
        }
    } else {
        suggestions.push(format!(
            "Créer {} avec au moins un provider, par exemple :\n       [providers.codex]\n       enabled = true\n       [providers.opencode]\n       enabled = true\n       [providers.vibe]\n       enabled = true\n       [providers.antigravity]\n       enabled = true\n       [providers.claude]\n       enabled = true\n       [providers.deepseek]\n       enabled = true\n       [providers.grok]\n       enabled = true\n       [providers.kimi]\n       enabled = true\n       [providers.muse]\n       enabled = true\n       [providers.copilot]\n       enabled = true\n       [providers.zcode]\n       enabled = true",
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
    if !providers_config.providers.contains_key("claude")
        && let Ok(resolved) = rucher_providers::resolve_claude_command(None)
    {
        detected_any = true;
        let suggestion =
            "[providers.claude] enabled = true pour utiliser Claude CLI détecté.".to_owned();
        suggestions.push(suggestion.clone());
        detected_unconfigured.push(DetectedProviderReport {
            id: "claude".to_owned(),
            program: resolved.program,
            source: resolved.source.to_owned(),
            suggestion,
        });
    }
    if !providers_config.providers.contains_key("deepseek")
        && let Ok(resolved) = rucher_providers::resolve_deepseek_command(None)
    {
        detected_any = true;
        let suggestion =
            "[providers.deepseek] enabled = true pour utiliser DeepSeek Harness détecté."
                .to_owned();
        suggestions.push(suggestion.clone());
        detected_unconfigured.push(DetectedProviderReport {
            id: "deepseek".to_owned(),
            program: resolved.program,
            source: resolved.source.to_owned(),
            suggestion,
        });
    }
    if !providers_config.providers.contains_key("grok")
        && let Ok(resolved) = rucher_providers::resolve_grok_command(None)
    {
        detected_any = true;
        let suggestion =
            "[providers.grok] enabled = true pour utiliser Grok Build détecté.".to_owned();
        suggestions.push(suggestion.clone());
        detected_unconfigured.push(DetectedProviderReport {
            id: "grok".to_owned(),
            program: resolved.program,
            source: resolved.source.to_owned(),
            suggestion,
        });
    }
    if !providers_config.providers.contains_key("kimi")
        && let Ok(resolved) = rucher_providers::resolve_kimi_command(None)
    {
        detected_any = true;
        let suggestion =
            "[providers.kimi] enabled = true pour utiliser Kimi Code détecté.".to_owned();
        suggestions.push(suggestion.clone());
        detected_unconfigured.push(DetectedProviderReport {
            id: "kimi".to_owned(),
            program: resolved.program,
            source: resolved.source.to_owned(),
            suggestion,
        });
    }
    if !providers_config.providers.contains_key("muse")
        && let Ok(resolved) = rucher_providers::resolve_muse_command(None)
    {
        detected_any = true;
        let suggestion =
            "[providers.muse] enabled = true pour utiliser Muse Code détecté.".to_owned();
        suggestions.push(suggestion.clone());
        detected_unconfigured.push(DetectedProviderReport {
            id: "muse".to_owned(),
            program: resolved.program,
            source: resolved.source.to_owned(),
            suggestion,
        });
    }
    if !providers_config.providers.contains_key("copilot")
        && let Ok(resolved) = rucher_providers::resolve_copilot_command(None)
    {
        detected_any = true;
        let suggestion =
            "[providers.copilot] enabled = true pour utiliser GitHub Copilot détecté.".to_owned();
        suggestions.push(suggestion.clone());
        detected_unconfigured.push(DetectedProviderReport {
            id: "copilot".to_owned(),
            program: resolved.program,
            source: resolved.source.to_owned(),
            suggestion,
        });
    }
    if !providers_config.providers.contains_key("zcode")
        && let Ok(resolved) = rucher_providers::resolve_zcode_command(None)
    {
        detected_any = true;
        let suggestion =
            "[providers.zcode] enabled = true pour utiliser Z.ai ZCode détecté.".to_owned();
        suggestions.push(suggestion.clone());
        detected_unconfigured.push(DetectedProviderReport {
            id: "zcode".to_owned(),
            program: resolved.program,
            source: resolved.source.to_owned(),
            suggestion,
        });
    }
    if !detected_any {
        suggestions.push(
            "Installer un agent (Codex CLI, OpenCode, Mistral Vibe, Google Antigravity, Claude CLI, DeepSeek Harness, Grok Build, Kimi Code, Muse Code, GitHub Copilot, Z.ai ZCode) ou activer le provider fake avec RUCHER_FAKE_PROVIDER=1 pour essayer la TUI.".to_owned(),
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
        agents,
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
    if let Some(err) = &report.config.agents_error {
        println!("  agents invalides: {err}");
    } else if !report.agents.is_empty() {
        println!("  agents: {} actifs", report.agents.len());
        for agent in &report.agents {
            for warning in &agent.warnings {
                println!("    agent {} : {warning}", agent.id);
            }
        }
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
        "claude" => format!(
            "Claude CLI (claude-agent-acp) introuvable{suffix} : installer l'adaptateur ACP officiel avec `npm install -g @agentclientprotocol/claude-agent-acp` (Claude CLI requis en plus, auth `claude auth login`) ; ou renseigner [providers.claude] command."
        ),
        "deepseek" => format!(
            "DeepSeek Harness (dsh) introuvable{suffix} : installer avec `npm install -g @deepseek-ai/dsh`, vérifier `dsh --profile acp --help` ; ou renseigner [providers.deepseek] command."
        ),
        "grok" => format!(
            "Grok Build (grok) introuvable{suffix} : installer avec `curl -fsSL https://x.ai/cli/install.sh | bash` (macOS/Linux), `irm https://x.ai/cli/install.ps1 | iex` (Windows PowerShell) ou `npm install -g @xai-official/grok`, vérifier `grok agent stdio` ; ou renseigner [providers.grok] command."
        ),
        "kimi" => format!(
            "Kimi Code (kimi) introuvable{suffix} : installer avec `curl -fsSL https://code.kimi.com/kimi-code/install.sh | bash`, `irm https://code.kimi.com/kimi-code/install.ps1 | iex` (Windows PowerShell, Git for Windows requis) ou `npm install -g @moonshot-ai/kimi-code`, vérifier `kimi acp` ; ou renseigner [providers.kimi] command."
        ),
        "muse" => format!(
            "Muse Code (muse) introuvable{suffix} : installer avec `curl -fsSL https://dev.meta.ai/install.sh | bash` (macOS/Linux) ou `irm https://dev.meta.ai/install.ps1 | iex` (Windows PowerShell), puis se connecter avec `muse login` et vérifier `muse acp` ; ou renseigner [providers.muse] command."
        ),
        "copilot" => format!(
            "GitHub Copilot (copilot) introuvable{suffix} : installer avec `npm install -g @github/copilot` (Node 22+), `winget install GitHub.Copilot` (Windows) ou `brew install --cask copilot-cli`, puis se connecter avec `copilot login` et vérifier `copilot --acp --stdio` ; ou renseigner [providers.copilot] command."
        ),
        "zcode" => format!(
            "Z.ai ZCode (zcode-acp-server) introuvable{suffix} : installer le pont ACP communautaire avec `npm install -g zcode-acp-server` (Node.js >= 24) et ZCode Desktop/CLI en dessous (ou définir ZCODE_BIN), vérifier `zcode-acp-server` ; ou renseigner [providers.zcode] command."
        ),
        "fake" => format!(
            "Provider fake indisponible{suffix} : vérifier [providers.fake] / RUCHER_FAKE_PROVIDER."
        ),
        other => {
            format!("Provider {other} indisponible{suffix} : vérifier la commande configurée.")
        }
    }
}
