//! Client Rust du protocole RPC : connexion WebSocket, appels typés,
//! notifications continues et reconnexion.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rucher_protocol::{
    ErrorCode, InitializeParams, InitializeResult, JsonRpcVersion, Method, Notification,
    PROTOCOL_VERSION, Request, RequestId, Response, RpcError, RucherError,
};
use serde_json::Value;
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
    #[error("call timed out after {0:?}")]
    Timeout(Duration),
}

impl From<ClientError> for RucherError {
    fn from(err: ClientError) -> Self {
        Self::Message(err.to_string())
    }
}

/// Délai par défaut d'un [`Client::call`] (généreux : restauration et envois
/// longs inclus). `Duration::ZERO` désactive le timeout.
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(120);

/// Garde RAII nettoyant l'entrée `pending` d'un appel à sa sortie, quelle
/// qu'elle soit (succès, erreur, timeout, annulation du futur). Les identifiants
/// étant monotones, un double retrait (réponse déjà consommée) est sans effet.
struct PendingGuard {
    pending: Pending,
    id: u64,
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        lock_mutex(&self.pending).remove(&self.id);
    }
}

/// Route une trame texte entrante via les enveloppes du protocole.
///
/// - réponse (`id` présent, pas de `method`) : désérialise [`Response`] en
///   consommant le `Value` et déplace `result`/`error` (y compris
///   `RpcError.data`, préservé) vers l'attenteur `pending` correspondant —
///   aucun clone du payload ;
/// - notification (`method` présent) : désérialise [`Notification`] en
///   déplaçant `params`, puis diffuse ;
/// - tout le reste (JSON invalide, enveloppe illisible, trame sans `id` ni
///   `method`, réponse sans attenteur) est ignoré sans effet de bord et
///   journalisé en `warn` (jamais le contenu brut de la trame).
///
/// Fonction pure (hors canaux) pour permettre des tests sans réseau.
fn dispatch_incoming_text(
    text: &str,
    pending: &Pending,
    notifications: &broadcast::Sender<Notification>,
) {
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(err) => {
            tracing::warn!(error = %err, "trame entrante ignorée : JSON invalide");
            return;
        }
    };
    let has_method = value.get("method").is_some();
    let has_id = value.get("id").is_some();
    if has_id && !has_method {
        let response: Response = match serde_json::from_value(value) {
            Ok(response) => response,
            Err(err) => {
                tracing::warn!(error = %err, "trame entrante ignorée : enveloppe Response invalide");
                return;
            }
        };
        let id = response.id.0;
        let Some(tx) = lock_mutex(pending).remove(&id) else {
            tracing::warn!(id, "réponse ignorée : aucun appel en attente pour cet id");
            return;
        };
        let result = if let Some(error) = response.error {
            Err(error)
        } else {
            Ok(response.result.unwrap_or(Value::Null))
        };
        let _ = tx.send(result);
    } else if has_method {
        match serde_json::from_value::<Notification>(value) {
            Ok(notification) => {
                let _ = notifications.send(notification);
            }
            Err(err) => {
                tracing::warn!(error = %err, "trame entrante ignorée : enveloppe Notification invalide");
            }
        }
    } else {
        tracing::warn!("trame entrante ignorée : ni id ni method");
    }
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
    outgoing: Mutex<Option<mpsc::UnboundedSender<String>>>,
    notifications: broadcast::Sender<Notification>,
    connected: watch::Sender<bool>,
    call_timeout: Mutex<Duration>,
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
    /// Le délai de [`Client::call`] vaut alors [`DEFAULT_CALL_TIMEOUT`].
    pub async fn connect(addr: &str, token: &str) -> Result<Self, ClientError> {
        Self::connect_with_timeout(addr, token, DEFAULT_CALL_TIMEOUT).await
    }

    /// Comme [`Client::connect`], avec un délai d'appel personnalisé
    /// (`Duration::ZERO` désactive le timeout de `call`).
    pub async fn connect_with_timeout(
        addr: &str,
        token: &str,
        call_timeout: Duration,
    ) -> Result<Self, ClientError> {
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
                call_timeout: Mutex::new(call_timeout),
            }),
        };
        client.establish().await?;
        Ok(client)
    }

    /// Fixe le délai maximal d'attente d'une réponse dans [`Client::call`]
    /// (`Duration::ZERO` désactive le timeout). S'applique aux appels
    /// suivants sur ce handle (et ses clones, l'état étant partagé).
    pub fn set_call_timeout(&self, timeout: Duration) {
        *lock_mutex(&self.inner.call_timeout) = timeout;
    }

    /// Variante builder de [`Client::set_call_timeout`].
    pub fn with_call_timeout(self, timeout: Duration) -> Self {
        self.set_call_timeout(timeout);
        self
    }

    /// Délai courant de [`Client::call`].
    pub fn call_timeout(&self) -> Duration {
        *lock_mutex(&self.inner.call_timeout)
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
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
        *lock_mutex(&self.inner.outgoing) = Some(out_tx);
        self.inner.connected.send_replace(true);

        tokio::spawn(async move {
            while let Some(text) = out_rx.recv().await {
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
                        dispatch_incoming_text(text.as_str(), &inner.pending, &inner.notifications);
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
    ///
    /// Borne d'attente : [`Client::call_timeout`] (défaut
    /// [`DEFAULT_CALL_TIMEOUT`], `ZERO` = pas de borne). En cas de timeout,
    /// d'échec d'envoi ou d'annulation du futur, l'entrée `pending` est
    /// toujours retirée.
    pub async fn call(&self, method: Method, params: Option<Value>) -> Result<Value, ClientError> {
        // Canal sortant AVANT toute insertion dans `pending` : aucun squelette
        // ne subsiste quand la connexion est fermée.
        let outgoing = lock_mutex(&self.inner.outgoing)
            .clone()
            .ok_or(ClientError::Closed)?;
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        lock_mutex(&self.inner.pending).insert(id, tx);
        // Retire `pending` sur toute sortie anticipée (timeout, annulation…).
        let _guard = PendingGuard {
            pending: Arc::clone(&self.inner.pending),
            id,
        };
        let request = Request {
            jsonrpc: JsonRpcVersion,
            id: RequestId::new(id),
            method,
            params,
        };
        let text = serde_json::to_string(&request)?;
        if outgoing.send(text).is_err() {
            return Err(ClientError::Closed);
        }
        let timeout = self.call_timeout();
        if timeout.is_zero() {
            return rx
                .await
                .map_err(|_| ClientError::Closed)?
                .map_err(ClientError::Rpc);
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result.map_err(ClientError::Rpc),
            Ok(Err(_)) => Err(ClientError::Closed),
            Err(_) => Err(ClientError::Timeout(timeout)),
        }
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
    use rucher_protocol::NotificationMethod;
    use serde_json::json;
    use std::net::SocketAddr;
    use tokio::net::TcpListener;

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

    fn pending_with(
        ids: &[u64],
    ) -> (
        Pending,
        HashMap<u64, oneshot::Receiver<Result<Value, RpcError>>>,
    ) {
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let mut receivers = HashMap::new();
        for &id in ids {
            let (tx, rx) = oneshot::channel();
            lock_mutex(&pending).insert(id, tx);
            receivers.insert(id, rx);
        }
        (pending, receivers)
    }

    #[test]
    fn dispatch_correlates_out_of_order_responses_by_id() {
        let (pending, mut receivers) = pending_with(&[1, 2, 3]);
        let (notifications, _) = broadcast::channel(8);
        dispatch_incoming_text(
            r#"{"jsonrpc":"2.0","id":3,"result":{"trois":3}}"#,
            &pending,
            &notifications,
        );
        dispatch_incoming_text(
            r#"{"jsonrpc":"2.0","id":1,"result":{"un":1}}"#,
            &pending,
            &notifications,
        );
        dispatch_incoming_text(
            r#"{"jsonrpc":"2.0","id":2,"result":{"deux":2}}"#,
            &pending,
            &notifications,
        );
        assert_eq!(
            receivers.get_mut(&1).unwrap().try_recv().unwrap().unwrap(),
            json!({"un": 1})
        );
        assert_eq!(
            receivers.get_mut(&2).unwrap().try_recv().unwrap().unwrap(),
            json!({"deux": 2})
        );
        assert_eq!(
            receivers.get_mut(&3).unwrap().try_recv().unwrap().unwrap(),
            json!({"trois": 3})
        );
        assert!(lock_mutex(&pending).is_empty());
    }

    #[test]
    fn dispatch_preserves_rpc_error_data() {
        let (pending, mut receivers) = pending_with(&[7]);
        let (notifications, _) = broadcast::channel(8);
        dispatch_incoming_text(
            r#"{"jsonrpc":"2.0","id":7,"error":{"code":-32002,"message":"introuvable","data":{"threadId":"t-1","detail":[1,2,3]}}}"#,
            &pending,
            &notifications,
        );
        let err = receivers
            .get_mut(&7)
            .unwrap()
            .try_recv()
            .unwrap()
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound);
        assert_eq!(err.message, "introuvable");
        assert_eq!(
            err.data,
            Some(json!({"threadId": "t-1", "detail": [1, 2, 3]}))
        );
    }

    #[test]
    fn dispatch_routes_notifications_and_ignores_malformed_frames() {
        let (pending, mut receivers) = pending_with(&[5]);
        let (notifications, mut rx) = broadcast::channel(8);
        for garbage in [
            "{pas du json",
            "[]",
            "42",
            r#"{"jsonrpc":"1.0","id":5,"result":42}"#,
            r#"{"jsonrpc":"2.0"}"#,
            r#"{"jsonrpc":"2.0","id":"pas-un-entier","result":42}"#,
            r#"{"jsonrpc":"2.0","id":999,"result":42}"#, // aucun attenteur
            r#"{"jsonrpc":"1.0","method":"thread.updated","params":{}}"#,
        ] {
            dispatch_incoming_text(garbage, &pending, &notifications);
        }
        // Rien n'a consommé l'attenteur ni émis de notification.
        assert!(matches!(
            receivers.get_mut(&5).unwrap().try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ));
        assert!(matches!(
            rx.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        assert_eq!(lock_mutex(&pending).len(), 1);

        dispatch_incoming_text(
            r#"{"jsonrpc":"2.0","method":"run.delta","params":{"threadId":"x","delta":"salut"}}"#,
            &pending,
            &notifications,
        );
        let notification = rx.try_recv().unwrap();
        assert_eq!(notification.method, NotificationMethod::RunDelta);
        let params: Value = notification.params_as().unwrap();
        assert_eq!(params["delta"], "salut");
    }

    #[test]
    fn dispatch_ignores_response_for_unknown_or_duplicate_id() {
        // Les trames rejetées sont journalisées en `warn` par
        // `dispatch_incoming_text` (sans capture de logs ici : on vérifie
        // l'absence d'effet de bord déterministe).
        let (pending, mut receivers) = pending_with(&[5]);
        let (notifications, _) = broadcast::channel(8);
        // Id inconnu : aucun attenteur consommé.
        dispatch_incoming_text(
            r#"{"jsonrpc":"2.0","id":999,"result":42}"#,
            &pending,
            &notifications,
        );
        assert_eq!(lock_mutex(&pending).len(), 1);
        // Réponse valide, puis doublon (id déjà consommé / expiré) ignoré.
        dispatch_incoming_text(
            r#"{"jsonrpc":"2.0","id":5,"result":42}"#,
            &pending,
            &notifications,
        );
        assert_eq!(
            receivers.get_mut(&5).unwrap().try_recv().unwrap().unwrap(),
            json!(42)
        );
        dispatch_incoming_text(
            r#"{"jsonrpc":"2.0","id":5,"result":43}"#,
            &pending,
            &notifications,
        );
        assert!(lock_mutex(&pending).is_empty());
    }

    #[test]
    fn response_without_result_nor_error_yields_null() {
        let (pending, mut receivers) = pending_with(&[9]);
        let (notifications, _) = broadcast::channel(8);
        dispatch_incoming_text(r#"{"jsonrpc":"2.0","id":9}"#, &pending, &notifications);
        assert_eq!(
            receivers.get_mut(&9).unwrap().try_recv().unwrap().unwrap(),
            Value::Null
        );
    }

    fn offline_client() -> Client {
        Client {
            addr: "127.0.0.1:1".to_owned(),
            token: "jeton".to_owned(),
            inner: Arc::new(Inner {
                generation: AtomicU64::new(0),
                next_id: Arc::new(AtomicU64::new(1)),
                pending: Arc::new(Mutex::new(HashMap::new())),
                outgoing: Mutex::new(None),
                notifications: broadcast::channel(8).0,
                connected: watch::channel(false).0,
                call_timeout: Mutex::new(DEFAULT_CALL_TIMEOUT),
            }),
        }
    }

    #[tokio::test]
    async fn closed_call_leaves_no_pending_skeleton() {
        let client = offline_client();
        let result = client.call(Method::ProjectList, None).await;
        assert!(matches!(result, Err(ClientError::Closed)));
        assert!(
            lock_mutex(&client.inner.pending).is_empty(),
            "aucune entrée pending ne doit subsister"
        );
    }

    #[test]
    fn call_timeout_configuration() {
        let client = offline_client();
        assert_eq!(client.call_timeout(), DEFAULT_CALL_TIMEOUT);
        assert_eq!(DEFAULT_CALL_TIMEOUT, Duration::from_secs(120));
        client.set_call_timeout(Duration::from_millis(42));
        assert_eq!(client.call_timeout(), Duration::from_millis(42));
        let client = client.with_call_timeout(Duration::from_secs(5));
        assert_eq!(client.call_timeout(), Duration::from_secs(5));
    }

    /// Serveur WS mock : répond à toute méthode sauf `test.silent` (aucune
    /// réponse), `test.error` (erreur RPC avec `data`) et `test.malformed`
    /// (trames invalides avant la réponse). Si `close_first`, la première
    /// connexion est fermée après sa première réponse.
    async fn start_mock(close_after_first_reply: bool) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr: SocketAddr = listener.local_addr().unwrap();
        let counter = Arc::new(AtomicU64::new(0));
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let conn_id = counter.fetch_add(1, Ordering::SeqCst) + 1;
                tokio::spawn(async move {
                    let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                        return;
                    };
                    let mut replied = false;
                    while let Some(Ok(Message::Text(text))) = ws.next().await {
                        let Ok(request) = serde_json::from_str::<Value>(&text) else {
                            continue;
                        };
                        let id = request.get("id").cloned().unwrap_or(Value::Null);
                        let method = request
                            .get("method")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let frames = mock_frames(&method, &id, conn_id);
                        let mut send_failed = false;
                        for frame in &frames {
                            if ws.send(Message::Text(frame.clone().into())).await.is_err() {
                                send_failed = true;
                                break;
                            }
                        }
                        if send_failed {
                            break;
                        }
                        if !frames.is_empty() {
                            replied = true;
                        }
                        if close_after_first_reply && conn_id == 1 && replied {
                            break;
                        }
                    }
                });
            }
        });
        (addr.to_string(), task)
    }

    fn mock_frames(method: &str, id: &Value, conn_id: u64) -> Vec<String> {
        match method {
            "test.silent" => Vec::new(),
            "test.error" => vec![
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {
                        "code": -32002,
                        "message": "introuvable",
                        "data": {"threadId": "t-1", "hint": "vérifier l'id"},
                    },
                })
                .to_string(),
            ],
            "test.malformed" => vec![
                "{pas du json".to_owned(),
                r#"{"jsonrpc":"1.0","method":"thread.updated","params":{}}"#.to_owned(),
                json!({"jsonrpc":"2.0","id":id,"result":{"echoMethod":method,"conn":conn_id}})
                    .to_string(),
            ],
            _ => vec![
                json!({"jsonrpc":"2.0","id":id,"result":{"echoMethod":method,"conn":conn_id}})
                    .to_string(),
            ],
        }
    }

    async fn wait_until(condition: impl Fn() -> bool, what: &str) {
        for _ in 0..400 {
            if condition() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("condition jamais atteinte (borne 2s): {what}");
    }

    #[tokio::test]
    async fn timeout_cleans_pending_and_future_calls_still_work() {
        let (addr, _task) = start_mock(false).await;
        let client = Client::connect_with_timeout(&addr, "jeton", Duration::from_millis(80))
            .await
            .unwrap();
        assert_eq!(client.call_timeout(), Duration::from_millis(80));

        let started = std::time::Instant::now();
        let result = client
            .call(Method::Unknown("test.silent".to_owned()), None)
            .await;
        let elapsed = started.elapsed();
        assert!(
            matches!(result, Err(ClientError::Timeout(d)) if d == Duration::from_millis(80)),
            "attendu Timeout(80ms), reçu {result:?}"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "timeout trop lent: {elapsed:?}"
        );
        assert!(
            lock_mutex(&client.inner.pending).is_empty(),
            "le timeout doit nettoyer pending"
        );

        let ok = client.call(Method::ProjectList, None).await.unwrap();
        assert_eq!(ok["echoMethod"], "project.list");
    }

    #[tokio::test]
    async fn cancelled_call_cleans_pending_via_guard() {
        let (addr, _task) = start_mock(false).await;
        let client = Client::connect_with_timeout(&addr, "jeton", Duration::from_secs(60))
            .await
            .unwrap();
        let spawned_client = client.clone();
        let handle = tokio::spawn(async move {
            spawned_client
                .call(Method::Unknown("test.silent".to_owned()), None)
                .await
        });
        wait_until(
            || lock_mutex(&client.inner.pending).len() == 1,
            "entrée pending de l'appel annulé",
        )
        .await;
        handle.abort();
        let _ = handle.await;
        wait_until(
            || lock_mutex(&client.inner.pending).is_empty(),
            "pending nettoyé après annulation",
        )
        .await;

        client.set_call_timeout(Duration::from_secs(2));
        let ok = client.call(Method::ProjectList, None).await.unwrap();
        assert_eq!(ok["echoMethod"], "project.list");
    }

    #[tokio::test]
    async fn rpc_error_data_survives_over_the_wire() {
        let (addr, _task) = start_mock(false).await;
        let client = Client::connect(&addr, "jeton").await.unwrap();
        assert_eq!(client.call_timeout(), DEFAULT_CALL_TIMEOUT);
        let result = client
            .call(Method::Unknown("test.error".to_owned()), None)
            .await;
        match result {
            Err(ClientError::Rpc(err)) => {
                assert_eq!(err.code, ErrorCode::NotFound);
                assert_eq!(err.message, "introuvable");
                assert_eq!(
                    err.data,
                    Some(json!({"threadId": "t-1", "hint": "vérifier l'id"}))
                );
            }
            other => panic!("erreur RPC attendue, reçu {other:?}"),
        }
        assert!(lock_mutex(&client.inner.pending).is_empty());
    }

    #[tokio::test]
    async fn malformed_frames_are_ignored_and_call_still_succeeds() {
        let (addr, _task) = start_mock(false).await;
        let client = Client::connect(&addr, "jeton").await.unwrap();
        let ok = client
            .call(Method::Unknown("test.malformed".to_owned()), None)
            .await
            .unwrap();
        assert_eq!(ok["echoMethod"], "test.malformed");
    }

    #[tokio::test]
    async fn reconnect_reuses_handle_after_server_close() {
        let (addr, _task) = start_mock(true).await;
        let client = Client::connect(&addr, "jeton").await.unwrap();
        let first = client.call(Method::ProjectList, None).await.unwrap();
        assert_eq!(first["conn"], 1);

        wait_until(|| !client.is_connected(), "déconnexion détectée").await;
        let closed = client.call(Method::ProjectList, None).await;
        assert!(matches!(closed, Err(ClientError::Closed)));
        assert!(lock_mutex(&client.inner.pending).is_empty());

        client.reconnect().await.unwrap();
        assert!(client.is_connected());
        let second = client.call(Method::ProjectList, None).await.unwrap();
        assert_eq!(second["conn"], 2);
        assert_eq!(second["echoMethod"], "project.list");
    }
}
