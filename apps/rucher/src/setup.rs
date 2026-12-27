//! Commande `rucher setup` : détection des agents et écriture de `config.toml`.

use std::error::Error;
use std::path::Path;

use rucher_store::resolve_config_path;

use super::SetupArgs;
use super::auth_probe::{
    antigravity_auth_status, codex_auth_path, opencode_auth_status, vibe_api_key_available,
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

pub(super) fn cmd_setup(args: SetupArgs) -> Result<(), Box<dyn Error>> {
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
