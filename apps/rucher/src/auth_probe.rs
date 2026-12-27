//! Sondes d'authentification des providers pour `rucher doctor` et `rucher setup`.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use rucher_providers::ProviderConfig;
use serde_json::Value;

use super::doctor::AuthReport;

pub(super) fn diagnose_provider_auth(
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
pub(super) fn classify_antigravity_auth(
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

pub(super) fn antigravity_auth_status(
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

/// Vrai si un fichier `.env` contient `KEY=valeur` non vide (guillemets/export tolérés).
pub(super) fn dotenv_has_non_empty_key(content: &str, key: &str) -> bool {
    content.lines().any(|line| {
        let line = line.trim();
        let line = line.strip_prefix("export ").unwrap_or(line);
        line.split_once('=').is_some_and(|(name, value)| {
            name.trim() == key && !value.trim().trim_matches(['"', '\'']).is_empty()
        })
    })
}

pub(super) fn vibe_api_key_available() -> bool {
    if std::env::var("MISTRAL_API_KEY").is_ok_and(|value| !value.trim().is_empty()) {
        return true;
    }
    let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) else {
        return false;
    };
    std::fs::read_to_string(PathBuf::from(home).join(".vibe").join(".env"))
        .is_ok_and(|content| dotenv_has_non_empty_key(&content, "MISTRAL_API_KEY"))
}

pub(super) fn codex_auth_path() -> PathBuf {
    if let Some(home) = std::env::var_os("CODEX_HOME") {
        return PathBuf::from(home).join("auth.json");
    }
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|home| PathBuf::from(home).join(".codex").join("auth.json"))
        .unwrap_or_else(|| PathBuf::from(".codex/auth.json"))
}

pub(super) fn opencode_auth_status() -> Option<bool> {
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
