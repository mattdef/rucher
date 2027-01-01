//! Application de la configuration ACP (modèle, variant, mode).

use serde_json::Value;
use tokio::sync::mpsc;

use crate::error::ProviderError;
use crate::jsonrpc_stdio::RpcClient;
use crate::traits::{ProviderEvent, StartSessionParams};

use super::{AcpFlavor, wire};
use crate::jsonrpc_session::rpc_error;

/// Applique un [`wire::ModeChange`] : `session/set_config_option` pour une
/// option `mode` des `configOptions`, `session/set_mode` pour les modes
/// top-level. Les erreurs sont propagées ; l'avertissement éventuel part en
/// `ProviderEvent::Stderr`.
pub(super) async fn apply_mode_change(
    client: &RpcClient,
    session_id: &str,
    change: &wire::ModeChange,
    events: &mpsc::UnboundedSender<ProviderEvent>,
) -> Result<Option<Value>, ProviderError> {
    let mut response = None;
    if let Some(value) = &change.value {
        response = Some(match &change.channel {
            wire::ModeChannel::ConfigOption { config_id } => client
                .request(
                    wire::SESSION_SET_CONFIG_OPTION,
                    wire::session_set_config_option_params(session_id, config_id, value),
                )
                .await
                .map_err(|err| rpc_error("ACP", "session/set_config_option(mode)", err))?,
            wire::ModeChannel::SessionMode => client
                .request(
                    wire::SESSION_SET_MODE,
                    wire::session_set_mode_params(session_id, value),
                )
                .await
                .map_err(|err| rpc_error("ACP", "session/set_mode", err))?,
        });
    }
    if let Some(warning) = &change.warning {
        let _ = events.send(ProviderEvent::Stderr(warning.clone()));
    }
    Ok(response)
}

/// Applique modèle, variant puis mode au moyen de `session/set_config_option`.
///
/// `allow_missing_options` : sur une reprise réussie (`session/resume` ou
/// `session/load`) dont la réponse ne contient pas `configOptions`, la
/// configuration persistée côté agent est conservée au lieu d'échouer.
/// Paramètres de [`apply_acp_config`].
pub(super) struct ApplyAcpConfigParams<'a> {
    pub(super) client: &'a RpcClient,
    pub(super) session_id: &'a str,
    pub(super) initial: &'a Value,
    pub(super) params: &'a StartSessionParams,
    pub(super) default_model_id: &'a str,
    pub(super) flavor: AcpFlavor,
    pub(super) allow_missing_options: bool,
    pub(super) events: &'a mpsc::UnboundedSender<ProviderEvent>,
}

pub(super) async fn apply_acp_config(
    params: ApplyAcpConfigParams<'_>,
) -> Result<(), ProviderError> {
    let ApplyAcpConfigParams {
        client,
        session_id,
        initial,
        params,
        default_model_id,
        flavor,
        allow_missing_options,
        events,
    } = params;
    let mut options = initial.clone();
    let has_options = options
        .get("configOptions")
        .and_then(Value::as_array)
        .is_some_and(|entries| !entries.is_empty());
    if allow_missing_options && !has_options {
        tracing::debug!(
            "ACP: réponse de reprise sans configOptions, configuration conservée côté agent"
        );
        return Ok(());
    }
    let select_model = !params.model_id.trim().is_empty() && params.model_id != default_model_id;
    if select_model {
        let option = wire::model_option(&options).ok_or_else(|| {
            ProviderError::Protocol(format!(
                "ACP: option modèle absente des configOptions (demandé: {})",
                params.model_id
            ))
        })?;
        let current = option.get("currentValue").and_then(Value::as_str);
        if current != Some(params.model_id.as_str()) {
            let config_id = wire::config_option_id(option)
                .ok_or_else(|| {
                    ProviderError::Protocol("ACP: option modèle sans identifiant".to_owned())
                })?
                .to_owned();
            let known = wire::select_options(option)
                .into_iter()
                .any(|entry| entry.get("value").and_then(Value::as_str) == Some(&params.model_id));
            if !known {
                return Err(ProviderError::Protocol(format!(
                    "ACP modèle inconnu: {}",
                    params.model_id
                )));
            }
            let response = client
                .request(
                    wire::SESSION_SET_CONFIG_OPTION,
                    wire::session_set_config_option_params(
                        session_id,
                        &config_id,
                        &params.model_id,
                    ),
                )
                .await
                .map_err(|err| rpc_error("ACP", "session/set_config_option(model)", err))?;
            if response.get("configOptions").is_some() {
                options = response;
            }
        }
    }

    if let Some(variant) = params
        .model_variant
        .as_deref()
        .filter(|variant| !variant.trim().is_empty() && !variant.eq_ignore_ascii_case("default"))
    {
        let option = wire::effort_option(&options).ok_or_else(|| {
            ProviderError::Protocol(format!(
                "ACP: aucun variant disponible pour le modèle {}",
                params.model_id
            ))
        })?;
        let config_id = wire::config_option_id(option)
            .ok_or_else(|| {
                ProviderError::Protocol("ACP: option variant sans identifiant".to_owned())
            })?
            .to_owned();
        let variants = wire::parse_variants(&options);
        if !variants.iter().any(|candidate| candidate.id == variant) {
            return Err(ProviderError::Protocol(format!(
                "ACP variant inconnu pour {}: {variant}",
                params.model_id
            )));
        }
        let response = client
            .request(
                wire::SESSION_SET_CONFIG_OPTION,
                wire::session_set_config_option_params(session_id, &config_id, variant),
            )
            .await
            .map_err(|err| rpc_error("ACP", "session/set_config_option(effort)", err))?;
        if response.get("configOptions").is_some() {
            options = response;
        }
    }

    match flavor {
        AcpFlavor::Antigravity => {
            let selection = wire::select_antigravity_mode(&options, params.runtime_mode)
                .map_err(ProviderError::Protocol)?;
            if let Some(value) = selection.value {
                client
                    .request(
                        wire::SESSION_SET_CONFIG_OPTION,
                        wire::session_set_config_option_params(
                            session_id,
                            &selection.config_id,
                            &value,
                        ),
                    )
                    .await
                    .map_err(|err| rpc_error("ACP", "session/set_config_option(mode)", err))?;
            }
            if let Some(warning) = selection.warning {
                let _ = events.send(ProviderEvent::Stderr(warning));
            }
        }
        AcpFlavor::Claude => {
            let selection = wire::select_claude_mode(&options, params.runtime_mode)
                .map_err(ProviderError::Protocol)?;
            if let Some(value) = selection.value {
                client
                    .request(
                        wire::SESSION_SET_CONFIG_OPTION,
                        wire::session_set_config_option_params(
                            session_id,
                            &selection.config_id,
                            &value,
                        ),
                    )
                    .await
                    .map_err(|err| rpc_error("ACP", "session/set_config_option(mode)", err))?;
            }
            if let Some(warning) = selection.warning {
                let _ = events.send(ProviderEvent::Stderr(warning));
            }
        }
        AcpFlavor::Grok => {
            let selection = wire::select_grok_mode(&options, params.runtime_mode)
                .map_err(ProviderError::Protocol)?;
            if let Some(change) = selection {
                apply_mode_change(client, session_id, &change, events).await?;
            }
        }
        AcpFlavor::Kimi => {
            let selection = wire::select_kimi_mode(&options, params.runtime_mode)
                .map_err(ProviderError::Protocol)?;
            if let Some(change) = selection {
                let _ = apply_mode_change(client, session_id, &change, events).await?;
            }
        }
        AcpFlavor::Muse => {
            let selection = wire::select_muse_mode(&options, params.runtime_mode)
                .map_err(ProviderError::Protocol)?;
            if let Some(change) = selection {
                let _ = apply_mode_change(client, session_id, &change, events).await?;
            }
        }
        AcpFlavor::Zcode => {
            let selection = wire::select_zcode_mode(&options, params.runtime_mode)
                .map_err(ProviderError::Protocol)?;
            if let Some(change) = selection {
                let _ = apply_mode_change(client, session_id, &change, events).await?;
            }
        }
        AcpFlavor::Copilot => {
            // Série ordonnée mode + allow_all ; l'état local `options` est
            // mis à jour avec les réponses configOptions entre les étapes.
            let changes = wire::select_copilot_changes(&options, params.runtime_mode)
                .map_err(ProviderError::Protocol)?;
            for change in &changes {
                // La série est précalculée depuis `options` initial : la
                // réponse éventuelle n'est pas relue entre les étapes.
                let _ = apply_mode_change(client, session_id, change, events).await?;
            }
        }
        _ => {
            if let Some(mode) = wire::select_mode_value(&options, params.runtime_mode) {
                let _ = client
                    .request(
                        wire::SESSION_SET_CONFIG_OPTION,
                        wire::session_set_config_option_params(session_id, "mode", &mode),
                    )
                    .await;
            }
        }
    }
    Ok(())
}
