use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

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
    /// Envoie une requête et attend sa réponse (ou l'erreur JSON-RPC).
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, JsonRpcError> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let message = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if self.outgoing.send(message).is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err(JsonRpcError::closed());
        }
        rx.await.map_err(|_| JsonRpcError::closed())?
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
    let drained: Vec<_> = pending.lock().unwrap().drain().collect();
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
    let Some(tx) = pending.lock().unwrap().remove(&id) else {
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
