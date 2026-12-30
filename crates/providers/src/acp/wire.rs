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
    json!({ "methodId": method_id })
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

/// Option de variante / effort (`id = effort`/`thought_level`/`thinking` ou
/// `category = thought_level`).
pub fn effort_option(result: &Value) -> Option<&Value> {
    ["effort", "thought_level", "thinking"]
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
            let summary = string_at(update, &["title"]).unwrap_or_else(|| id.clone());
            let mut events = Vec::new();
            if let Some((child_id, child_name)) = child_session {
                events.push(ProviderEvent::SubagentUpdated {
                    id: child_id,
                    name: child_name,
                    status: SubagentStatus::Running,
                    summary: string_at(update, &["title"]),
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
                    let summary = string_at(update, &["title"])
                        .or_else(|| content_text(update.get("content")))
                        .unwrap_or_else(|| status.unwrap_or_default().to_owned());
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
    let title = string_at(update, &["title"]).filter(|title| !title.trim().is_empty());
    let description =
        string_at(update, &["description"]).filter(|description| !description.trim().is_empty());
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
    (tool, detail)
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
}
