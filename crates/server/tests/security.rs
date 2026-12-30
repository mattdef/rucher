//! Tests de sécurité transverses : aucun jeton, code de pairing ni clé d'API
//! ne doit apparaître dans les traces `tracing`.

use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rucher_protocol::{PROTOCOL_VERSION, SubagentStatus};
use rucher_providers::{FakeScenario, FakeStep, FakeTurn, ProviderRegistry};
use rucher_server::{
    AppState, AuthState, EffectWorker, Orchestrator, ProviderRuntime, VcsExecutor, WorkerConfig,
    serve,
};
use rucher_store::Store;
use rucher_vcs::Vcs;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Default)]
struct CaptureBuffer(Arc<Mutex<Vec<u8>>>);

struct CaptureWriter(Arc<Mutex<Vec<u8>>>);

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for CaptureBuffer {
    type Writer = CaptureWriter;

    fn make_writer(&'a self) -> Self::Writer {
        CaptureWriter(Arc::clone(&self.0))
    }
}

impl Write for CaptureWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn init_capture() -> Arc<Mutex<Vec<u8>>> {
    static BUFFER: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
    BUFFER
        .get_or_init(|| {
            let buffer = Arc::new(Mutex::new(Vec::new()));
            let capture = CaptureBuffer(Arc::clone(&buffer));
            // Même garde-fou que la configuration de logs du binaire : les
            // traces de handshake WebSocket ne doivent pas capturer les en-têtes.
            let filter =
                tracing_subscriber::EnvFilter::new("trace,tungstenite=warn,tokio_tungstenite=warn");
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_writer(capture)
                .with_ansi(false)
                .with_target(true)
                .try_init();
            buffer
        })
        .clone()
}

fn captured_text(buffer: &Arc<Mutex<Vec<u8>>>) -> String {
    String::from_utf8_lossy(&buffer.lock().unwrap()).into_owned()
}

async fn http_post(
    addr: std::net::SocketAddr,
    path: &str,
    bearer: Option<&str>,
    body: Option<&str>,
) -> (u16, Value) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let body = body.unwrap_or("");
    let mut request = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(token) = bearer {
        request.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    let text = String::from_utf8_lossy(&buf);
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(0);
    let body = text.split("\r\n\r\n").nth(1).unwrap_or("");
    let json = serde_json::from_str(body).unwrap_or(Value::Null);
    (status, json)
}

struct WsClient {
    stream: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next_id: u64,
    /// Notifications reçues avant la réponse à un `call` (course possible avec
    /// une exécution très rapide) : conservées pour `wait_notification`.
    buffered: Vec<Value>,
}

impl WsClient {
    async fn read_message(&mut self, context: &str) -> Value {
        let message = tokio::time::timeout(Duration::from_secs(5), self.stream.next())
            .await
            .expect(context)
            .expect("WS fermé")
            .expect("WS erreur");
        let text = match message {
            Message::Text(text) => text.to_string(),
            other => panic!("message inattendu: {other:?}"),
        };
        serde_json::from_str(&text).unwrap()
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        self.next_id += 1;
        let id = self.next_id;
        let request = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        self.stream
            .send(Message::Text(request.to_string().into()))
            .await
            .unwrap();
        loop {
            let message = self.read_message("timeout WS").await;
            if message.get("id").and_then(Value::as_u64) == Some(id) {
                return match message.get("error") {
                    Some(error) => Err(error.clone()),
                    None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                };
            }
            if message.get("method").is_some() {
                self.buffered.push(message);
            }
        }
    }

    async fn wait_notification(&mut self, method: &str) -> Value {
        if let Some(position) = self
            .buffered
            .iter()
            .position(|message| message["method"] == method)
        {
            return self.buffered.remove(position);
        }
        loop {
            let message = self.read_message("timeout notification").await;
            if message["method"] == method {
                return message;
            }
            self.buffered.push(message);
        }
    }
}

async fn connect_ws(
    addr: std::net::SocketAddr,
    token: &str,
) -> Result<WsClient, tokio_tungstenite::tungstenite::Error> {
    let mut request = format!("ws://{addr}/ws").into_client_request().unwrap();
    request
        .headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse().unwrap());
    let (stream, _) = connect_async(request).await?;
    Ok(WsClient {
        stream,
        next_id: 0,
        buffered: Vec::new(),
    })
}

#[tokio::test]
async fn tracing_logs_never_contain_tokens_pairing_codes_or_api_keys() {
    const API_KEY_SECRET: &str = "sk-test-secret-api-key-9f3a7c";
    let capture = init_capture();
    capture.lock().unwrap().clear();

    // Preuve que le subscriber capture bien les traces du processus.
    tracing::info!(marker = "capture-subscriber-active", "test de capture");
    assert!(captured_text(&capture).contains("capture-subscriber-active"));

    let data = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    std::fs::write(workspace.path().join("notes.txt"), "local\n").unwrap();

    let scenario = FakeScenario {
        turns: vec![FakeTurn {
            steps: vec![
                FakeStep::Stderr {
                    text: format!("provider stderr MISTRAL_API_KEY={API_KEY_SECRET}"),
                    delay_ms: 0,
                },
                FakeStep::Subagent {
                    id: "sub-1".to_owned(),
                    name: "secret-subagent".to_owned(),
                    status: SubagentStatus::Completed,
                    summary: Some("terminé".to_owned()),
                    delay_ms: 0,
                },
                FakeStep::TextDelta {
                    text: "ok".to_owned(),
                    delay_ms: 0,
                },
                FakeStep::Complete {
                    usage: None,
                    delay_ms: 0,
                },
            ],
        }],
    };
    let store = Store::open(data.path().join("rucher.db")).unwrap();
    let registry = Arc::new(ProviderRegistry::with_fake(scenario));
    let vcs = Arc::new(Vcs::new(data.path().join("worktrees")));
    let orchestrator = Orchestrator::start(store.clone()).await.unwrap();
    let provider_runtime = Arc::new(ProviderRuntime::new(
        registry.clone(),
        orchestrator.clone(),
        store.clone(),
    ));
    let shutdown = CancellationToken::new();
    let provider_worker = Arc::new(EffectWorker::new(
        store.clone(),
        provider_runtime,
        WorkerConfig {
            lease_ms: 5_000,
            poll_interval: Duration::from_millis(5),
        },
    ));
    let vcs_executor = Arc::new(
        VcsExecutor::new(vcs.clone(), orchestrator.clone(), store.clone())
            .with_registry(registry.clone()),
    );
    let vcs_worker = Arc::new(EffectWorker::new(
        store.clone(),
        vcs_executor,
        WorkerConfig {
            lease_ms: 5_000,
            poll_interval: Duration::from_millis(5),
        },
    ));
    let _provider_workers = provider_worker.spawn(shutdown.clone());
    let _vcs_workers = vcs_worker.spawn(shutdown.clone());

    let (auth, admin_token) = AuthState::new().unwrap();
    let auth = Arc::new(auth);
    let state = Arc::new(AppState::new(
        orchestrator,
        store,
        vcs,
        registry,
        auth.clone(),
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let serve_state = state.clone();
    let serve_task = tokio::spawn(async move {
        let _ = serve(listener, serve_state).await;
    });

    let read_token = auth.issue_token(rucher_server::Scopes::READ).unwrap();
    let (status, body) = http_post(addr, "/admin/pairing-codes", Some(&admin_token), None).await;
    assert_eq!(status, 200);
    let pairing_code = body["code"].as_str().unwrap().to_owned();
    let (status, body) = http_post(
        addr,
        "/pair/redeem",
        None,
        Some(&json!({ "code": pairing_code }).to_string()),
    )
    .await;
    assert_eq!(status, 200);
    let pairing_token = body["token"].as_str().unwrap().to_owned();

    // Flux authentifié complet : projet local, thread, run avec stderr provider.
    let mut ws = connect_ws(addr, &pairing_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();
    let project = ws
        .call(
            "project.add",
            json!({"path": workspace.path().to_string_lossy()}),
        )
        .await
        .unwrap();
    let detail = ws
        .call(
            "thread.create",
            json!({
                "projectId": project["id"],
                "title": "Sécurité logs",
                "providerId": "fake",
                "modelId": "fake-fast",
                "runtimeMode": "auto",
                "useWorktree": false
            }),
        )
        .await
        .unwrap();
    let thread_id = detail["id"].as_str().unwrap().to_owned();
    ws.call(
        "thread.send",
        json!({"threadId": thread_id, "content": "Bonjour"}),
    )
    .await
    .unwrap();
    ws.wait_notification("run.completed").await;

    // Requêtes refusées / malformées : elles ne doivent pas journaliser les secrets.
    let _ = ws.call("provider.list", json!({})).await;
    let _ = connect_ws(addr, "jeton-invalide-secret").await;

    let logs = captured_text(&capture);
    assert!(!logs.is_empty(), "les traces capturées sont vides");
    for secret in [
        admin_token.as_str(),
        read_token.as_str(),
        pairing_token.as_str(),
        pairing_code.as_str(),
        API_KEY_SECRET,
        "jeton-invalide-secret",
    ] {
        assert!(
            !logs.contains(secret),
            "secret retrouvé dans les logs tracing: {secret}\nlogs:\n{logs}"
        );
    }

    shutdown.cancel();
    serve_task.abort();
    drop(_provider_workers);
    drop(_vcs_workers);
}
