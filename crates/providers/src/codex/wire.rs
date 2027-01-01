//! Noms de méthodes/champs Codex app-server et mapping vers `ProviderEvent`.
//!
//! Le schéma upstream évolue : tout est confiné ici, les notifications inconnues
//! sont ignorées et les formats courants (`thread.id`/`threadId`) tolérés.

use rucher_protocol::{
    ModelInfo, ModelVariant, PermissionDecision, RuntimeMode, SubagentStatus, Usage,
};
use serde_json::{Value, json};

use crate::traits::{ProviderEvent, TurnPart, TurnPrompt};

pub const INITIALIZE: &str = "initialize";
pub const INITIALIZED: &str = "initialized";
pub const MODEL_LIST: &str = "model/list";
pub const THREAD_START: &str = "thread/start";
pub const THREAD_RESUME: &str = "thread/resume";
pub const THREAD_REVERT: &str = "thread/revert";
pub const THREAD_TURNS_LIST: &str = "thread/turns/list";
pub const WINDOWS_SANDBOX_READINESS: &str = "windowsSandbox/readiness";
pub const TURN_START: &str = "turn/start";
pub const TURN_INTERRUPT: &str = "turn/interrupt";
pub const TURN_STARTED: &str = "turn/started";
pub const TURN_COMPLETED: &str = "turn/completed";
pub const ITEM_STARTED: &str = "item/started";
pub const ITEM_COMPLETED: &str = "item/completed";
pub const AGENT_MESSAGE_DELTA: &str = "item/agentMessage/delta";
pub const REASONING_DELTA: &str = "item/reasoning/summaryTextDelta";
pub const REASONING_TEXT_DELTA: &str = "item/reasoning/textDelta";
pub const ERROR_NOTIFICATION: &str = "error";

pub fn initialize_params() -> Value {
    json!({
        "clientInfo": {
            "name": "rucher",
            "title": "Rucher",
            "version": env!("CARGO_PKG_VERSION")
        }
    })
}

/// (approvalPolicy, sandbox) dérivés du mode Rucher.
pub fn sandbox_policy(mode: RuntimeMode) -> (&'static str, &'static str) {
    match mode {
        RuntimeMode::ReadOnly => ("never", "read-only"),
        RuntimeMode::Auto | RuntimeMode::AutoAcceptEdits => ("on-request", "workspace-write"),
        RuntimeMode::FullAccess => ("never", "danger-full-access"),
    }
}

pub fn model_list_params(cursor: Option<&str>) -> Value {
    match cursor {
        Some(cursor) => json!({ "cursor": cursor }),
        None => json!({}),
    }
}

/// Extrait une page de `model/list` : modèles non masqués + curseur suivant.
pub fn parse_models_response(result: &Value) -> (Vec<ModelInfo>, Option<String>) {
    let mut models = Vec::new();
    let Some(entries) = result.get("data").and_then(Value::as_array) else {
        return (models, None);
    };
    for entry in entries {
        if entry.get("hidden").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let Some(id) = entry
            .get("id")
            .and_then(Value::as_str)
            .or_else(|| entry.get("model").and_then(Value::as_str))
            .filter(|id| !id.trim().is_empty())
        else {
            continue;
        };
        if models.iter().any(|existing: &ModelInfo| existing.id == id) {
            continue;
        }
        let name = entry
            .get("displayName")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(id);
        let description = entry
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let mut variants: Vec<ModelVariant> = Vec::new();
        if let Some(efforts) = entry
            .get("supportedReasoningEfforts")
            .and_then(Value::as_array)
        {
            for effort in efforts {
                let Some(effort_id) = effort
                    .get("reasoningEffort")
                    .and_then(Value::as_str)
                    .filter(|effort| {
                        !effort.trim().is_empty() && !effort.eq_ignore_ascii_case("default")
                    })
                else {
                    continue;
                };
                if variants.iter().any(|existing| existing.id == effort_id) {
                    continue;
                }
                variants.push(ModelVariant::new(
                    effort_id,
                    reasoning_effort_label(effort_id),
                ));
            }
        }
        // Compat ascendante : sans `inputModalities` explicite, on suppose les images supportées.
        let supports_images = match entry.get("inputModalities") {
            None => true,
            Some(Value::Array(modalities)) => {
                modalities.iter().any(|m| m.as_str() == Some("image"))
            }
            Some(_) => true,
        };
        models.push(ModelInfo {
            id: id.to_owned(),
            name: name.to_owned(),
            description,
            variants,
            supports_images,
        });
    }
    let next_cursor = result
        .get("nextCursor")
        .and_then(Value::as_str)
        .filter(|cursor| !cursor.trim().is_empty())
        .map(str::to_owned);
    (models, next_cursor)
}

fn reasoning_effort_label(id: &str) -> String {
    match id.to_ascii_lowercase().as_str() {
        "none" => "None".to_owned(),
        "minimal" => "Minimal".to_owned(),
        "low" => "Low".to_owned(),
        "medium" => "Medium".to_owned(),
        "high" => "High".to_owned(),
        "xhigh" => "XHigh".to_owned(),
        "max" => "Max".to_owned(),
        "ultra" => "Ultra".to_owned(),
        "persistent" => "Persistent".to_owned(),
        _ => id
            .split(['_', '-'])
            .filter(|part| !part.is_empty())
            .map(|part| {
                let mut chars = part.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

pub fn thread_start_params(
    cwd: &str,
    model: &str,
    model_variant: Option<&str>,
    mode: RuntimeMode,
) -> Value {
    let (approval_policy, sandbox) = sandbox_policy(mode);
    let mut params = json!({
        "cwd": cwd,
        "approvalPolicy": approval_policy,
        "sandbox": sandbox
    });
    if !model.is_empty() && model != "codex-default" {
        params["model"] = json!(model);
    }
    if let Some(variant) = model_variant
        .filter(|variant| !variant.trim().is_empty() && !variant.eq_ignore_ascii_case("default"))
    {
        params["reasoningEffort"] = json!(variant);
    }
    params
}

pub fn thread_resume_params(
    thread_id: &str,
    cwd: &str,
    model: &str,
    model_variant: Option<&str>,
    mode: RuntimeMode,
) -> Value {
    let mut params = thread_start_params(cwd, model, model_variant, mode);
    params["threadId"] = json!(thread_id);
    params
}

pub fn turn_start_params(thread_id: &str, prompt: &TurnPrompt) -> Value {
    let mut input = Vec::new();
    for part in &prompt.parts {
        match part {
            TurnPart::Text(text) if !text.is_empty() => {
                input.push(json!({ "type": "text", "text": text }));
            }
            TurnPart::Text(_) => {}
            TurnPart::Image { path, .. } => {
                // Codex attend un chemin absolu ; les blobs serveur le sont déjà en pratique.
                let absolute = if path.is_absolute() {
                    path.clone()
                } else {
                    std::env::current_dir()
                        .unwrap_or_else(|_| path.clone())
                        .join(path)
                };
                input.push(json!({
                    "type": "localImage",
                    "path": absolute.to_string_lossy(),
                }));
            }
        }
    }
    if input.is_empty() {
        input.push(json!({ "type": "text", "text": "" }));
    }
    json!({
        "threadId": thread_id,
        "input": input,
    })
}

pub fn turn_interrupt_params(thread_id: &str, turn_id: Option<&str>) -> Value {
    match turn_id {
        Some(turn_id) => json!({ "threadId": thread_id, "turnId": turn_id }),
        None => json!({ "threadId": thread_id }),
    }
}

/// Paramètres de `thread/turns/list` : tours les plus récents d'abord.
pub fn thread_turns_list_params(thread_id: &str, limit: u32) -> Value {
    json!({
        "threadId": thread_id,
        "limit": limit,
        "sortDirection": "desc"
    })
}

pub fn thread_revert_params(thread_id: &str, before_turn_id: &str) -> Value {
    json!({
        "threadId": thread_id,
        "beforeTurnId": before_turn_id
    })
}

/// Extrait les identifiants de tours d'une réponse `thread/turns/list`.
pub fn parse_turn_ids(result: &Value) -> Vec<String> {
    result
        .get("data")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| entry.get("id").and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Statut renvoyé par `windowsSandbox/readiness`.
pub fn windows_sandbox_readiness(result: &Value) -> Option<&str> {
    result.get("status").and_then(Value::as_str)
}

/// Message actionnable quand le sandbox Windows Codex n'est pas prêt.
pub fn windows_sandbox_unavailable_message(status: &str) -> String {
    match status {
        "updateRequired" => "sandbox Windows Codex à mettre à jour (windowsSandbox/readiness=updateRequired) : \
            configurez le sandbox Windows de Codex (windowsSandbox/setupStart) ou utilisez le mode FullAccess"
            .to_owned(),
        "notConfigured" => "sandbox Windows Codex non configuré (windowsSandbox/readiness=notConfigured) : \
            configurez le sandbox Windows de Codex (windowsSandbox/setupStart) ou utilisez le mode FullAccess"
            .to_owned(),
        other => format!(
            "sandbox Windows Codex indisponible (windowsSandbox/readiness={other}) : utilisez le mode FullAccess"
        ),
    }
}

pub fn extract_thread_id(result: &Value) -> Option<String> {
    result
        .pointer("/thread/id")
        .and_then(Value::as_str)
        .or_else(|| result.get("threadId").and_then(Value::as_str))
        .or_else(|| result.get("id").and_then(Value::as_str))
        .map(str::to_owned)
}

pub fn extract_turn_id(result: &Value) -> Option<String> {
    result
        .pointer("/turn/id")
        .and_then(Value::as_str)
        .or_else(|| result.get("turnId").and_then(Value::as_str))
        .map(str::to_owned)
}

/// Réponse aux demandes d'approbation Codex app-server (mapping documenté).
///
/// `AllowOnce → accept`, `AllowSession → acceptForSession`, `Deny → decline`.
pub fn approval_response(decision: PermissionDecision) -> Value {
    let decision = match decision {
        PermissionDecision::AllowOnce => "accept",
        PermissionDecision::AllowSession => "acceptForSession",
        PermissionDecision::Deny => "decline",
    };
    json!({ "decision": decision })
}

/// Vrai si la méthode est une requête d'approbation serveur→client.
pub fn is_approval_request(method: &str) -> bool {
    method.ends_with("/requestApproval")
        || method == "execCommandApproval"
        || method == "applyPatchApproval"
}

/// (outil, détail lisible) pour une requête d'approbation Codex.
pub fn approval_tool_and_detail(method: &str, params: &Value) -> (String, String) {
    let tool = if method.contains("commandExecution") || method.contains("execCommand") {
        "command"
    } else if method.contains("fileChange") || method.contains("applyPatch") {
        "fileChange"
    } else {
        "approval"
    };
    let command = params.get("command").and_then(|value| match value {
        Value::String(text) => Some(text.clone()),
        Value::Array(parts) => Some(
            parts
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" "),
        ),
        _ => None,
    });
    let detail = command
        .or_else(|| {
            params
                .get("reason")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .or_else(|| {
            params
                .get("itemId")
                .and_then(Value::as_str)
                .map(|id| format!("élément {id}"))
        })
        .unwrap_or_else(|| "approbation demandée".to_owned());
    (tool.to_owned(), detail)
}

/// Table de correspondance Codex → `ProviderEvent` :
/// - `turn/started` → `TurnStarted`
/// - `item/agentMessage/delta` → `TextDelta(delta)`
/// - `item/reasoning/summaryTextDelta` | `item/reasoning/textDelta` → `ThinkingDelta(delta)`
/// - `item/started` (commandExecution, fileChange, mcpToolCall, webSearch…) → `ToolCallStarted`
/// - `item/completed` → `ToolCallFinished` (ok = status != "failed")
/// - `turn/completed` → `TurnCompleted { usage }` | `TurnFailed`
/// - requêtes `*/requestApproval` → `PermissionRequested` (traitées dans la session)
pub fn map_notification(method: &str, params: &Value) -> Vec<ProviderEvent> {
    match method {
        TURN_STARTED => vec![ProviderEvent::TurnStarted],
        AGENT_MESSAGE_DELTA => params
            .get("delta")
            .and_then(Value::as_str)
            .map(|delta| vec![ProviderEvent::TextDelta(delta.to_owned())])
            .unwrap_or_default(),
        REASONING_DELTA | REASONING_TEXT_DELTA => params
            .get("delta")
            .and_then(Value::as_str)
            .map(|delta| vec![ProviderEvent::ThinkingDelta(delta.to_owned())])
            .unwrap_or_default(),
        ITEM_STARTED => item_event(params, false),
        ITEM_COMPLETED => item_event(params, true),
        TURN_COMPLETED => {
            let status = params
                .pointer("/turn/status")
                .and_then(Value::as_str)
                .unwrap_or("completed");
            match status {
                "completed" => {
                    let usage = extract_usage(params.pointer("/turn/usage"));
                    vec![ProviderEvent::TurnCompleted { usage }]
                }
                "interrupted" => vec![ProviderEvent::TurnFailed {
                    message: "turn interrupted".to_owned(),
                }],
                _ => {
                    let message = params
                        .pointer("/turn/error/message")
                        .and_then(Value::as_str)
                        .unwrap_or("turn failed")
                        .to_owned();
                    vec![ProviderEvent::TurnFailed { message }]
                }
            }
        }
        ERROR_NOTIFICATION => {
            let message = params
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Codex error")
                .to_owned();
            vec![ProviderEvent::TurnFailed { message }]
        }
        _ => Vec::new(),
    }
}

fn item_event(params: &Value, finished: bool) -> Vec<ProviderEvent> {
    let Some(item) = params.get("item") else {
        return Vec::new();
    };
    let Some(kind) = item.get("type").and_then(Value::as_str) else {
        return Vec::new();
    };
    let mut events = Vec::new();
    if kind == "collabAgentToolCall" {
        events.extend(collab_subagent_events(item, finished));
    } else if kind == "subAgentActivity" {
        if let Some(event) = subagent_activity_event(item) {
            events.push(event);
        }
        return events;
    }
    if !matches!(
        kind,
        "commandExecution"
            | "fileChange"
            | "mcpToolCall"
            | "webSearch"
            | "collabToolCall"
            | "collabAgentToolCall"
    ) {
        return events;
    }
    let id = item
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let summary = item_summary(item, kind);
    if finished {
        let ok = item.get("status").and_then(Value::as_str) != Some("failed");
        events.push(ProviderEvent::ToolCallFinished { id, ok, summary });
    } else {
        events.push(ProviderEvent::ToolCallStarted {
            id,
            name: kind.to_owned(),
            summary,
        });
    }
    events
}

fn collab_status(status: &str) -> SubagentStatus {
    match status {
        "completed" => SubagentStatus::Completed,
        "errored" | "notFound" => SubagentStatus::Failed,
        "interrupted" | "shutdown" => SubagentStatus::Cancelled,
        _ => SubagentStatus::Running,
    }
}

fn truncate_prompt(prompt: &str, max_chars: usize) -> String {
    let trimmed = prompt.trim();
    let mut snippet: String = trimmed.chars().take(max_chars).collect();
    if trimmed.chars().count() > max_chars {
        snippet.push('…');
    }
    snippet
}

fn collab_subagent_events(item: &Value, finished: bool) -> Vec<ProviderEvent> {
    let tool_status = item.get("status").and_then(Value::as_str);
    let fallback_status = match tool_status {
        Some("completed") => SubagentStatus::Completed,
        Some("failed") => SubagentStatus::Failed,
        Some("interrupted") => SubagentStatus::Cancelled,
        _ if finished => SubagentStatus::Completed,
        _ => SubagentStatus::Running,
    };
    let prompt = item
        .get("prompt")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|prompt| !prompt.is_empty())
        .map(|prompt| truncate_prompt(prompt, 80))
        .unwrap_or_default();
    let mut ids: Vec<String> = item
        .get("receiverThreadIds")
        .and_then(Value::as_array)
        .map(|ids| {
            ids.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let states = item.get("agentsStates").and_then(Value::as_object);
    if let Some(states) = states {
        for key in states.keys() {
            if !ids.contains(key) {
                ids.push(key.clone());
            }
        }
    }
    let mut events = Vec::new();
    for id in ids {
        let state = states.and_then(|states| states.get(&id));
        let status = state
            .and_then(|state| state.get("status"))
            .and_then(Value::as_str)
            .map(collab_status)
            .unwrap_or(fallback_status);
        let summary = state
            .and_then(|state| state.get("message"))
            .and_then(Value::as_str)
            .filter(|message| !message.trim().is_empty())
            .map(str::to_owned);
        events.push(ProviderEvent::SubagentUpdated {
            id,
            name: prompt.clone(),
            status,
            summary,
        });
    }
    events
}

fn subagent_activity_event(item: &Value) -> Option<ProviderEvent> {
    let id = item
        .get("agentThreadId")
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())
        .or_else(|| item.get("id").and_then(Value::as_str))?;
    let kind = item
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("started");
    let status = match kind {
        "completed" => SubagentStatus::Completed,
        "interrupted" => SubagentStatus::Cancelled,
        _ => SubagentStatus::Running,
    };
    let name = item
        .get("agentPath")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_default();
    let mut summary = vec![kind.to_owned()];
    if let Some(model) = item.get("model").and_then(Value::as_str) {
        summary.push(model.to_owned());
    }
    if let Some(effort) = item.get("reasoningEffort").and_then(Value::as_str) {
        summary.push(effort.to_owned());
    }
    Some(ProviderEvent::SubagentUpdated {
        id: id.to_owned(),
        name,
        status,
        summary: Some(summary.join(" · ")),
    })
}

/// Longueur maximale (caractères) d'un résumé d'item tronqué à la source
/// (préfixe conservé, frontière UTF-8).
const MAX_SUMMARY_CHARS: usize = 1_000;

fn truncate_summary(text: &str) -> String {
    text.chars().take(MAX_SUMMARY_CHARS).collect()
}

fn item_summary(item: &Value, kind: &str) -> String {
    let summary = match kind {
        "commandExecution" => item.get("command").and_then(|command| match command {
            Value::String(text) => Some(text.clone()),
            Value::Array(parts) => Some(
                parts
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
            _ => None,
        }),
        "fileChange" => item.get("changes").and_then(|changes| {
            let paths: Vec<&str> = changes
                .as_array()?
                .iter()
                .filter_map(|change| change.get("path").and_then(Value::as_str))
                .collect();
            (!paths.is_empty()).then(|| paths.join(", "))
        }),
        "mcpToolCall" => {
            let server = item.get("server").and_then(Value::as_str).unwrap_or("mcp");
            let tool = item.get("tool").and_then(Value::as_str).unwrap_or("tool");
            Some(format!("{server}.{tool}"))
        }
        "webSearch" => item.get("query").and_then(Value::as_str).map(str::to_owned),
        _ => None,
    };
    truncate_summary(&summary.unwrap_or_else(|| kind.to_owned()))
}

fn extract_usage(usage: Option<&Value>) -> Option<Usage> {
    let usage = usage?;
    let input = usage
        .get("inputTokens")
        .or_else(|| usage.get("input_tokens"))
        .and_then(Value::as_u64);
    let output = usage
        .get("outputTokens")
        .or_else(|| usage.get("output_tokens"))
        .and_then(Value::as_u64);
    match (input, output) {
        (Some(input_tokens), Some(output_tokens)) => Some(Usage {
            input_tokens,
            output_tokens,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sandbox_policy_follows_runtime_mode() {
        assert_eq!(
            sandbox_policy(RuntimeMode::ReadOnly),
            ("never", "read-only")
        );
        assert_eq!(
            sandbox_policy(RuntimeMode::Auto),
            ("on-request", "workspace-write")
        );
        assert_eq!(
            sandbox_policy(RuntimeMode::FullAccess),
            ("never", "danger-full-access")
        );
    }

    #[test]
    fn maps_deltas_tools_and_turn_completion() {
        assert_eq!(
            map_notification(AGENT_MESSAGE_DELTA, &json!({"delta": "Bonjour"})),
            vec![ProviderEvent::TextDelta("Bonjour".to_owned())]
        );
        assert_eq!(
            map_notification(REASONING_DELTA, &json!({"delta": "Réfléchit"})),
            vec![ProviderEvent::ThinkingDelta("Réfléchit".to_owned())]
        );
        assert_eq!(
            map_notification(
                ITEM_STARTED,
                &json!({"item": {"type": "commandExecution", "id": "c1", "command": "cargo test"}})
            ),
            vec![ProviderEvent::ToolCallStarted {
                id: "c1".to_owned(),
                name: "commandExecution".to_owned(),
                summary: "cargo test".to_owned(),
            }]
        );
        assert_eq!(
            map_notification(
                ITEM_COMPLETED,
                &json!({"item": {"type": "commandExecution", "id": "c1", "command": "cargo test", "status": "completed"}})
            ),
            vec![ProviderEvent::ToolCallFinished {
                id: "c1".to_owned(),
                ok: true,
                summary: "cargo test".to_owned(),
            }]
        );
        assert_eq!(
            map_notification(
                TURN_COMPLETED,
                &json!({"turn": {"status": "completed", "usage": {"inputTokens": 7, "outputTokens": 3}}})
            ),
            vec![ProviderEvent::TurnCompleted {
                usage: Some(Usage {
                    input_tokens: 7,
                    output_tokens: 3,
                }),
            }]
        );
        assert_eq!(
            map_notification(
                TURN_COMPLETED,
                &json!({"turn": {"status": "failed", "error": {"message": "boom"}}})
            ),
            vec![ProviderEvent::TurnFailed {
                message: "boom".to_owned(),
            }]
        );
        assert!(map_notification("future/event", &json!({})).is_empty());
    }

    #[test]
    fn parses_model_list_and_reasoning_efforts() {
        let result = json!({
            "data": [
                {
                    "id": "gpt-6-luna",
                    "displayName": "GPT-6-Luna",
                    "description": "Fast model",
                    "hidden": false,
                    "supportedReasoningEfforts": [
                        {"reasoningEffort": "low", "description": "Fast"},
                        {"reasoningEffort": "medium", "description": "Balanced"},
                        {"reasoningEffort": "xhigh", "description": "Extra"}
                    ],
                    "nextCursor": null
                },
                {"id": "masque", "hidden": true}
            ],
            "nextCursor": "suite"
        });
        let (models, cursor) = parse_models_response(&result);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "gpt-6-luna");
        assert_eq!(models[0].name, "GPT-6-Luna");
        assert_eq!(
            models[0]
                .variants
                .iter()
                .map(|variant| (variant.id.as_str(), variant.name.as_str()))
                .collect::<Vec<_>>(),
            vec![("low", "Low"), ("medium", "Medium"), ("xhigh", "XHigh")]
        );
        assert_eq!(cursor.as_deref(), Some("suite"));
    }

    #[test]
    fn thread_start_includes_model_and_reasoning_effort() {
        let selected =
            thread_start_params("/tmp/projet", "gpt-6-luna", Some("high"), RuntimeMode::Auto);
        assert_eq!(selected["model"], "gpt-6-luna");
        assert_eq!(selected["reasoningEffort"], "high");
        let selected_default_variant = thread_start_params(
            "/tmp/projet",
            "gpt-6-luna",
            Some("default"),
            RuntimeMode::Auto,
        );
        assert_eq!(selected_default_variant["model"], "gpt-6-luna");
        assert!(selected_default_variant.get("reasoningEffort").is_none());
        let sentinel = thread_start_params("/tmp/projet", "codex-default", None, RuntimeMode::Auto);
        assert!(sentinel.get("model").is_none());
        assert!(sentinel.get("reasoningEffort").is_none());
        let resumed = thread_resume_params(
            "thread-1",
            "/tmp/projet",
            "gpt-6-luna",
            Some("low"),
            RuntimeMode::Auto,
        );
        assert_eq!(resumed["threadId"], "thread-1");
        assert_eq!(resumed["model"], "gpt-6-luna");
        assert_eq!(resumed["reasoningEffort"], "low");
    }

    #[test]
    fn approval_mapping_and_responses() {
        assert!(is_approval_request("item/commandExecution/requestApproval"));
        assert!(is_approval_request("applyPatchApproval"));
        assert!(!is_approval_request("item/started"));
        let (tool, detail) = approval_tool_and_detail(
            "item/commandExecution/requestApproval",
            &json!({"command": ["cargo", "test"], "itemId": "c1"}),
        );
        assert_eq!(tool, "command");
        assert_eq!(detail, "cargo test");
        assert_eq!(
            approval_response(PermissionDecision::AllowOnce),
            json!({"decision": "accept"})
        );
        assert_eq!(
            approval_response(PermissionDecision::AllowSession),
            json!({"decision": "acceptForSession"})
        );
        assert_eq!(
            approval_response(PermissionDecision::Deny),
            json!({"decision": "decline"})
        );
    }

    #[test]
    fn maps_collab_agent_tool_call_and_subagent_activity() {
        let events = map_notification(
            ITEM_STARTED,
            &json!({
                "item": {
                    "type": "collabAgentToolCall",
                    "id": "collab-1",
                    "tool": "spawnAgent",
                    "senderThreadId": "root",
                    "receiverThreadIds": ["agent-1", "agent-2"],
                    "prompt": "Explore le dépôt et résume les modules",
                    "status": "inProgress",
                    "agentsStates": {
                        "agent-1": {"status": "running", "message": "lit les fichiers"},
                        "agent-2": {"status": "pendingInit"}
                    }
                }
            }),
        );
        assert_eq!(
            events,
            vec![
                ProviderEvent::SubagentUpdated {
                    id: "agent-1".to_owned(),
                    name: "Explore le dépôt et résume les modules".to_owned(),
                    status: SubagentStatus::Running,
                    summary: Some("lit les fichiers".to_owned()),
                },
                ProviderEvent::SubagentUpdated {
                    id: "agent-2".to_owned(),
                    name: "Explore le dépôt et résume les modules".to_owned(),
                    status: SubagentStatus::Running,
                    summary: None,
                },
                ProviderEvent::ToolCallStarted {
                    id: "collab-1".to_owned(),
                    name: "collabAgentToolCall".to_owned(),
                    summary: "collabAgentToolCall".to_owned(),
                },
            ]
        );

        let completed = map_notification(
            ITEM_COMPLETED,
            &json!({
                "item": {
                    "type": "collabAgentToolCall",
                    "id": "collab-1",
                    "tool": "wait",
                    "senderThreadId": "root",
                    "receiverThreadIds": ["agent-1"],
                    "status": "completed",
                    "agentsStates": {
                        "agent-1": {"status": "completed", "message": "rapport prêt"}
                    }
                }
            }),
        );
        assert_eq!(
            completed[0],
            ProviderEvent::SubagentUpdated {
                id: "agent-1".to_owned(),
                name: String::new(),
                status: SubagentStatus::Completed,
                summary: Some("rapport prêt".to_owned()),
            }
        );

        let activity = map_notification(
            ITEM_COMPLETED,
            &json!({
                "item": {
                    "type": "subAgentActivity",
                    "id": "act-1",
                    "agentThreadId": "agent-1",
                    "agentPath": "root/explorer",
                    "kind": "completed",
                    "model": "gpt-6-luna",
                    "reasoningEffort": "high"
                }
            }),
        );
        assert_eq!(
            activity,
            vec![ProviderEvent::SubagentUpdated {
                id: "agent-1".to_owned(),
                name: "root/explorer".to_owned(),
                status: SubagentStatus::Completed,
                summary: Some("completed · gpt-6-luna · high".to_owned()),
            }]
        );
    }

    #[test]
    fn builds_rollback_params_and_parses_turn_ids() {
        assert_eq!(
            thread_turns_list_params("thread-1", 2),
            json!({"threadId": "thread-1", "limit": 2, "sortDirection": "desc"})
        );
        assert_eq!(
            thread_revert_params("thread-1", "turn-a"),
            json!({"threadId": "thread-1", "beforeTurnId": "turn-a"})
        );
        assert_eq!(
            parse_turn_ids(&json!({"data": [{"id": "turn-2"}, {"id": "turn-1"}]})),
            vec!["turn-2".to_owned(), "turn-1".to_owned()]
        );
        assert!(parse_turn_ids(&json!({"data": []})).is_empty());
    }

    #[test]
    fn reads_windows_sandbox_readiness() {
        assert_eq!(
            windows_sandbox_readiness(&json!({"status": "ready"})),
            Some("ready")
        );
        assert_eq!(
            windows_sandbox_readiness(&json!({"status": "notConfigured"})),
            Some("notConfigured")
        );
        assert!(windows_sandbox_unavailable_message("notConfigured").contains("FullAccess"));
        assert!(windows_sandbox_unavailable_message("updateRequired").contains("setupStart"));
        assert!(windows_sandbox_unavailable_message("ready").contains("FullAccess"));
    }

    #[test]
    fn item_summary_truncates_long_command_and_paths() {
        // Commande longue (multibyte) : préfixe de 1000 caractères conservé.
        let long_command = "é".repeat(1_500);
        let summary = item_summary(&json!({ "command": long_command }), "commandExecution");
        assert_eq!(summary, "é".repeat(1_000));
        assert_eq!(summary.chars().count(), 1_000);

        // Chemins de fichiers longs (fileChange) : même troncature.
        let long_path = "p".repeat(1_500);
        let summary = item_summary(&json!({ "changes": [{ "path": long_path }] }), "fileChange");
        assert_eq!(summary, "p".repeat(1_000));
        assert_eq!(summary.chars().count(), 1_000);

        // Résumés courts inchangés.
        assert_eq!(
            item_summary(&json!({ "command": "ls" }), "commandExecution"),
            "ls"
        );
    }
}
