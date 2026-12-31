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
        "claude" => claude_auth_status(config),
        "deepseek" => deepseek_auth_status(config),
        "grok" => grok_auth_status(config),
        "kimi" => kimi_auth_status(config),
        "muse" => muse_auth_status(config),
        "copilot" => copilot_auth_status(config),
        "zcode" => zcode_auth_status(config),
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

/// Vrai si la variable d'environnement `key` est définie non vide. La valeur
/// n'est jamais lue au-delà du test de présence, ni journalisée.
fn env_var_non_empty(key: &str) -> bool {
    std::env::var(key).is_ok_and(|value| !value.trim().is_empty())
}

/// Classifie les signaux d'authentification Claude (fonction pure, testée).
///
/// Un code de sortie `claude auth status` inconnu (autre que 0/1, ex. version
/// sans cette commande) n'est jamais classé « non authentifié » : il reste
/// `unchecked`. Aucun secret n'est jamais lu ni journalisé ici : seuls les
/// booléens de présence des variables d'environnement sont examinés.
pub(super) fn classify_claude_auth(
    anthropic_api_key: bool,
    anthropic_auth_token: bool,
    claude_code_oauth_token: bool,
    program_found: bool,
    auth_exit: Option<i32>,
) -> (AuthReport, Option<String>) {
    if anthropic_api_key || anthropic_auth_token || claude_code_oauth_token {
        return (
            AuthReport {
                status: "ok".to_owned(),
                ok: Some(true),
                detail: "jeton Claude présent dans l'environnement (ANTHROPIC_API_KEY / ANTHROPIC_AUTH_TOKEN / CLAUDE_CODE_OAUTH_TOKEN)".to_owned(),
            },
            None,
        );
    }
    if !program_found {
        return (
            AuthReport {
                status: "unchecked".to_owned(),
                ok: None,
                detail: "non vérifiée (commande `claude` introuvable)".to_owned(),
            },
            None,
        );
    }
    match auth_exit {
        Some(0) => (
            AuthReport {
                status: "ok".to_owned(),
                ok: Some(true),
                detail: "authentifié (claude auth status)".to_owned(),
            },
            None,
        ),
        Some(1) => (
            AuthReport {
                status: "missing".to_owned(),
                ok: Some(false),
                detail: "non authentifié (claude auth status)".to_owned(),
            },
            Some(
                "Claude : exécuter `claude auth login` (ou lancer `claude` puis `/login`), ou définir ANTHROPIC_API_KEY dans l'environnement."
                    .to_owned(),
            ),
        ),
        Some(code) => (
            AuthReport {
                status: "unchecked".to_owned(),
                ok: None,
                detail: format!("statut non vérifié (claude auth status code {code})"),
            },
            Some(
                "Claude : vérifier `claude auth status` puis lancer `claude auth login` si nécessaire."
                    .to_owned(),
            ),
        ),
        None => (
            AuthReport {
                status: "unchecked".to_owned(),
                ok: None,
                detail: "statut non vérifié (`claude auth status` timeout ou erreur)".to_owned(),
            },
            Some(
                "Claude : vérifier `claude auth status` puis lancer `claude auth login` si nécessaire."
                    .to_owned(),
            ),
        ),
    }
}

pub(super) fn claude_auth_status(
    _config: Option<&ProviderConfig>,
) -> (Option<AuthReport>, Option<String>) {
    let anthropic_api_key = env_var_non_empty("ANTHROPIC_API_KEY");
    let anthropic_auth_token = env_var_non_empty("ANTHROPIC_AUTH_TOKEN");
    let claude_code_oauth_token = env_var_non_empty("CLAUDE_CODE_OAUTH_TOKEN");
    let env_token_present = anthropic_api_key || anthropic_auth_token || claude_code_oauth_token;
    // Programme `claude` résolu : `CLAUDE_CODE_EXECUTABLE` si défini, sinon
    // `claude` dans le PATH, sinon le nom nu `claude` (la sonde sera alors
    // classée `unchecked` faute de programme trouvé).
    let configured_program = std::env::var("CLAUDE_CODE_EXECUTABLE")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    let (program_found, program) = match configured_program {
        Some(configured) => match rucher_providers::find_in_path(&configured) {
            Some(found) => (true, found.to_string_lossy().into_owned()),
            None => (false, configured),
        },
        None => match rucher_providers::find_in_path("claude") {
            Some(found) => (true, found.to_string_lossy().into_owned()),
            None => (false, "claude".to_owned()),
        },
    };
    let mut report = classify_claude_auth(
        anthropic_api_key,
        anthropic_auth_token,
        claude_code_oauth_token,
        program_found,
        None,
    );
    // Sondage borné uniquement si aucun signal rapide ne conclut déjà.
    if !env_token_present && program_found {
        let auth_exit =
            run_command_bounded(&program, &["auth", "status"], &[], Duration::from_secs(5))
                .and_then(|output| output.status.code());
        report = classify_claude_auth(
            anthropic_api_key,
            anthropic_auth_token,
            claude_code_oauth_token,
            program_found,
            auth_exit,
        );
    }
    (Some(report.0), report.1)
}

/// Répertoire DSH : `$DSH_HOME` si défini non vide, sinon `~/.dsh`
/// (`USERPROFILE` sous Windows, `HOME` sinon).
fn dsh_home_dir() -> Option<PathBuf> {
    if let Some(home) = std::env::var("DSH_HOME")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
    {
        return Some(PathBuf::from(home));
    }
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|home| PathBuf::from(home).join(".dsh"))
}

/// Classifie les signaux d'authentification DeepSeek Harness (fonction pure, testée).
///
/// Aucun secret n'est jamais lu ni journalisé : seuls des booléens de
/// présence sont examinés (variable d'environnement, clé dans `.env`,
/// fichier de credentials non vide).
pub(super) fn classify_deepseek_auth(
    env_api_key: bool,
    dsh_dotenv_key: bool,
    credentials_file: bool,
    program_found: bool,
) -> (AuthReport, Option<String>) {
    if env_api_key {
        return (
            AuthReport {
                status: "ok".to_owned(),
                ok: Some(true),
                detail: "DEEPSEEK_API_KEY présente dans l'environnement".to_owned(),
            },
            None,
        );
    }
    if dsh_dotenv_key {
        return (
            AuthReport {
                status: "ok".to_owned(),
                ok: Some(true),
                detail: "DEEPSEEK_API_KEY présente dans $DSH_HOME/.env".to_owned(),
            },
            None,
        );
    }
    if credentials_file {
        return (
            AuthReport {
                status: "ok".to_owned(),
                ok: Some(true),
                detail:
                    "store de credentials DeepSeek Harness détecté ($DSH_HOME/.credentials.yaml)"
                        .to_owned(),
            },
            None,
        );
    }
    if !program_found {
        return (
            AuthReport {
                status: "unchecked".to_owned(),
                ok: None,
                detail: "non vérifiée (commande `dsh` introuvable)".to_owned(),
            },
            None,
        );
    }
    (
        AuthReport {
            status: "missing".to_owned(),
            ok: Some(false),
            detail: "aucun identifiant DeepSeek Harness détecté".to_owned(),
        },
        Some(
            "DeepSeek Harness : définir `DEEPSEEK_API_KEY` dans l'environnement du serveur ou `~/.dsh/.env`, ou configurer un fournisseur via `dsh web` (Settings → Models)."
                .to_owned(),
        ),
    )
}

pub(super) fn deepseek_auth_status(
    config: Option<&ProviderConfig>,
) -> (Option<AuthReport>, Option<String>) {
    let env_api_key = env_var_non_empty("DEEPSEEK_API_KEY");
    let dsh_home = dsh_home_dir();
    let dsh_dotenv_key = dsh_home.as_deref().is_some_and(|home| {
        std::fs::read_to_string(home.join(".env"))
            .is_ok_and(|content| dotenv_has_non_empty_key(&content, "DEEPSEEK_API_KEY"))
    });
    // Seule la présence d'un contenu est testée : le fichier de credentials
    // n'est jamais lu ni journalisé.
    let credentials_file = dsh_home.as_deref().is_some_and(|home| {
        std::fs::metadata(home.join(".credentials.yaml")).is_ok_and(|metadata| metadata.len() > 0)
    });
    let configured = config
        .and_then(|config| config.command.as_deref())
        .map(str::trim)
        .filter(|command| !command.is_empty() && !command.eq_ignore_ascii_case("auto"));
    let program_found = rucher_providers::resolve_deepseek_command(configured).is_ok();
    let (report, suggestion) =
        classify_deepseek_auth(env_api_key, dsh_dotenv_key, credentials_file, program_found);
    (Some(report), suggestion)
}

/// Répertoire Grok : `$GROK_HOME` si défini non vide, sinon `~/.grok`.
fn grok_home_dir() -> Option<PathBuf> {
    if let Some(home) = std::env::var("GROK_HOME")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
    {
        return Some(PathBuf::from(home));
    }
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|home| PathBuf::from(home).join(".grok"))
}

/// Classifie les signaux d'authentification Grok Build (fonction pure, testée).
///
/// Aucun secret n'est jamais lu ni journalisé : seuls des booléens de
/// présence sont examinés (`XAI_API_KEY` non vide, fichier d'auth en cache
/// non vide).
pub(super) fn classify_grok_auth(
    env_api_key: bool,
    cached_auth_file: bool,
    program_found: bool,
) -> (AuthReport, Option<String>) {
    if env_api_key {
        return (
            AuthReport {
                status: "ok".to_owned(),
                ok: Some(true),
                detail: "XAI_API_KEY présente dans l'environnement".to_owned(),
            },
            None,
        );
    }
    if cached_auth_file {
        return (
            AuthReport {
                status: "ok".to_owned(),
                ok: Some(true),
                detail: "authentification Grok en cache détectée ($GROK_HOME/auth.json)".to_owned(),
            },
            None,
        );
    }
    if !program_found {
        return (
            AuthReport {
                status: "unchecked".to_owned(),
                ok: None,
                detail: "non vérifiée (commande `grok` introuvable)".to_owned(),
            },
            None,
        );
    }
    (
        AuthReport {
            status: "missing".to_owned(),
            ok: Some(false),
            detail: "aucun identifiant Grok détecté".to_owned(),
        },
        Some(
            "Grok Build : exécuter `grok login` (ou `grok login --device-auth` en SSH/headless), ou définir XAI_API_KEY dans l'environnement du serveur Rucher."
                .to_owned(),
        ),
    )
}

pub(super) fn grok_auth_status(
    config: Option<&ProviderConfig>,
) -> (Option<AuthReport>, Option<String>) {
    let env_api_key = env_var_non_empty("XAI_API_KEY");
    // Seule la présence d'un contenu est testée : le fichier d'auth n'est
    // jamais lu ni journalisé.
    let cached_auth_file = grok_home_dir().is_some_and(|home| {
        std::fs::metadata(home.join("auth.json")).is_ok_and(|metadata| metadata.len() > 0)
    });
    let configured = config
        .and_then(|config| config.command.as_deref())
        .map(str::trim)
        .filter(|command| !command.is_empty() && !command.eq_ignore_ascii_case("auto"));
    let program_found = rucher_providers::resolve_grok_command(configured).is_ok();
    let (report, suggestion) = classify_grok_auth(env_api_key, cached_auth_file, program_found);
    (Some(report), suggestion)
}

/// Répertoire Kimi Code : `$KIMI_CODE_HOME` si défini non vide, sinon
/// `~/.kimi-code`.
fn kimi_code_home_dir() -> Option<PathBuf> {
    if let Some(home) = std::env::var("KIMI_CODE_HOME")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
    {
        return Some(PathBuf::from(home));
    }
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|home| PathBuf::from(home).join(".kimi-code"))
}

/// Classifie les signaux d'authentification Kimi Code (fonction pure, testée).
///
/// `KIMI_API_KEY` seul est ignoré par la CLI actuelle et n'est jamais
/// présenté comme suffisant. Aucun secret n'est jamais lu ni journalisé :
/// seuls des booléens de présence sont examinés.
pub(super) fn classify_kimi_auth(
    env_model_credentials: bool,
    oauth_credentials: bool,
    config_credentials: bool,
    program_found: bool,
) -> (AuthReport, Option<String>) {
    if env_model_credentials {
        return (
            AuthReport {
                status: "ok".to_owned(),
                ok: Some(true),
                detail: "KIMI_MODEL_NAME et KIMI_MODEL_API_KEY présentes dans l'environnement"
                    .to_owned(),
            },
            None,
        );
    }
    if oauth_credentials {
        return (
            AuthReport {
                status: "ok".to_owned(),
                ok: Some(true),
                detail: "identifiants Kimi Code détectés ($KIMI_CODE_HOME/credentials)".to_owned(),
            },
            None,
        );
    }
    if config_credentials {
        return (
            AuthReport {
                status: "ok".to_owned(),
                ok: Some(true),
                detail: "provider configuré dans $KIMI_CODE_HOME/config.toml".to_owned(),
            },
            None,
        );
    }
    if !program_found {
        return (
            AuthReport {
                status: "unchecked".to_owned(),
                ok: None,
                detail: "non vérifiée (commande `kimi` introuvable)".to_owned(),
            },
            None,
        );
    }
    (
        AuthReport {
            status: "missing".to_owned(),
            ok: Some(false),
            detail: "aucun identifiant Kimi Code détecté".to_owned(),
        },
        Some(
            "Kimi Code : exécuter `kimi login` dans un terminal, ou configurer un provider (`api_key`/`api_key_env`) dans `$KIMI_CODE_HOME/config.toml`, ou définir `KIMI_MODEL_NAME` et `KIMI_MODEL_API_KEY` (non vides) dans l'environnement du serveur Rucher."
                .to_owned(),
        ),
    )
}

pub(super) fn kimi_auth_status(
    config: Option<&ProviderConfig>,
) -> (Option<AuthReport>, Option<String>) {
    let env_model_credentials =
        env_var_non_empty("KIMI_MODEL_NAME") && env_var_non_empty("KIMI_MODEL_API_KEY");
    let kimi_home = kimi_code_home_dir();
    // Seuls la présence et la taille des fichiers `.json` de credentials
    // sont testées : leur contenu n'est jamais lu ni journalisé.
    let oauth_credentials = kimi_home.as_deref().is_some_and(|home| {
        std::fs::read_dir(home.join("credentials")).is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
                    && entry.metadata().is_ok_and(|metadata| metadata.len() > 0)
            })
        })
    });
    let config_credentials = kimi_home.as_deref().is_some_and(|home| {
        std::fs::read_to_string(home.join("config.toml"))
            .is_ok_and(|content| kimi_config_has_provider_credentials(&content))
    });
    let configured = config
        .and_then(|config| config.command.as_deref())
        .map(str::trim)
        .filter(|command| !command.is_empty() && !command.eq_ignore_ascii_case("auto"));
    let program_found = rucher_providers::resolve_kimi_command(configured).is_ok();
    let (report, suggestion) = classify_kimi_auth(
        env_model_credentials,
        oauth_credentials,
        config_credentials,
        program_found,
    );
    (Some(report), suggestion)
}

/// Vrai si un `config.toml` Kimi Code contient au moins un `[providers.*]`
/// avec `api_key` ou `api_key_env` non vide. Les valeurs ne sont jamais
/// journalisées ni retournées.
pub(super) fn kimi_config_has_provider_credentials(content: &str) -> bool {
    let Ok(value) = toml::from_str::<toml::Value>(content) else {
        return false;
    };
    let Some(providers) = value.get("providers").and_then(toml::Value::as_table) else {
        return false;
    };
    providers.values().any(|provider| {
        ["api_key", "api_key_env"].iter().any(|key| {
            provider
                .get(*key)
                .and_then(toml::Value::as_str)
                .is_some_and(|text| !text.trim().is_empty())
        })
    })
}

/// Chemin du credential Muse Code sauvegardé, par ordre de précédence :
/// `MUSE_AUTH_PATH` (si défini non vide), puis
/// `XDG_CONFIG_HOME/muse/auth.json`, puis `~/.config/muse/auth.json`
/// (`%USERPROFILE%\.config\muse\auth.json` sous Windows).
fn muse_auth_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var("MUSE_AUTH_PATH")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
    {
        return Some(PathBuf::from(path));
    }
    if let Some(xdg) = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
    {
        return Some(PathBuf::from(xdg).join("muse").join("auth.json"));
    }
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|home| {
            PathBuf::from(home)
                .join(".config")
                .join("muse")
                .join("auth.json")
        })
}

/// Vrai si le JSON d'un `auth.json` Muse contient un objet `providers`
/// non vide (schema_version 1). Après `muse logout`, le fichier subsiste
/// mais `providers` est vidé : il ne doit pas compter comme connecté.
/// Les valeurs ne sont jamais journalisées ni retournées.
pub(super) fn muse_auth_file_has_provider(json: &str) -> bool {
    serde_json::from_str::<Value>(json).is_ok_and(|value| {
        value
            .get("providers")
            .and_then(Value::as_object)
            .is_some_and(|providers| !providers.is_empty())
    })
}

/// Classifie les signaux d'authentification Muse Code (Meta) (fonction pure, testée).
///
/// Aucun secret n'est jamais lu ni journalisé : seuls des booléens de
/// présence sont examinés.
pub(super) fn classify_muse_auth(
    env_api_key: bool,
    saved_credential: bool,
    program_found: bool,
) -> (AuthReport, Option<String>) {
    if env_api_key {
        return (
            AuthReport {
                status: "ok".to_owned(),
                ok: Some(true),
                detail: "META_API_KEY présente dans l'environnement".to_owned(),
            },
            None,
        );
    }
    if saved_credential {
        return (
            AuthReport {
                status: "ok".to_owned(),
                ok: Some(true),
                detail: "credential Muse Code sauvegardé (~/.config/muse/auth.json)".to_owned(),
            },
            None,
        );
    }
    if !program_found {
        return (
            AuthReport {
                status: "unchecked".to_owned(),
                ok: None,
                detail: "non vérifiée (commande `muse` introuvable)".to_owned(),
            },
            None,
        );
    }
    (
        AuthReport {
            status: "missing".to_owned(),
            ok: Some(false),
            detail: "aucun identifiant Muse Code détecté".to_owned(),
        },
        Some(
            "Muse Code : exécuter `muse login` dans un terminal (code appareil), ou `muse auth set` (clé API Meta), ou définir META_API_KEY dans l'environnement du serveur Rucher."
                .to_owned(),
        ),
    )
}

pub(super) fn muse_auth_status(
    config: Option<&ProviderConfig>,
) -> (Option<AuthReport>, Option<String>) {
    let env_api_key = env_var_non_empty("META_API_KEY");
    // Le fichier est parsé pour vérifier `providers` non vide ; son contenu
    // n'est jamais journalisé ni affiché.
    let saved_credential = muse_auth_path().is_some_and(|path| {
        std::fs::read_to_string(path).is_ok_and(|content| muse_auth_file_has_provider(&content))
    });
    let configured = config
        .and_then(|config| config.command.as_deref())
        .map(str::trim)
        .filter(|command| !command.is_empty() && !command.eq_ignore_ascii_case("auto"));
    let program_found = rucher_providers::resolve_muse_command(configured).is_ok();
    let (report, suggestion) = classify_muse_auth(env_api_key, saved_credential, program_found);
    (Some(report), suggestion)
}

/// Répertoire Copilot : `$COPILOT_HOME` si défini non vide, sinon `~/.copilot`.
fn copilot_home_dir() -> Option<PathBuf> {
    if let Some(home) = std::env::var("COPILOT_HOME")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
    {
        return Some(PathBuf::from(home));
    }
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|home| PathBuf::from(home).join(".copilot"))
}

/// Vrai si le JSON d'un `config.json` Copilot atteste un login sauvegardé :
/// `loggedInUsers` tableau non vide OU `copilot_tokens` objet non vide.
/// Les valeurs ne sont jamais journalisées ni retournées.
pub(super) fn copilot_config_has_login(json: &str) -> bool {
    serde_json::from_str::<Value>(json).is_ok_and(|value| {
        value
            .get("loggedInUsers")
            .and_then(Value::as_array)
            .is_some_and(|users| !users.is_empty())
            || value
                .get("copilot_tokens")
                .and_then(Value::as_object)
                .is_some_and(|tokens| !tokens.is_empty())
    })
}

/// Classifie les signaux d'authentification GitHub Copilot CLI (fonction pure, testée).
pub(super) fn classify_copilot_auth(
    env_token: bool,
    saved_login: bool,
    program_found: bool,
) -> (AuthReport, Option<String>) {
    if env_token {
        return (
            AuthReport {
                status: "ok".to_owned(),
                ok: Some(true),
                detail:
                    "jeton GitHub présent dans l'environnement (COPILOT_GITHUB_TOKEN / GH_TOKEN / GITHUB_TOKEN)"
                        .to_owned(),
            },
            None,
        );
    }
    if saved_login {
        return (
            AuthReport {
                status: "ok".to_owned(),
                ok: Some(true),
                detail: "login GitHub Copilot sauvegardé (~/.copilot/config.json)".to_owned(),
            },
            None,
        );
    }
    if !program_found {
        return (
            AuthReport {
                status: "unchecked".to_owned(),
                ok: None,
                detail: "non vérifiée (commande `copilot` introuvable)".to_owned(),
            },
            None,
        );
    }
    (
        AuthReport {
            status: "missing".to_owned(),
            ok: Some(false),
            detail: "aucun identifiant GitHub Copilot détecté".to_owned(),
        },
        Some(
            "GitHub Copilot : exécuter `copilot login` (ou `copilot login --device-code`), ou définir COPILOT_GITHUB_TOKEN (recommandé) / GH_TOKEN / GITHUB_TOKEN dans l'environnement du serveur Rucher, ou lancer `gh auth login`."
                .to_owned(),
        ),
    )
}

pub(super) fn copilot_auth_status(
    config: Option<&ProviderConfig>,
) -> (Option<AuthReport>, Option<String>) {
    // Seule la présence (non vide) est testée, jamais la valeur.
    let env_token = env_var_non_empty("COPILOT_GITHUB_TOKEN")
        || env_var_non_empty("GH_TOKEN")
        || env_var_non_empty("GITHUB_TOKEN");
    // Le fichier est parsé de façon booléenne ; son contenu n'est jamais
    // journalisé ni affiché.
    let saved_login = copilot_home_dir().is_some_and(|home| {
        std::fs::read_to_string(home.join("config.json"))
            .is_ok_and(|content| copilot_config_has_login(&content))
    });
    let configured = config
        .and_then(|config| config.command.as_deref())
        .map(str::trim)
        .filter(|command| !command.is_empty() && !command.eq_ignore_ascii_case("auto"));
    let program_found = rucher_providers::resolve_copilot_command(configured).is_ok();
    let (report, suggestion) = classify_copilot_auth(env_token, saved_login, program_found);
    (Some(report), suggestion)
}

/// Répertoire ZCode : `$ZCODE_HOME` si défini non vide, sinon `~/.zcode`.
fn zcode_home_dir() -> Option<PathBuf> {
    if let Some(home) = std::env::var("ZCODE_HOME")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
    {
        return Some(PathBuf::from(home));
    }
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|home| PathBuf::from(home).join(".zcode"))
}

/// Classifie les signaux d'authentification Z.ai ZCode (fonction pure, testée).
///
/// Aucun secret n'est jamais lu ni journalisé : seuls des booléens de
/// présence de fichiers non vides sont examinés.
pub(super) fn classify_zcode_auth(
    desktop_credentials: bool,
    bridge_account: bool,
    program_found: bool,
) -> (AuthReport, Option<String>) {
    if desktop_credentials {
        return (
            AuthReport {
                status: "ok".to_owned(),
                ok: Some(true),
                detail: "credentials ZCode détectés (~/.zcode/v2 / $ZCODE_HOME/v2)".to_owned(),
            },
            None,
        );
    }
    if bridge_account {
        return (
            AuthReport {
                status: "ok".to_owned(),
                ok: Some(true),
                detail: "compte pont ZCode détecté ($ZCODE_HOME/v2/acp-accounts.json)".to_owned(),
            },
            None,
        );
    }
    if !program_found {
        return (
            AuthReport {
                status: "unchecked".to_owned(),
                ok: None,
                detail: "non vérifiée (commande `zcode-acp-server` introuvable)".to_owned(),
            },
            None,
        );
    }
    (
        AuthReport {
            status: "missing".to_owned(),
            ok: Some(false),
            detail: "aucun identifiant ZCode détecté".to_owned(),
        },
        Some(
            "Z.ai ZCode : connectez-vous dans l'application ZCode (ou configurez une clé API Coding Plan dans ~/.zcode), ou exécutez `zcode-acp setup --provider zai` (ou `bigmodel`) ; installer le pont avec `npm install -g zcode-acp-server` si absent."
                .to_owned(),
        ),
    )
}

pub(super) fn zcode_auth_status(
    config: Option<&ProviderConfig>,
) -> (Option<AuthReport>, Option<String>) {
    // Seule la présence d'un contenu est testée (metadata) : les fichiers
    // de credentials ne sont jamais lus ni journalisés.
    let non_empty =
        |path: &std::path::Path| std::fs::metadata(path).is_ok_and(|metadata| metadata.len() > 0);
    let (desktop_credentials, bridge_account) = match zcode_home_dir() {
        Some(home) => {
            let v2 = home.join("v2");
            (
                ["config.json", "provider_config.json", "credentials.json"]
                    .iter()
                    .any(|name| non_empty(&v2.join(name))),
                non_empty(&v2.join("acp-accounts.json")),
            )
        }
        None => (false, false),
    };
    let _ = config;
    let program_found = rucher_providers::resolve_zcode_command(None).is_ok();
    let (report, suggestion) =
        classify_zcode_auth(desktop_credentials, bridge_account, program_found);
    (Some(report), suggestion)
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
