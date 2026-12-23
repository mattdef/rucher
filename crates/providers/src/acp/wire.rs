//! Noms de méthodes et mapping ACP → `ProviderEvent`, isolés du reste du code.

use rucher_protocol::{ModelInfo, ModelVariant, PermissionDecision, RuntimeMode};
use serde_json::{Value, json};

use crate::traits::ProviderEvent;

pub const INITIALIZE: &str = "initialize";
pub const SESSION_NEW: &str = "session/new";
pub const SESSION_LOAD: &str = "session/load";
pub const SESSION_CLOSE: &str = "session/close";
pub const SESSION_PROMPT: &str = "session/prompt";
pub const SESSION_CANCEL: &str = "session/cancel";
pub const SESSION_SET_CONFIG_OPTION: &str = "session/set_config_option";
pub const SESSION_UPDATE: &str = "session/update";
pub const REQUEST_PERMISSION: &str = "session/request_permission";

pub fn initialize_params() -> Value {
    json!({
        "protocolVersion": 1,
        "clientCapabilities": {
            "fs": { "readTextFile": false, "writeTextFile": false },
            "terminal": false
        },
        "clientInfo": { "name": "rucher", "version": env!("CARGO_PKG_VERSION") }
    })
}

pub fn session_new_params(cwd: &str) -> Value {
    json!({ "cwd": cwd, "mcpServers": [] })
}

pub fn session_load_params(session_id: &str, cwd: &str) -> Value {
    json!({ "sessionId": session_id, "cwd": cwd, "mcpServers": [] })
}

pub fn prompt_params(session_id: &str, prompt: &str) -> Value {
    json!({
        "sessionId": session_id,
        "prompt": [{ "type": "text", "text": prompt }]
    })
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

/// Option de variante / effort (`id = effort` ou `category = thought_level`).
pub fn effort_option(result: &Value) -> Option<&Value> {
    config_option(result, "effort", "thought_level")
}

pub fn config_option_id(option: &Value) -> Option<&str> {
    option.get("id").and_then(Value::as_str)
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
    let Some(values) = option.get("options").and_then(Value::as_array) else {
        return Vec::new();
    };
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
    let Some(values) = option.get("options").and_then(Value::as_array) else {
        return Vec::new();
    };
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
    let values: Vec<&str> = mode_option
        .get("options")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(|option| option.get("value").and_then(Value::as_str))
        .collect();
    let preferred: &[&str] = match runtime_mode {
        RuntimeMode::ReadOnly => &["plan", "read-only", "ask"],
        RuntimeMode::Auto | RuntimeMode::AutoAcceptEdits | RuntimeMode::FullAccess => {
            &["build", "code", "default", "auto"]
        }
    };
    preferred
        .iter()
        .find(|candidate| values.contains(candidate))
        .map(|candidate| (*candidate).to_owned())
        .filter(|mode| mode != current)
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
pub fn map_session_update(update: &Value) -> Vec<ProviderEvent> {
    let Some(kind) = update.get("sessionUpdate").and_then(Value::as_str) else {
        return Vec::new();
    };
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
            vec![ProviderEvent::ToolCallStarted { id, name, summary }]
        }
        "tool_call_update" | "toolCallUpdate" => {
            let status = update.get("status").and_then(Value::as_str);
            match status {
                Some("completed") | Some("failed") => {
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
        // "plan", "available_commands_update", "current_mode_update", etc. : ignorés.
        _ => Vec::new(),
    }
}

fn content_text(content: Option<&Value>) -> Option<String> {
    match content? {
        Value::String(text) => Some(text.clone()),
        Value::Object(map) => map
            .get("text")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                map.get("content")
                    .and_then(|inner| inner.get("text"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            }),
        _ => None,
    }
}

/// Extrait (outil, détail lisible) d'une requête `session/request_permission`.
pub fn permission_tool_and_detail(params: &Value) -> (String, String) {
    let tool = string_at(params, &["toolCall", "title"])
        .or_else(|| string_at(params, &["toolCall", "kind"]))
        .unwrap_or_else(|| "tool".to_owned());
    let detail = string_at(params, &["toolCall", "rawInput", "command"])
        .or_else(|| content_text(params.pointer("/toolCall/content")))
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
            map_session_update(&json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Bonjour" }
            })),
            vec![ProviderEvent::TextDelta("Bonjour".to_owned())]
        );
        assert_eq!(
            map_session_update(&json!({
                "sessionUpdate": "agent_thought_chunk",
                "content": { "type": "text", "text": "Réfléchit" }
            })),
            vec![ProviderEvent::ThinkingDelta("Réfléchit".to_owned())]
        );
        assert_eq!(
            map_session_update(&json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "call-1",
                "title": "Lire README",
                "kind": "read"
            })),
            vec![ProviderEvent::ToolCallStarted {
                id: "call-1".to_owned(),
                name: "read".to_owned(),
                summary: "Lire README".to_owned(),
            }]
        );
        assert_eq!(
            map_session_update(&json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "call-1",
                "status": "completed"
            })),
            vec![ProviderEvent::ToolCallFinished {
                id: "call-1".to_owned(),
                ok: true,
                summary: "completed".to_owned(),
            }]
        );
        assert!(
            map_session_update(&json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "call-1",
                "status": "in_progress"
            }))
            .is_empty()
        );
        assert!(map_session_update(&json!({"sessionUpdate": "futureUpdate"})).is_empty());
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
}
