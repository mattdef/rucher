//! Tests de sécurité transverses : aucun jeton, code de pairing ni clé d'API
//! ne doit apparaître dans les traces `tracing`.

use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rucher_protocol::{PROTOCOL_VERSION, SubagentStatus};
use rucher_providers::{FakeScenario, FakeStep, FakeTurn, ProviderRegistry};
use rucher_server::{
    AppState, AuthState, EffectWorker, Orchestrator, ProviderRuntime, Scopes, VcsExecutor,
    WorkerConfig, WorkerHandles, serve,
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
        let message = tokio::time::timeout(Duration::from_secs(30), self.stream.next())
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

// --- Matrice d'autorisation READ / OPERATE / ADMIN --------------------------------

/// PNG 1x1 valide (en-tête seulement requis par le sniffing serveur).
const PNG_BASE64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8Xw8AAwMCAO+ip1sAAAAASUVORK5CYII=";
/// Identifiant syntaxiquement valide mais inexistant (run/permission factices).
const FAKE_ID: &str = "12345678-1234-1234-1234-123456789012";
/// Code JSON-RPC `Forbidden` (-32001), voir `rucher_protocol::ErrorCode`.
const FORBIDDEN_CODE: i64 = -32001;

struct SecurityServer {
    addr: std::net::SocketAddr,
    admin_token: String,
    auth: Arc<AuthState>,
    shutdown: CancellationToken,
    task: tokio::task::JoinHandle<()>,
    _provider_workers: WorkerHandles,
    _vcs_workers: WorkerHandles,
    _data: TempDir,
    workspace: TempDir,
}

impl Drop for SecurityServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
        self.task.abort();
    }
}

async fn start_security_server() -> SecurityServer {
    let turns = (0..4)
        .map(|_| FakeTurn {
            steps: vec![
                FakeStep::TextDelta {
                    text: "ok".to_owned(),
                    delay_ms: 0,
                },
                FakeStep::Complete {
                    usage: None,
                    delay_ms: 0,
                },
            ],
        })
        .collect();
    let data = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    std::fs::write(workspace.path().join("notes.txt"), "local\n").unwrap();

    let store = Store::open(data.path().join("rucher.db")).unwrap();
    let registry = Arc::new(ProviderRegistry::with_fake(FakeScenario { turns }));
    let vcs = Arc::new(Vcs::new(data.path().join("worktrees")));
    let orchestrator = Orchestrator::start(store.clone()).await.unwrap();
    let provider_runtime = Arc::new(ProviderRuntime::new(
        registry.clone(),
        orchestrator.clone(),
        store.clone(),
    ));
    let config = WorkerConfig {
        lease_ms: 5_000,
        poll_interval: Duration::from_millis(5),
    };
    let provider_worker = Arc::new(EffectWorker::new(
        store.clone(),
        provider_runtime,
        config.clone(),
    ));
    let vcs_executor = Arc::new(
        VcsExecutor::new(vcs.clone(), orchestrator.clone(), store.clone())
            .with_registry(registry.clone()),
    );
    let vcs_worker = Arc::new(EffectWorker::new(store.clone(), vcs_executor, config));
    let shutdown = CancellationToken::new();
    let provider_workers =
        provider_worker.spawn_for(&[rucher_store::Lane::Provider], shutdown.clone());
    let vcs_workers = vcs_worker.spawn_for(&[rucher_store::Lane::Vcs], shutdown.clone());

    let (auth_inner, admin_token) = AuthState::new().unwrap();
    let auth = Arc::new(auth_inner);
    // `config.toml` temporaire explicite : `config.update` ne touche jamais
    // le fichier utilisateur réel.
    let state = Arc::new(
        AppState::new(orchestrator, store, vcs, registry, auth.clone())
            .with_config_path(data.path().join("config.toml")),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let serve_state = state.clone();
    let task = tokio::spawn(async move {
        let _ = serve(listener, serve_state).await;
    });
    SecurityServer {
        addr,
        admin_token,
        auth,
        shutdown,
        task,
        _provider_workers: provider_workers,
        _vcs_workers: vcs_workers,
        _data: data,
        workspace,
    }
}

fn assert_forbidden(result: Result<Value, Value>, method: &str) {
    match result {
        Ok(value) => panic!("{method} acceptée à tort (Forbidden attendu) : {value}"),
        Err(error) => assert_eq!(
            error["code"], FORBIDDEN_CODE,
            "code inattendu pour {method} avec un jeton insuffisant : {error}"
        ),
    }
}

fn assert_not_forbidden(result: &Result<Value, Value>, method: &str) {
    if let Err(error) = result {
        assert_ne!(
            error["code"], FORBIDDEN_CODE,
            "{method} refusée Forbidden à tort : {error}"
        );
    }
}

fn assert_ok(result: Result<Value, Value>, method: &str) -> Value {
    match result {
        Ok(value) => value,
        Err(error) => panic!("{method} refusée à tort : {error}"),
    }
}

async fn initialized_ws(addr: std::net::SocketAddr, token: &str) -> WsClient {
    let mut ws = connect_ws(addr, token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();
    ws
}

/// Matrice complète : un jeton READ lit tout ce qui est en lecture et est
/// refusé (Forbidden, avant toute mutation) sur chaque écriture ; un jeton
/// OPERATE dépasse le contrôle de scope sur les écritures représentatives.
#[tokio::test]
async fn authorization_matrix_read_operate_admin() {
    let server = start_security_server().await;
    let read_token = server.auth.issue_token(Scopes::READ).unwrap();
    let operate_token = server.auth.issue_token(Scopes::OPERATE).unwrap();
    let workspace_path = server.workspace.path().to_string_lossy().into_owned();

    // Amorce par un jeton OPERATE : projet + thread réel pour les lectures.
    let mut op_ws = initialized_ws(server.addr, &operate_token).await;
    let project = assert_ok(
        op_ws
            .call("project.add", json!({"path": workspace_path}))
            .await,
        "project.add (operate, amorce)",
    );
    let project_id = project["id"].as_str().unwrap().to_owned();
    let detail = assert_ok(
        op_ws
            .call(
                "thread.create",
                json!({
                    "projectId": project_id,
                    "title": "Matrice des scopes",
                    "providerId": "fake",
                    "modelId": "fake-fast",
                    "runtimeMode": "auto",
                    "useWorktree": false
                }),
            )
            .await,
        "thread.create (operate, amorce)",
    );
    let thread_id = detail["id"].as_str().unwrap().to_owned();

    // --- READ : lectures autorisées (avec paramètres réels, succès attendu).
    let mut read_ws = initialized_ws(server.addr, &read_token).await;
    for (method, params) in [
        ("provider.list", json!({})),
        ("agent.list", json!({})),
        ("project.list", json!({})),
        ("thread.list", json!({})),
        ("thread.get", json!({"threadId": thread_id})),
        ("thread.search", json!({"query": "Matrice"})),
        ("thread.queue.list", json!({"threadId": thread_id})),
        ("activity.list", json!({"threadId": thread_id})),
        ("fs.list", json!({"threadId": thread_id})),
        (
            "fs.read",
            json!({"threadId": thread_id, "path": "notes.txt"}),
        ),
        (
            "fs.search",
            json!({"threadId": thread_id, "query": "local"}),
        ),
        ("terminal.list", json!({"threadId": thread_id})),
        ("thread.export", json!({"threadId": thread_id})),
        ("config.get", json!({})),
        ("settings.get", json!({})),
    ] {
        assert_ok(read_ws.call(method, params).await, method);
    }

    // --- READ : écritures refusées Forbidden, avant toute mutation.
    for (method, params) in [
        ("project.add", json!({"path": workspace_path})),
        (
            "thread.create",
            json!({
                "projectId": project_id, "title": "refusé", "providerId": "fake",
                "modelId": "fake-fast", "runtimeMode": "auto", "useWorktree": false
            }),
        ),
        (
            "thread.send",
            json!({"threadId": thread_id, "content": "ne doit pas partir"}),
        ),
        ("thread.stop", json!({"threadId": thread_id})),
        (
            "thread.rollback",
            json!({"threadId": thread_id, "checkpointId": FAKE_ID}),
        ),
        (
            "thread.update",
            json!({"threadId": thread_id, "title": "refusé"}),
        ),
        ("thread.archive", json!({"threadId": thread_id})),
        ("thread.unarchive", json!({"threadId": thread_id})),
        (
            "thread.organize",
            json!({"threadId": thread_id, "pinned": true}),
        ),
        (
            "thread.queue.edit",
            json!({"threadId": thread_id, "runId": FAKE_ID, "content": "x"}),
        ),
        (
            "thread.queue.remove",
            json!({"threadId": thread_id, "runId": FAKE_ID}),
        ),
        (
            "thread.queue.promote",
            json!({"threadId": thread_id, "runId": FAKE_ID}),
        ),
        (
            "fs.write",
            json!({"threadId": thread_id, "path": "notes.txt", "content": "écrasé"}),
        ),
        (
            "fs.mkdir",
            json!({"threadId": thread_id, "path": "refusé-dir"}),
        ),
        (
            "fs.rename",
            json!({"threadId": thread_id, "path": "notes.txt", "newPath": "renommé.txt"}),
        ),
        (
            "fs.move",
            json!({"threadId": thread_id, "from": "notes.txt", "to": "déplacé.txt"}),
        ),
        (
            "fs.delete",
            json!({"threadId": thread_id, "path": "notes.txt"}),
        ),
        (
            "terminal.create",
            json!({"threadId": thread_id, "cols": 80, "rows": 24}),
        ),
        (
            "terminal.input",
            json!({"threadId": thread_id, "terminalId": "inexistant", "data": "x"}),
        ),
        (
            "terminal.resize",
            json!({"threadId": thread_id, "terminalId": "inexistant", "cols": 80, "rows": 24}),
        ),
        (
            "terminal.close",
            json!({"threadId": thread_id, "terminalId": "inexistant"}),
        ),
        ("config.update", json!({"providers": [], "agents": []})),
        (
            "settings.update",
            json!({"defaults": {"providerId": "fake"}}),
        ),
        (
            "permission.respond",
            json!({"threadId": thread_id, "permissionId": FAKE_ID, "decision": "deny"}),
        ),
        ("attachment.upload", json!({"data": PNG_BASE64})),
        ("agent.restartSession", json!({"threadId": thread_id})),
    ] {
        assert_forbidden(read_ws.call(method, params).await, method);
    }
    // Aucune mutation n'a eu lieu : fichier intact, pas de dossier créé,
    // thread toujours actif sous son titre d'origine.
    assert_eq!(
        std::fs::read_to_string(server.workspace.path().join("notes.txt")).unwrap(),
        "local\n"
    );
    assert!(!server.workspace.path().join("refusé-dir").exists());
    let after = assert_ok(
        read_ws
            .call("thread.get", json!({"threadId": thread_id}))
            .await,
        "thread.get (après refus READ)",
    );
    assert_eq!(after["title"], "Matrice des scopes");
    assert_eq!(after["archived"], false);

    // --- OPERATE : les écritures représentatives dépassent le scope.
    assert_ok(
        op_ws
            .call("project.add", json!({"path": workspace_path}))
            .await,
        "project.add (operate)",
    );
    assert_ok(
        op_ws
            .call(
                "fs.write",
                json!({"threadId": thread_id, "path": "sec.txt", "content": "contenu"}),
            )
            .await,
        "fs.write (operate)",
    );
    assert_ok(
        op_ws
            .call("fs.mkdir", json!({"threadId": thread_id, "path": "secdir"}))
            .await,
        "fs.mkdir (operate)",
    );
    assert_ok(
        op_ws
            .call(
                "fs.rename",
                json!({"threadId": thread_id, "path": "sec.txt", "newPath": "sec2.txt"}),
            )
            .await,
        "fs.rename (operate)",
    );
    assert_ok(
        op_ws
            .call(
                "fs.move",
                json!({"threadId": thread_id, "from": "sec2.txt", "to": "secdir/sec.txt"}),
            )
            .await,
        "fs.move (operate)",
    );
    assert_ok(
        op_ws
            .call(
                "fs.delete",
                json!({"threadId": thread_id, "path": "secdir/sec.txt"}),
            )
            .await,
        "fs.delete fichier (operate)",
    );
    assert_ok(
        op_ws
            .call(
                "fs.delete",
                json!({"threadId": thread_id, "path": "secdir", "recursive": true}),
            )
            .await,
        "fs.delete dossier (operate)",
    );

    let terminal = assert_ok(
        op_ws
            .call(
                "terminal.create",
                json!({"threadId": thread_id, "cols": 80, "rows": 24}),
            )
            .await,
        "terminal.create (operate)",
    );
    let terminal_id = terminal["id"].as_str().unwrap().to_owned();
    assert_ok(
        op_ws
            .call(
                "terminal.input",
                json!({"threadId": thread_id, "terminalId": terminal_id, "data": ""}),
            )
            .await,
        "terminal.input (operate)",
    );
    assert_ok(
        op_ws
            .call(
                "terminal.resize",
                json!({"threadId": thread_id, "terminalId": terminal_id, "cols": 100, "rows": 30}),
            )
            .await,
        "terminal.resize (operate)",
    );
    assert_ok(
        op_ws
            .call(
                "terminal.close",
                json!({"threadId": thread_id, "terminalId": terminal_id}),
            )
            .await,
        "terminal.close (operate)",
    );

    let uploaded = assert_ok(
        op_ws
            .call("attachment.upload", json!({"data": PNG_BASE64}))
            .await,
        "attachment.upload (operate)",
    );
    assert_eq!(uploaded["mimeType"], "image/png");

    let restarted = assert_ok(
        op_ws
            .call("agent.restartSession", json!({"threadId": thread_id}))
            .await,
        "agent.restartSession (operate)",
    );
    assert_eq!(restarted["cleared"], true);

    assert_ok(
        op_ws
            .call(
                "settings.update",
                json!({"defaults": {"providerId": "fake", "modelId": "fake-fast"}}),
            )
            .await,
        "settings.update (operate)",
    );

    // Permission/queue sur des identifiants inexistants : erreur domaine,
    // mais surtout pas un refus de scope.
    let permission = op_ws
        .call(
            "permission.respond",
            json!({"threadId": thread_id, "permissionId": FAKE_ID, "decision": "deny"}),
        )
        .await;
    assert_not_forbidden(&permission, "permission.respond (operate)");
    let queue_edit = op_ws
        .call(
            "thread.queue.edit",
            json!({"threadId": thread_id, "runId": FAKE_ID, "content": "x"}),
        )
        .await;
    assert_not_forbidden(&queue_edit, "thread.queue.edit (operate)");

    assert_ok(
        op_ws
            .call(
                "thread.update",
                json!({"threadId": thread_id, "title": "Matrice MAJ"}),
            )
            .await,
        "thread.update (operate)",
    );
    assert_ok(
        op_ws
            .call(
                "thread.organize",
                json!({"threadId": thread_id, "pinned": true}),
            )
            .await,
        "thread.organize (operate)",
    );

    // Envoi réel (tour factice), puis arrêt/archivage en fin de séquence.
    assert_ok(
        op_ws
            .call(
                "thread.send",
                json!({"threadId": thread_id, "content": "Bonjour"}),
            )
            .await,
        "thread.send (operate)",
    );
    op_ws.wait_notification("run.completed").await;
    let stop = op_ws
        .call("thread.stop", json!({"threadId": thread_id}))
        .await;
    assert_not_forbidden(&stop, "thread.stop (operate)");
    let archived = assert_ok(
        op_ws
            .call("thread.archive", json!({"threadId": thread_id}))
            .await,
        "thread.archive (operate)",
    );
    assert_eq!(archived["status"], "idle");
    assert_ok(
        op_ws
            .call("thread.unarchive", json!({"threadId": thread_id}))
            .await,
        "thread.unarchive (operate)",
    );

    // En dernier : `config.update` recharge le registre depuis le fichier
    // temporaire vidé ; il ne doit simplement pas être un refus de scope.
    let config_update = op_ws
        .call("config.update", json!({"providers": [], "agents": []}))
        .await;
    assert_not_forbidden(&config_update, "config.update (operate)");
}

/// Endpoint admin HTTP et bearer invalides : pairing réservé ADMIN (en
/// loopback), jetons absents/invalides rejetés en HTTP comme en WS, et le
/// jeton échangé via pairing porte bien le scope OPERATE.
#[tokio::test]
async fn admin_pairing_endpoint_and_invalid_bearer_are_rejected() {
    let server = start_security_server().await;
    let read_token = server.auth.issue_token(Scopes::READ).unwrap();
    let operate_token = server.auth.issue_token(Scopes::OPERATE).unwrap();

    // Sans jeton, avec un jeton invalide, puis avec des jetons non-admin.
    let (status, _) = http_post(server.addr, "/admin/pairing-codes", None, None).await;
    assert_eq!(status, 401, "admin sans bearer doit être refusé");
    let (status, _) = http_post(
        server.addr,
        "/admin/pairing-codes",
        Some("jeton-invalide"),
        None,
    )
    .await;
    assert_eq!(status, 401, "admin avec bearer invalide doit être refusé");
    for token in [&read_token, &operate_token] {
        let (status, _) = http_post(server.addr, "/admin/pairing-codes", Some(token), None).await;
        assert_eq!(status, 403, "l'endpoint admin doit exiger le scope ADMIN");
    }

    // Bearer invalide rejeté aussi à l'upgrade WebSocket.
    assert!(connect_ws(server.addr, "jeton-invalide").await.is_err());

    // Admin en loopback : création acceptée, puis échange du code.
    let (status, body) = http_post(
        server.addr,
        "/admin/pairing-codes",
        Some(&server.admin_token),
        None,
    )
    .await;
    assert_eq!(status, 200, "admin loopback doit pouvoir créer un code");
    let code = body["code"].as_str().unwrap().to_owned();
    let (status, _) = http_post(
        server.addr,
        "/pair/redeem",
        None,
        Some(&json!({"code": "AAAAAAAA"}).to_string()),
    )
    .await;
    assert_eq!(status, 401, "code de pairing invalide refusé");
    let (status, body) = http_post(
        server.addr,
        "/pair/redeem",
        None,
        Some(&json!({"code": code}).to_string()),
    )
    .await;
    assert_eq!(status, 200);
    let paired_token = body["token"].as_str().unwrap().to_owned();

    // Le jeton de pairing est OPERATE : une écriture passe le contrôle de scope.
    let mut paired_ws = initialized_ws(server.addr, &paired_token).await;
    assert_ok(
        paired_ws
            .call(
                "settings.update",
                json!({"defaults": {"providerId": "fake"}}),
            )
            .await,
        "settings.update (jeton de pairing)",
    );
}
