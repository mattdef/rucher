//! Noms de méthodes et mapping ACP → `ProviderEvent`, isolés du reste du code.

use rucher_protocol::PermissionDecision;
use serde_json::{Value, json};

use crate::traits::ProviderEvent;

pub const INITIALIZE: &str = "initialize";
pub const SESSION_NEW: &str = "session/new";
pub const SESSION_LOAD: &str = "session/load";
pub const SESSION_PROMPT: &str = "session/prompt";
pub const SESSION_CANCEL: &str = "session/cancel";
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
