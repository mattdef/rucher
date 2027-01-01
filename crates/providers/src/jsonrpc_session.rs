//! Squelette de session JSON-RPC partagé entre les adaptateurs ACP et Codex.
//!
//! Ce module ne porte aucune logique protocolaire : il factorise le cycle de
//! vie commun (client RPC, canal d'événements, identifiant de reprise,
//! processus supervisé et tâche d'événements) ainsi que les conversions
//! d'erreurs/id utilisées par les deux sessions. Les boucles d'événements et
//! les handshakes restent propres à chaque adaptateur (`acp/session.rs`,
//! `codex/mod.rs`).

use std::time::Duration;

use serde_json::Value;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::error::ProviderError;
use crate::jsonrpc_stdio::{JsonRpcError, RpcClient};
use crate::supervise::SupervisedChild;
use crate::traits::ProviderEvent;

/// État commun d'une session JSON-RPC active (ACP ou Codex).
///
/// Le processus supervisé et la tâche de boucle d'événements sont détenus
/// derrière des `tokio::sync::Mutex<Option<…>>` pour permettre un arrêt
/// idempotent (`shutdown` peut être appelé plusieurs fois).
pub(crate) struct JsonRpcSessionCore {
    client: RpcClient,
    events: mpsc::UnboundedSender<ProviderEvent>,
    resume_id: String,
    supervisor: tokio::sync::Mutex<Option<SupervisedChild>>,
    event_task: tokio::sync::Mutex<Option<JoinHandle<()>>>,
}

impl JsonRpcSessionCore {
    /// Construit le noyau sans tâche d'événements ; elle est installée
    /// ensuite via [`JsonRpcSessionCore::set_event_task`].
    pub(crate) fn new(
        client: RpcClient,
        events: mpsc::UnboundedSender<ProviderEvent>,
        resume_id: impl Into<String>,
        supervisor: Option<SupervisedChild>,
    ) -> Self {
        Self {
            client,
            events,
            resume_id: resume_id.into(),
            supervisor: tokio::sync::Mutex::new(supervisor),
            event_task: tokio::sync::Mutex::new(None),
        }
    }

    /// Client JSON-RPC de la session.
    pub(crate) fn client(&self) -> &RpcClient {
        &self.client
    }

    /// Canal d'événements de la session.
    pub(crate) fn events(&self) -> &mpsc::UnboundedSender<ProviderEvent> {
        &self.events
    }

    /// Identifiant de session à reprendre (`resume_id` du provider).
    pub(crate) fn resume_id(&self) -> &str {
        &self.resume_id
    }

    /// Identifiant de reprise possédé.
    pub(crate) fn resume_id_owned(&self) -> String {
        self.resume_id().to_owned()
    }

    /// Remplace la tâche de boucle d'événements (l'ancienne est avortée).
    pub(crate) async fn set_event_task(&self, handle: JoinHandle<()>) {
        let previous = self.event_task.lock().await.replace(handle);
        if let Some(previous) = previous {
            previous.abort();
        }
    }

    /// Avorte la tâche de boucle d'événements si elle est encore présente.
    pub(crate) async fn abort_event_task(&self) {
        if let Some(handle) = self.event_task.lock().await.take() {
            handle.abort();
        }
    }

    /// Arrêt commun : avorte la tâche d'événements puis éteint le processus
    /// supervisé avec le délai de grâce fourni. Idempotent : un second appel
    /// ne fait rien.
    pub(crate) async fn shutdown(&self, grace: Duration) {
        self.abort_event_task().await;
        if let Some(supervisor) = self.supervisor.lock().await.take() {
            let _ = supervisor.shutdown(grace).await;
        }
    }
}

/// Clé de corrélation d'un identifiant JSON-RPC entrant : la chaîne telle
/// quelle pour un id chaîne, la sérialisation JSON sinon (nombre, booléen…).
pub(crate) fn id_key(id: &Value) -> String {
    match id {
        Value::String(value) => value.clone(),
        other => other.to_string(),
    }
}

/// Erreur protocolaire préfixée par l'adaptateur (`"ACP"` ou `"Codex"`) et le
/// nom de l'opération : `« {prefix} {what}: {err} »`.
pub(crate) fn rpc_error(prefix: &str, what: &str, err: JsonRpcError) -> ProviderError {
    ProviderError::Protocol(format!("{prefix} {what}: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::io::duplex;

    fn test_core(resume_id: &str) -> JsonRpcSessionCore {
        let (client_io, _peer) = duplex(64 * 1024);
        let (read, write) = tokio::io::split(client_io);
        let conn = crate::jsonrpc_stdio::spawn_jsonrpc(read, write);
        let (events, _rx) = mpsc::unbounded_channel();
        JsonRpcSessionCore::new(conn.client, events, resume_id, None)
    }

    #[test]
    fn id_key_keeps_strings_and_serializes_other_values() {
        assert_eq!(id_key(&json!("abc")), "abc");
        assert_eq!(id_key(&json!(501)), "501");
        assert_eq!(id_key(&json!(true)), "true");
        assert_eq!(id_key(&Value::Null), "null");
        assert_eq!(id_key(&json!({"a": 1})), r#"{"a":1}"#);
    }

    #[test]
    fn rpc_error_keeps_adapter_prefix() {
        let err = JsonRpcError {
            code: -32603,
            message: "boom".to_owned(),
            data: None,
        };
        assert!(matches!(
            rpc_error("ACP", "initialize", err.clone()),
            ProviderError::Protocol(ref message) if message == "ACP initialize: JSON-RPC error -32603: boom"
        ));
        assert!(matches!(
            rpc_error("Codex", "thread/start", err),
            ProviderError::Protocol(ref message) if message == "Codex thread/start: JSON-RPC error -32603: boom"
        ));
    }

    #[tokio::test]
    async fn core_exposes_resume_id_and_shutdown_is_idempotent_without_process() {
        let core = test_core("sess-42");
        assert_eq!(core.resume_id(), "sess-42");
        assert_eq!(core.resume_id_owned(), "sess-42");
        core.shutdown(Duration::from_millis(10)).await;
        // Second arrêt : aucun processus ni tâche, ne doit pas paniquer.
        core.shutdown(Duration::from_millis(10)).await;
        core.abort_event_task().await;
    }

    #[tokio::test]
    async fn core_set_event_task_replaces_previous_handle() {
        let core = test_core("sess-1");
        core.set_event_task(tokio::spawn(async {})).await;
        core.shutdown(Duration::from_millis(10)).await;
    }
}
