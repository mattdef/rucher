//! Authentification, reprise de session et erreurs ACP.

use serde_json::Value;

use crate::error::ProviderError;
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

pub(super) fn auth_required_message(flavor: AcpFlavor) -> String {
    match flavor {
        AcpFlavor::Antigravity => {
            "Authentification Antigravity requise : exécutez `agy login` (ou `agy acp --login`, ou `agy login --no-browser` en SSH) dans un terminal puis relancez le tour, ou définissez GEMINI_API_KEY pour utiliser une clé API.".to_owned()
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
    let params = wire::authenticate_params(method);
    let result = if method == "oauth-personal" {
        client
            .request_timeout(wire::AUTHENTICATE, params, AUTH_BROWSER_TIMEOUT)
            .await
    } else {
        client.request(wire::AUTHENTICATE, params).await
    };
    result.map(|_| ()).map_err(|err| {
        if is_auth_required(&err) {
            auth_required_error("authenticate", &err, AcpFlavor::Antigravity)
        } else {
            rpc_error("authenticate", err)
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
    request_authenticate(client, init, "gemini-api-key").await?;
    Ok(true)
}

/// Envoie `session/new` ; sur `-32000` Antigravity, tente l'auth par clé API
/// d'environnement puis rejoue la requête une seule fois.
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
                            rpc_error("session/new", err)
                        }
                    })
            } else {
                Err(auth_required_error("session/new", &err, flavor))
            }
        }
        Err(err) => Err(rpc_error("session/new", err)),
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
#[allow(clippy::too_many_arguments)]
pub(super) async fn try_resume_session(
    client: &RpcClient,
    init: &Value,
    resume_id: &str,
    cwd: &str,
    resume_supported: bool,
    load_supported: bool,
    flavor: AcpFlavor,
    env_gemini_api_key: bool,
) -> Result<ResumeOutcome, ProviderError> {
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
                return Err(rpc_error(method, err));
            }
            Err(err) => {
                tracing::debug!(%err, method, "ACP reprise de session échouée");
            }
        }
    }
    Ok(ResumeOutcome::NotFound)
}

pub(super) fn rpc_error(what: &str, err: JsonRpcError) -> ProviderError {
    ProviderError::Protocol(format!("ACP {what}: {err}"))
}
