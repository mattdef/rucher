//! Noms de méthodes et mapping ACP → `ProviderEvent`, isolés du reste du code.

use rucher_protocol::{
    ModelInfo, ModelVariant, PermissionDecision, PlanEntry, PlanEntryStatus, ProviderCommand,
    RuntimeMode, SubagentStatus,
};
use serde_json::{Value, json};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;

use super::AcpFlavor;
use crate::error::ProviderError;
use crate::traits::{ProviderEvent, TurnPart, TurnPrompt};

pub const INITIALIZE: &str = "initialize";
pub const AUTHENTICATE: &str = "authenticate";
pub const SESSION_NEW: &str = "session/new";
pub const SESSION_LOAD: &str = "session/load";
pub const SESSION_RESUME: &str = "session/resume";
pub const SESSION_CLOSE: &str = "session/close";
pub const SESSION_PROMPT: &str = "session/prompt";
pub const SESSION_CANCEL: &str = "session/cancel";
pub const SESSION_SET_CONFIG_OPTION: &str = "session/set_config_option";
pub const SESSION_SET_MODE: &str = "session/set_mode";
pub const SESSION_UPDATE: &str = "session/update";
pub const REQUEST_PERMISSION: &str = "session/request_permission";

/// Paramètres `initialize` ACP ; `subagents_extension` contrôle l'extension
/// non standard `clientCapabilities.subagents` (omise pour les agents stricts).
pub fn initialize_params_with(subagents_extension: bool) -> Value {
    let mut client_capabilities = json!({
        "fs": { "readTextFile": false, "writeTextFile": false },
        "terminal": false
    });
    if subagents_extension {
        client_capabilities["subagents"] = json!({});
    }
    json!({
        "protocolVersion": 1,
        "clientCapabilities": client_capabilities,
        "clientInfo": { "name": "rucher", "version": env!("CARGO_PKG_VERSION") }
    })
}

pub fn authenticate_params(method_id: &str) -> Value {
    authenticate_params_with_meta(method_id, false)
}

/// Paramètres `authenticate` avec `_meta` optionnel (ex. Grok Build exige
/// `_meta: { "headless": true }` pour ses méthodes non interactives).
pub fn authenticate_params_with_meta(method_id: &str, headless: bool) -> Value {
    if headless {
        json!({ "methodId": method_id, "_meta": { "headless": true } })
    } else {
        json!({ "methodId": method_id })
    }
}

pub fn session_new_params(cwd: &str) -> Value {
    json!({ "cwd": cwd, "mcpServers": [] })
}

pub fn session_load_params(session_id: &str, cwd: &str) -> Value {
    json!({ "sessionId": session_id, "cwd": cwd, "mcpServers": [] })
}

pub fn session_resume_params(session_id: &str, cwd: &str) -> Value {
    json!({ "sessionId": session_id, "cwd": cwd, "mcpServers": [] })
}

/// L'agent annonce-t-il `session/load` dans `agentCapabilities.loadSession` ?
pub fn supports_load_session(init: &Value) -> bool {
    init.pointer("/agentCapabilities/loadSession")
        .and_then(Value::as_bool)
        == Some(true)
}

/// L'agent annonce-t-il `sessionCapabilities.resume` ?
pub fn supports_session_resume(init: &Value) -> bool {
    capability_present(init.pointer("/agentCapabilities/sessionCapabilities/resume"))
}

/// L'agent annonce-t-il `sessionCapabilities.close` ?
pub fn supports_session_close(init: &Value) -> bool {
    capability_present(init.pointer("/agentCapabilities/sessionCapabilities/close"))
}

fn capability_present(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Null) | None => false,
        Some(_) => true,
    }
}

/// Identifiants des méthodes d'authentification annoncées dans `authMethods`.
///
/// Si `agent_only` est vrai, exclut les méthodes interactives `type: "terminal"`
/// (non supportées par Rucher sur stdio).
pub fn auth_method_ids(init: &Value, agent_only: bool) -> Vec<String> {
    let Some(methods) = init.get("authMethods").and_then(Value::as_array) else {
        return Vec::new();
    };
    methods
        .iter()
        .filter(|method| {
            if !agent_only {
                return true;
            }
            !matches!(method.get("type").and_then(Value::as_str), Some("terminal"))
        })
        .filter_map(|method| method.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

/// L'agent annonce-t-il le support des images (`promptCapabilities.image`) ?
pub fn supports_images(init: &Value) -> bool {
    init.pointer("/agentCapabilities/promptCapabilities/image")
        .and_then(Value::as_bool)
        == Some(true)
}

pub fn prompt_params(session_id: &str, prompt: &TurnPrompt) -> Result<Value, ProviderError> {
    let mut blocks = Vec::new();
    for part in &prompt.parts {
        match part {
            TurnPart::Text(text) if !text.is_empty() => {
                blocks.push(json!({ "type": "text", "text": text }));
            }
            TurnPart::Text(_) => {}
            TurnPart::Image {
                path, mime_type, ..
            } => {
                let bytes = std::fs::read(path).map_err(|err| {
                    ProviderError::Protocol(format!(
                        "lecture de l'image {} : {err}",
                        path.display()
                    ))
                })?;
                blocks.push(json!({
                    "type": "image",
                    "mimeType": mime_type,
                    "data": BASE64_STANDARD.encode(bytes),
                }));
            }
        }
    }
    Ok(json!({
        "sessionId": session_id,
        "prompt": blocks,
    }))
}

pub fn session_cancel_params(session_id: &str) -> Value {
    json!({ "sessionId": session_id })
}

pub fn session_close_params(session_id: &str) -> Value {
    json!({ "sessionId": session_id })
}

/// Option de configuration ACP ciblée par identifiant ou catégorie.
pub fn config_option<'a>(result: &'a Value, id: &str, category: &str) -> Option<&'a Value> {
    result
        .get("configOptions")
        .and_then(Value::as_array)?
        .iter()
        .find(|option| {
            option.get("id").and_then(Value::as_str) == Some(id)
                || option.get("category").and_then(Value::as_str) == Some(category)
        })
}

/// Option de sélection du modèle (`id = model` ou `category = model`).
pub fn model_option(result: &Value) -> Option<&Value> {
    config_option(result, "model", "model")
}

/// Option de variante / effort (`id = effort`/`thought_level`/`thinking`/
/// `reasoning_effort`/`thought` ou `category = thought_level`).
pub fn effort_option(result: &Value) -> Option<&Value> {
    [
        "effort",
        "thought_level",
        "thinking",
        "reasoning_effort",
        "thought",
    ]
    .into_iter()
    .find_map(|id| config_option(result, id, "thought_level"))
}

pub fn config_option_id(option: &Value) -> Option<&str> {
    option.get("id").and_then(Value::as_str)
}

/// Valeurs d'une option `select` ACP, en aplatissant les groupes éventuels
/// (`{ group, name, options: [...] }`).
pub fn select_options(option: &Value) -> Vec<&Value> {
    let mut entries = Vec::new();
    let Some(options) = option.get("options").and_then(Value::as_array) else {
        return entries;
    };
    for entry in options {
        match entry.get("options").and_then(Value::as_array) {
            Some(grouped) => entries.extend(grouped.iter()),
            None => entries.push(entry),
        }
    }
    entries
}

/// Extrait les modèles de l'option `model` des `configOptions`.
///
/// Les variants ne sont renseignés que pour le modèle courant (les autres
/// nécessitent un `session/set_config_option` sur ce modèle).
pub fn parse_models(result: &Value) -> Vec<ModelInfo> {
    let Some(option) = model_option(result) else {
        return Vec::new();
    };
    let current = option.get("currentValue").and_then(Value::as_str);
    let current_variants = parse_variants(result);
    let values = select_options(option);
    if values.is_empty() {
        // Certains agents (ex. Vibe avec des modèles verrouillés par l'offre)
        // n'exposent aucune option mais annoncent un modèle courant.
        let Some(current) = current.filter(|id| !id.trim().is_empty()) else {
            return Vec::new();
        };
        return vec![ModelInfo {
            id: current.to_owned(),
            name: current.to_owned(),
            description: None,
            variants: current_variants,
            supports_images: false,
        }];
    }
    let mut models = Vec::new();
    for entry in values {
        let Some(id) = entry.get("value").and_then(Value::as_str) else {
            continue;
        };
        let name = entry
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(id);
        let description = entry
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let variants = if Some(id) == current {
            current_variants.clone()
        } else {
            Vec::new()
        };
        if models.iter().any(|existing: &ModelInfo| existing.id == id) {
            continue;
        }
        models.push(ModelInfo {
            id: id.to_owned(),
            name: name.to_owned(),
            description,
            variants,
            supports_images: false,
        });
    }
    models
}

/// Extrait les variants proposés par l'option `effort`/`thought_level`.
///
/// `default` est omis : il correspond à l'absence de variant explicite.
pub fn parse_variants(result: &Value) -> Vec<ModelVariant> {
    let Some(option) = effort_option(result) else {
        return Vec::new();
    };
    let values = select_options(option);
    let mut variants: Vec<ModelVariant> = Vec::new();
    for entry in values {
        let Some(id) = entry.get("value").and_then(Value::as_str) else {
            continue;
        };
        if id.is_empty() || id.eq_ignore_ascii_case("default") {
            continue;
        }
        if variants.iter().any(|existing| existing.id == id) {
            continue;
        }
        let name = entry
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| variant_label(id));
        variants.push(ModelVariant {
            id: id.to_owned(),
            name,
        });
    }
    variants
}

fn variant_label(id: &str) -> String {
    id.split(['_', '-'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn session_set_mode_params(session_id: &str, mode_id: &str) -> Value {
    json!({
        "sessionId": session_id,
        "modeId": mode_id
    })
}

pub fn session_set_config_option_params(session_id: &str, config_id: &str, value: &str) -> Value {
    json!({
        "sessionId": session_id,
        "configId": config_id,
        "value": value
    })
}

/// Choisit le mode ACP (`configOptions` id/category `mode`) adapté au `RuntimeMode`
/// Rucher : `ReadOnly` → `plan`, `Auto`/`FullAccess` → `build`/`code`/`default`.
/// Retourne `None` si aucun mode applicable n'est proposé ou s'il est déjà courant.
pub fn select_mode_value(result: &Value, runtime_mode: RuntimeMode) -> Option<String> {
    let options = result.get("configOptions").and_then(Value::as_array)?;
    let mode_option = options.iter().find(|option| {
        option.get("id").and_then(Value::as_str) == Some("mode")
            || option.get("category").and_then(Value::as_str) == Some("mode")
    })?;
    let current = mode_option
        .get("currentValue")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let values: Vec<&str> = select_options(mode_option)
        .into_iter()
        .filter_map(|option| option.get("value").and_then(Value::as_str))
        .collect();
    let preferred: &[&str] = match runtime_mode {
        RuntimeMode::ReadOnly => &["plan", "read-only", "ask"],
        RuntimeMode::AutoAcceptEdits => &["accept-edits", "build", "code", "default", "auto"],
        RuntimeMode::Auto => &[
            "smart-approve",
            "build",
            "code",
            "default",
            "auto",
            "accept-edits",
        ],
        RuntimeMode::FullAccess => &["auto-approve", "build", "code", "default", "auto"],
    };
    preferred
        .iter()
        .find(|candidate| values.contains(candidate))
        .map(|candidate| (*candidate).to_owned())
        .filter(|mode| mode != current)
}

/// Résultat du choix de mode pour Antigravity (`configOptions` `mode`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeSelection {
    /// `configId` réel de l'option `mode`.
    pub config_id: String,
    /// Valeur à envoyer via `session/set_config_option` (`None` = déjà courante).
    pub value: Option<String>,
    /// Avertissement à remonter à l'utilisateur (ex. repli `auto` → `default`).
    pub warning: Option<String>,
}

/// Choisit le mode ACP d'Antigravity en repli sûr :
/// - `ReadOnly` exige `plan` (erreur explicite sinon, jamais de mode permissif silencieux) ;
/// - `AutoAcceptEdits` → `accept-edits` sinon `default` ;
/// - `Auto` → `auto` sinon `default` (averti : approbations conservées) ;
/// - `FullAccess` → `default` (le bypass passe par `--dangerously-skip-permissions`).
pub fn select_antigravity_mode(
    result: &Value,
    runtime_mode: RuntimeMode,
) -> Result<ModeSelection, String> {
    let mode_option = result
        .get("configOptions")
        .and_then(Value::as_array)
        .and_then(|options| {
            options.iter().find(|option| {
                option.get("id").and_then(Value::as_str) == Some("mode")
                    || option.get("category").and_then(Value::as_str) == Some("mode")
            })
        });
    let Some(mode_option) = mode_option else {
        if runtime_mode == RuntimeMode::ReadOnly {
            return Err(
                "Antigravity: option `mode` absente des configOptions ; impossible de garantir le mode lecture seule (plan)."
                    .to_owned(),
            );
        }
        return Ok(ModeSelection {
            config_id: "mode".to_owned(),
            value: None,
            warning: None,
        });
    };
    let config_id = config_option_id(mode_option).unwrap_or("mode").to_owned();
    let current = mode_option
        .get("currentValue")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let available: Vec<&str> = select_options(mode_option)
        .into_iter()
        .filter_map(|entry| entry.get("value").and_then(Value::as_str))
        .collect();
    let (preferred, fallback, fallback_warning): (&[&str], Option<&str>, Option<&str>) =
        match runtime_mode {
            RuntimeMode::ReadOnly => (&["plan"], None, None),
            RuntimeMode::AutoAcceptEdits => (&["accept-edits"], Some("default"), None),
            RuntimeMode::Auto => (
                &["auto"],
                Some("default"),
                Some(
                    "Antigravity: mode auto indisponible (sandbox terminal OS indisponible ou non proposé pour ce compte) ; repli sur default (approbations demandées).",
                ),
            ),
            RuntimeMode::FullAccess => (&["default"], None, None),
        };
    let chosen = preferred
        .iter()
        .find(|candidate| available.contains(candidate))
        .copied()
        .or_else(|| fallback.filter(|candidate| available.contains(candidate)));
    let Some(chosen) = chosen else {
        if runtime_mode == RuntimeMode::ReadOnly {
            return Err(
                "Antigravity: mode `plan` (lecture seule) non proposé par l'agent.".to_owned(),
            );
        }
        return Ok(ModeSelection {
            config_id,
            value: None,
            warning: None,
        });
    };
    let warning = (chosen != "auto")
        .then_some(fallback_warning)
        .flatten()
        .map(str::to_owned);
    Ok(ModeSelection {
        config_id,
        value: (chosen != current).then(|| chosen.to_owned()),
        warning,
    })
}

/// Choisit le mode ACP de Claude CLI (adaptateur `claude-agent-acp`) en
/// repli sûr. Le mapping générique ([`select_mode_value`]) ne connaît pas
/// les valeurs Claude (`acceptEdits`, `bypassPermissions`) :
/// - `ReadOnly` exige `plan` (erreur explicite sinon, jamais de mode
///   permissif silencieux) ;
/// - `AutoAcceptEdits` → `acceptEdits` sinon `default` ;
/// - `Auto` → `default` (repli `plan` sûr avec avertissement si `default`
///   absent ; `None` si aucun des deux n'est proposé) ;
/// - `FullAccess` → `bypassPermissions` (pas de repli permissif ; le flag
///   process `--dangerously-skip-permissions` reste l'opt-in côté provider).
pub fn select_claude_mode(
    result: &Value,
    runtime_mode: RuntimeMode,
) -> Result<ModeSelection, String> {
    let mode_option = result
        .get("configOptions")
        .and_then(Value::as_array)
        .and_then(|options| {
            options.iter().find(|option| {
                option.get("id").and_then(Value::as_str) == Some("mode")
                    || option.get("category").and_then(Value::as_str) == Some("mode")
            })
        });
    let Some(mode_option) = mode_option else {
        if runtime_mode == RuntimeMode::ReadOnly {
            return Err(
                "Claude CLI: option `mode` absente des configOptions ; impossible de garantir le mode lecture seule (plan)."
                    .to_owned(),
            );
        }
        return Ok(ModeSelection {
            config_id: "mode".to_owned(),
            value: None,
            warning: None,
        });
    };
    let config_id = config_option_id(mode_option).unwrap_or("mode").to_owned();
    let current = mode_option
        .get("currentValue")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let available: Vec<&str> = select_options(mode_option)
        .into_iter()
        .filter_map(|entry| entry.get("value").and_then(Value::as_str))
        .collect();
    let (preferred, fallback, fallback_warning): (&[&str], Option<&str>, Option<&str>) =
        match runtime_mode {
            RuntimeMode::ReadOnly => (&["plan"], None, None),
            RuntimeMode::AutoAcceptEdits => (&["acceptEdits"], Some("default"), None),
            RuntimeMode::Auto => (
                &["default"],
                Some("plan"),
                Some("Claude CLI: mode default indisponible ; repli sûr sur plan (lecture seule)."),
            ),
            RuntimeMode::FullAccess => (&["bypassPermissions"], None, None),
        };
    let chosen = preferred
        .iter()
        .find(|candidate| available.contains(candidate))
        .copied()
        .or_else(|| fallback.filter(|candidate| available.contains(candidate)));
    let Some(chosen) = chosen else {
        if runtime_mode == RuntimeMode::ReadOnly {
            return Err(
                "Claude CLI: mode `plan` (lecture seule) non proposé par l'agent.".to_owned(),
            );
        }
        return Ok(ModeSelection {
            config_id,
            value: None,
            warning: None,
        });
    };
    let warning = if chosen == fallback.unwrap_or("") && chosen != preferred[0] {
        fallback_warning.map(str::to_owned)
    } else {
        None
    };
    Ok(ModeSelection {
        config_id,
        value: (chosen != current).then(|| chosen.to_owned()),
        warning,
    })
}

/// Canal d'application d'un mode ACP : option `mode` des `configOptions`
/// (`session/set_config_option`) ou modes top-level de la réponse
/// (`session/set_mode`). Réutilisable pour tout agent exposant l'un ou
/// l'autre (ex. Muse/Copilot en passe 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModeChannel {
    /// Appliquer via `session/set_config_option` avec ce `configId`.
    ConfigOption { config_id: String },
    /// Appliquer via `session/set_mode`.
    SessionMode,
}

/// Changement de mode calculé : canal, valeur à envoyer (`None` = valeur déjà
/// courante ou aucun candidat applicable) et avertissement éventuel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeChange {
    pub channel: ModeChannel,
    pub value: Option<String>,
    pub warning: Option<String>,
}

/// Surface de modes d'une réponse `session/new`/`session/load`/`session/resume` :
/// préférence aux `configOptions` (`id`/`category == "mode"`), sinon modes
/// top-level (`modes.currentModeId` + `modes.availableModes[].id`).
/// Retourne `(channel, current, disponibles)`.
fn mode_surface(result: &Value) -> Option<(ModeChannel, String, Vec<String>)> {
    if let Some(option) = result
        .get("configOptions")
        .and_then(Value::as_array)
        .and_then(|options| {
            options.iter().find(|option| {
                option.get("id").and_then(Value::as_str) == Some("mode")
                    || option.get("category").and_then(Value::as_str) == Some("mode")
            })
        })
    {
        let config_id = config_option_id(option).unwrap_or("mode").to_owned();
        let current = option
            .get("currentValue")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let available: Vec<String> = select_options(option)
            .into_iter()
            .filter_map(|entry| entry.get("value").and_then(Value::as_str))
            .map(str::to_owned)
            .collect();
        return Some((ModeChannel::ConfigOption { config_id }, current, available));
    }
    let modes = result.get("modes")?;
    let entries = modes.get("availableModes").and_then(Value::as_array)?;
    let current = modes
        .get("currentModeId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let available: Vec<String> = entries
        .iter()
        .filter_map(|entry| entry.get("id").and_then(Value::as_str))
        .map(str::to_owned)
        .collect();
    Some((ModeChannel::SessionMode, current, available))
}

/// Choix générique de mode (configOptions ou top-level) selon des candidats
/// ordonnés : `preferred` d'abord, puis `fallback`. Si `required` est
/// présent, il doit figurer dans `preferred` et son absence (surface absente
/// ou valeur non proposée) est une erreur explicite ; sinon aucun candidat
/// applicable donne `value: None` (surface présente) ou `None` (surface
/// absente). La valeur n'est proposée que si elle diffère de la courante.
struct SelectModeParams<'a> {
    result: &'a Value,
    preferred: &'a [&'a str],
    fallback: &'a [&'a str],
    fallback_warning: Option<&'a str>,
    required: bool,
    missing_surface_error: &'a str,
    missing_value_error: &'a str,
}

fn select_mode_change(params: SelectModeParams<'_>) -> Result<Option<ModeChange>, String> {
    let SelectModeParams {
        result,
        preferred,
        fallback,
        fallback_warning,
        required,
        missing_surface_error,
        missing_value_error,
    } = params;
    let Some((channel, current, available)) = mode_surface(result) else {
        if required {
            return Err(missing_surface_error.to_owned());
        }
        return Ok(None);
    };
    let chosen = preferred
        .iter()
        .find(|candidate| available.iter().any(|value| value == *candidate))
        .copied()
        .or_else(|| {
            fallback
                .iter()
                .find(|candidate| available.iter().any(|value| value == *candidate))
                .copied()
        });
    let Some(chosen) = chosen else {
        if required {
            return Err(missing_value_error.to_owned());
        }
        return Ok(Some(ModeChange {
            channel,
            value: None,
            warning: None,
        }));
    };
    let warning = if !preferred.contains(&chosen) {
        fallback_warning.map(str::to_owned)
    } else {
        None
    };
    Ok(Some(ModeChange {
        channel,
        value: (chosen != current).then(|| chosen.to_owned()),
        warning,
    }))
}

/// Choisit le mode ACP de Grok Build en repli sûr :
/// - `ReadOnly` exige `plan` (erreur explicite si surface de modes absente
///   ou `plan` non proposé — jamais de mode permissif silencieux) ;
/// - `AutoAcceptEdits` → `acceptEdits` sinon `default`/`agent` ;
/// - `Auto` → `default` sinon `ask`/`agent` ;
/// - `FullAccess` → `bypassPermissions` (opt-in process via les args ; pas
///   de repli permissif silencieux si le mode n'est pas proposé).
pub fn select_grok_mode(
    result: &Value,
    runtime_mode: RuntimeMode,
) -> Result<Option<ModeChange>, String> {
    let (preferred, fallback, warning, required): (&[&str], &[&str], Option<&str>, bool) =
        match runtime_mode {
            RuntimeMode::ReadOnly => (&["plan"], &[], None, true),
            RuntimeMode::AutoAcceptEdits => (&["acceptEdits"], &["default", "agent"], None, false),
            RuntimeMode::Auto => (&["default"], &["ask", "agent"], None, false),
            RuntimeMode::FullAccess => (&["bypassPermissions"], &[], None, false),
        };
    select_mode_change(SelectModeParams {
        result,
        preferred,
        fallback,
        fallback_warning: warning,
        required,
        missing_surface_error: "Grok Build: surface de modes absente (ni configOptions.mode ni modes) ; impossible de garantir le mode lecture seule (plan).",
        missing_value_error: "Grok Build: mode `plan` (lecture seule) non proposé par l'agent.",
    })
}

/// Choisit le mode ACP de Kimi Code en repli sûr :
/// - `ReadOnly` exige `plan` (erreur explicite si absent) ;
/// - `AutoAcceptEdits` → `yolo` sinon `default` ;
/// - `Auto` → `default` sinon `plan` (repli sûr avec avertissement) ;
/// - `FullAccess` → `auto` sinon `yolo`.
pub fn select_kimi_mode(
    result: &Value,
    runtime_mode: RuntimeMode,
) -> Result<Option<ModeChange>, String> {
    let (preferred, fallback, warning, required): (&[&str], &[&str], Option<&str>, bool) =
        match runtime_mode {
            RuntimeMode::ReadOnly => (&["plan"], &[], None, true),
            RuntimeMode::AutoAcceptEdits => (&["yolo"], &["default"], None, false),
            RuntimeMode::Auto => (
                &["default"],
                &["plan"],
                Some("Kimi Code: mode default indisponible ; repli sûr sur plan (lecture seule)."),
                false,
            ),
            RuntimeMode::FullAccess => (&["auto"], &["yolo"], None, false),
        };
    select_mode_change(SelectModeParams {
        result,
        preferred,
        fallback,
        fallback_warning: warning,
        required,
        missing_surface_error: "Kimi Code: surface de modes absente (ni configOptions.mode ni modes) ; impossible de garantir le mode lecture seule (plan).",
        missing_value_error: "Kimi Code: mode `plan` (lecture seule) non proposé par l'agent.",
    })
}

/// Choisit le mode ACP de Muse Code (Meta) :
/// - `Auto` → `onRequest` (repli `promptUnmatched`, `askFirst`, `agent`) ;
///   sans surface/valeur de mode, aucun changement (le défaut Muse est
///   déjà `onRequest`/`promptUnmatched`) ;
/// - `FullAccess` → `allowAll` (repli `yolo`) ; **exigé** : erreur explicite
///   si aucune surface/valeur n'est trouvée (ne jamais laisser croire que
///   FullAccess est actif) ;
/// - `ReadOnly`/`AutoAcceptEdits` ne sont pas supportés par Muse (pas de
///   mode lecture seule/plan ni d'édition spécifique) : erreur explicite
///   (le provider ne les expose d'ailleurs pas dans ses capacités).
pub fn select_muse_mode(
    result: &Value,
    runtime_mode: RuntimeMode,
) -> Result<Option<ModeChange>, String> {
    match runtime_mode {
        RuntimeMode::Auto => select_mode_change(SelectModeParams {
            result,
            preferred: &["onRequest"],
            fallback: &["promptUnmatched", "askFirst", "agent"],
            fallback_warning: None,
            required: false,
            missing_surface_error: "",
            missing_value_error: "",
        }),
        RuntimeMode::FullAccess => select_mode_change(SelectModeParams {
            result,
            preferred: &["allowAll"],
            fallback: &["yolo"],
            fallback_warning: None,
            required: true,
            missing_surface_error: "Muse Code: surface de modes absente (ni configOptions.mode ni modes) ; impossible d'activer FullAccess (allowAll).",
            missing_value_error: "Muse Code: mode `allowAll` (FullAccess) non proposé par l'agent.",
        }),
        RuntimeMode::ReadOnly | RuntimeMode::AutoAcceptEdits => Err(format!(
            "Muse Code: mode Rucher {runtime_mode:?} non supporté (Muse n'expose ni lecture seule/plan ni mode édition spécifique ; seuls Auto et FullAccess le sont)."
        )),
    }
}

/// Préfixe des identifiants de modes Copilot (URLs ACP officielles).
const COPILOT_MODE_URL_PREFIX: &str = "https://agentclientprotocol.com/protocol/session-modes#";

/// Choisit la valeur Copilot correspondant à un mode logique (`agent`,
/// `plan`, `autopilot`, `interactive`) : forme URL complète d’abord, puis
/// forme courte. Retourne la valeur wire exacte à envoyer.
fn copilot_mode_value(available: &[String], logical_candidates: &[&str]) -> Option<String> {
    for logical in logical_candidates {
        let url = format!("{COPILOT_MODE_URL_PREFIX}{logical}");
        if available.iter().any(|value| value == &url) {
            return Some(url);
        }
        if available.iter().any(|value| value == logical) {
            return Some((*logical).to_owned());
        }
    }
    None
}

/// Option `allow_all` Copilot (`configOptions`, `on`/`off`) :
/// `(configId, valeur courante)`.
fn copilot_allow_all_option(result: &Value) -> Option<(String, String)> {
    let option = result
        .get("configOptions")
        .and_then(Value::as_array)?
        .iter()
        .find(|option| option.get("id").and_then(Value::as_str) == Some("allow_all"))?;
    Some((
        config_option_id(option).unwrap_or("allow_all").to_owned(),
        option
            .get("currentValue")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    ))
}

/// Série ordonnée de changements Copilot (mode de session + `allow_all`) :
/// - `ReadOnly` → mode `#plan` (exigé) + `allow_all = off` si l'option
///   existe ; `allow_all` éteint **avant** le mode (sûr) ;
/// - `Auto` → mode `#agent` (repli `#interactive`) si une surface existe +
///   `allow_all = off` si l'option existe et n'est pas déjà `off` ;
/// - `FullAccess` → mode `#agent` (repli `#interactive`) si une surface
///   existe + `allow_all = on` (**option requise** : erreur explicite si
///   absente) ; le mode agent est appliqué **avant** d'allumer `allow_all`.
///   `autopilot` n'est jamais utilisé (continuation autonome, pas les
///   permissions). `AutoAcceptEdits` n'est pas exposé par Copilot.
///
/// Seuls les changements effectifs (valeur différente de la courante) sont
/// retournés.
pub fn select_copilot_changes(
    result: &Value,
    runtime_mode: RuntimeMode,
) -> Result<Vec<ModeChange>, String> {
    if runtime_mode == RuntimeMode::AutoAcceptEdits {
        return Err(
            "GitHub Copilot: mode Rucher AutoAcceptEdits non supporté (Copilot n'expose pas de mode édition spécifique)."
                .to_owned(),
        );
    }
    let surface = mode_surface(result);
    let allow_all = copilot_allow_all_option(result);
    let desired_allow_all = match runtime_mode {
        RuntimeMode::FullAccess => "on",
        _ => "off",
    };
    if runtime_mode == RuntimeMode::FullAccess && allow_all.is_none() {
        return Err(
            "GitHub Copilot: option `allow_all` absente des configOptions ; impossible d'activer FullAccess (allow_all = on)."
                .to_owned(),
        );
    }
    let mode_change = {
        let logical: &[&str] = match runtime_mode {
            RuntimeMode::ReadOnly => &["plan"],
            _ => &["agent", "interactive"],
        };
        match &surface {
            None => {
                if runtime_mode == RuntimeMode::ReadOnly {
                    return Err(
                        "GitHub Copilot: surface de modes absente (ni configOptions.mode ni modes) ; impossible de garantir le mode lecture seule (plan)."
                            .to_owned(),
                    );
                }
                None
            }
            Some((channel, current, available)) => match copilot_mode_value(available, logical) {
                None => {
                    if runtime_mode == RuntimeMode::ReadOnly {
                        return Err(
                            "GitHub Copilot: mode `plan` (lecture seule) non proposé par l'agent."
                                .to_owned(),
                        );
                    }
                    None
                }
                Some(chosen) => (chosen != *current).then(|| ModeChange {
                    channel: channel.clone(),
                    value: Some(chosen),
                    warning: None,
                }),
            },
        }
    };
    let allow_all_change = match (&allow_all, desired_allow_all) {
        (Some((config_id, current)), desired) if current != desired => Some(ModeChange {
            channel: ModeChannel::ConfigOption {
                config_id: config_id.clone(),
            },
            value: Some(desired.to_owned()),
            warning: None,
        }),
        _ => None,
    };
    let mut changes = Vec::new();
    if runtime_mode == RuntimeMode::FullAccess {
        // Mode agent d'abord, puis allumer allow_all.
        if let Some(change) = mode_change {
            changes.push(change);
        }
        if let Some(change) = allow_all_change {
            changes.push(change);
        }
    } else {
        // Éteindre allow_all avant (ou avec) le mode : ordre sûr.
        if let Some(change) = allow_all_change {
            changes.push(change);
        }
        if let Some(change) = mode_change {
            changes.push(change);
        }
    }
    Ok(changes)
}

/// Choisit le mode ACP de ZCode (pont `zcode-acp-server`) en repli sûr :
/// - `ReadOnly` exige `plan` (erreur explicite si surface absente ou `plan`
///   non proposé — `plan` restreint écritures/commandes, sans sandbox OS) ;
/// - `AutoAcceptEdits` → `edit` sinon `build` ;
/// - `Auto` → `build` sinon `guarded` ;
/// - `FullAccess` → `yolo` **exigé** (erreur explicite si absent : jamais de
///   repli permissif silencieux, et `auto` — mode interne réservé — n'est
///   jamais choisi).
pub fn select_zcode_mode(
    result: &Value,
    runtime_mode: RuntimeMode,
) -> Result<Option<ModeChange>, String> {
    let (preferred, fallback, required): (&[&str], &[&str], bool) = match runtime_mode {
        RuntimeMode::ReadOnly => (&["plan"], &[], true),
        RuntimeMode::AutoAcceptEdits => (&["edit"], &["build"], false),
        RuntimeMode::Auto => (&["build"], &["guarded"], false),
        RuntimeMode::FullAccess => (&["yolo"], &[], true),
    };
    select_mode_change(SelectModeParams {
        result,
        preferred,
        fallback,
        fallback_warning: None,
        required,
        missing_surface_error: match runtime_mode {
            RuntimeMode::ReadOnly => {
                "Z.ai ZCode: surface de modes absente (ni configOptions.mode ni modes) ; impossible de garantir le mode lecture seule (plan)."
            }
            _ => {
                "Z.ai ZCode: surface de modes absente (ni configOptions.mode ni modes) ; impossible d'activer FullAccess (yolo)."
            }
        },
        missing_value_error: match runtime_mode {
            RuntimeMode::ReadOnly => {
                "Z.ai ZCode: mode `plan` (lecture seule) non proposé par l'agent."
            }
            _ => "Z.ai ZCode: mode `yolo` (FullAccess) non proposé par l'agent.",
        },
    })
}

pub fn extract_session_id(result: &Value) -> Option<String> {
    string_at(result, &["sessionId"]).or_else(|| string_at(result, &["session_id"]))
}

fn string_at(value: &Value, path: &[&str]) -> Option<String> {
    let mut current = value;
    for key in path {
        current = current.get(*key)?;
    }
    current.as_str().map(str::to_owned)
}

/// Traduit une mise à jour ACP en événement(s) provider ; les mises à jour
/// inconnues sont ignorées silencieusement.
///
/// Les particularités propres à un agent (ex. sessions enfants OpenCode) ne
/// s'appliquent qu'au `flavor` correspondant.
pub fn map_session_update(update: &Value, flavor: AcpFlavor) -> Vec<ProviderEvent> {
    let Some(kind) = update.get("sessionUpdate").and_then(Value::as_str) else {
        return Vec::new();
    };
    let child_session = if flavor == AcpFlavor::OpenCode {
        opencode_child_session(update)
    } else {
        None
    };
    // Les chunks texte d'une sous-session OpenCode ne doivent pas être
    // mélangés au message assistant parent.
    if child_session.is_some()
        && matches!(
            kind,
            "agent_message_chunk"
                | "agentMessageChunk"
                | "agent_thought_chunk"
                | "agentThoughtChunk"
        )
    {
        return Vec::new();
    }
    match kind {
        "agent_message_chunk" | "agentMessageChunk" => content_text(update.get("content"))
            .map(ProviderEvent::TextDelta)
            .into_iter()
            .collect(),
        "agent_thought_chunk" | "agentThoughtChunk" => content_text(update.get("content"))
            .map(ProviderEvent::ThinkingDelta)
            .into_iter()
            .collect(),
        "tool_call" | "toolCall" => {
            let id = string_at(update, &["toolCallId"])
                .or_else(|| string_at(update, &["id"]))
                .unwrap_or_default();
            let name = string_at(update, &["kind"])
                .or_else(|| string_at(update, &["title"]))
                .unwrap_or_else(|| "tool".to_owned());
            let summary =
                truncate_summary(&string_at(update, &["title"]).unwrap_or_else(|| id.clone()));
            let mut events = Vec::new();
            if let Some((child_id, child_name)) = child_session {
                events.push(ProviderEvent::SubagentUpdated {
                    id: child_id,
                    name: child_name,
                    status: SubagentStatus::Running,
                    summary: truncate_summary_opt(string_at(update, &["title"])),
                });
            }
            events.push(ProviderEvent::ToolCallStarted { id, name, summary });
            events
        }
        "tool_call_update" | "toolCallUpdate" => {
            let status = update.get("status").and_then(Value::as_str);
            match status {
                Some("completed") | Some("failed") | Some("cancelled") => {
                    let id = string_at(update, &["toolCallId"])
                        .or_else(|| string_at(update, &["id"]))
                        .unwrap_or_default();
                    let summary = truncate_summary(
                        &string_at(update, &["title"])
                            .or_else(|| content_text(update.get("content")))
                            .unwrap_or_else(|| status.unwrap_or_default().to_owned()),
                    );
                    vec![ProviderEvent::ToolCallFinished {
                        id,
                        ok: status == Some("completed"),
                        summary,
                    }]
                }
                _ => Vec::new(),
            }
        }
        "plan" => vec![ProviderEvent::PlanUpdated {
            entries: parse_plan_entries(update),
        }],
        "available_commands_update" | "availableCommandsUpdate" => {
            vec![ProviderEvent::AvailableCommandsUpdated {
                commands: parse_available_commands(update),
            }]
        }
        // "subagent_update" est traité avec état par la boucle d'événements ;
        // "current_mode_update", etc. : ignorés.
        _ => Vec::new(),
    }
}

/// Parse les entrées d'une mise à jour ACP `plan` ; les entrées sans
/// contenu (après trim) sont ignorées.
fn parse_plan_entries(update: &Value) -> Vec<PlanEntry> {
    let Some(entries) = update.get("entries").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut parsed = Vec::new();
    for entry in entries {
        let Some(content) = entry.get("content").and_then(Value::as_str) else {
            continue;
        };
        let content = content.trim();
        if content.is_empty() {
            continue;
        }
        let status = match entry.get("status").and_then(Value::as_str) {
            Some("completed") => PlanEntryStatus::Completed,
            Some("in_progress" | "inProgress") => PlanEntryStatus::InProgress,
            _ => PlanEntryStatus::Pending,
        };
        let priority = entry
            .get("priority")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned);
        parsed.push(PlanEntry {
            content: content.to_owned(),
            status,
            priority,
        });
    }
    parsed
}

/// Parse les commandes d'une mise à jour ACP `available_commands_update` ;
/// les noms vides sont filtrés et les doublons supprimés (premier gagne).
fn parse_available_commands(update: &Value) -> Vec<ProviderCommand> {
    let Some(commands) = update
        .get("availableCommands")
        .or_else(|| update.get("available_commands"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut parsed: Vec<ProviderCommand> = Vec::new();
    for command in commands {
        let Some(name) = command.get("name").and_then(Value::as_str) else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() || parsed.iter().any(|existing| existing.name == name) {
            continue;
        }
        let description = command
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let input_hint = match command.get("input") {
            Some(Value::String(text)) if !text.trim().is_empty() => Some(text.clone()),
            Some(object) => object
                .get("hint")
                .and_then(Value::as_str)
                .filter(|hint| !hint.trim().is_empty())
                .map(str::to_owned),
            _ => None,
        };
        parsed.push(ProviderCommand {
            name: name.to_owned(),
            description,
            input_hint,
        });
    }
    parsed
}

/// Session enfant OpenCode signalée dans `_meta["opencode/child-session"]`.
pub fn opencode_child_session(update: &Value) -> Option<(String, String)> {
    let meta = update
        .get("_meta")?
        .get("opencode/child-session")?
        .as_object()?;
    let id = meta
        .get("id")?
        .as_str()
        .filter(|id| !id.trim().is_empty())?;
    let name = meta
        .get("title")
        .and_then(Value::as_str)
        .filter(|title| !title.trim().is_empty())
        .unwrap_or(id);
    Some((id.to_owned(), name.to_owned()))
}

/// Champs utiles d'une mise à jour ACP `subagent_update` (patch).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentUpdateFields {
    pub id: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub state: Option<String>,
    pub stop_reason: Option<String>,
    pub error: Option<String>,
}

/// Extrait les champs d'une `sessionUpdate: subagent_update`.
pub fn parse_subagent_update(update: &Value) -> Option<SubagentUpdateFields> {
    let id = string_at(update, &["sessionId"]).filter(|id| !id.trim().is_empty())?;
    let title = truncate_summary_opt(
        string_at(update, &["title"]).filter(|title| !title.trim().is_empty()),
    );
    let description = truncate_summary_opt(
        string_at(update, &["description"]).filter(|description| !description.trim().is_empty()),
    );
    let state = string_at(update, &["state", "state"]);
    let stop_reason = string_at(update, &["state", "stopReason"]);
    let error = string_at(update, &["state", "error", "message"]);
    Some(SubagentUpdateFields {
        id,
        title,
        description,
        state,
        stop_reason,
        error,
    })
}

/// Traduit l'état ACP d'un sous-agent en `SubagentStatus` Rucher.
///
/// Sert à la fois les `subagent_update` ACP et les sessions enfants OpenCode ;
/// `previous` est conservé si la mise à jour ne rapporte pas d'état.
pub fn subagent_status_for(
    state: Option<&str>,
    stop_reason: Option<&str>,
    previous: SubagentStatus,
) -> SubagentStatus {
    match state {
        Some("running" | "requires_action") => SubagentStatus::Running,
        Some("idle") => match stop_reason {
            Some("error") => SubagentStatus::Failed,
            Some("cancelled") => SubagentStatus::Cancelled,
            _ => SubagentStatus::Completed,
        },
        Some("unknown") => SubagentStatus::Running,
        _ => previous,
    }
}

/// Longueur maximale (caractères) des résumés d'outils/permissions/
/// sous-agents tronqués à la source (préfixe conservé, frontière UTF-8).
/// Les chunks de texte assistant (`agent_message_chunk`/`agent_thought_chunk`)
/// ne sont PAS tronqués : le flux complet doit rester intact.
const MAX_SUMMARY_CHARS: usize = 1_000;

fn truncate_summary(text: &str) -> String {
    text.chars().take(MAX_SUMMARY_CHARS).collect()
}

fn truncate_summary_opt(text: Option<String>) -> Option<String> {
    text.map(|text| truncate_summary(&text))
}

fn content_text(content: Option<&Value>) -> Option<String> {
    match content? {
        Value::String(text) => Some(text.clone()),
        Value::Object(map) => content_object_text(map),
        Value::Array(blocks) => {
            let parts: Vec<String> = blocks
                .iter()
                .filter_map(|block| content_text(Some(block)))
                .filter(|text| !text.trim().is_empty())
                .collect();
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        _ => None,
    }
}

fn content_object_text(map: &serde_json::Map<String, Value>) -> Option<String> {
    if let Some(text) = map.get("text").and_then(Value::as_str) {
        return Some(text.to_owned());
    }
    if let Some(inner) = map.get("content")
        && let Some(text) = content_text(Some(inner))
    {
        return Some(text);
    }
    // Bloc `diff` ACP (édition de fichier) : résumé lisible à défaut de texte.
    map.get("path")
        .and_then(Value::as_str)
        .filter(|path| !path.trim().is_empty())
        .map(|path| format!("diff: {path}"))
}

/// Extrait (outil, détail lisible) d'une requête `session/request_permission`.
pub fn permission_tool_and_detail(params: &Value) -> (String, String) {
    let tool = string_at(params, &["toolCall", "title"])
        .or_else(|| string_at(params, &["toolCall", "kind"]))
        .unwrap_or_else(|| "tool".to_owned());
    let detail = string_at(params, &["toolCall", "rawInput", "command"])
        .or_else(|| string_at(params, &["toolCall", "rawInput", "commandLine"]))
        .or_else(|| string_at(params, &["toolCall", "rawInput", "CommandLine"]))
        .or_else(|| content_text(params.pointer("/toolCall/content")))
        .or_else(|| string_at(params, &["toolCall", "rawInput", "path"]))
        .or_else(|| string_at(params, &["toolCall", "rawInput", "file_path"]))
        .or_else(|| string_at(params, &["toolCallId"]))
        .unwrap_or_else(|| "permission demandée".to_owned());
    (truncate_summary(&tool), truncate_summary(&detail))
}

/// Construit la réponse JSON-RPC à `session/request_permission` selon la décision.
pub fn permission_response(options: &[Value], decision: PermissionDecision) -> Value {
    let wanted: &[&str] = match decision {
        PermissionDecision::AllowOnce => &["allow_once", "allow_always"],
        PermissionDecision::AllowSession => &["allow_always", "allow_once"],
        PermissionDecision::Deny => &["reject_once", "reject_always"],
    };
    let mut chosen: Option<&str> = None;
    for kind in wanted {
        if let Some(option) = options
            .iter()
            .find(|option| option.get("kind").and_then(Value::as_str) == Some(*kind))
        {
            chosen = option.get("optionId").and_then(Value::as_str);
            if chosen.is_some() {
                break;
            }
        }
    }
    if chosen.is_none() {
        let fallback = match decision {
            PermissionDecision::Deny => options.last(),
            _ => options.first(),
        };
        chosen = fallback
            .and_then(|option| option.get("optionId"))
            .and_then(Value::as_str);
    }
    match chosen {
        Some(option_id) => json!({
            "outcome": { "outcome": "selected", "optionId": option_id }
        }),
        None => json!({ "outcome": { "outcome": "cancelled" } }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_known_updates_and_ignores_unknown() {
        assert_eq!(
            map_session_update(
                &json!({
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "Bonjour" }
                }),
                AcpFlavor::Generic,
            ),
            vec![ProviderEvent::TextDelta("Bonjour".to_owned())]
        );
        assert_eq!(
            map_session_update(
                &json!({
                    "sessionUpdate": "agent_thought_chunk",
                    "content": { "type": "text", "text": "Réfléchit" }
                }),
                AcpFlavor::Generic,
            ),
            vec![ProviderEvent::ThinkingDelta("Réfléchit".to_owned())]
        );
        assert_eq!(
            map_session_update(
                &json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": "call-1",
                    "title": "Lire README",
                    "kind": "read"
                }),
                AcpFlavor::Generic,
            ),
            vec![ProviderEvent::ToolCallStarted {
                id: "call-1".to_owned(),
                name: "read".to_owned(),
                summary: "Lire README".to_owned(),
            }]
        );
        assert_eq!(
            map_session_update(
                &json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "call-1",
                    "status": "completed"
                }),
                AcpFlavor::Generic,
            ),
            vec![ProviderEvent::ToolCallFinished {
                id: "call-1".to_owned(),
                ok: true,
                summary: "completed".to_owned(),
            }]
        );
        assert!(
            map_session_update(
                &json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "call-1",
                    "status": "in_progress"
                }),
                AcpFlavor::Generic,
            )
            .is_empty()
        );
        assert_eq!(
            map_session_update(
                &json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "call-1",
                    "status": "cancelled"
                }),
                AcpFlavor::Generic,
            ),
            vec![ProviderEvent::ToolCallFinished {
                id: "call-1".to_owned(),
                ok: false,
                summary: "cancelled".to_owned(),
            }]
        );
        assert!(
            map_session_update(
                &json!({"sessionUpdate": "futureUpdate"}),
                AcpFlavor::Generic
            )
            .is_empty()
        );
    }

    #[test]
    fn maps_plan_update_statuses_priority_and_empty_content() {
        assert_eq!(
            map_session_update(
                &json!({
                    "sessionUpdate": "plan",
                    "entries": [
                        {"content": "  Première étape  ", "status": "pending"},
                        {"content": "Deuxième", "status": "in_progress", "priority": "high"},
                        {"content": "Troisième", "status": "inProgress"},
                        {"content": "Quatrième", "status": "completed", "priority": "low"},
                        {"content": "Statut inconnu", "status": "whatever"},
                        {"content": "   ", "status": "completed"},
                        {"status": "completed"}
                    ]
                }),
                AcpFlavor::Generic,
            ),
            vec![ProviderEvent::PlanUpdated {
                entries: vec![
                    PlanEntry {
                        content: "Première étape".to_owned(),
                        status: PlanEntryStatus::Pending,
                        priority: None,
                    },
                    PlanEntry {
                        content: "Deuxième".to_owned(),
                        status: PlanEntryStatus::InProgress,
                        priority: Some("high".to_owned()),
                    },
                    PlanEntry {
                        content: "Troisième".to_owned(),
                        status: PlanEntryStatus::InProgress,
                        priority: None,
                    },
                    PlanEntry {
                        content: "Quatrième".to_owned(),
                        status: PlanEntryStatus::Completed,
                        priority: Some("low".to_owned()),
                    },
                    PlanEntry {
                        content: "Statut inconnu".to_owned(),
                        status: PlanEntryStatus::Pending,
                        priority: None,
                    },
                ],
            }]
        );
        // Plan vide : événement émis quand même (pour effacer le plan précédent).
        assert_eq!(
            map_session_update(
                &json!({"sessionUpdate": "plan", "entries": []}),
                AcpFlavor::Generic,
            ),
            vec![ProviderEvent::PlanUpdated {
                entries: Vec::new()
            }]
        );
        assert_eq!(
            map_session_update(&json!({"sessionUpdate": "plan"}), AcpFlavor::Generic,),
            vec![ProviderEvent::PlanUpdated {
                entries: Vec::new()
            }]
        );
    }

    #[test]
    fn maps_available_commands_update_hints_and_dedup() {
        assert_eq!(
            map_session_update(
                &json!({
                    "sessionUpdate": "available_commands_update",
                    "availableCommands": [
                        {"name": "compact", "description": "Résumer", "input": {"hint": "<instructions>"}},
                        {"name": "help", "input": "sujet libre"},
                        {"name": "compact", "description": "doublon ignoré"},
                        {"name": "  ", "description": "sans nom"},
                        {"description": "sans nom non plus"}
                    ]
                }),
                AcpFlavor::Generic,
            ),
            vec![ProviderEvent::AvailableCommandsUpdated {
                commands: vec![
                    ProviderCommand {
                        name: "compact".to_owned(),
                        description: "Résumer".to_owned(),
                        input_hint: Some("<instructions>".to_owned()),
                    },
                    ProviderCommand {
                        name: "help".to_owned(),
                        description: String::new(),
                        input_hint: Some("sujet libre".to_owned()),
                    },
                ],
            }]
        );
        // Variantes camelCase du nom d'update et de la clé snake_case.
        assert_eq!(
            map_session_update(
                &json!({
                    "sessionUpdate": "availableCommandsUpdate",
                    "available_commands": [{"name": "init"}]
                }),
                AcpFlavor::Generic,
            ),
            vec![ProviderEvent::AvailableCommandsUpdated {
                commands: vec![ProviderCommand {
                    name: "init".to_owned(),
                    description: String::new(),
                    input_hint: None,
                }],
            }]
        );
        assert_eq!(
            map_session_update(
                &json!({"sessionUpdate": "available_commands_update", "availableCommands": []}),
                AcpFlavor::Generic,
            ),
            vec![ProviderEvent::AvailableCommandsUpdated {
                commands: Vec::new()
            }]
        );
    }

    #[test]
    fn parses_vibe_thinking_option_by_category() {
        let result = json!({
            "configOptions": [
                {
                    "id": "model",
                    "category": "model",
                    "currentValue": "mistral-large-4-0",
                    "options": [
                        {"value": "mistral-large-4-0", "name": "Mistral Large 4"}
                    ]
                },
                {
                    "id": "thinking",
                    "category": "thought_level",
                    "currentValue": "high",
                    "options": [
                        {"value": "low", "name": "Low"},
                        {"value": "medium", "name": "Medium"},
                        {"value": "high", "name": "High"}
                    ]
                }
            ]
        });
        let models = parse_models(&result);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "mistral-large-4-0");
        assert_eq!(
            models[0]
                .variants
                .iter()
                .map(|variant| variant.id.as_str())
                .collect::<Vec<_>>(),
            vec!["low", "medium", "high"]
        );
        assert_eq!(
            effort_option(&result).and_then(config_option_id),
            Some("thinking")
        );
    }

    #[test]
    fn deepseek_reasoning_effort_and_grouped_models_are_parsed() {
        let result = json!({
            "sessionId": "sess-dsh",
            "configOptions": [
                {
                    "id": "model",
                    "category": "model",
                    "type": "select",
                    "currentValue": "[\"deepseek-official\",\"deepseek-v4-pro\"]",
                    "options": [
                        {"group": "deepseek-official", "name": "DeepSeek Official", "options": [
                            {"value": "[\"deepseek-official\",\"deepseek-v4-pro\"]", "name": "DeepSeek V4 Pro"},
                            {"value": "[\"deepseek-official\",\"deepseek-v4-flash\"]", "name": "DeepSeek V4 Flash"}
                        ]},
                        {"group": "other-provider", "name": "Other", "options": [
                            {"value": "[\"other-provider\",\"model-x\"]", "name": "Model X"}
                        ]}
                    ]
                },
                {
                    "id": "reasoning_effort",
                    "category": "thought_level",
                    "type": "select",
                    "currentValue": "",
                    "options": [
                        {"value": "", "name": "Provider default"},
                        {"value": "low", "name": "Low"},
                        {"value": "high", "name": "High"}
                    ]
                }
            ]
        });
        assert_eq!(
            effort_option(&result).and_then(config_option_id),
            Some("reasoning_effort")
        );
        let models = parse_models(&result);
        assert_eq!(
            models
                .iter()
                .map(|model| model.id.as_str())
                .collect::<Vec<_>>(),
            vec![
                "[\"deepseek-official\",\"deepseek-v4-pro\"]",
                "[\"deepseek-official\",\"deepseek-v4-flash\"]",
                "[\"other-provider\",\"model-x\"]"
            ],
            "les valeurs opaques JSON sont conservées telles quelles"
        );
        assert_eq!(
            models[0]
                .variants
                .iter()
                .map(|variant| variant.id.as_str())
                .collect::<Vec<_>>(),
            vec!["low", "high"],
            "la valeur vide (défaut provider) est ignorée"
        );
        assert!(models[1].variants.is_empty());
        assert_eq!(
            parse_variants(&result)
                .iter()
                .map(|variant| variant.id.as_str())
                .collect::<Vec<_>>(),
            vec!["low", "high"]
        );
        // Aucun mode ACP chez DSH : select_mode_value ne doit rien choisir.
        assert_eq!(select_mode_value(&result, RuntimeMode::Auto), None);
        assert_eq!(select_mode_value(&result, RuntimeMode::ReadOnly), None);
        assert_eq!(select_mode_value(&result, RuntimeMode::FullAccess), None);
    }

    #[test]
    fn selects_mode_from_config_options() {
        let result = json!({
            "sessionId": "s1",
            "configOptions": [{
                "id": "mode",
                "category": "mode",
                "currentValue": "plan",
                "options": [
                    {"name": "Plan", "value": "plan"},
                    {"name": "Build", "value": "build"}
                ]
            }]
        });
        assert_eq!(
            select_mode_value(&result, RuntimeMode::Auto),
            Some("build".to_owned())
        );
        assert_eq!(select_mode_value(&result, RuntimeMode::ReadOnly), None);
        assert!(select_mode_value(&json!({"sessionId": "s1"}), RuntimeMode::Auto).is_none());

        let vibe = json!({
            "sessionId": "s2",
            "configOptions": [{
                "id": "mode",
                "category": "mode",
                "currentValue": "accept-edits",
                "options": [
                    {"value": "ask"},
                    {"value": "accept-edits"},
                    {"value": "smart-approve"},
                    {"value": "auto-approve"}
                ]
            }]
        });
        assert_eq!(
            select_mode_value(&vibe, RuntimeMode::ReadOnly),
            Some("ask".to_owned())
        );
        assert_eq!(
            select_mode_value(&vibe, RuntimeMode::Auto),
            Some("smart-approve".to_owned())
        );
        assert_eq!(
            select_mode_value(&vibe, RuntimeMode::FullAccess),
            Some("auto-approve".to_owned())
        );
        assert_eq!(
            select_mode_value(&vibe, RuntimeMode::AutoAcceptEdits),
            None,
            "accept-edits est déjà le mode courant"
        );
    }

    fn grok_config_result(current: &str, values: &[&str]) -> Value {
        json!({
            "configOptions": [{
                "id": "mode",
                "category": "mode",
                "currentValue": current,
                "options": values.iter().map(|value| json!({"value": value})).collect::<Vec<_>>()
            }]
        })
    }

    #[test]
    fn grok_mode_mapping_uses_config_options_with_fallbacks() {
        let values = ["default", "acceptEdits", "plan", "bypassPermissions"];
        let change = select_grok_mode(
            &grok_config_result("default", &values),
            RuntimeMode::ReadOnly,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            change.channel,
            ModeChannel::ConfigOption {
                config_id: "mode".to_owned()
            }
        );
        assert_eq!(change.value.as_deref(), Some("plan"));

        let change = select_grok_mode(
            &grok_config_result("default", &values),
            RuntimeMode::AutoAcceptEdits,
        )
        .unwrap()
        .unwrap();
        assert_eq!(change.value.as_deref(), Some("acceptEdits"));

        // Repli `agent` si `default` est absent.
        let change = select_grok_mode(
            &grok_config_result("plan", &["plan", "agent"]),
            RuntimeMode::Auto,
        )
        .unwrap()
        .unwrap();
        assert_eq!(change.value.as_deref(), Some("agent"));

        let change = select_grok_mode(
            &grok_config_result("default", &values),
            RuntimeMode::FullAccess,
        )
        .unwrap()
        .unwrap();
        assert_eq!(change.value.as_deref(), Some("bypassPermissions"));

        // Valeur déjà courante : aucun envoi.
        let change = select_grok_mode(&grok_config_result("plan", &values), RuntimeMode::ReadOnly)
            .unwrap()
            .unwrap();
        assert_eq!(change.value, None);
    }

    #[test]
    fn grok_mode_readonly_requires_plan() {
        // `plan` non proposé.
        let err = select_grok_mode(
            &grok_config_result("default", &["default", "acceptEdits"]),
            RuntimeMode::ReadOnly,
        )
        .unwrap_err();
        assert!(err.contains("plan"), "{err}");
        // Surface de modes absente.
        let err = select_grok_mode(&json!({"sessionId": "s1"}), RuntimeMode::ReadOnly).unwrap_err();
        assert!(err.contains("plan"), "{err}");
        // Sans surface et mode non exigeant : rien à appliquer.
        assert_eq!(
            select_grok_mode(&json!({"sessionId": "s1"}), RuntimeMode::Auto).unwrap(),
            None
        );
    }

    #[test]
    fn kimi_mode_mapping_uses_config_options_with_fallbacks() {
        let values = ["default", "plan", "yolo", "auto"];
        let change = select_kimi_mode(
            &grok_config_result("default", &values),
            RuntimeMode::ReadOnly,
        )
        .unwrap()
        .unwrap();
        assert_eq!(change.value.as_deref(), Some("plan"));

        let change = select_kimi_mode(
            &grok_config_result("default", &values),
            RuntimeMode::AutoAcceptEdits,
        )
        .unwrap()
        .unwrap();
        assert_eq!(change.value.as_deref(), Some("yolo"));
        assert!(change.warning.is_none());

        // `yolo` absent : repli `default`.
        let change = select_kimi_mode(
            &grok_config_result("plan", &["plan", "default"]),
            RuntimeMode::AutoAcceptEdits,
        )
        .unwrap()
        .unwrap();
        assert_eq!(change.value.as_deref(), Some("default"));

        // `default` absent en Auto : repli sûr `plan` avec avertissement.
        let change = select_kimi_mode(
            &grok_config_result("yolo", &["yolo", "plan"]),
            RuntimeMode::Auto,
        )
        .unwrap()
        .unwrap();
        assert_eq!(change.value.as_deref(), Some("plan"));
        assert!(
            change
                .warning
                .as_deref()
                .is_some_and(|w| w.contains("plan"))
        );

        let change = select_kimi_mode(
            &grok_config_result("default", &values),
            RuntimeMode::FullAccess,
        )
        .unwrap()
        .unwrap();
        assert_eq!(change.value.as_deref(), Some("auto"));
    }

    #[test]
    fn kimi_and_grok_modes_support_top_level_modes() {
        let kimi_top = json!({
            "modes": {
                "currentModeId": "default",
                "availableModes": [
                    {"id": "default", "name": "Default"},
                    {"id": "plan", "name": "Plan"},
                    {"id": "yolo", "name": "YOLO"},
                    {"id": "auto", "name": "Auto"}
                ]
            }
        });
        let change = select_kimi_mode(&kimi_top, RuntimeMode::AutoAcceptEdits)
            .unwrap()
            .unwrap();
        assert_eq!(change.channel, ModeChannel::SessionMode);
        assert_eq!(change.value.as_deref(), Some("yolo"));
        assert_eq!(
            session_set_mode_params("sess-1", "yolo"),
            json!({"sessionId": "sess-1", "modeId": "yolo"})
        );

        let grok_top = json!({
            "modes": {
                "currentModeId": "default",
                "availableModes": [
                    {"id": "default"},
                    {"id": "plan"},
                    {"id": "acceptEdits"},
                    {"id": "bypassPermissions"}
                ]
            }
        });
        let change = select_grok_mode(&grok_top, RuntimeMode::ReadOnly)
            .unwrap()
            .unwrap();
        assert_eq!(change.channel, ModeChannel::SessionMode);
        assert_eq!(change.value.as_deref(), Some("plan"));

        // Préférence configOptions quand les deux surfaces sont présentes.
        let mut both = kimi_top.clone();
        both["configOptions"] =
            grok_config_result("default", &["default", "plan"])["configOptions"].clone();
        let change = select_kimi_mode(&both, RuntimeMode::ReadOnly)
            .unwrap()
            .unwrap();
        assert!(matches!(change.channel, ModeChannel::ConfigOption { .. }));
        assert_eq!(change.value.as_deref(), Some("plan"));

        // ReadOnly sans `plan` dans la surface top-level : erreur explicite.
        let no_plan = json!({
            "modes": {
                "currentModeId": "default",
                "availableModes": [{"id": "default"}]
            }
        });
        assert!(select_kimi_mode(&no_plan, RuntimeMode::ReadOnly).is_err());
        assert!(select_grok_mode(&no_plan, RuntimeMode::ReadOnly).is_err());
        assert!(select_kimi_mode(&json!({}), RuntimeMode::ReadOnly).is_err());
    }

    fn muse_config_result(current: &str, values: &[&str]) -> Value {
        json!({
            "configOptions": [{
                "id": "mode",
                "category": "mode",
                "currentValue": current,
                "options": values.iter().map(|value| json!({"value": value})).collect::<Vec<_>>()
            }]
        })
    }

    #[test]
    fn muse_mode_mapping_auto_and_full_access() {
        let values = ["promptUnmatched", "onRequest", "allowAll", "denyUnmatched"];
        let change = select_muse_mode(
            &muse_config_result("promptUnmatched", &values),
            RuntimeMode::Auto,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            change.channel,
            ModeChannel::ConfigOption {
                config_id: "mode".to_owned()
            }
        );
        assert_eq!(change.value.as_deref(), Some("onRequest"));

        let change = select_muse_mode(
            &muse_config_result("onRequest", &values),
            RuntimeMode::FullAccess,
        )
        .unwrap()
        .unwrap();
        assert_eq!(change.value.as_deref(), Some("allowAll"));

        // Repli Auto sur promptUnmatched (pas de onRequest proposé).
        let change = select_muse_mode(
            &muse_config_result("denyUnmatched", &["denyUnmatched", "promptUnmatched"]),
            RuntimeMode::Auto,
        )
        .unwrap()
        .unwrap();
        assert_eq!(change.value.as_deref(), Some("promptUnmatched"));

        // Repli FullAccess sur yolo (alias toléré).
        let change = select_muse_mode(
            &muse_config_result("onRequest", &["onRequest", "yolo"]),
            RuntimeMode::FullAccess,
        )
        .unwrap()
        .unwrap();
        assert_eq!(change.value.as_deref(), Some("yolo"));

        // Déjà courant : aucun envoi.
        let change = select_muse_mode(&muse_config_result("onRequest", &values), RuntimeMode::Auto)
            .unwrap()
            .unwrap();
        assert_eq!(change.value, None);
    }

    #[test]
    fn muse_mode_full_access_requires_surface_and_allow_all() {
        // Pas de surface : erreur explicite en FullAccess, silence en Auto.
        assert!(select_muse_mode(&json!({}), RuntimeMode::FullAccess).is_err());
        assert_eq!(
            select_muse_mode(&json!({}), RuntimeMode::Auto).unwrap(),
            None
        );
        // Surface sans allowAll : erreur en FullAccess.
        let err = select_muse_mode(
            &muse_config_result("onRequest", &["onRequest", "denyUnmatched"]),
            RuntimeMode::FullAccess,
        )
        .unwrap_err();
        assert!(err.contains("allowAll"), "{err}");
        // ReadOnly / AutoAcceptEdits : non supportés par Muse.
        assert!(
            select_muse_mode(
                &muse_config_result("onRequest", &["onRequest"]),
                RuntimeMode::ReadOnly
            )
            .is_err()
        );
        assert!(
            select_muse_mode(
                &muse_config_result("onRequest", &["onRequest"]),
                RuntimeMode::AutoAcceptEdits
            )
            .is_err()
        );
    }

    #[test]
    fn muse_mode_supports_top_level_modes() {
        let top = json!({
            "modes": {
                "currentModeId": "promptUnmatched",
                "availableModes": [
                    {"id": "promptUnmatched"},
                    {"id": "onRequest"},
                    {"id": "allowAll"},
                    {"id": "denyUnmatched"}
                ]
            }
        });
        let change = select_muse_mode(&top, RuntimeMode::Auto).unwrap().unwrap();
        assert_eq!(change.channel, ModeChannel::SessionMode);
        assert_eq!(change.value.as_deref(), Some("onRequest"));
        let change = select_muse_mode(&top, RuntimeMode::FullAccess)
            .unwrap()
            .unwrap();
        assert_eq!(change.value.as_deref(), Some("allowAll"));
    }

    const COPILOT_AGENT_URL: &str = "https://agentclientprotocol.com/protocol/session-modes#agent";
    const COPILOT_PLAN_URL: &str = "https://agentclientprotocol.com/protocol/session-modes#plan";
    const COPILOT_AUTOPILOT_URL: &str =
        "https://agentclientprotocol.com/protocol/session-modes#autopilot";

    fn copilot_result(mode_current: &str, mode_values: &[&str], allow_all: Option<&str>) -> Value {
        let mut options = vec![json!({
            "id": "mode",
            "category": "mode",
            "currentValue": mode_current,
            "options": mode_values.iter().map(|value| json!({"value": value})).collect::<Vec<_>>()
        })];
        if let Some(value) = allow_all {
            options.push(json!({
                "id": "allow_all",
                "category": "permissions",
                "currentValue": value,
                "options": [{"value": "on"}, {"value": "off"}]
            }));
        }
        json!({"configOptions": options})
    }

    fn change_values(changes: &[ModeChange]) -> Vec<(String, String)> {
        changes
            .iter()
            .map(|change| {
                let channel = match &change.channel {
                    ModeChannel::ConfigOption { config_id } => config_id.clone(),
                    ModeChannel::SessionMode => "session/set_mode".to_owned(),
                };
                (channel, change.value.clone().unwrap_or_default())
            })
            .collect()
    }

    #[test]
    fn copilot_changes_readonly_requires_plan_and_disables_allow_all_first() {
        let result = copilot_result(
            COPILOT_AGENT_URL,
            &[COPILOT_AGENT_URL, COPILOT_PLAN_URL, COPILOT_AUTOPILOT_URL],
            Some("on"),
        );
        let changes = select_copilot_changes(&result, RuntimeMode::ReadOnly).unwrap();
        assert_eq!(
            change_values(&changes),
            vec![
                ("allow_all".to_owned(), "off".to_owned()),
                ("mode".to_owned(), COPILOT_PLAN_URL.to_owned()),
            ],
            "allow_all éteint avant le mode plan"
        );

        // allow_all déjà off : seul le mode change.
        let result = copilot_result(
            COPILOT_AGENT_URL,
            &[COPILOT_AGENT_URL, COPILOT_PLAN_URL],
            Some("off"),
        );
        let changes = select_copilot_changes(&result, RuntimeMode::ReadOnly).unwrap();
        assert_eq!(
            change_values(&changes),
            vec![("mode".to_owned(), COPILOT_PLAN_URL.to_owned())]
        );

        // plan absent : erreur explicite.
        let result = copilot_result(COPILOT_AGENT_URL, &[COPILOT_AGENT_URL], Some("off"));
        assert!(select_copilot_changes(&result, RuntimeMode::ReadOnly).is_err());
        // Surface absente : erreur explicite.
        assert!(select_copilot_changes(&json!({}), RuntimeMode::ReadOnly).is_err());
    }

    #[test]
    fn copilot_changes_auto_agent_with_allow_all_off() {
        // État plan + allow_all on -> allow_all off (d'abord) + mode agent.
        let result = copilot_result(
            COPILOT_PLAN_URL,
            &[COPILOT_AGENT_URL, COPILOT_PLAN_URL],
            Some("on"),
        );
        let changes = select_copilot_changes(&result, RuntimeMode::Auto).unwrap();
        assert_eq!(
            change_values(&changes),
            vec![
                ("allow_all".to_owned(), "off".to_owned()),
                ("mode".to_owned(), COPILOT_AGENT_URL.to_owned()),
            ]
        );

        // Déjà agent + allow_all off : rien.
        let result = copilot_result(
            COPILOT_AGENT_URL,
            &[COPILOT_AGENT_URL, COPILOT_PLAN_URL],
            Some("off"),
        );
        assert!(
            select_copilot_changes(&result, RuntimeMode::Auto)
                .unwrap()
                .is_empty()
        );

        // Formes courtes tolérées ; pas de surface : défaut laissé (mais allow_all off appliqué).
        let result = json!({
            "configOptions": [{
                "id": "allow_all",
                "category": "permissions",
                "currentValue": "on",
                "options": [{"value": "on"}, {"value": "off"}]
            }]
        });
        let changes = select_copilot_changes(&result, RuntimeMode::Auto).unwrap();
        assert_eq!(
            change_values(&changes),
            vec![("allow_all".to_owned(), "off".to_owned())]
        );
        let short = copilot_result("plan", &["plan", "agent"], None);
        let changes = select_copilot_changes(&short, RuntimeMode::Auto).unwrap();
        assert_eq!(
            change_values(&changes),
            vec![("mode".to_owned(), "agent".to_owned())]
        );
    }

    #[test]
    fn copilot_changes_full_access_requires_allow_all() {
        // Mode agent d'abord, puis allow_all on.
        let result = copilot_result(
            COPILOT_PLAN_URL,
            &[COPILOT_AGENT_URL, COPILOT_PLAN_URL],
            Some("off"),
        );
        let changes = select_copilot_changes(&result, RuntimeMode::FullAccess).unwrap();
        assert_eq!(
            change_values(&changes),
            vec![
                ("mode".to_owned(), COPILOT_AGENT_URL.to_owned()),
                ("allow_all".to_owned(), "on".to_owned()),
            ]
        );

        // allow_all absent : erreur explicite (jamais prétendre FullAccess).
        let result = copilot_result(COPILOT_AGENT_URL, &[COPILOT_AGENT_URL], None);
        let err = select_copilot_changes(&result, RuntimeMode::FullAccess).unwrap_err();
        assert!(err.contains("allow_all"), "{err}");

        // Déjà agent + allow_all on : rien.
        let result = copilot_result(COPILOT_AGENT_URL, &[COPILOT_AGENT_URL], Some("on"));
        assert!(
            select_copilot_changes(&result, RuntimeMode::FullAccess)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn copilot_changes_support_top_level_modes() {
        let result = json!({
            "configOptions": [{
                "id": "allow_all",
                "category": "permissions",
                "currentValue": "on",
                "options": [{"value": "on"}, {"value": "off"}]
            }],
            "modes": {
                "currentModeId": COPILOT_PLAN_URL,
                "availableModes": [
                    {"id": COPILOT_AGENT_URL},
                    {"id": COPILOT_PLAN_URL},
                    {"id": COPILOT_AUTOPILOT_URL}
                ]
            }
        });
        let changes = select_copilot_changes(&result, RuntimeMode::Auto).unwrap();
        assert_eq!(
            change_values(&changes),
            vec![
                ("allow_all".to_owned(), "off".to_owned()),
                ("session/set_mode".to_owned(), COPILOT_AGENT_URL.to_owned()),
            ]
        );
        assert_eq!(changes[1].channel, ModeChannel::SessionMode);
        // autopilot n'est jamais choisi, même présent.
        let changes = select_copilot_changes(&result, RuntimeMode::FullAccess).unwrap();
        assert!(
            change_values(&changes)
                .iter()
                .all(|(_, value)| value != COPILOT_AUTOPILOT_URL)
        );
    }

    fn zcode_config_result(current: &str, values: &[&str]) -> Value {
        json!({
            "configOptions": [{
                "id": "mode",
                "category": "mode",
                "currentValue": current,
                "options": values.iter().map(|value| json!({"value": value})).collect::<Vec<_>>()
            }]
        })
    }

    #[test]
    fn zcode_mode_mapping_covers_all_runtime_modes() {
        let values = ["plan", "build", "edit", "guarded", "yolo", "auto"];
        let change = select_zcode_mode(
            &zcode_config_result("build", &values),
            RuntimeMode::ReadOnly,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            change.channel,
            ModeChannel::ConfigOption {
                config_id: "mode".to_owned()
            }
        );
        assert_eq!(change.value.as_deref(), Some("plan"));

        let change = select_zcode_mode(
            &zcode_config_result("build", &values),
            RuntimeMode::AutoAcceptEdits,
        )
        .unwrap()
        .unwrap();
        assert_eq!(change.value.as_deref(), Some("edit"));

        // edit absent : repli build (déjà courant ici -> aucun envoi).
        let change = select_zcode_mode(
            &zcode_config_result("build", &["plan", "build"]),
            RuntimeMode::AutoAcceptEdits,
        )
        .unwrap()
        .unwrap();
        assert_eq!(change.value, None);

        let change = select_zcode_mode(&zcode_config_result("plan", &values), RuntimeMode::Auto)
            .unwrap()
            .unwrap();
        assert_eq!(change.value.as_deref(), Some("build"));

        // build absent : repli guarded.
        let change = select_zcode_mode(
            &zcode_config_result("plan", &["plan", "guarded"]),
            RuntimeMode::Auto,
        )
        .unwrap()
        .unwrap();
        assert_eq!(change.value.as_deref(), Some("guarded"));

        let change = select_zcode_mode(
            &zcode_config_result("build", &values),
            RuntimeMode::FullAccess,
        )
        .unwrap()
        .unwrap();
        assert_eq!(change.value.as_deref(), Some("yolo"));
    }

    #[test]
    fn zcode_mode_requires_plan_and_yolo_and_never_picks_auto() {
        // plan absent / surface absente en ReadOnly : erreur explicite.
        assert!(
            select_zcode_mode(
                &zcode_config_result("build", &["build"]),
                RuntimeMode::ReadOnly
            )
            .is_err()
        );
        assert!(select_zcode_mode(&json!({}), RuntimeMode::ReadOnly).is_err());
        // yolo absent en FullAccess : erreur explicite, même si `auto`
        // (mode interne réservé) est proposé.
        let err = select_zcode_mode(
            &zcode_config_result("build", &["build", "auto"]),
            RuntimeMode::FullAccess,
        )
        .unwrap_err();
        assert!(err.contains("yolo"), "{err}");
        assert!(select_zcode_mode(&json!({}), RuntimeMode::FullAccess).is_err());
        // Sans surface et mode non exigeant : rien à appliquer.
        assert_eq!(
            select_zcode_mode(&json!({}), RuntimeMode::Auto).unwrap(),
            None
        );
        // `auto` seul proposé en Auto : aucun changement (jamais choisi).
        let change = select_zcode_mode(&zcode_config_result("auto", &["auto"]), RuntimeMode::Auto)
            .unwrap()
            .unwrap();
        assert_eq!(change.value, None);
    }

    #[test]
    fn zcode_mode_supports_top_level_modes() {
        let top = json!({
            "modes": {
                "currentModeId": "build",
                "availableModes": [
                    {"id": "plan"},
                    {"id": "build"},
                    {"id": "edit"},
                    {"id": "guarded"},
                    {"id": "yolo"}
                ]
            }
        });
        let change = select_zcode_mode(&top, RuntimeMode::AutoAcceptEdits)
            .unwrap()
            .unwrap();
        assert_eq!(change.channel, ModeChannel::SessionMode);
        assert_eq!(change.value.as_deref(), Some("edit"));
        let change = select_zcode_mode(&top, RuntimeMode::ReadOnly)
            .unwrap()
            .unwrap();
        assert_eq!(change.value.as_deref(), Some("plan"));
        // Préférence configOptions quand les deux surfaces sont présentes.
        let mut both = top.clone();
        both["configOptions"] =
            zcode_config_result("build", &["build", "yolo"])["configOptions"].clone();
        let change = select_zcode_mode(&both, RuntimeMode::FullAccess)
            .unwrap()
            .unwrap();
        assert!(matches!(change.channel, ModeChannel::ConfigOption { .. }));
    }

    #[test]
    fn zcode_thought_option_is_an_effort_option() {
        let result = json!({
            "configOptions": [
                {
                    "id": "model",
                    "category": "model",
                    "currentValue": "zai\\GLM-5",
                    "options": [{"value": "zai\\GLM-5", "name": "GLM-5"}]
                },
                {
                    "id": "thought",
                    "category": "thought_level",
                    "currentValue": "high",
                    "options": [
                        {"value": "low"},
                        {"value": "high"}
                    ]
                }
            ]
        });
        assert_eq!(
            effort_option(&result).and_then(config_option_id),
            Some("thought")
        );
        assert_eq!(
            parse_variants(&result)
                .iter()
                .map(|variant| variant.id.as_str())
                .collect::<Vec<_>>(),
            vec!["low", "high"]
        );
        // Valeur de modèle opaque providerId\modelId conservée telle quelle.
        let models = parse_models(&result);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "zai\\GLM-5");
    }

    #[test]
    fn permission_response_selects_matching_option() {
        let options = vec![
            json!({"optionId": "allow-once", "name": "Une fois", "kind": "allow_once"}),
            json!({"optionId": "allow-always", "name": "Toujours", "kind": "allow_always"}),
            json!({"optionId": "reject-once", "name": "Refuser", "kind": "reject_once"}),
        ];
        assert_eq!(
            permission_response(&options, PermissionDecision::AllowOnce)["outcome"]["optionId"],
            "allow-once"
        );
        assert_eq!(
            permission_response(&options, PermissionDecision::AllowSession)["outcome"]["optionId"],
            "allow-always"
        );
        assert_eq!(
            permission_response(&options, PermissionDecision::Deny)["outcome"]["optionId"],
            "reject-once"
        );
        assert_eq!(
            permission_response(&[], PermissionDecision::AllowOnce)["outcome"]["outcome"],
            "cancelled"
        );
    }

    #[test]
    fn parses_current_model_when_options_are_empty() {
        let result = json!({
            "configOptions": [
                {
                    "id": "model",
                    "category": "model",
                    "currentValue": "mistral-5-0-nano",
                    "options": []
                },
                {
                    "id": "thinking",
                    "category": "thought_level",
                    "currentValue": "high",
                    "options": [
                        {"value": "low", "name": "Low"},
                        {"value": "high", "name": "High"}
                    ]
                }
            ]
        });
        let models = parse_models(&result);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "mistral-5-0-nano");
        assert_eq!(
            models[0]
                .variants
                .iter()
                .map(|variant| variant.id.as_str())
                .collect::<Vec<_>>(),
            vec!["low", "high"]
        );
    }

    #[test]
    fn parses_subagent_update_and_maps_status() {
        let fields = parse_subagent_update(&json!({
            "sessionUpdate": "subagent_update",
            "sessionId": "child-1",
            "title": "Explorateur",
            "description": "Explore le dépôt",
            "state": {"state": "running"}
        }))
        .expect("champs subagent");
        assert_eq!(fields.id, "child-1");
        assert_eq!(fields.title.as_deref(), Some("Explorateur"));
        assert_eq!(fields.description.as_deref(), Some("Explore le dépôt"));
        assert_eq!(
            subagent_status_for(fields.state.as_deref(), None, SubagentStatus::Running),
            SubagentStatus::Running
        );
        assert_eq!(
            subagent_status_for(Some("idle"), Some("error"), SubagentStatus::Running),
            SubagentStatus::Failed
        );
        assert_eq!(
            subagent_status_for(Some("idle"), Some("cancelled"), SubagentStatus::Running),
            SubagentStatus::Cancelled
        );
        assert_eq!(
            subagent_status_for(Some("idle"), None, SubagentStatus::Running),
            SubagentStatus::Completed
        );
        let patch = parse_subagent_update(&json!({
            "sessionUpdate": "subagent_update",
            "sessionId": "child-1"
        }))
        .expect("patch sans titre");
        assert!(patch.title.is_none());
        assert_eq!(
            subagent_status_for(patch.state.as_deref(), None, SubagentStatus::Completed),
            SubagentStatus::Completed
        );
    }

    #[test]
    fn maps_opencode_child_session_meta_to_subagent_and_tool() {
        let update = json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "ses_child:call_1",
            "title": "Explore the codebase: src/app.ts",
            "kind": "read",
            "_meta": {
                "opencode/child-session": {
                    "id": "ses_child",
                    "parentID": "ses_parent",
                    "depth": 1,
                    "title": "Explore the codebase"
                }
            }
        });
        assert_eq!(
            opencode_child_session(&update),
            Some(("ses_child".to_owned(), "Explore the codebase".to_owned()))
        );
        let events = map_session_update(&update, AcpFlavor::OpenCode);
        assert_eq!(
            events,
            vec![
                ProviderEvent::SubagentUpdated {
                    id: "ses_child".to_owned(),
                    name: "Explore the codebase".to_owned(),
                    status: SubagentStatus::Running,
                    summary: Some("Explore the codebase: src/app.ts".to_owned()),
                },
                ProviderEvent::ToolCallStarted {
                    id: "ses_child:call_1".to_owned(),
                    name: "read".to_owned(),
                    summary: "Explore the codebase: src/app.ts".to_owned(),
                },
            ]
        );
        assert!(
            map_session_update(
                &json!({
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "texte enfant"},
                    "_meta": {
                        "opencode/child-session": {"id": "ses_child", "parentID": "ses_parent"}
                    }
                }),
                AcpFlavor::OpenCode,
            )
            .is_empty(),
            "le texte d'une sous-session ne doit pas polluer le parent"
        );
        // Un autre provider ACP ne doit pas interpréter la métadonnée OpenCode.
        assert!(
            map_session_update(
                &json!({
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "texte"},
                    "_meta": {
                        "opencode/child-session": {"id": "ses_child", "parentID": "ses_parent"}
                    }
                }),
                AcpFlavor::Antigravity,
            )
            .contains(&ProviderEvent::TextDelta("texte".to_owned()))
        );
    }

    #[test]
    fn antigravity_thought_level_id_and_grouped_options_are_supported() {
        let result = json!({
            "configOptions": [
                {
                    "id": "model",
                    "category": "model",
                    "currentValue": "m-b",
                    "options": [
                        {"group": "gemini", "name": "Gemini", "options": [
                            {"value": "m-a", "name": "Modèle A"},
                            {"value": "m-b", "name": "Modèle B"}
                        ]},
                        {"value": "m-c", "name": "Modèle C"}
                    ]
                },
                {
                    "id": "thought_level",
                    "currentValue": "Low",
                    "options": [
                        {"value": "None", "name": "None"},
                        {"value": "Low", "name": "Low"},
                        {"value": "High", "name": "High"}
                    ]
                }
            ]
        });
        assert_eq!(
            effort_option(&result).and_then(config_option_id),
            Some("thought_level")
        );
        let models = parse_models(&result);
        assert_eq!(
            models
                .iter()
                .map(|model| model.id.as_str())
                .collect::<Vec<_>>(),
            vec!["m-a", "m-b", "m-c"]
        );
        assert!(models[0].variants.is_empty());
        assert_eq!(
            models[1]
                .variants
                .iter()
                .map(|variant| variant.id.as_str())
                .collect::<Vec<_>>(),
            vec!["None", "Low", "High"]
        );
    }

    #[test]
    fn antigravity_mode_selection_uses_safe_fallback() {
        let full = json!({
            "configOptions": [{
                "id": "mode",
                "category": "mode",
                "currentValue": "default",
                "options": [
                    {"value": "default", "name": "Default"},
                    {"value": "accept-edits", "name": "Accept edits"},
                    {"value": "auto", "name": "Auto"},
                    {"value": "plan", "name": "Plan"}
                ]
            }]
        });
        assert_eq!(
            select_antigravity_mode(&full, RuntimeMode::ReadOnly).unwrap(),
            ModeSelection {
                config_id: "mode".to_owned(),
                value: Some("plan".to_owned()),
                warning: None,
            }
        );
        assert_eq!(
            select_antigravity_mode(&full, RuntimeMode::AutoAcceptEdits).unwrap(),
            ModeSelection {
                config_id: "mode".to_owned(),
                value: Some("accept-edits".to_owned()),
                warning: None,
            }
        );
        assert_eq!(
            select_antigravity_mode(&full, RuntimeMode::Auto).unwrap(),
            ModeSelection {
                config_id: "mode".to_owned(),
                value: Some("auto".to_owned()),
                warning: None,
            }
        );

        // Sandbox indisponible : `auto` absent → repli `default` avec avertissement.
        let no_auto = json!({
            "configOptions": [{
                "id": "agent_mode",
                "category": "mode",
                "currentValue": "plan",
                "options": [
                    {"group": "base", "options": [
                        {"value": "default", "name": "Default"},
                        {"value": "accept-edits", "name": "Accept edits"},
                        {"value": "plan", "name": "Plan"}
                    ]}
                ]
            }]
        });
        let selection = select_antigravity_mode(&no_auto, RuntimeMode::Auto).unwrap();
        assert_eq!(selection.config_id, "agent_mode");
        assert_eq!(selection.value.as_deref(), Some("default"));
        assert!(selection.warning.is_some());

        // Déjà en `default` : pas de set_config_option mais l'avertissement reste.
        let already_default = json!({
            "configOptions": [{
                "id": "mode",
                "category": "mode",
                "currentValue": "default",
                "options": [{"value": "default"}, {"value": "plan"}]
            }]
        });
        let selection = select_antigravity_mode(&already_default, RuntimeMode::Auto).unwrap();
        assert_eq!(selection.value, None);
        assert!(selection.warning.is_some());

        // ReadOnly sans `plan` : erreur explicite, jamais de repli permissif.
        let no_plan = json!({
            "configOptions": [{
                "id": "mode",
                "category": "mode",
                "currentValue": "default",
                "options": [{"value": "default"}, {"value": "auto"}]
            }]
        });
        assert!(select_antigravity_mode(&no_plan, RuntimeMode::ReadOnly).is_err());
        assert!(select_antigravity_mode(&json!({}), RuntimeMode::ReadOnly).is_err());

        // FullAccess : le bypass passe par les args, on s'assure juste de quitter `plan`.
        assert_eq!(
            select_antigravity_mode(&full, RuntimeMode::FullAccess)
                .unwrap()
                .value,
            None,
            "default est déjà courant"
        );
    }

    #[test]
    fn claude_mode_selection_uses_claude_values_and_safe_fallbacks() {
        let full = json!({
            "configOptions": [{
                "id": "mode",
                "category": "mode",
                "currentValue": "default",
                "options": [
                    {"value": "default", "name": "Default"},
                    {"value": "acceptEdits", "name": "Accept edits"},
                    {"value": "bypassPermissions", "name": "Bypass permissions"},
                    {"value": "plan", "name": "Plan"}
                ]
            }]
        });
        assert_eq!(
            select_claude_mode(&full, RuntimeMode::ReadOnly).unwrap(),
            ModeSelection {
                config_id: "mode".to_owned(),
                value: Some("plan".to_owned()),
                warning: None,
            }
        );
        assert_eq!(
            select_claude_mode(&full, RuntimeMode::AutoAcceptEdits).unwrap(),
            ModeSelection {
                config_id: "mode".to_owned(),
                value: Some("acceptEdits".to_owned()),
                warning: None,
            }
        );
        // `default` déjà courant : pas de set_config_option.
        assert_eq!(
            select_claude_mode(&full, RuntimeMode::Auto).unwrap(),
            ModeSelection {
                config_id: "mode".to_owned(),
                value: None,
                warning: None,
            }
        );
        assert_eq!(
            select_claude_mode(&full, RuntimeMode::FullAccess).unwrap(),
            ModeSelection {
                config_id: "mode".to_owned(),
                value: Some("bypassPermissions".to_owned()),
                warning: None,
            }
        );

        // AutoAcceptEdits sans `acceptEdits` : repli `default`.
        let no_accept = json!({
            "configOptions": [{
                "id": "agent_mode",
                "category": "mode",
                "currentValue": "plan",
                "options": [
                    {"group": "base", "options": [
                        {"value": "default", "name": "Default"},
                        {"value": "plan", "name": "Plan"}
                    ]}
                ]
            }]
        });
        let selection = select_claude_mode(&no_accept, RuntimeMode::AutoAcceptEdits).unwrap();
        assert_eq!(selection.config_id, "agent_mode");
        assert_eq!(selection.value.as_deref(), Some("default"));

        // Auto sans `default` : repli sûr `plan` avec avertissement.
        let no_default = json!({
            "configOptions": [{
                "id": "mode",
                "category": "mode",
                "currentValue": "acceptEdits",
                "options": [{"value": "acceptEdits"}, {"value": "plan"}]
            }]
        });
        let selection = select_claude_mode(&no_default, RuntimeMode::Auto).unwrap();
        assert_eq!(selection.value.as_deref(), Some("plan"));
        assert!(selection.warning.is_some());

        // Auto sans `default` ni `plan` : aucun mode appliqué (None), pas d'erreur.
        let neither = json!({
            "configOptions": [{
                "id": "mode",
                "category": "mode",
                "currentValue": "acceptEdits",
                "options": [{"value": "acceptEdits"}]
            }]
        });
        assert_eq!(
            select_claude_mode(&neither, RuntimeMode::Auto)
                .unwrap()
                .value,
            None
        );
        // FullAccess sans `bypassPermissions` : pas de repli permissif.
        assert_eq!(
            select_claude_mode(&neither, RuntimeMode::FullAccess)
                .unwrap()
                .value,
            None
        );

        // ReadOnly : `plan` exigé, erreur explicite si option ou `plan` absent.
        let no_plan = json!({
            "configOptions": [{
                "id": "mode",
                "category": "mode",
                "currentValue": "default",
                "options": [{"value": "default"}, {"value": "acceptEdits"}]
            }]
        });
        let err = select_claude_mode(&no_plan, RuntimeMode::ReadOnly).unwrap_err();
        assert!(err.contains("plan"), "{err}");
        assert!(select_claude_mode(&json!({}), RuntimeMode::ReadOnly).is_err());
        // Hors ReadOnly, une option `mode` absente n'est pas une erreur.
        assert_eq!(
            select_claude_mode(&json!({}), RuntimeMode::Auto).unwrap(),
            ModeSelection {
                config_id: "mode".to_owned(),
                value: None,
                warning: None,
            }
        );
    }

    #[test]
    fn parses_capabilities_and_auth_methods() {
        let init = json!({
            "protocolVersion": 1,
            "agentCapabilities": {
                "loadSession": true,
                "sessionCapabilities": {"resume": {}, "fork": {}, "close": null}
            },
            "authMethods": [
                {"id": "oauth-personal", "name": "Continue with Google"},
                {"id": "gemini-api-key", "name": "Gemini API key"},
                {"id": "terminal-login", "name": "Log in from the terminal", "type": "terminal"}
            ]
        });
        assert!(supports_load_session(&init));
        assert!(supports_session_resume(&init));
        assert!(!supports_session_close(&init));
        assert_eq!(
            auth_method_ids(&init, true),
            vec!["oauth-personal".to_owned(), "gemini-api-key".to_owned()]
        );
        assert_eq!(auth_method_ids(&init, false).len(), 3);
        assert!(!supports_load_session(&json!({"protocolVersion": 1})));
        assert!(!supports_session_resume(
            &json!({"agentCapabilities": {"loadSession": true}})
        ));
    }

    #[test]
    fn content_arrays_diffs_and_permission_raw_inputs_are_parsed() {
        assert_eq!(
            content_text(Some(&json!([
                {"type": "content", "content": {"type": "text", "text": "ligne 1"}},
                {"type": "diff", "path": "src/main.rs"},
                {"type": "content", "content": {"type": "text", "text": "ligne 2"}}
            ]))),
            Some("ligne 1\ndiff: src/main.rs\nligne 2".to_owned())
        );
        let (tool, detail) = permission_tool_and_detail(&json!({
            "toolCall": {
                "toolCallId": "call-9",
                "title": "Run command",
                "rawInput": {"CommandLine": "dir"}
            }
        }));
        assert_eq!(tool, "Run command");
        assert_eq!(detail, "dir");
        let (_, detail) = permission_tool_and_detail(&json!({
            "toolCall": {
                "title": "Edit file",
                "content": [{"type": "diff", "path": "README.md"}]
            }
        }));
        assert_eq!(detail, "diff: README.md");
    }

    #[test]
    fn tool_summaries_and_permission_detail_are_truncated_but_text_deltas_are_intact() {
        // Titre d'outil > 1000 caractères (multibyte) : préfixe de
        // 1000 caractères conservé, coupure propre sur frontière UTF-8.
        let long_title = "é".repeat(1_500);
        let events = map_session_update(
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "call-long",
                "title": long_title,
                "kind": "read"
            }),
            AcpFlavor::Generic,
        );
        assert_eq!(
            events,
            vec![ProviderEvent::ToolCallStarted {
                id: "call-long".to_owned(),
                name: "read".to_owned(),
                summary: "é".repeat(1_000),
            }]
        );

        // Finition sans titre : le fallback `content` est tronqué aussi.
        let long_content = "x".repeat(1_500);
        let events = map_session_update(
            &json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "call-long",
                "status": "completed",
                "content": long_content
            }),
            AcpFlavor::Generic,
        );
        assert_eq!(
            events,
            vec![ProviderEvent::ToolCallFinished {
                id: "call-long".to_owned(),
                ok: true,
                summary: "x".repeat(1_000),
            }]
        );

        // Le flux assistant complet ne doit jamais être tronqué.
        let long_text = "y".repeat(1_500);
        assert_eq!(
            map_session_update(
                &json!({
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": long_text }
                }),
                AcpFlavor::Generic,
            ),
            vec![ProviderEvent::TextDelta("y".repeat(1_500))]
        );
        assert_eq!(
            map_session_update(
                &json!({
                    "sessionUpdate": "agent_thought_chunk",
                    "content": { "type": "text", "text": long_text }
                }),
                AcpFlavor::Generic,
            ),
            vec![ProviderEvent::ThinkingDelta("y".repeat(1_500))]
        );

        // Permission : outil et détail tronqués à la source, préfixe gardé.
        let (tool, detail) = permission_tool_and_detail(&json!({
            "toolCall": {
                "toolCallId": "call-9",
                "title": "t".repeat(1_500),
                "rawInput": {"command": "c".repeat(1_500)}
            }
        }));
        assert_eq!(tool, "t".repeat(1_000));
        assert_eq!(tool.chars().count(), 1_000);
        assert_eq!(detail, "c".repeat(1_000));
        assert_eq!(detail.chars().count(), 1_000);
    }
}
