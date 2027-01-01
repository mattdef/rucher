//! Sonde du catalogue de modèles/variants d'un agent ACP.

use std::path::Path;
use std::time::Duration;

use rucher_protocol::ModelInfo;
use serde_json::Value;

use crate::error::ProviderError;
use crate::jsonrpc_stdio::{RpcClient, RpcConnection, spawn_jsonrpc};
use crate::supervise::SupervisedChild;

use crate::jsonrpc_session::rpc_error;

use super::support::{authenticate_if_needed, request_session_new};
use super::{AcpFlavor, VARIANT_PROBE_TIMEOUT, wire};

/// Lance une session ACP éphémère pour lire le catalogue de modèles/variants.
pub(super) async fn probe_catalog(
    command: &str,
    args: &[String],
    cwd: &Path,
    flavor: AcpFlavor,
    extra_env: &[(String, String)],
    auth_method: Option<&str>,
    env_gemini_api_key: bool,
) -> Result<Vec<ModelInfo>, ProviderError> {
    let (supervisor, pipes) =
        SupervisedChild::spawn_with_stderr_sink_and_env(command, args, Some(cwd), None, extra_env)
            .await?;
    let RpcConnection {
        client,
        incoming: _incoming,
    } = spawn_jsonrpc(pipes.stdout, pipes.stdin);
    let result = probe_catalog_session(&client, cwd, flavor, auth_method, env_gemini_api_key).await;
    if let Ok((_, Some(session_id))) = &result {
        let _ = client
            .request_timeout(
                wire::SESSION_CLOSE,
                wire::session_close_params(session_id),
                Duration::from_secs(2),
            )
            .await;
    }
    let _ = supervisor.shutdown(Duration::from_millis(300)).await;
    result.map(|(models, _)| models)
}

/// Initialise une session ACP et interroge chaque modèle pour obtenir ses variants.
pub(super) async fn probe_catalog_session(
    client: &RpcClient,
    cwd: &Path,
    flavor: AcpFlavor,
    auth_method: Option<&str>,
    env_gemini_api_key: bool,
) -> Result<(Vec<ModelInfo>, Option<String>), ProviderError> {
    let cwd = cwd.to_string_lossy().into_owned();
    let init = client
        .request(
            wire::INITIALIZE,
            wire::initialize_params_with(flavor.announces_subagents()),
        )
        .await
        .map_err(|err| rpc_error("ACP", "initialize", err))?;
    authenticate_if_needed(client, &init, flavor, auth_method).await?;
    let created = request_session_new(client, &init, &cwd, flavor, env_gemini_api_key).await?;
    let session_id = wire::extract_session_id(&created)
        .ok_or_else(|| ProviderError::Protocol("ACP session/new sans sessionId".to_owned()))?;
    let Some(option) = wire::model_option(&created) else {
        return Ok((Vec::new(), Some(session_id)));
    };
    let Some(config_id) = wire::config_option_id(option).map(str::to_owned) else {
        return Ok((Vec::new(), Some(session_id)));
    };
    let current = option
        .get("currentValue")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let mut models = wire::parse_models(&created);
    let supports_images = wire::supports_images(&init);
    for model in &mut models {
        model.supports_images = supports_images;
    }
    for model in &mut models {
        if current.as_deref() == Some(model.id.as_str()) {
            continue;
        }
        let response = if flavor == AcpFlavor::Antigravity {
            match client
                .request_timeout(
                    wire::SESSION_SET_CONFIG_OPTION,
                    wire::session_set_config_option_params(&session_id, &config_id, &model.id),
                    VARIANT_PROBE_TIMEOUT,
                )
                .await
            {
                Ok(response) => response,
                Err(err) => {
                    tracing::debug!(
                        %err,
                        model = %model.id,
                        "ACP: échec de sonde des variants pour un modèle, ignoré"
                    );
                    continue;
                }
            }
        } else {
            client
                .request(
                    wire::SESSION_SET_CONFIG_OPTION,
                    wire::session_set_config_option_params(&session_id, &config_id, &model.id),
                )
                .await
                .map_err(|err| rpc_error("ACP", "session/set_config_option(model)", err))?
        };
        model.variants = wire::parse_variants(&response);
    }
    Ok((models, Some(session_id)))
}
