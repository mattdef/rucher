//! Client Rust du protocole RPC : connexion WebSocket, appels typés,
//! notifications continues et reconnexion.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use rucher_protocol::{
    ActivityEntry, ErrorCode, InitializeParams, InitializeResult, Method, Notification,
    NotificationMethod, PROTOCOL_VERSION, PermissionId, PermissionRequest, PermissionResolved,
    QueueUpdated, RpcError, RunCompleted, RunDelta, RunId, RunStarted, ThreadDetail, ThreadId,
    ThreadSummary,
};
use serde_json::{Value, json};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

/// Erreurs du client RPC.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("WebSocket error: {0}")]
    WebSocket(#[from] tokio_tungstenite::tungstenite::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("connection closed")]
    Closed,
    #[error("RPC error: {0}")]
    Rpc(#[from] RpcError),
    #[error("invalid token header")]
    InvalidToken,
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>>>;

/// Verrouille un mutex en récupérant l'état même si un thread l'a empoisonné.
fn lock_mutex<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

struct Inner {
    generation: AtomicU64,
    next_id: Arc<AtomicU64>,
    pending: Pending,
    outgoing: Mutex<Option<mpsc::UnboundedSender<Value>>>,
    notifications: broadcast::Sender<Notification>,
    connected: watch::Sender<bool>,
}

/// Handle clonable vers une connexion RPC ; la reconnexion réutilise le même handle.
#[derive(Clone)]
pub struct Client {
    addr: String,
    token: String,
    inner: Arc<Inner>,
}

impl Client {
    /// Ouverture initiale (échoue si le serveur refuse le jeton ou est injoignable).
    pub async fn connect(addr: &str, token: &str) -> Result<Self, ClientError> {
        let (notifications, _) = broadcast::channel(512);
        let (connected, _) = watch::channel(false);
        let client = Self {
            addr: addr.to_owned(),
            token: token.to_owned(),
            inner: Arc::new(Inner {
                generation: AtomicU64::new(0),
                next_id: Arc::new(AtomicU64::new(1)),
                pending: Arc::new(Mutex::new(HashMap::new())),
                outgoing: Mutex::new(None),
                notifications,
                connected,
            }),
        };
        client.establish().await?;
        Ok(client)
    }

    async fn establish(&self) -> Result<(), ClientError> {
        let mut request = format!("ws://{}/ws", self.addr).into_client_request()?;
        request.headers_mut().insert(
            "Authorization",
            format!("Bearer {}", self.token)
                .parse()
                .map_err(|_| ClientError::InvalidToken)?,
        );
        let (stream, _) = connect_async(request).await?;
        let generation = self.inner.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let (mut sink, mut source) = stream.split();
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Value>();
        *lock_mutex(&self.inner.outgoing) = Some(out_tx);
        self.inner.connected.send_replace(true);

        tokio::spawn(async move {
            while let Some(value) = out_rx.recv().await {
                let Ok(text) = serde_json::to_string(&value) else {
                    continue;
                };
                if sink.send(Message::Text(text.into())).await.is_err() {
                    break;
                }
            }
        });

        let inner = Arc::clone(&self.inner);
        tokio::spawn(async move {
            loop {
                match source.next().await {
                    Some(Ok(Message::Text(text))) => {
                        let Ok(value) = serde_json::from_str::<Value>(text.as_str()) else {
                            continue;
                        };
                        if let Some(id) = value.get("id").and_then(Value::as_u64) {
                            if let Some(tx) = lock_mutex(&inner.pending).remove(&id) {
                                let result = if let Some(error) = value.get("error") {
                                    Err(RpcError::new(
                                        ErrorCode::from_i32(
                                            error
                                                .get("code")
                                                .and_then(Value::as_i64)
                                                .unwrap_or(-32603)
                                                as i32,
                                        ),
                                        error
                                            .get("message")
                                            .and_then(Value::as_str)
                                            .unwrap_or("RPC error")
                                            .to_owned(),
                                    ))
                                } else {
                                    Ok(value.get("result").cloned().unwrap_or(Value::Null))
                                };
                                let _ = tx.send(result);
                            }
                        } else if let Ok(notification) =
                            serde_json::from_value::<Notification>(value)
                        {
                            let _ = inner.notifications.send(notification);
                        }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    _ => {}
                }
            }
            if inner.generation.load(Ordering::SeqCst) == generation {
                inner.connected.send_replace(false);
                *lock_mutex(&inner.outgoing) = None;
                fail_pending(&inner.pending);
            }
        });
        Ok(())
    }

    /// Tente une nouvelle connexion (backoff géré par l'appelant).
    pub async fn reconnect(&self) -> Result<(), ClientError> {
        *lock_mutex(&self.inner.outgoing) = None;
        fail_pending(&self.inner.pending);
        self.establish().await
    }

    /// Flux de notifications serveur (persiste à travers les reconnexions).
    pub fn subscribe(&self) -> broadcast::Receiver<Notification> {
        self.inner.notifications.subscribe()
    }

    /// État de connexion observable.
    pub fn connection_state(&self) -> watch::Receiver<bool> {
        self.inner.connected.subscribe()
    }

    pub fn is_connected(&self) -> bool {
        *self.inner.connected.borrow()
    }

    pub fn addr(&self) -> &str {
        &self.addr
    }

    /// Appel JSON-RPC brut ; les notifications arrivent sur [`Client::subscribe`].
    pub async fn call(&self, method: Method, params: Option<Value>) -> Result<Value, ClientError> {
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        lock_mutex(&self.inner.pending).insert(id, tx);
        let outgoing = lock_mutex(&self.inner.outgoing)
            .clone()
            .ok_or(ClientError::Closed)?;
        let mut request = serde_json::Map::new();
        request.insert("jsonrpc".to_owned(), json!("2.0"));
        request.insert("id".to_owned(), json!(id));
        request.insert("method".to_owned(), json!(method.as_str()));
        if let Some(params) = params {
            request.insert("params".to_owned(), params);
        }
        if outgoing.send(Value::Object(request)).is_err() {
            lock_mutex(&self.inner.pending).remove(&id);
            return Err(ClientError::Closed);
        }
        rx.await
            .map_err(|_| ClientError::Closed)?
            .map_err(ClientError::Rpc)
    }

    /// Handshake `initialize` avec vérification de version.
    pub async fn initialize(&self) -> Result<InitializeResult, ClientError> {
        let params = InitializeParams {
            protocol_version: PROTOCOL_VERSION,
            client_name: Some("rucher-client".to_owned()),
            client_version: Some(env!("CARGO_PKG_VERSION").to_owned()),
        };
        let value = self
            .call(Method::Initialize, Some(serde_json::to_value(&params)?))
            .await?;
        let result: InitializeResult = serde_json::from_value(value)?;
        result.validate().map_err(ClientError::Rpc)?;
        Ok(result)
    }
}

/// Cache d'état client alimenté par les notifications serveur et les snapshots.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClientState {
    pub threads: HashMap<ThreadId, ThreadSummary>,
    pub active_runs: HashMap<ThreadId, RunId>,
    pub permissions: HashMap<PermissionId, PermissionRequest>,
    pub streaming: HashMap<RunId, String>,
    pub queue: HashMap<ThreadId, Vec<rucher_protocol::QueuedTurn>>,
    pub activity: Vec<ActivityEntry>,
}

impl ClientState {
    /// Réinitialise le cache (ex. avant refetch complet après reconnexion).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Intègre une vue complète de thread (`thread.get`/`thread.create`).
    pub fn apply_thread_detail(&mut self, detail: ThreadDetail) {
        let thread_id = detail.summary.id;
        let active_run = detail.summary.active_run.as_ref().map(|run| run.id);
        self.threads.insert(thread_id, detail.summary);
        self.queue.insert(thread_id, detail.queue);
        for permission in detail.pending_permissions {
            self.permissions.insert(permission.id, permission);
        }
        if let Some(run_id) = active_run {
            self.active_runs.insert(thread_id, run_id);
        }
    }

    /// Applique une notification poussée par le serveur.
    pub fn apply_notification(&mut self, notification: &Notification) {
        match notification.method {
            NotificationMethod::ThreadUpdated => {
                if let Ok(thread) = notification.params_as::<ThreadSummary>() {
                    self.threads.insert(thread.id, thread);
                }
            }
            NotificationMethod::RunStarted => {
                if let Ok(payload) = notification.params_as::<RunStarted>() {
                    self.active_runs.insert(payload.thread.id, payload.run.id);
                    self.threads.insert(payload.thread.id, payload.thread);
                }
            }
            NotificationMethod::RunDelta => {
                if let Ok(delta) = notification.params_as::<RunDelta>() {
                    self.streaming
                        .entry(delta.run_id)
                        .or_default()
                        .push_str(&delta.delta);
                }
            }
            NotificationMethod::RunCompleted => {
                if let Ok(payload) = notification.params_as::<RunCompleted>() {
                    self.streaming.remove(&payload.run.id);
                    if payload.run.status.is_terminal() {
                        self.active_runs.remove(&payload.thread.id);
                    }
                    self.threads.insert(payload.thread.id, payload.thread);
                }
            }
            NotificationMethod::PermissionRequested => {
                if let Ok(permission) = notification.params_as::<PermissionRequest>() {
                    self.permissions.insert(permission.id, permission);
                }
            }
            NotificationMethod::PermissionResolved => {
                if let Ok(payload) = notification.params_as::<PermissionResolved>() {
                    self.permissions.remove(&payload.permission_id);
                }
            }
            NotificationMethod::QueueUpdated => {
                if let Ok(payload) = notification.params_as::<QueueUpdated>() {
                    self.queue.insert(payload.thread_id, payload.turns);
                }
            }
            NotificationMethod::ActivityAppended => {
                if let Ok(entry) = notification.params_as::<ActivityEntry>() {
                    self.activity.push(entry);
                    if self.activity.len() > 500 {
                        self.activity.remove(0);
                    }
                }
            }
            _ => {}
        }
    }
}

fn fail_pending(pending: &Pending) {
    let drained: Vec<_> = lock_mutex(pending).drain().collect();
    for (_, tx) in drained {
        let _ = tx.send(Err(RpcError::new(
            ErrorCode::InternalError,
            "connection closed",
        )));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_mutex_recovers_poisoned_state() {
        let mutex = Arc::new(Mutex::new(vec![1_u8]));
        let poisoner = Arc::clone(&mutex);
        let result = std::thread::spawn(move || {
            let _guard = poisoner.lock().unwrap();
            panic!("empoisonne le mutex");
        })
        .join();
        assert!(result.is_err());
        assert_eq!(*lock_mutex(&mutex), vec![1_u8]);
    }
}
