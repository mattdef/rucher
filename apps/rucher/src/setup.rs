//! Commande `rucher setup` : détection des agents et écriture de `config.toml`.

use std::path::Path;

use rucher_protocol::RucherError;

use rucher_store::resolve_config_path;

use super::SetupArgs;
use super::auth_probe::{
    antigravity_auth_status, claude_auth_status, codex_auth_path, copilot_auth_status,
    deepseek_auth_status, grok_auth_status, kimi_auth_status, muse_auth_status,
    opencode_auth_status, vibe_api_key_available, zcode_auth_status,
};
use super::fail;

#[derive(Debug, Clone, PartialEq, Eq)]
struct SetupProvider {
    id: &'static str,
    program: String,
    source: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SetupOutcome {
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
    if let Ok(resolved) = rucher_providers::resolve_claude_command(None) {
        detected.push(SetupProvider {
            id: "claude",
            program: resolved.program,
            source: resolved.source,
        });
    }
    if let Ok(resolved) = rucher_providers::resolve_deepseek_command(None) {
        detected.push(SetupProvider {
            id: "deepseek",
            program: resolved.program,
            source: resolved.source,
        });
    }
    if let Ok(resolved) = rucher_providers::resolve_grok_command(None) {
        detected.push(SetupProvider {
            id: "grok",
            program: resolved.program,
            source: resolved.source,
        });
    }
    if let Ok(resolved) = rucher_providers::resolve_kimi_command(None) {
        detected.push(SetupProvider {
            id: "kimi",
            program: resolved.program,
            source: resolved.source,
        });
    }
    if let Ok(resolved) = rucher_providers::resolve_muse_command(None) {
        detected.push(SetupProvider {
            id: "muse",
            program: resolved.program,
            source: resolved.source,
        });
    }
    if let Ok(resolved) = rucher_providers::resolve_copilot_command(None) {
        detected.push(SetupProvider {
            id: "copilot",
            program: resolved.program,
            source: resolved.source,
        });
    }
    if let Ok(resolved) = rucher_providers::resolve_zcode_command(None) {
        detected.push(SetupProvider {
            id: "zcode",
            program: resolved.program,
            source: resolved.source,
        });
    }
    detected
}

pub(super) fn setup_config_toml(ids: &[&str]) -> String {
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
            "claude" => ("claude", "Claude CLI"),
            "deepseek" => ("deepseek", "DeepSeek Harness (dsh --profile acp)"),
            "grok" => ("grok", "Grok Build (grok agent stdio)"),
            "kimi" => ("kimi", "Kimi Code (kimi acp)"),
            "muse" => ("muse", "Muse Code (muse acp)"),
            "copilot" => ("copilot", "GitHub Copilot (copilot --acp --stdio)"),
            "zcode" => ("zcode", "Z.ai ZCode (zcode-acp-server)"),
            other => (other, other),
        };
        output.push_str(&format!(
            "\n# {label}\n[providers.{section}]\nenabled = true\n"
        ));
    }
    output
}

pub(super) fn apply_setup(
    path: &Path,
    toml_text: &str,
    dry_run: bool,
    force: bool,
) -> Result<SetupOutcome, RucherError> {
    if path.exists() && !force {
        return Ok(SetupOutcome::AlreadyExists);
    }
    if dry_run {
        return Ok(SetupOutcome::WouldWrite);
    }
    write_config_atomic(path, toml_text)?;
    Ok(SetupOutcome::Written)
}

fn write_config_atomic(path: &Path, content: &str) -> Result<(), RucherError> {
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

pub(super) fn cmd_setup(args: SetupArgs) -> Result<(), RucherError> {
    let detected = detect_setup_providers();
    if detected.is_empty() {
        println!(
            "Aucun agent détecté (Codex CLI, OpenCode, Mistral Vibe, Google Antigravity, Claude CLI, DeepSeek Harness, Grok Build, Kimi Code, Muse Code, GitHub Copilot, Z.ai ZCode)."
        );
        println!("Rien n'a été écrit.");
        println!("\nInstallez au moins un agent, puis relancez `rucher setup` :");
        println!("  - Codex CLI : installer Codex CLI (npm install -g @openai/codex)");
        println!("  - OpenCode : npm install -g @opencode/cli");
        println!("  - Mistral Vibe : uv tool install mistral-vibe");
        println!(
            "  - Google Antigravity : irm https://antigravity.google/cli/install.ps1 | iex (Windows) ou curl -fsSL https://antigravity.google/cli/install.sh | bash"
        );
        println!(
            "  - Claude CLI : npm install -g @agentclientprotocol/claude-agent-acp (adaptateur ACP ; Claude CLI requis, auth `claude auth login`)"
        );
        println!(
            "  - DeepSeek Harness : npm install -g @deepseek-ai/dsh (profil ACP `dsh --profile acp` ; auth `DEEPSEEK_API_KEY` ou fournisseur configuré via `dsh web`)"
        );
        println!(
            "  - Grok Build : curl -fsSL https://x.ai/cli/install.sh | bash (macOS/Linux), irm https://x.ai/cli/install.ps1 | iex (Windows PowerShell) ou npm install -g @xai-official/grok (ACP `grok agent stdio` ; auth `grok login` ou `XAI_API_KEY`)"
        );
        println!(
            "  - Kimi Code : curl -fsSL https://code.kimi.com/kimi-code/install.sh | bash, irm https://code.kimi.com/kimi-code/install.ps1 | iex (Windows PowerShell, Git for Windows requis) ou npm install -g @moonshot-ai/kimi-code (ACP `kimi acp` ; auth `kimi login`)"
        );
        println!(
            "  - Muse Code (Meta) : curl -fsSL https://dev.meta.ai/install.sh | bash (macOS/Linux), irm https://dev.meta.ai/install.ps1 | iex (Windows PowerShell) (ACP `muse acp` ; auth `muse login`)"
        );
        println!(
            "  - GitHub Copilot : npm install -g @github/copilot (Node 22+), winget install GitHub.Copilot (Windows) ou brew install --cask copilot-cli (ACP `copilot --acp --stdio` ; auth `copilot login`)"
        );
        println!(
            "  - Z.ai ZCode : npm install -g zcode-acp-server (pont ACP communautaire, Node.js >= 24 ; ZCode Desktop/CLI requis en dessous, credentials dans ~/.zcode ou `zcode-acp setup --provider zai`, ou ZCODE_BIN)"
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
            "claude" => {
                let (auth, suggestion) = claude_auth_status(None);
                match auth {
                    Some(report) if report.status == "ok" => {
                        println!("  - Claude CLI : {}.", report.detail);
                    }
                    Some(report) => {
                        println!("  - Claude CLI : {}.", report.detail);
                        if let Some(suggestion) = suggestion {
                            println!("    {suggestion}");
                        } else {
                            println!(
                                "    Se connecter avec `claude auth login` (ou définir ANTHROPIC_API_KEY)."
                            );
                        }
                    }
                    None => println!("  - Claude CLI : détecté."),
                }
            }
            "deepseek" => {
                let (auth, suggestion) = deepseek_auth_status(None);
                match auth {
                    Some(report) if report.status == "ok" => {
                        println!("  - DeepSeek Harness : {}.", report.detail);
                    }
                    Some(report) => {
                        println!("  - DeepSeek Harness : {}.", report.detail);
                        if let Some(suggestion) = suggestion {
                            println!("    {suggestion}");
                        } else {
                            println!(
                                "    Définir `DEEPSEEK_API_KEY` (environnement du serveur ou `~/.dsh/.env`) ou configurer un fournisseur via `dsh web` (Settings → Models)."
                            );
                        }
                    }
                    None => println!("  - DeepSeek Harness : détecté."),
                }
                println!(
                    "    Le profil `acp` (`dsh --profile acp`) utilise le fournisseur/modèle configuré côté DSH."
                );
            }
            "grok" => {
                let (auth, suggestion) = grok_auth_status(None);
                match auth {
                    Some(report) if report.status == "ok" => {
                        println!("  - Grok Build : {}.", report.detail);
                    }
                    Some(report) => {
                        println!("  - Grok Build : {}.", report.detail);
                        if let Some(suggestion) = suggestion {
                            println!("    {suggestion}");
                        } else {
                            println!(
                                "    Se connecter avec `grok login` (ou `grok login --device-auth` en SSH/headless) ou définir XAI_API_KEY."
                            );
                        }
                    }
                    None => println!("  - Grok Build : détecté."),
                }
                println!(
                    "    Mode FullAccess : opt-in via args (ex. args = [\"agent\", \"--always-approve\", \"stdio\"])."
                );
            }
            "kimi" => {
                let (auth, suggestion) = kimi_auth_status(None);
                match auth {
                    Some(report) if report.status == "ok" => {
                        println!("  - Kimi Code : {}.", report.detail);
                    }
                    Some(report) => {
                        println!("  - Kimi Code : {}.", report.detail);
                        if let Some(suggestion) = suggestion {
                            println!("    {suggestion}");
                        } else {
                            println!("    Se connecter avec `kimi login` dans un terminal.");
                        }
                    }
                    None => println!("  - Kimi Code : détecté."),
                }
            }
            "muse" => {
                let (auth, suggestion) = muse_auth_status(None);
                match auth {
                    Some(report) if report.status == "ok" => {
                        println!("  - Muse Code : {}.", report.detail);
                    }
                    Some(report) => {
                        println!("  - Muse Code : {}.", report.detail);
                        if let Some(suggestion) = suggestion {
                            println!("    {suggestion}");
                        } else {
                            println!(
                                "    Se connecter avec `muse login` dans un terminal (ou définir META_API_KEY)."
                            );
                        }
                    }
                    None => println!("  - Muse Code : détecté."),
                }
                println!(
                    "    Modes exposés : Auto (onRequest) et FullAccess (allowAll) uniquement."
                );
            }
            "copilot" => {
                let (auth, suggestion) = copilot_auth_status(None);
                match auth {
                    Some(report) if report.status == "ok" => {
                        println!("  - GitHub Copilot : {}.", report.detail);
                    }
                    Some(report) => {
                        println!("  - GitHub Copilot : {}.", report.detail);
                        if let Some(suggestion) = suggestion {
                            println!("    {suggestion}");
                        } else {
                            println!(
                                "    Se connecter avec `copilot login` (ou définir COPILOT_GITHUB_TOKEN)."
                            );
                        }
                    }
                    None => println!("  - GitHub Copilot : détecté."),
                }
            }
            "zcode" => {
                let (auth, suggestion) = zcode_auth_status(None);
                match auth {
                    Some(report) if report.status == "ok" => {
                        println!("  - Z.ai ZCode : {}.", report.detail);
                    }
                    Some(report) => {
                        println!("  - Z.ai ZCode : {}.", report.detail);
                        if let Some(suggestion) = suggestion {
                            println!("    {suggestion}");
                        } else {
                            println!(
                                "    Connectez-vous dans ZCode puis relancez `rucher doctor`."
                            );
                        }
                    }
                    None => println!("  - Z.ai ZCode : détecté."),
                }
                println!(
                    "    Le pont `zcode-acp-server` pilote le CLI ZCode (`zcode app-server --stdio`) découvert automatiquement (ZCODE_BIN / PATH / bundle Desktop)."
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
