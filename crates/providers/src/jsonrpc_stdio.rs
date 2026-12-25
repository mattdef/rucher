use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

/// Délai par défaut des requêtes de contrôle (handshake, configuration, catalogues).
///
/// Les opérations longues (prompt/tour d'agent) doivent utiliser
/// [`RpcClient::request_unbounded`] pour ne pas être coupées.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Erreur JSON-RPC côté transport (indépendante des types métier).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("JSON-RPC error {code}: {message}")]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl JsonRpcError {
    pub fn closed() -> Self {
        Self {
            code: -32000,
            message: "connection closed".to_owned(),
            data: None,
        }
    }

    pub fn timeout(method: &str, timeout: Duration) -> Self {
        Self {
            code: -32001,
            message: format!("request timeout after {}s: {method}", timeout.as_secs_f64()),
            data: None,
        }
    }
}

/// Message entrant non corrélé (requête serveur→client ou notification).
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, JsonRpcError>>>>>;

/// Client JSON-RPC 2.0 sur stdio : requêtes corrélées, notifications et réponses.
#[derive(Clone)]
pub struct RpcClient {
    next_id: Arc<AtomicU64>,
    pending: Pending,
    outgoing: mpsc::UnboundedSender<Value>,
}

impl RpcClient {
    /// Envoie une requête et attend sa réponse avec [`DEFAULT_REQUEST_TIMEOUT`].
    ///
    /// Pour les opérations longues (prompt ou tour d'agent), utiliser
    /// [`RpcClient::request_unbounded`].
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, JsonRpcError> {
        self.request_timeout(method, params, DEFAULT_REQUEST_TIMEOUT)
            .await
    }

    /// Envoie une requête et attend sa réponse au plus `timeout`.
    ///
    /// En cas de délai dépassé, l'entrée pendante est retirée ; une réponse
    /// tardive éventuelle est ignorée.
    pub async fn request_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, JsonRpcError> {
        let (id, rx) = self.send_request(method, params)?;
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(JsonRpcError::closed()),
            Err(_) => {
                crate::lock_mutex(&self.pending).remove(&id);
                Err(JsonRpcError::timeout(method, timeout))
            }
        }
    }

    /// Envoie une requête sans délai côté client (prompt/tour d'agent long).
    pub async fn request_unbounded(
        &self,
        method: &str,
        params: Value,
    ) -> Result<Value, JsonRpcError> {
        let (_id, rx) = self.send_request(method, params)?;
        rx.await.map_err(|_| JsonRpcError::closed())?
    }

    fn send_request(
        &self,
        method: &str,
        params: Value,
    ) -> Result<(u64, oneshot::Receiver<Result<Value, JsonRpcError>>), JsonRpcError> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        crate::lock_mutex(&self.pending).insert(id, tx);
        let message = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if self.outgoing.send(message).is_err() {
            crate::lock_mutex(&self.pending).remove(&id);
            return Err(JsonRpcError::closed());
        }
        Ok((id, rx))
    }

    /// Envoie une notification (sans réponse attendue).
    pub fn notify(&self, method: &str, params: Value) -> Result<(), JsonRpcError> {
        self.send(json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }))
    }

    /// Répond à une requête entrante.
    pub fn respond(&self, id: Value, result: Value) -> Result<(), JsonRpcError> {
        self.send(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        }))
    }

    /// Répond à une requête entrante par une erreur JSON-RPC.
    pub fn respond_error(
        &self,
        id: Value,
        code: i64,
        message: impl Into<String>,
    ) -> Result<(), JsonRpcError> {
        self.send(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message.into() },
        }))
    }

    fn send(&self, message: Value) -> Result<(), JsonRpcError> {
        self.outgoing
            .send(message)
            .map_err(|_| JsonRpcError::closed())
    }
}

/// Connexion JSON-RPC : client + flux de messages entrants non corrélés.
pub struct RpcConnection {
    pub client: RpcClient,
    pub incoming: mpsc::UnboundedReceiver<Incoming>,
}

/// Lance les tâches lecteur/écrivain sur un transport stdio (fichier, duplex, pipes).
///
/// Le transport est du JSON-RPC 2.0 délimité par lignes (`\n`).
pub fn spawn_jsonrpc<R, W>(reader: R, writer: W) -> RpcConnection
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Value>();
    let (in_tx, in_rx) = mpsc::unbounded_channel::<Incoming>();
    let pending: Pending = Arc::new(Mutex::new(HashMap::new()));

    let reader_pending = Arc::clone(&pending);
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            match serde_json::from_str::<Value>(line) {
                Ok(message) => route_message(message, &reader_pending, &in_tx),
                Err(err) => {
                    tracing::warn!(error = %err, "invalid JSON-RPC line from provider");
                }
            }
        }
        fail_pending(&reader_pending);
    });

    let writer_pending = Arc::clone(&pending);
    tokio::spawn(async move {
        let mut writer = writer;
        while let Some(message) = out_rx.recv().await {
            let Ok(mut line) = serde_json::to_string(&message) else {
                continue;
            };
            line.push('\n');
            if writer.write_all(line.as_bytes()).await.is_err() || writer.flush().await.is_err() {
                break;
            }
        }
        fail_pending(&writer_pending);
    });

    RpcConnection {
        client: RpcClient {
            next_id: Arc::new(AtomicU64::new(1)),
            pending,
            outgoing: out_tx,
        },
        incoming: in_rx,
    }
}

fn fail_pending(pending: &Pending) {
    let drained: Vec<_> = crate::lock_mutex(pending).drain().collect();
    for (_, tx) in drained {
        let _ = tx.send(Err(JsonRpcError::closed()));
    }
}

fn route_message(message: Value, pending: &Pending, incoming: &mpsc::UnboundedSender<Incoming>) {
    if let Some(method) = message.get("method").and_then(Value::as_str) {
        let method = method.to_owned();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match message.get("id") {
            Some(id) => {
                let _ = incoming.send(Incoming::Request {
                    id: id.clone(),
                    method,
                    params,
                });
            }
            None => {
                let _ = incoming.send(Incoming::Notification { method, params });
            }
        }
        return;
    }

    let Some(id) = message.get("id").and_then(Value::as_u64) else {
        return;
    };
    let Some(tx) = crate::lock_mutex(pending).remove(&id) else {
        return;
    };
    let result = if let Some(error) = message.get("error") {
        Err(JsonRpcError {
            code: error.get("code").and_then(Value::as_i64).unwrap_or(-32603),
            message: error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error")
                .to_owned(),
            data: error.get("data").cloned(),
        })
    } else {
        Ok(message.get("result").cloned().unwrap_or(Value::Null))
    };
    let _ = tx.send(result);
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn mute_connection() -> (RpcClient, tokio::io::DuplexStream) {
        let (client_io, peer) = tokio::io::duplex(64 * 1024);
        let (read, write) = tokio::io::split(client_io);
        let RpcConnection {
            client,
            incoming: _incoming,
        } = spawn_jsonrpc(read, write);
        (client, peer)
    }

    #[tokio::test]
    async fn request_timeout_returns_error_and_cleans_pending() {
        let (client, mut peer) = mute_connection();
        let started = std::time::Instant::now();
        let err = client
            .request_timeout("initialize", json!({}), Duration::from_millis(50))
            .await
            .unwrap_err();
        assert!(err.message.contains("timeout"), "message: {}", err.message);
        assert!(err.message.contains("initialize"));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(client.pending.lock().unwrap().is_empty());

        // Une réponse tardive pour l'identifiant expiré est ignorée sans effet.
        let late = json!({"jsonrpc":"2.0","id":1,"result":{"ok":true}}).to_string() + "\n";
        peer.write_all(late.as_bytes()).await.unwrap();
        peer.flush().await.unwrap();
        tokio::task::yield_now().await;
        assert!(client.pending.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn request_is_bounded_by_default_timeout() {
        let (client, _peer) = mute_connection();
        let err = client.request("session/new", json!({})).await.unwrap_err();
        assert!(err.message.contains("timeout"), "message: {}", err.message);
        assert!(err.message.contains("30"));
        assert!(client.pending.lock().unwrap().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn request_unbounded_waits_for_slow_response() {
        let (client_io, mut peer) = tokio::io::duplex(64 * 1024);
        let (read, write) = tokio::io::split(client_io);
        let RpcConnection {
            client,
            incoming: _incoming,
        } = spawn_jsonrpc(read, write);
        let responder = tokio::spawn(async move {
            let mut buf = vec![0u8; 4096];
            let count = peer.read(&mut buf).await.unwrap();
            let line = String::from_utf8_lossy(&buf[..count]);
            let request: Value = serde_json::from_str(line.trim()).unwrap();
            assert_eq!(request["method"], "session/prompt");
            // Bien au-delà du délai par défaut : request_unbounded doit attendre.
            tokio::time::sleep(Duration::from_secs(60)).await;
            let response =
                json!({"jsonrpc":"2.0","id":request["id"],"result":{"ok":true}}).to_string() + "\n";
            peer.write_all(response.as_bytes()).await.unwrap();
            peer.flush().await.unwrap();
        });
        let result = client
            .request_unbounded("session/prompt", json!({"sessionId":"s"}))
            .await
            .unwrap();
        assert_eq!(result["ok"], true);
        responder.await.unwrap();
    }

    #[test]
    fn route_message_handles_arbitrary_json_without_panic() {
        let (incoming_tx, mut incoming_rx) = mpsc::unbounded_channel();
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let (reply_tx, mut reply_rx) = oneshot::channel();
        crate::lock_mutex(&pending).insert(1, reply_tx);

        let samples = [
            json!(null),
            json!(1),
            json!("texte"),
            json!([]),
            json!({}),
            json!({"method": 42}),
            json!({"id": "pas-un-u64"}),
            json!({"id": 1, "error": []}),
            json!({"id": 1, "error": {"code": "bad"}}),
            json!({"id": 1, "error": {"code": 5, "message": 7}}),
            json!({"method": "notification", "params": [1, 2]}),
            json!({"method": "requete", "id": {"nested": true}}),
        ];
        for sample in samples {
            route_message(sample, &pending, &incoming_tx);
        }

        // La première réponse d'erreur pour id=1 résout la requête pendante proprement.
        match reply_rx.try_recv() {
            Ok(Err(err)) => {
                assert_eq!(err.code, -32603);
                assert_eq!(err.message, "unknown error");
            }
            other => panic!("réponse pendante inattendue: {other:?}"),
        }
        assert!(crate::lock_mutex(&pending).is_empty());

        let mut received = Vec::new();
        while let Ok(message) = incoming_rx.try_recv() {
            received.push(message);
        }
        assert_eq!(received.len(), 2);
        assert!(matches!(
            &received[0],
            Incoming::Notification { method, .. } if method == "notification"
        ));
        assert!(matches!(
            &received[1],
            Incoming::Request { method, .. } if method == "requete"
        ));
    }
}
