//! Authentification, reprise de session et erreurs ACP.

use serde_json::Value;

use crate::error::ProviderError;
use crate::jsonrpc_session::rpc_error;
use crate::jsonrpc_stdio::{JsonRpcError, RpcClient};

use super::{AUTH_BROWSER_TIMEOUT, AcpFlavor, wire};

pub(super) enum ResumeOutcome {
    Resumed(Value),
    NotFound,
}

pub(super) enum SessionOpen {
    Resumed { resume_id: String, setup: Value },
    Created { session_id: String, setup: Value },
}

pub(super) fn is_auth_required(err: &JsonRpcError) -> bool {
    // `JsonRpcError::closed()` utilise aussi -32000 : ne pas confondre une
    // connexion morte avec une authentification requise.
    err.code == -32000 && err.message != "connection closed"
}

pub(super) fn is_transport_failure(err: &JsonRpcError) -> bool {
    err.message == "connection closed" || err.code == -32001
}

pub(super) fn env_gemini_api_key_present() -> bool {
    std::env::var("GEMINI_API_KEY").is_ok_and(|value| !value.trim().is_empty())
}

pub(super) fn env_xai_api_key_present() -> bool {
    std::env::var("XAI_API_KEY").is_ok_and(|value| !value.trim().is_empty())
}

/// Choix (pur, testé) de la méthode `authenticate` Grok Build automatique :
/// `xai.api_key` si `XAI_API_KEY` est présente dans l'environnement et que la
/// méthode est annoncée, sinon `cached_token` si annoncée, sinon rien (le
/// `session/new` suivant renverra alors l'erreur d'auth actionnable).
pub(super) fn select_grok_auth_method(
    init: &Value,
    xai_api_key_present: bool,
) -> Option<&'static str> {
    let methods = wire::auth_method_ids(init, true);
    let announced = |id: &str| methods.iter().any(|method| method == id);
    if xai_api_key_present && announced("xai.api_key") {
        Some("xai.api_key")
    } else if announced("cached_token") {
        Some("cached_token")
    } else {
        None
    }
}

pub(super) fn auth_required_message(flavor: AcpFlavor) -> String {
    match flavor {
        AcpFlavor::Antigravity => {
            "Authentification Antigravity requise : exécutez `agy login` (ou `agy acp --login`, ou `agy login --no-browser` en SSH) dans un terminal puis relancez le tour, ou définissez GEMINI_API_KEY pour utiliser une clé API.".to_owned()
        }
        AcpFlavor::Claude => {
            "Authentification Claude requise : exécutez `claude auth login` (ou lancez `claude` puis `/login`) dans un terminal puis relancez le tour, ou définissez ANTHROPIC_API_KEY dans l'environnement du serveur Rucher.".to_owned()
        }
        AcpFlavor::DeepSeek => {
            "Authentification DeepSeek Harness requise : définissez `DEEPSEEK_API_KEY` dans l'environnement du serveur (ou `~/.dsh/.env`), ou configurez un fournisseur dans `dsh web` (Settings → Models ; clés dans `$DSH_HOME/.credentials.yaml`).".to_owned()
        }
        AcpFlavor::Grok => {
            "Authentification Grok Build requise : exécutez `grok login` (ou `grok login --device-auth` en SSH/headless) dans un terminal puis relancez le tour, ou définissez XAI_API_KEY dans l'environnement du serveur Rucher.".to_owned()
        }
        AcpFlavor::Kimi => {
            "Authentification Kimi Code requise : exécutez `kimi login` dans un terminal, ou configurez un provider (`api_key`/`api_key_env`) dans `$KIMI_CODE_HOME/config.toml`, ou définissez `KIMI_MODEL_NAME` et `KIMI_MODEL_API_KEY` (non vides) dans l'environnement du serveur Rucher.".to_owned()
        }
        AcpFlavor::Muse => {
            "Authentification Muse Code requise : exécutez `muse login` dans un terminal (code appareil), ou `muse auth set` (clé API Meta), ou définissez META_API_KEY dans l'environnement du serveur Rucher, puis relancez le tour.".to_owned()
        }
        AcpFlavor::Copilot => {
            "Authentification GitHub Copilot requise : exécutez `copilot login` (ou `copilot login --device-code`) dans un terminal, ou définissez COPILOT_GITHUB_TOKEN (recommandé) / GH_TOKEN / GITHUB_TOKEN dans l'environnement du serveur Rucher, ou lancez `gh auth login`, puis relancez le tour.".to_owned()
        }
        AcpFlavor::Zcode => {
            "Authentification ZCode requise : connectez-vous dans l'application ZCode (ou configurez une clé API Coding Plan dans ~/.zcode), ou exécutez `zcode-acp setup --provider zai` (ou `bigmodel`) pour enregistrer une clé de plan, puis relancez le tour.".to_owned()
        }
        _ => "Authentification requise par l'agent ACP (voir l'authentification du provider).".to_owned(),
    }
}

pub(super) fn auth_required_error(
    what: &str,
    err: &JsonRpcError,
    flavor: AcpFlavor,
) -> ProviderError {
    ProviderError::Protocol(format!(
        "ACP {what}: {} ({err})",
        auth_required_message(flavor)
    ))
}

/// Appelle `authenticate` pour une méthode `agent` (jamais `terminal`) annoncée
/// par l'agent. Un navigateur peut être ouvert pour `oauth-personal`.
pub(super) async fn request_authenticate(
    client: &RpcClient,
    init: &Value,
    method: &str,
    flavor: AcpFlavor,
) -> Result<(), ProviderError> {
    request_authenticate_impl(client, init, method, flavor, false).await
}

/// Variante avec `_meta: { "headless": true }` (exigé par Grok Build).
pub(super) async fn request_authenticate_headless(
    client: &RpcClient,
    init: &Value,
    method: &str,
    flavor: AcpFlavor,
) -> Result<(), ProviderError> {
    request_authenticate_impl(client, init, method, flavor, true).await
}

async fn request_authenticate_impl(
    client: &RpcClient,
    init: &Value,
    method: &str,
    flavor: AcpFlavor,
    headless: bool,
) -> Result<(), ProviderError> {
    let agent_methods = wire::auth_method_ids(init, true);
    if !agent_methods.iter().any(|candidate| candidate == method) {
        let all_methods = wire::auth_method_ids(init, false);
        let terminal_hint = if all_methods.iter().any(|candidate| candidate == method) {
            " (méthode interactive `terminal` à lancer hors Rucher, ex. `agy acp --login`)"
        } else {
            ""
        };
        let available = if agent_methods.is_empty() {
            "aucune méthode agent annoncée".to_owned()
        } else {
            agent_methods.join(", ")
        };
        return Err(ProviderError::Protocol(format!(
            "ACP authenticate: méthode `{method}` indisponible{terminal_hint} (disponibles: {available})"
        )));
    }
    let params = if headless {
        wire::authenticate_params_with_meta(method, true)
    } else {
        wire::authenticate_params(method)
    };
    let result = if method == "oauth-personal" {
        client
            .request_timeout(wire::AUTHENTICATE, params, AUTH_BROWSER_TIMEOUT)
            .await
    } else {
        client.request(wire::AUTHENTICATE, params).await
    };
    result.map(|_| ()).map_err(|err| {
        if is_auth_required(&err) {
            auth_required_error("authenticate", &err, flavor)
        } else {
            rpc_error("ACP", "authenticate", err)
        }
    })
}

/// Après un refus `-32000` d'Antigravity, si `GEMINI_API_KEY` est présente dans
/// l'environnement du processus (héritée par `agy`, jamais passée en JSON),
/// tente `authenticate("gemini-api-key")`. Retourne vrai si l'authentification
/// a été réalisée.
pub(super) async fn authenticate_from_env_if_available(
    client: &RpcClient,
    init: &Value,
    env_gemini_api_key: bool,
) -> Result<bool, ProviderError> {
    if !env_gemini_api_key {
        return Ok(false);
    }
    let methods = wire::auth_method_ids(init, true);
    if !methods.is_empty() && !methods.iter().any(|method| method == "gemini-api-key") {
        return Ok(false);
    }
    request_authenticate(client, init, "gemini-api-key", AcpFlavor::Antigravity).await?;
    Ok(true)
}

/// Authentification post-`initialize` centralisée, appelée par
/// `AcpSession::connect` et par la sonde du catalogue :
/// - méthode explicite (`with_auth_method`) : `authenticate` (avec
///   `_meta.headless` pour Grok) ;
/// - sinon, pour Grok uniquement : méthode automatique choisie par
///   [`select_grok_auth_method`] (`xai.api_key`/`cached_token`), toujours
///   avec `_meta.headless`, ou rien si aucune n'est annoncée ;
/// - sinon, pour ZCode uniquement : `authenticate("zcode-credentials")`
///   (vérification de disponibilité du pont, sans `_meta`) si la méthode
///   agent est annoncée — un refus `-32000` devient l'erreur ZCode
///   actionnable via [`auth_required_error`] ;
/// - sinon : rien (l'agent utilise ses credentials en cache ; sa méthode
///   `terminal` éventuelle n'est jamais appelée).
pub(super) async fn authenticate_if_needed(
    client: &RpcClient,
    init: &Value,
    flavor: AcpFlavor,
    auth_method: Option<&str>,
) -> Result<(), ProviderError> {
    if let Some(method) = auth_method
        .map(str::trim)
        .filter(|method| !method.is_empty())
    {
        if flavor == AcpFlavor::Grok {
            return request_authenticate_headless(client, init, method, flavor).await;
        }
        return request_authenticate(client, init, method, flavor).await;
    }
    if flavor == AcpFlavor::Grok
        && let Some(method) = select_grok_auth_method(init, env_xai_api_key_present())
    {
        return request_authenticate_headless(client, init, method, flavor).await;
    }
    if flavor == AcpFlavor::Zcode
        && wire::auth_method_ids(init, true)
            .iter()
            .any(|method| method == "zcode-credentials")
    {
        return request_authenticate(client, init, "zcode-credentials", flavor).await;
    }
    Ok(())
}

/// Erreur d'authentification identifiable au texte seul pour Muse/Copilot
/// (leurs refus ne portent pas toujours `-32000`) : Muse répond
/// « log in to Muse before opening a session », Copilot « Authentication
/// required ». Insensible à la casse.
fn is_flavor_auth_text_error(err: &JsonRpcError, flavor: AcpFlavor) -> bool {
    let needle = match flavor {
        AcpFlavor::Muse => "log in to muse",
        AcpFlavor::Copilot => "authentication required",
        _ => return false,
    };
    err.message.to_lowercase().contains(needle)
}

/// Envoie `session/new` ; sur `-32000` Antigravity, tente l'auth par clé API
/// d'environnement puis rejoue la requête une seule fois. Tout refus d'auth
/// (`-32000` ou texte propre à Muse/Copilot) devient une erreur actionnable.
pub(super) async fn request_session_new(
    client: &RpcClient,
    init: &Value,
    cwd: &str,
    flavor: AcpFlavor,
    env_gemini_api_key: bool,
) -> Result<Value, ProviderError> {
    match client
        .request(wire::SESSION_NEW, wire::session_new_params(cwd))
        .await
    {
        Ok(created) => Ok(created),
        Err(err) if is_auth_required(&err) && flavor == AcpFlavor::Antigravity => {
            if authenticate_from_env_if_available(client, init, env_gemini_api_key).await? {
                client
                    .request(wire::SESSION_NEW, wire::session_new_params(cwd))
                    .await
                    .map_err(|err| {
                        if is_auth_required(&err) {
                            auth_required_error("session/new", &err, flavor)
                        } else {
                            rpc_error("ACP", "session/new", err)
                        }
                    })
            } else {
                Err(auth_required_error("session/new", &err, flavor))
            }
        }
        Err(err) if is_auth_required(&err) || is_flavor_auth_text_error(&err, flavor) => {
            Err(auth_required_error("session/new", &err, flavor))
        }
        Err(err) => Err(rpc_error("ACP", "session/new", err)),
    }
}

pub(super) async fn open_new_session(
    client: &RpcClient,
    init: &Value,
    cwd: &str,
    flavor: AcpFlavor,
    env_gemini_api_key: bool,
) -> Result<SessionOpen, ProviderError> {
    let created = request_session_new(client, init, cwd, flavor, env_gemini_api_key).await?;
    let session_id = wire::extract_session_id(&created)
        .ok_or_else(|| ProviderError::Protocol("ACP session/new sans sessionId".to_owned()))?;
    Ok(SessionOpen::Created {
        session_id,
        setup: created,
    })
}

/// Tente de reprendre une session : `session/resume` (sans replay d'historique)
/// si annoncé, puis `session/load` si annoncé, puis `NotFound` (repli
/// `session/new`). Une authentification requise ou une connexion morte n'est
/// jamais convertie en repli silencieux.
/// Paramètres de [`try_resume_session`].
pub(super) struct TryResumeParams<'a> {
    pub(super) client: &'a RpcClient,
    pub(super) init: &'a Value,
    pub(super) resume_id: &'a str,
    pub(super) cwd: &'a str,
    pub(super) resume_supported: bool,
    pub(super) load_supported: bool,
    pub(super) flavor: AcpFlavor,
    pub(super) env_gemini_api_key: bool,
}

pub(super) async fn try_resume_session(
    params: TryResumeParams<'_>,
) -> Result<ResumeOutcome, ProviderError> {
    let TryResumeParams {
        client,
        init,
        resume_id,
        cwd,
        resume_supported,
        load_supported,
        flavor,
        env_gemini_api_key,
    } = params;
    let mut methods: Vec<&'static str> = Vec::new();
    if resume_supported {
        methods.push(wire::SESSION_RESUME);
    }
    if load_supported {
        methods.push(wire::SESSION_LOAD);
    }
    for method in methods {
        tracing::debug!(method, resume_id, "ACP tentative de reprise de session");
        let params = || {
            if method == wire::SESSION_RESUME {
                wire::session_resume_params(resume_id, cwd)
            } else {
                wire::session_load_params(resume_id, cwd)
            }
        };
        let mut result = client.request(method, params()).await;
        if let Err(err) = &result
            && is_auth_required(err)
            && flavor == AcpFlavor::Antigravity
            && authenticate_from_env_if_available(client, init, env_gemini_api_key).await?
        {
            result = client.request(method, params()).await;
        }
        match result {
            Ok(setup) => return Ok(ResumeOutcome::Resumed(setup)),
            Err(err) if is_auth_required(&err) => {
                return Err(auth_required_error(method, &err, flavor));
            }
            Err(err) if is_transport_failure(&err) => {
                return Err(rpc_error("ACP", method, err));
            }
            Err(err) => {
                tracing::debug!(%err, method, "ACP reprise de session échouée");
            }
        }
    }
    Ok(ResumeOutcome::NotFound)
}
