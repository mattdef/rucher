use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rucher_core::Command as DomainCommand;
use rucher_protocol::{
    ModelInfo, Notification, NotificationMethod, PROTOCOL_VERSION, ProviderCapabilities,
    ProviderInfo, RestoreId, RuntimeMode, ServerStopping, SubagentStatus, ThreadId,
};
use rucher_providers::{
    FakeScenario, FakeStep, FakeTurn, PROVIDER_DESCRIPTORS, Provider, ProviderError, ProviderEvent,
    ProviderFuture, ProviderRegistry, ProviderSession, StartSessionParams, TurnPrompt,
};
use rucher_server::{
    AppState, AuthState, EffectWorker, Orchestrator, ProviderRuntime, Scopes, SharedRegistry,
    VcsExecutor, WorkerConfig, serve,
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

struct TestServer {
    addr: std::net::SocketAddr,
    admin_token: String,
    auth: Arc<AuthState>,
    state: Arc<AppState>,
    shutdown: CancellationToken,
    repo: TempDir,
    _data: TempDir,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
        self.task.abort();
    }
}

fn git(cwd: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git spawn");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn start_server() -> TestServer {
    let registry = ProviderRegistry::with_fake(FakeScenario {
        turns: vec![
            FakeTurn {
                steps: vec![
                    FakeStep::ThinkingDelta {
                        text: "Réfléchit".to_owned(),
                        delay_ms: 0,
                    },
                    FakeStep::TextDelta {
                        text: "Bonjour".to_owned(),
                        delay_ms: 0,
                    },
                    FakeStep::Complete {
                        usage: None,
                        delay_ms: 0,
                    },
                ],
            },
            FakeTurn {
                steps: vec![
                    FakeStep::TextDelta {
                        text: "Long".to_owned(),
                        delay_ms: 120,
                    },
                    FakeStep::Complete {
                        usage: None,
                        delay_ms: 0,
                    },
                ],
            },
            FakeTurn {
                steps: vec![
                    FakeStep::Subagent {
                        id: "sub-1".to_owned(),
                        name: "explorer".to_owned(),
                        status: SubagentStatus::Running,
                        summary: Some("analyse".to_owned()),
                        delay_ms: 0,
                    },
                    FakeStep::Subagent {
                        id: "sub-1".to_owned(),
                        name: "explorer".to_owned(),
                        status: SubagentStatus::Completed,
                        summary: Some("terminé".to_owned()),
                        delay_ms: 0,
                    },
                    FakeStep::TextDelta {
                        text: "Sous-agent terminé".to_owned(),
                        delay_ms: 0,
                    },
                    FakeStep::Complete {
                        usage: None,
                        delay_ms: 0,
                    },
                ],
            },
            FakeTurn {
                steps: vec![
                    FakeStep::Subagent {
                        id: "sub-long".to_owned(),
                        name: "long-task".to_owned(),
                        status: SubagentStatus::Running,
                        summary: Some("en cours".to_owned()),
                        delay_ms: 0,
                    },
                    FakeStep::TextDelta {
                        text: "travail long".to_owned(),
                        delay_ms: 1000,
                    },
                    FakeStep::Complete {
                        usage: None,
                        delay_ms: 0,
                    },
                ],
            },
        ],
    });
    start_server_with_registry(registry).await
}

async fn start_server_with_registry(registry: ProviderRegistry) -> TestServer {
    start_server_inner(registry, None).await
}

/// Serveur de test avec un `config.toml` temporaire explicite : les tests
/// `config.get`/`config.update` ne touchent jamais le vrai fichier utilisateur.
async fn start_server_with_config(registry: ProviderRegistry, config_path: PathBuf) -> TestServer {
    start_server_inner(registry, Some(config_path)).await
}

async fn start_server_inner(
    registry: ProviderRegistry,
    config_path: Option<PathBuf>,
) -> TestServer {
    let data = TempDir::new().unwrap();
    let repo = TempDir::new().unwrap();
    git(repo.path(), &["init", "-q"]);
    git(
        repo.path(),
        &["config", "user.email", "rucher@example.test"],
    );
    git(repo.path(), &["config", "user.name", "Rucher Test"]);
    std::fs::write(repo.path().join("README.md"), "initial\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-q", "-m", "init"]);

    let store = Store::open(data.path().join("rucher.db")).unwrap();
    // Un seul registre partageable pour le runtime, le VCS et l'état HTTP :
    // `config.update` doit être visible par les trois à chaud.
    let registry = SharedRegistry::new(Arc::new(registry));
    let vcs = Arc::new(Vcs::new(data.path().join("worktrees")));
    let orchestrator = Orchestrator::start(store.clone()).await.unwrap();
    let provider_runtime = Arc::new(ProviderRuntime::new(
        registry.clone(),
        orchestrator.clone(),
        store.clone(),
    ));
    let worker = Arc::new(EffectWorker::new(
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
    let shutdown = CancellationToken::new();
    let _workers = worker.spawn_for(&[rucher_store::Lane::Provider], shutdown.clone());
    let _vcs_workers = vcs_worker.spawn_for(&[rucher_store::Lane::Vcs], shutdown.clone());
    std::mem::forget(_workers);
    std::mem::forget(_vcs_workers);

    let (auth_inner, admin_token) = AuthState::new().unwrap();
    let auth = Arc::new(auth_inner);
    let mut state_builder = AppState::new(orchestrator, store, vcs, registry, auth.clone());
    if let Some(config_path) = config_path {
        state_builder = state_builder.with_config_path(config_path);
    }
    let state = Arc::new(state_builder);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let serve_state = state.clone();
    let task = tokio::spawn(async move {
        let _ = serve(listener, serve_state).await;
    });
    TestServer {
        addr,
        admin_token,
        auth,
        state,
        shutdown,
        repo,
        _data: data,
        task,
    }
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
        .unwrap_or_else(|| {
            panic!("réponse HTTP invalide: {:?}", &text[..text.len().min(300)]);
        });
    let body = text.split("\r\n\r\n").nth(1).unwrap_or("");
    let json = serde_json::from_str(body).unwrap_or(Value::Null);
    (status, json)
}

struct WsClient {
    stream: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next_id: u64,
    pending: Vec<Value>,
}

impl WsClient {
    async fn next_message(&mut self) -> Value {
        let message = tokio::time::timeout(Duration::from_secs(30), self.stream.next())
            .await
            .expect("timeout WS")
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
            let message = self.next_message().await;
            if message.get("id").and_then(Value::as_u64) == Some(id) {
                return match message.get("error") {
                    Some(error) => Err(error.clone()),
                    None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                };
            }
            self.pending.push(message);
        }
    }

    /// Lit la trame brute (texte exact reçu) de la prochaine notification
    /// `method` ; les autres messages sont rangés dans `pending` comme
    /// [`WsClient::notification`].
    async fn next_raw_notification(&mut self, method: &str) -> String {
        loop {
            let message = tokio::time::timeout(Duration::from_secs(30), self.stream.next())
                .await
                .expect("timeout WS")
                .expect("WS fermé")
                .expect("WS erreur");
            let text = match message {
                Message::Text(text) => text.to_string(),
                other => panic!("message inattendu: {other:?}"),
            };
            let parsed: Value = serde_json::from_str(&text).unwrap();
            if parsed["method"] == method {
                return text;
            }
            self.pending.push(parsed);
        }
    }

    async fn notification(&mut self, method: &str, predicate: impl Fn(&Value) -> bool) -> Value {
        if let Some(position) = self
            .pending
            .iter()
            .position(|n| n["method"] == method && predicate(&n["params"]))
        {
            return self.pending.remove(position);
        }
        loop {
            let message = self.next_message().await;
            if message["method"] == method && predicate(&message["params"]) {
                return message;
            }
            self.pending.push(message);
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
        pending: Vec::new(),
    })
}

#[tokio::test]
async fn malformed_jsonrpc_messages_keep_server_responsive() {
    let server = start_server().await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();

    let malformed = [
        "{",
        "null",
        "[]",
        "{}",
        r#"{"jsonrpc":"1.0","id":1,"method":"initialize"}"#,
        r#"{"jsonrpc":"2.0","id":10,"method":"methode.inconnue"}"#,
        r#"{"jsonrpc":"2.0","id":11,"method":"project.add","params":{"path":123}}"#,
        r#"{"jsonrpc":"2.0","id":12,"method":"thread.send","params":null}"#,
        r#"{"jsonrpc":"2.0","id":13,"method":"provider.models","params":{"providerId":"fake","projectId":"pas-un-uuid"}}"#,
        r#"{"jsonrpc":"2.0","id":14,"method":"thread.get","params":{}}"#,
        r#"{"jsonrpc":"2.0","id":15,"method":"thread.list","params":{"includeArchived":"oui"}}"#,
        r#"{"jsonrpc":"2.0","id":16,"method":"thread.rollback","params":{"threadId":123,"checkpointId":[]}}"#,
    ];
    for (index, raw) in malformed.iter().enumerate() {
        ws.stream
            .send(Message::Text((*raw).to_string().into()))
            .await
            .unwrap();
        let response = tokio::time::timeout(Duration::from_secs(30), ws.next_message())
            .await
            .unwrap_or_else(|_| panic!("timeout réponse erreur pour le cas {index}: {raw}"));
        assert!(
            response.get("error").is_some(),
            "cas {index} ({raw}) doit renvoyer une erreur JSON-RPC, reçu: {response}"
        );
    }

    // Générateur déterministe de chaînes invalides (fuzz léger du parseur WS).
    let mut seed = 0x1234_5678_9ABC_DEF0_u64;
    for index in 0..40 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let garbage = format!("pas-du-json-{index}-é😀-{seed:016x}");
        ws.stream.send(Message::Text(garbage.into())).await.unwrap();
        let response = tokio::time::timeout(Duration::from_secs(30), ws.next_message())
            .await
            .expect("timeout parse error");
        assert!(
            response.get("error").is_some(),
            "JSON invalide doit renvoyer une erreur: {response}"
        );
    }

    // Le serveur et la connexion restent opérationnels après les entrées malformées.
    let projects = ws.call("project.list", json!({})).await.unwrap();
    assert!(projects.get("projects").is_some());
}

#[tokio::test]
async fn pairing_flow_ws_auth_and_fake_run_over_rpc() {
    let server = start_server().await;

    // Mauvais jeton → 401 à l'upgrade.
    assert!(connect_ws(server.addr, "mauvais-jeton").await.is_err());

    // Endpoint admin protégé + loopback.
    let (status, _) = http_post(server.addr, "/admin/pairing-codes", None, None).await;
    assert_eq!(status, 401);
    let (status, body) = http_post(
        server.addr,
        "/admin/pairing-codes",
        Some(&server.admin_token),
        None,
    )
    .await;
    assert_eq!(status, 200);
    let code = body["code"].as_str().unwrap().to_owned();
    assert_eq!(code.len(), 8);
    assert!(body["expiresAt"].as_i64().unwrap() > 0);

    // Échange du code contre un jeton read+operate, usage unique.
    let (status, body) = http_post(
        server.addr,
        "/pair/redeem",
        None,
        Some(&json!({"code": code}).to_string()),
    )
    .await;
    assert_eq!(status, 200);
    let token = body["token"].as_str().unwrap().to_owned();
    let (status, _) = http_post(
        server.addr,
        "/pair/redeem",
        None,
        Some(&json!({"code": code}).to_string()),
    )
    .await;
    assert_eq!(status, 401);

    let mut ws = connect_ws(server.addr, &token).await.unwrap();

    // initialize obligatoire avant les autres méthodes.
    let error = ws.call("provider.list", json!({})).await.unwrap_err();
    assert_eq!(error["code"], -32600);
    let init = ws
        .call(
            "initialize",
            json!({"protocolVersion": PROTOCOL_VERSION, "clientName": "test"}),
        )
        .await
        .unwrap();
    assert_eq!(init["protocolVersion"], PROTOCOL_VERSION);
    assert_eq!(init["serverName"], "rucher");

    let providers = ws.call("provider.list", json!({})).await.unwrap();
    let providers = providers["providers"].as_array().unwrap();
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0]["id"], "fake");
    assert_eq!(providers[0]["available"], true);

    let project = ws
        .call(
            "project.add",
            json!({"path": server.repo.path().to_string_lossy()}),
        )
        .await
        .unwrap();
    let project_id = project["id"].as_str().unwrap().to_owned();
    let _ = server.repo; // le dépôt reste vivant
    let projects = ws.call("project.list", json!({})).await.unwrap();
    assert_eq!(projects["projects"][0]["id"], project_id);

    let models = ws
        .call(
            "provider.models",
            json!({"providerId": "fake", "projectId": project_id}),
        )
        .await
        .unwrap();
    let models = models["models"].as_array().unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0]["id"], "fake-fast");

    let bad_variant = ws
        .call(
            "thread.create",
            json!({
                "projectId": project_id,
                "title": "Variant invalide",
                "providerId": "fake",
                "modelId": "fake-fast",
                "modelVariant": "high",
                "runtimeMode": "auto",
                "useWorktree": false
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(bad_variant["code"], -32602);

    let detail = ws
        .call(
            "thread.create",
            json!({
                "projectId": project_id,
                "title": "Test RPC",
                "providerId": "fake",
                "modelId": "fake-fast",
                "runtimeMode": "auto",
                "useWorktree": false
            }),
        )
        .await
        .unwrap();
    let thread_id = detail["id"].as_str().unwrap().to_owned();
    assert_eq!(detail["status"], "idle");

    let list = ws.call("thread.list", json!({})).await.unwrap();
    assert_eq!(list["threads"][0]["id"], thread_id);

    // Envoi → streaming (run.delta), permission absente, run.completed.
    let sent = ws
        .call(
            "thread.send",
            json!({"threadId": thread_id, "content": "Salut"}),
        )
        .await
        .unwrap();
    assert_eq!(sent["queued"], false);
    let completed = ws
        .notification("run.completed", |params| {
            params["run"]["status"] == "completed" && params["message"]["content"] == "Bonjour"
        })
        .await;
    assert_eq!(completed["params"]["run"]["status"], "completed");
    assert!(
        ws.pending.iter().any(|n| n["method"] == "run.delta"
            && n["params"]["kind"] == "text"
            && n["params"]["delta"] == "Bonjour"),
        "delta texte attendu dans les notifications: {:?}",
        ws.pending
    );
    assert!(
        ws.pending
            .iter()
            .any(|n| n["method"] == "run.delta" && n["params"]["kind"] == "thinking")
    );
    assert!(ws.pending.iter().any(|n| n["method"] == "run.started"));

    // thread.get reflète le message assistant persisté.
    let detail = ws
        .call("thread.get", json!({"threadId": thread_id}))
        .await
        .unwrap();
    assert_eq!(detail["messages"].as_array().unwrap().len(), 2);
    assert_eq!(detail["runs"][0]["status"], "completed");

    // Stop pendant un run en streaming.
    ws.call(
        "thread.send",
        json!({"threadId": thread_id, "content": "Long"}),
    )
    .await
    .unwrap();
    let started = ws
        .notification("run.started", |params| {
            params["thread"]["id"] == thread_id && params["run"]["id"] != detail["runs"][0]["id"]
        })
        .await;
    let second_run = started["params"]["run"]["id"].as_str().unwrap().to_owned();
    let summary = ws
        .call("thread.stop", json!({"threadId": thread_id}))
        .await
        .unwrap();
    assert_eq!(summary["status"], "idle");
    let cancelled = ws
        .notification("run.completed", |params| {
            params["run"]["id"] == second_run && params["run"]["status"] == "cancelled"
        })
        .await;
    assert_eq!(cancelled["params"]["run"]["status"], "cancelled");

    let activity = ws
        .call("activity.list", json!({"threadId": thread_id}))
        .await
        .unwrap();
    assert!(activity["entries"].is_array());

    // Archivage : worktree supprimé si besoin, thread retiré des projections.
    let archived = ws
        .call("thread.archive", json!({"threadId": thread_id}))
        .await
        .unwrap();
    assert_eq!(archived["status"], "idle");
    let list_after_archive = ws.call("thread.list", json!({})).await.unwrap();
    assert!(list_after_archive["threads"].as_array().unwrap().is_empty());

    // Jeton lecture seule : les méthodes d'écriture sont refusées.
    let read_only = server.auth.issue_token(Scopes::READ).unwrap();
    let mut read_ws = connect_ws(server.addr, &read_only).await.unwrap();
    read_ws
        .call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();
    let denied = read_ws
        .call(
            "project.add",
            json!({"path": server.repo.path().to_string_lossy()}),
        )
        .await
        .unwrap_err();
    assert_eq!(denied["code"], -32001);
    let _ = &server.state;
}

/// Table de vérité des scopes RPC : toute méthode connue est classée et
/// contrôlée (lecture seule vs opérateur), y compris l'endpoint admin HTTP.
#[tokio::test]
async fn rpc_scopes_are_enforced_for_every_known_method() {
    const READ_METHODS: &[&str] = &[
        "agent.list",
        "provider.list",
        "provider.models",
        "project.list",
        "thread.list",
        "thread.get",
        "thread.search",
        "thread.commits",
        "thread.checkpointDiff",
        "thread.diff",
        "thread.queue.list",
        "thread.export",
        "fs.list",
        "fs.read",
        "fs.search",
        "terminal.list",
        "settings.get",
        "config.get",
        "activity.list",
    ];
    const OPERATE_METHODS: &[&str] = &[
        "project.add",
        "thread.create",
        "thread.update",
        "thread.send",
        "thread.stop",
        "thread.rollback",
        "thread.archive",
        "thread.unarchive",
        "thread.organize",
        "thread.fork",
        "thread.rewind",
        "thread.queue.edit",
        "thread.queue.remove",
        "thread.queue.promote",
        "permission.respond",
        "thread.commit",
        "thread.push",
        "thread.pr",
        "fs.write",
        "fs.mkdir",
        "fs.rename",
        "fs.move",
        "fs.delete",
        "terminal.create",
        "terminal.input",
        "terminal.resize",
        "terminal.close",
        "settings.update",
        "config.update",
        "agent.restartSession",
        "attachment.upload",
    ];
    let mut classified: Vec<&str> = READ_METHODS
        .iter()
        .chain(OPERATE_METHODS)
        .copied()
        .chain(std::iter::once(rucher_protocol::method_names::INITIALIZE))
        .collect();
    classified.sort_unstable();
    let mut expected = rucher_protocol::method_names::ALL.to_vec();
    expected.sort_unstable();
    assert_eq!(
        classified, expected,
        "chaque méthode RPC doit être classée read/operate (ou initialize)"
    );

    let server = start_server().await;
    let read_token = server.state.auth.issue_token(Scopes::READ).unwrap();
    let operate_token = server.state.auth.issue_token(Scopes::OPERATE).unwrap();

    let mut read_ws = connect_ws(server.addr, &read_token).await.unwrap();
    read_ws
        .call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();
    for method in READ_METHODS {
        let result = read_ws.call(method, json!({})).await;
        if let Err(error) = &result {
            assert_ne!(
                error["code"], -32001,
                "méthode de lecture refusée pour un jeton read: {method} -> {error}"
            );
        }
    }
    for method in OPERATE_METHODS {
        let error = read_ws.call(method, json!({})).await.expect_err(&format!(
            "méthode d'écriture acceptée avec un jeton read: {method}"
        ));
        assert_eq!(
            error["code"], -32001,
            "code d'erreur inattendu pour {method} avec jeton read: {error}"
        );
    }

    let mut operate_ws = connect_ws(server.addr, &operate_token).await.unwrap();
    operate_ws
        .call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();
    for method in READ_METHODS.iter().chain(OPERATE_METHODS) {
        let result = operate_ws.call(method, json!({})).await;
        if let Err(error) = &result {
            assert_ne!(
                error["code"], -32001,
                "méthode refusée pour un jeton operate: {method} -> {error}"
            );
        }
    }

    // Le scope admin reste réservé au jeton admin sur HTTP.
    for token in [&read_token, &operate_token] {
        let (status, _) = http_post(server.addr, "/admin/pairing-codes", Some(token), None).await;
        assert_eq!(
            status, 403,
            "l'endpoint admin doit refuser un jeton non-admin"
        );
    }
    let (status, _) = http_post(
        server.addr,
        "/admin/pairing-codes",
        Some(&server.admin_token),
        None,
    )
    .await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn agent_list_returns_builtin_catalog() {
    let server = start_server().await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();

    let result = ws.call("agent.list", json!({})).await.unwrap();
    let agents = result["agents"].as_array().unwrap();
    assert_eq!(agents.len(), 10);
    let ids: Vec<&str> = agents
        .iter()
        .map(|agent| agent["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec![
            "orchestrator",
            "explorer",
            "designer",
            "coder",
            "reviewer",
            "search",
            "architect",
            "tester",
            "docs",
            "security",
        ]
    );
    assert_eq!(agents[0]["delegates"], true);
    assert!(agents[0].get("runtimeMode").is_none());
    assert_eq!(agents[1]["runtimeMode"], "readOnly");
    assert_eq!(agents[3]["runtimeMode"], "auto");
    assert!(agents[1..].iter().all(|agent| agent["delegates"] == false));
}

#[tokio::test]
async fn config_get_missing_file_returns_known_providers_and_builtin_agents() {
    let config_dir = TempDir::new().unwrap();
    let config_path = config_dir.path().join("config.toml");
    let server = start_server_with_config(ProviderRegistry::with_fake_echo(), config_path).await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();

    let result = ws.call("config.get", json!({})).await.unwrap();
    assert_eq!(result["exists"], false);
    // Fichier absent : section `[notifications]` par défaut dans le snapshot.
    assert_eq!(result["notifications"]["desktop"], true);
    assert_eq!(result["notifications"]["longRunSeconds"], 30);
    assert_eq!(result["notifications"]["notifyPermission"], true);
    assert!(
        result.get("parseError").is_none_or(|value| value.is_null()),
        "parseError doit être absent sur un fichier absent: {result}"
    );
    let providers = result["providers"].as_array().unwrap();
    let ids: Vec<&str> = providers
        .iter()
        .map(|provider| provider["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec![
            "codex",
            "opencode",
            "vibe",
            "antigravity",
            "claude",
            "deepseek",
            "grok",
            "kimi",
            "muse",
            "copilot",
            "zcode"
        ]
    );
    let claude = providers
        .iter()
        .find(|provider| provider["id"] == "claude")
        .expect("provider claude dans le snapshot");
    assert_eq!(claude["label"], "Claude CLI");
    assert_eq!(claude["description"], "Claude Agent ACP (claude-agent-acp)");
    let deepseek = providers
        .iter()
        .find(|provider| provider["id"] == "deepseek")
        .expect("provider deepseek dans le snapshot");
    assert_eq!(deepseek["label"], "DeepSeek Harness");
    assert_eq!(
        deepseek["description"],
        "DeepSeek Harness ACP (dsh --profile acp)"
    );
    assert_eq!(deepseek["defaultArgs"], json!(["--profile", "acp"]));
    let grok = providers
        .iter()
        .find(|provider| provider["id"] == "grok")
        .expect("provider grok dans le snapshot");
    assert_eq!(grok["label"], "Grok Build");
    assert_eq!(grok["description"], "Grok Build ACP (grok agent stdio)");
    assert_eq!(grok["defaultArgs"], json!(["agent", "stdio"]));
    let kimi = providers
        .iter()
        .find(|provider| provider["id"] == "kimi")
        .expect("provider kimi dans le snapshot");
    assert_eq!(kimi["label"], "Kimi Code");
    assert_eq!(kimi["description"], "Kimi Code CLI ACP (kimi acp)");
    assert_eq!(kimi["defaultArgs"], json!(["acp"]));
    let muse = providers
        .iter()
        .find(|provider| provider["id"] == "muse")
        .expect("provider muse dans le snapshot");
    assert_eq!(muse["label"], "Muse Code");
    assert_eq!(muse["description"], "Muse Code ACP (muse acp)");
    assert_eq!(muse["defaultArgs"], json!(["acp"]));
    let copilot = providers
        .iter()
        .find(|provider| provider["id"] == "copilot")
        .expect("provider copilot dans le snapshot");
    assert_eq!(copilot["label"], "GitHub Copilot");
    assert_eq!(
        copilot["description"],
        "GitHub Copilot CLI ACP (copilot --acp --stdio)"
    );
    assert_eq!(copilot["defaultArgs"], json!(["--acp", "--stdio"]));
    let zcode = providers
        .iter()
        .find(|provider| provider["id"] == "zcode")
        .expect("provider zcode dans le snapshot");
    assert_eq!(zcode["label"], "Z.ai ZCode");
    assert_eq!(zcode["description"], "Z.ai ZCode ACP (zcode-acp-server)");
    // default_args vide : omis à la sérialisation (comme vibe/claude).
    assert!(zcode.get("defaultArgs").is_none_or(|value| value.is_null()));
    assert!(
        providers
            .iter()
            .all(|provider| provider["enabled"] == false),
        "providers connus désactivés sans fichier: {providers:?}"
    );
    let agents = result["agents"].as_array().unwrap();
    assert_eq!(agents.len(), 10);
    assert!(agents.iter().all(|agent| agent["builtIn"] == true));
    assert!(agents.iter().all(|agent| agent["enabled"] == true));
    assert_eq!(agents[0]["id"], "orchestrator");
    assert_eq!(agents[3]["id"], "coder");
}

#[tokio::test]
async fn config_get_snapshot_matches_provider_descriptors() {
    let config_dir = TempDir::new().unwrap();
    let config_path = config_dir.path().join("config.toml");
    let server = start_server_with_config(ProviderRegistry::with_fake_echo(), config_path).await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();

    let result = ws.call("config.get", json!({})).await.unwrap();
    let providers = result["providers"].as_array().unwrap();
    assert_eq!(
        providers.len(),
        PROVIDER_DESCRIPTORS.len(),
        "un snapshot par descripteur connu: {providers:?}"
    );
    for (snapshot, descriptor) in providers.iter().zip(PROVIDER_DESCRIPTORS.iter()) {
        assert_eq!(snapshot["id"], descriptor.id);
        assert_eq!(
            snapshot["label"], descriptor.label,
            "label {}",
            descriptor.id
        );
        assert_eq!(
            snapshot["description"], descriptor.description,
            "description {}",
            descriptor.id
        );
        // `defaultArgs` vide est omis à la sérialisation.
        let default_args: Vec<&str> = match snapshot.get("defaultArgs") {
            Some(Value::Array(args)) => args
                .iter()
                .map(|arg| arg.as_str().expect("defaultArgs textuels"))
                .collect(),
            _ => Vec::new(),
        };
        assert_eq!(
            default_args, descriptor.default_args,
            "defaultArgs {}",
            descriptor.id
        );
    }
}

#[tokio::test]
async fn config_update_preserves_other_sections_and_reloads_registry() {
    let config_dir = TempDir::new().unwrap();
    let config_path = config_dir.path().join("config.toml");
    let initial = "[server]\nport = 7878\n\n[notifications]\ndesktop = false\n\n[providers.fake]\nenabled = true\n";
    std::fs::write(&config_path, initial).unwrap();
    let server =
        start_server_with_config(ProviderRegistry::with_fake_echo(), config_path.clone()).await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();

    let updated = ws
        .call(
            "config.update",
            json!({
                "providers": [
                    { "id": "codex", "enabled": false, "command": "codex", "args": ["app-server"] },
                    { "id": "fake", "enabled": true, "command": "/bin/fake-test", "args": ["--scenario", "x"] }
                ],
                "agents": [
                    { "id": "coder", "providerId": "fake", "modelId": "fake-fast", "modelVariant": "high" }
                ]
            }),
        )
        .await
        .unwrap();
    assert_eq!(updated["exists"], true);
    // Le snapshot retourné par `config.update` inclut `[notifications]`
    // préservée du fichier (lecture best-effort, défauts pour le reste).
    assert_eq!(updated["notifications"]["desktop"], false);
    assert_eq!(updated["notifications"]["longRunSeconds"], 30);
    assert_eq!(updated["notifications"]["notifyPermission"], true);
    let providers = updated["providers"].as_array().unwrap();
    let fake = providers
        .iter()
        .find(|provider| provider["id"] == "fake")
        .expect("provider fake dans le snapshot");
    assert_eq!(fake["enabled"], true);
    assert_eq!(fake["command"], "/bin/fake-test");
    assert_eq!(fake["args"], json!(["--scenario", "x"]));
    assert_eq!(fake["available"], true);
    let codex = providers
        .iter()
        .find(|provider| provider["id"] == "codex")
        .expect("provider codex dans le snapshot");
    assert_eq!(codex["enabled"], false);
    assert_eq!(codex["command"], "codex");
    assert_eq!(codex["args"], json!(["app-server"]));
    let coder = updated["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["id"] == "coder")
        .expect("agent coder dans le snapshot");
    assert_eq!(coder["providerId"], "fake");
    assert_eq!(coder["modelId"], "fake-fast");
    assert_eq!(coder["modelVariant"], "high");

    // Le fichier réécrit conserve les sections non touchées.
    let written = std::fs::read_to_string(&config_path).unwrap();
    assert!(written.contains("[server]"), "fichier réécrit:\n{written}");
    assert!(written.contains("7878"), "fichier réécrit:\n{written}");
    assert!(
        written.contains("[notifications]"),
        "fichier réécrit:\n{written}"
    );
    assert!(
        written.contains("desktop = false"),
        "fichier réécrit:\n{written}"
    );
    assert!(written.contains("fake-test"), "fichier réécrit:\n{written}");
    assert!(
        written.contains("[providers.codex]"),
        "fichier réécrit:\n{written}"
    );
    assert!(
        written.contains("enabled = false"),
        "fichier réécrit:\n{written}"
    );
    assert!(
        written.contains("[agents.coder]"),
        "fichier réécrit:\n{written}"
    );
    assert!(written.contains("fake-fast"), "fichier réécrit:\n{written}");
    assert!(written.contains("high"), "fichier réécrit:\n{written}");

    // Rechargement à chaud : agent.list reflète immédiatement la mise à jour.
    let listed = ws.call("agent.list", json!({})).await.unwrap();
    let listed_coder = listed["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["id"] == "coder")
        .expect("coder dans agent.list");
    assert_eq!(listed_coder["providerId"], "fake");
    assert_eq!(listed_coder["modelId"], "fake-fast");
    assert_eq!(listed_coder["modelVariant"], "high");
}

#[tokio::test]
async fn config_update_preserves_instructions_file_entry() {
    let config_dir = TempDir::new().unwrap();
    let config_path = config_dir.path().join("config.toml");
    std::fs::write(
        config_dir.path().join("coder.md"),
        "Consignes coder depuis un fichier.\n",
    )
    .unwrap();
    let initial =
        "[providers.fake]\nenabled = true\n\n[agents.coder]\ninstructions_file = 'coder.md'\n";
    std::fs::write(&config_path, initial).unwrap();
    let server =
        start_server_with_config(ProviderRegistry::with_fake_echo(), config_path.clone()).await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();

    ws.call(
        "config.update",
        json!({
            "providers": [],
            "agents": [
                { "id": "coder", "providerId": "fake", "modelId": "fake-fast" }
            ]
        }),
    )
    .await
    .unwrap();

    // `instructions_file` survit au round-trip TOML de `config.update`
    // (qui ne touche que provider/model/variant) et le fichier est relu
    // contre le répertoire de `config.toml` lors de la reconstruction.
    let written = std::fs::read_to_string(&config_path).unwrap();
    assert!(
        written.contains("instructions_file"),
        "instructions_file perdu:\n{written}"
    );
    assert!(written.contains("coder.md"), "fichier réécrit:\n{written}");
    assert!(written.contains("fake-fast"), "fichier réécrit:\n{written}");
}

#[tokio::test]
async fn config_update_rejects_unknown_agent_provider_without_writing() {
    let config_dir = TempDir::new().unwrap();
    let config_path = config_dir.path().join("config.toml");
    let initial = "[server]\nport = 7878\n\n[providers.fake]\nenabled = true\n";
    std::fs::write(&config_path, initial).unwrap();
    let server =
        start_server_with_config(ProviderRegistry::with_fake_echo(), config_path.clone()).await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();

    let error = ws
        .call(
            "config.update",
            json!({
                "providers": [],
                "agents": [{ "id": "coder", "providerId": "nope" }]
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(error["code"], -32602, "rejet attendu: {error}");
    assert!(
        error["message"]
            .as_str()
            .unwrap_or_default()
            .contains("nope"),
        "message actionnable attendu: {error}"
    );
    assert_eq!(std::fs::read_to_string(&config_path).unwrap(), initial);
    let listed = ws.call("agent.list", json!({})).await.unwrap();
    let coder = listed["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["id"] == "coder")
        .unwrap();
    assert!(coder.get("providerId").is_none_or(|value| value.is_null()));
}

#[tokio::test]
async fn config_invalid_toml_reports_parse_error_and_update_preserves_file() {
    let config_dir = TempDir::new().unwrap();
    let config_path = config_dir.path().join("config.toml");
    let initial = "[providers.codex\n";
    std::fs::write(&config_path, initial).unwrap();
    let server =
        start_server_with_config(ProviderRegistry::with_fake_echo(), config_path.clone()).await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();

    let result = ws.call("config.get", json!({})).await.unwrap();
    assert_eq!(result["exists"], true);
    assert!(
        result["parseError"]
            .as_str()
            .is_some_and(|text| !text.is_empty()),
        "parseError attendu: {result}"
    );
    let providers = result["providers"].as_array().unwrap();
    assert!(
        providers.iter().any(|provider| provider["id"] == "codex"),
        "providers connus par défaut: {providers:?}"
    );
    assert_eq!(result["agents"].as_array().unwrap().len(), 10);

    let error = ws
        .call(
            "config.update",
            json!({
                "providers": [{ "id": "codex", "enabled": true }],
                "agents": []
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(error["code"], -32602, "rejet attendu: {error}");
    assert_eq!(std::fs::read_to_string(&config_path).unwrap(), initial);
}

#[tokio::test]
async fn thread_create_and_update_carry_agent_id() {
    let server = start_server().await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();
    let project = ws
        .call(
            "project.add",
            json!({"path": server.repo.path().to_string_lossy()}),
        )
        .await
        .unwrap();
    let project_id = project["id"].as_str().unwrap().to_owned();

    // Agent inconnu : refusé, et aucun thread n'est créé.
    let unknown = ws
        .call(
            "thread.create",
            json!({
                "projectId": project_id,
                "title": "Agent inconnu",
                "providerId": "fake",
                "modelId": "fake-fast",
                "agentId": "inconnu",
                "runtimeMode": "auto",
                "useWorktree": false
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(unknown["code"], -32602, "{unknown}");
    let blank = ws
        .call(
            "thread.create",
            json!({
                "projectId": project_id,
                "title": "Agent vide",
                "providerId": "fake",
                "modelId": "fake-fast",
                "agentId": "   ",
                "runtimeMode": "auto",
                "useWorktree": false
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(blank["code"], -32602, "{blank}");
    let list = ws.call("thread.list", json!({})).await.unwrap();
    assert!(list["threads"].as_array().unwrap().is_empty());

    let detail = ws
        .call(
            "thread.create",
            json!({
                "projectId": project_id,
                "title": "Avec orchestrateur",
                "providerId": "fake",
                "modelId": "fake-fast",
                "agentId": "orchestrator",
                "runtimeMode": "auto",
                "useWorktree": false
            }),
        )
        .await
        .unwrap();
    assert_eq!(detail["agentId"], "orchestrator");
    let thread_id = detail["id"].as_str().unwrap().to_owned();

    let updated = ws
        .call(
            "thread.update",
            json!({"threadId": thread_id, "agentId": "coder"}),
        )
        .await
        .unwrap();
    assert_eq!(updated["agentId"], "coder");

    let got = ws
        .call("thread.get", json!({"threadId": thread_id}))
        .await
        .unwrap();
    assert_eq!(got["agentId"], "coder");
}

#[tokio::test]
async fn pairing_redeem_rate_limit_is_enforced_over_http() {
    let server = start_server().await;
    let invalid = json!({ "code": "AAAAAAAA" }).to_string();
    for attempt in 1..=10 {
        let (status, _) = http_post(server.addr, "/pair/redeem", None, Some(&invalid)).await;
        assert_eq!(status, 401, "tentative {attempt} doit être rejetée en 401");
    }
    let (status, body) = http_post(server.addr, "/pair/redeem", None, Some(&invalid)).await;
    assert_eq!(status, 429, "la 11e tentative doit être limitée: {body}");

    // Même un code valide est refusé tant que la fenêtre de rate-limit est pleine.
    let (status, body) = http_post(
        server.addr,
        "/admin/pairing-codes",
        Some(&server.admin_token),
        None,
    )
    .await;
    assert_eq!(status, 200);
    let code = body["code"].as_str().unwrap().to_owned();
    let (status, _) = http_post(
        server.addr,
        "/pair/redeem",
        None,
        Some(&json!({ "code": code }).to_string()),
    )
    .await;
    assert_eq!(status, 429);
}

#[tokio::test]
async fn local_directory_project_runs_without_git_and_rejects_worktree() {
    let server = start_server().await;
    let local = TempDir::new().unwrap();
    std::fs::write(local.path().join("notes.txt"), "local\n").unwrap();

    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();
    let project = ws
        .call(
            "project.add",
            json!({"path": local.path().to_string_lossy()}),
        )
        .await
        .unwrap();
    assert_eq!(project["isGit"], false);
    let project_id = project["id"].as_str().unwrap().to_owned();

    let err = ws
        .call(
            "thread.create",
            json!({
                "projectId": project_id,
                "providerId": "fake",
                "modelId": "fake-fast",
                "runtimeMode": "auto",
                "useWorktree": true
            }),
        )
        .await
        .unwrap_err();
    assert!(
        err["message"]
            .as_str()
            .unwrap_or_default()
            .contains("projet local sans Git")
    );

    let detail = ws
        .call(
            "thread.create",
            json!({
                "projectId": project_id,
                "title": "Local",
                "providerId": "fake",
                "modelId": "fake-fast",
                "runtimeMode": "auto",
                "useWorktree": false
            }),
        )
        .await
        .unwrap();
    assert!(detail.get("worktree").is_none());
    let thread_id = detail["id"].as_str().unwrap().to_owned();

    let sent = ws
        .call(
            "thread.send",
            json!({"threadId": thread_id, "content": "Salut"}),
        )
        .await
        .unwrap();
    assert_eq!(sent["queued"], false);
    let completed = ws
        .notification("run.completed", |params| {
            params["run"]["status"] == "completed" && params["message"]["content"] == "Bonjour"
        })
        .await;
    assert_eq!(completed["params"]["run"]["status"], "completed");

    let diff_err = ws
        .call("thread.diff", json!({"threadId": thread_id}))
        .await
        .unwrap_err();
    assert!(
        diff_err["message"]
            .as_str()
            .unwrap_or_default()
            .contains("worktree Git")
    );
    let _ = &local;
}

#[tokio::test]
async fn git_project_thread_without_worktree_supports_diff_checkpoint_rewind_and_commit() {
    let server = start_server().await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();
    let project = ws
        .call(
            "project.add",
            json!({"path": server.repo.path().to_string_lossy()}),
        )
        .await
        .unwrap();
    assert_eq!(project["isGit"], true);
    let project_id = project["id"].as_str().unwrap().to_owned();

    // Thread Git sans worktree (le défaut `useWorktree=false`) : toutes les
    // opérations Git doivent se résoudre sur le dépôt du projet.
    let detail = ws
        .call(
            "thread.create",
            json!({
                "projectId": project_id,
                "title": "Git sans worktree",
                "providerId": "fake",
                "modelId": "fake-fast",
                "runtimeMode": "auto",
                "useWorktree": false
            }),
        )
        .await
        .unwrap();
    assert!(detail.get("worktree").is_none_or(|value| value.is_null()));
    let thread_id = detail["id"].as_str().unwrap().to_owned();
    let repo = server.repo.path();
    let readme = repo.join("README.md");
    std::fs::write(&readme, "initial\navant-run\n").unwrap();
    std::fs::write(repo.join("nouveau.txt"), "contenu sans worktree\nligne2\n").unwrap();

    // Diff non commité sur le dépôt projet, fichier non suivi inclus.
    let diff = ws
        .call(
            "thread.diff",
            json!({"threadId": thread_id, "scope": "uncommitted"}),
        )
        .await
        .unwrap();
    let nouveau = diff["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["path"] == "nouveau.txt")
        .expect("nouveau.txt dans le diff sans worktree");
    assert_eq!(nouveau["additions"], 2);
    let patch = nouveau["patch"].as_str().expect("patch du non suivi");
    assert!(patch.contains("new file mode 100644"), "{patch}");
    assert!(patch.contains("+contenu sans worktree"), "{patch}");
    assert!(
        diff["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|file| file["path"] == "README.md")
    );

    // Commits et diff d'un commit précis, toujours sans worktree.
    let commits = ws
        .call("thread.commits", json!({"threadId": thread_id, "limit": 5}))
        .await
        .unwrap();
    assert_eq!(commits["commits"].as_array().unwrap().len(), 1);
    let head = commits["commits"][0]["hash"].as_str().unwrap().to_owned();
    let commit_diff = ws
        .call(
            "thread.diff",
            json!({"threadId": thread_id, "scope": "commit", "commit": head}),
        )
        .await
        .unwrap();
    assert!(
        commit_diff["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|file| file["path"] == "README.md")
    );

    // Run fake : le checkpoint doit être capturé sur le dépôt projet.
    let sent = ws
        .call(
            "thread.send",
            json!({"threadId": thread_id, "content": "Bonjour"}),
        )
        .await
        .unwrap();
    assert_eq!(sent["queued"], false);
    ws.notification("run.completed", |params| {
        params["thread"]["id"] == thread_id
    })
    .await;
    let detail = wait_for_detail(&mut ws, &thread_id, |detail| {
        !detail["checkpoints"].as_array().unwrap().is_empty()
    })
    .await;
    let checkpoint_id = detail["checkpoints"][0]["id"].as_str().unwrap().to_owned();

    // Modifications postérieures au checkpoint.
    std::fs::write(&readme, "initial\navant-run\napres-run\n").unwrap();
    std::fs::write(repo.join("apres.txt"), "apres checkpoint\n").unwrap();

    // `thread.checkpointDiff` : écart checkpoint -> arbre courant.
    let checkpoint_diff = ws
        .call(
            "thread.checkpointDiff",
            json!({"threadId": thread_id, "checkpointId": checkpoint_id}),
        )
        .await
        .unwrap();
    let apres = checkpoint_diff["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["path"] == "apres.txt")
        .expect("apres.txt dans le checkpointDiff");
    assert_eq!(apres["additions"], 1);
    assert!(
        apres["patch"]
            .as_str()
            .is_some_and(|patch| patch.contains("+apres checkpoint"))
    );

    // Diff du tour : contenu capturé par le checkpoint du run.
    let turn = ws
        .call(
            "thread.diff",
            json!({"threadId": thread_id, "scope": "turn"}),
        )
        .await
        .unwrap();
    let turn_nouveau = turn["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["path"] == "nouveau.txt")
        .expect("nouveau.txt dans le diff du tour");
    assert!(
        turn_nouveau["patch"]
            .as_str()
            .is_some_and(|patch| patch.contains("+contenu sans worktree"))
    );

    // Rewind avec restauration des fichiers sur le dépôt projet : retour à
    // la baseline capturée à la création du thread (avant le run).
    let first_user_id = detail["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "user")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let rewound = ws
        .call(
            "thread.rewind",
            json!({
                "threadId": thread_id,
                "fromMessageId": first_user_id,
                "restoreFiles": true
            }),
        )
        .await
        .unwrap();
    assert_eq!(rewound["messages"].as_array().unwrap().len(), 0);
    // `git restore` peut réécrire le fichier en CRLF (autocrlf Windows).
    assert_eq!(
        std::fs::read_to_string(&readme)
            .unwrap()
            .replace("\r\n", "\n"),
        "initial\n"
    );
    assert!(!repo.join("nouveau.txt").exists());
    assert!(!repo.join("apres.txt").exists());

    // Commit sur le dépôt projet (toujours sans worktree).
    std::fs::write(repo.join("post-rewind.txt"), "apres rewind\n").unwrap();
    let committed = ws
        .call(
            "thread.commit",
            json!({"threadId": thread_id, "message": "feat sans worktree"}),
        )
        .await
        .unwrap();
    let committed_hash = committed["commit"].as_str().unwrap().to_owned();
    assert_eq!(committed_hash.len(), 40);
    assert!(!committed["branch"].as_str().unwrap().is_empty());
    let commits = ws
        .call("thread.commits", json!({"threadId": thread_id, "limit": 5}))
        .await
        .unwrap();
    assert_eq!(commits["commits"][0]["hash"], committed_hash);
    assert_eq!(commits["commits"][0]["summary"], "feat sans worktree");
    let clean = ws
        .call(
            "thread.diff",
            json!({"threadId": thread_id, "scope": "uncommitted"}),
        )
        .await
        .unwrap();
    assert!(clean["files"].as_array().unwrap().is_empty());

    // Fork sans worktree d'un projet Git : sa baseline est capturée sur le
    // dépôt projet dès la création du fork.
    let fork = ws
        .call(
            "thread.fork",
            json!({"threadId": thread_id, "useWorktree": false}),
        )
        .await
        .unwrap();
    let fork_id = fork["id"].as_str().unwrap().to_owned();
    assert!(fork.get("worktree").is_none_or(|value| value.is_null()));
    let fork_baseline_ref = Vcs::baseline_ref(fork_id.parse::<ThreadId>().unwrap());
    assert!(
        server
            .state
            .vcs
            .resolve_ref(repo, &fork_baseline_ref)
            .await
            .unwrap()
            .is_some(),
        "baseline du fork sans worktree présente sur le dépôt projet"
    );

    // Archivage : la baseline `refs/rucher/...` du thread sans worktree est
    // purgée du dépôt projet, comme pour un thread avec worktree.
    let baseline_ref = Vcs::baseline_ref(thread_id.parse::<ThreadId>().unwrap());
    assert!(
        server
            .state
            .vcs
            .resolve_ref(repo, &baseline_ref)
            .await
            .unwrap()
            .is_some(),
        "baseline présente avant archivage"
    );
    ws.call(
        "thread.archive",
        json!({"threadId": thread_id, "force": false}),
    )
    .await
    .unwrap();
    assert!(
        server
            .state
            .vcs
            .resolve_ref(repo, &baseline_ref)
            .await
            .unwrap()
            .is_none(),
        "baseline purgée après archivage"
    );
}

async fn wait_for_detail(
    ws: &mut WsClient,
    thread_id: &str,
    predicate: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        let detail = ws
            .call("thread.get", json!({"threadId": thread_id}))
            .await
            .unwrap();
        if predicate(&detail) {
            return detail;
        }
        if tokio::time::Instant::now() > deadline {
            panic!("timeout waiting detail: {detail}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn parity_core_rpc_features() {
    let server = start_server().await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();
    let project = ws
        .call(
            "project.add",
            json!({"path": server.repo.path().to_string_lossy()}),
        )
        .await
        .unwrap();
    let project_id = project["id"].as_str().unwrap().to_owned();
    let detail = ws
        .call(
            "thread.create",
            json!({
                "projectId": project_id,
                "title": "Parité",
                "providerId": "fake",
                "modelId": "fake-fast",
                "runtimeMode": "auto",
                "useWorktree": true
            }),
        )
        .await
        .unwrap();
    let thread_id = detail["id"].as_str().unwrap().to_owned();
    let worktree = detail["worktree"]["path"].as_str().unwrap().to_owned();
    std::fs::write(Path::new(&worktree).join("nouveau.txt"), "contenu\n").unwrap();

    // Run + checkpoint.
    let sent = ws
        .call(
            "thread.send",
            json!({"threadId": thread_id, "content": "Bonjour"}),
        )
        .await
        .unwrap();
    assert_eq!(sent["queued"], false);
    ws.notification("run.completed", |params| {
        params["thread"]["id"] == thread_id
    })
    .await;
    let detail = wait_for_detail(&mut ws, &thread_id, |detail| {
        !detail["checkpoints"].as_array().unwrap().is_empty()
    })
    .await;
    assert_eq!(detail["messages"].as_array().unwrap().len(), 2);

    // Diff scopes.
    let uncommitted = ws
        .call(
            "thread.diff",
            json!({"threadId": thread_id, "scope": "uncommitted"}),
        )
        .await
        .unwrap();
    assert!(
        uncommitted["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|file| file["path"] == "nouveau.txt")
    );
    let turn = ws
        .call(
            "thread.diff",
            json!({"threadId": thread_id, "scope": "turn"}),
        )
        .await
        .unwrap();
    assert!(
        turn["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|file| file["path"] == "nouveau.txt")
    );
    let branch = ws
        .call(
            "thread.diff",
            json!({"threadId": thread_id, "scope": "branch"}),
        )
        .await
        .unwrap();
    assert!(
        branch["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|file| file["path"] == "nouveau.txt")
    );
    let commits = ws
        .call("thread.commits", json!({"threadId": thread_id, "limit": 5}))
        .await
        .unwrap();
    let head = commits["commits"][0]["hash"].as_str().unwrap().to_owned();
    let commit_diff = ws
        .call(
            "thread.diff",
            json!({"threadId": thread_id, "scope": "commit", "commit": head}),
        )
        .await
        .unwrap();
    assert!(!commit_diff["files"].as_array().unwrap().is_empty());

    // Thread update + mode validation.
    let updated = ws
        .call(
            "thread.update",
            json!({
                "threadId": thread_id,
                "modelId": "fake-reasoning",
                "runtimeMode": "fullAccess"
            }),
        )
        .await
        .unwrap();
    assert_eq!(updated["modelId"], "fake-reasoning");
    assert_eq!(updated["runtimeMode"], "fullAccess");
    let invalid_mode = ws
        .call(
            "thread.update",
            json!({"threadId": thread_id, "runtimeMode": "autoAcceptEdits"}),
        )
        .await
        .unwrap_err();
    assert_eq!(invalid_mode["code"], -32602);

    // Organisation.
    let organized = ws
        .call(
            "thread.organize",
            json!({
                "threadId": thread_id,
                "title": "Renommé",
                "pinned": true,
                "settled": true,
                "snoozedUntil": 1234567890,
                "markRead": true
            }),
        )
        .await
        .unwrap();
    assert_eq!(organized["title"], "Renommé");
    assert_eq!(organized["pinned"], true);
    assert_eq!(organized["settled"], true);
    assert_eq!(organized["snoozedUntil"], 1234567890);
    assert_eq!(organized["unread"], false);

    // Recherche.
    let search = ws
        .call("thread.search", json!({"query": "Bonjour"}))
        .await
        .unwrap();
    assert!(
        search["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["kind"] == "message")
    );
    let search_title = ws
        .call("thread.search", json!({"query": "Renommé"}))
        .await
        .unwrap();
    assert!(
        search_title["threads"]
            .as_array()
            .unwrap()
            .iter()
            .any(|thread| thread["id"] == thread_id)
    );

    // File de messages : queue, edit, promote, remove, stop.
    ws.call(
        "thread.send",
        json!({"threadId": thread_id, "content": "Long"}),
    )
    .await
    .unwrap();
    let queued1 = ws
        .call(
            "thread.send",
            json!({"threadId": thread_id, "content": "Queued 1"}),
        )
        .await
        .unwrap();
    assert_eq!(queued1["queued"], true);
    let queued2 = ws
        .call(
            "thread.send",
            json!({"threadId": thread_id, "content": "Queued 2"}),
        )
        .await
        .unwrap();
    assert_eq!(queued2["queued"], true);
    let queue = ws
        .call("thread.queue.list", json!({"threadId": thread_id}))
        .await
        .unwrap();
    let turns = queue["turns"].as_array().unwrap();
    assert_eq!(turns.len(), 2);
    let first_run = turns[0]["run"]["id"].as_str().unwrap().to_owned();
    let second_run = turns[1]["run"]["id"].as_str().unwrap().to_owned();
    let edited = ws
        .call(
            "thread.queue.edit",
            json!({"threadId": thread_id, "runId": first_run, "content": "Queued 1 edited"}),
        )
        .await
        .unwrap();
    assert_eq!(edited["turns"][0]["message"]["content"], "Queued 1 edited");
    let promoted = ws
        .call(
            "thread.queue.promote",
            json!({"threadId": thread_id, "runId": second_run}),
        )
        .await
        .unwrap();
    assert_eq!(promoted["turns"][0]["run"]["id"], second_run);
    let removed = ws
        .call(
            "thread.queue.remove",
            json!({"threadId": thread_id, "runId": first_run}),
        )
        .await
        .unwrap();
    assert_eq!(removed["turns"].as_array().unwrap().len(), 1);
    ws.call("thread.stop", json!({"threadId": thread_id}))
        .await
        .unwrap();
    let detail = wait_for_detail(&mut ws, &thread_id, |detail| {
        detail["queue"].as_array().unwrap().is_empty() && detail["status"] == "idle"
    })
    .await;
    let last_user = detail["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|message| message["role"] == "user")
        .unwrap();
    let last_user_id = last_user["id"].as_str().unwrap().to_owned();

    // Fork + rewind.
    let forked = ws
        .call(
            "thread.fork",
            json!({"threadId": thread_id, "fromMessageId": last_user_id}),
        )
        .await
        .unwrap();
    assert_ne!(forked["id"], thread_id);
    assert!(!forked["messages"].as_array().unwrap().is_empty());
    let rewound = ws
        .call(
            "thread.rewind",
            json!({"threadId": thread_id, "fromMessageId": last_user_id, "restoreFiles": false}),
        )
        .await
        .unwrap();
    assert!(
        rewound["messages"].as_array().unwrap().len()
            < detail["messages"].as_array().unwrap().len()
    );

    // Fichiers.
    let files = ws
        .call("fs.list", json!({"threadId": thread_id}))
        .await
        .unwrap();
    assert!(
        files["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["path"] == "README.md")
    );
    let read = ws
        .call(
            "fs.read",
            json!({"threadId": thread_id, "path": "README.md"}),
        )
        .await
        .unwrap();
    let hash = read["hash"].as_str().unwrap().to_owned();
    let written = ws
        .call(
            "fs.write",
            json!({"threadId": thread_id, "path": "README.md", "content": "modifié\n", "expectedHash": hash}),
        )
        .await
        .unwrap();
    assert!(written["hash"].as_str().is_some());
    let conflict = ws
        .call(
            "fs.write",
            json!({"threadId": thread_id, "path": "README.md", "content": "x", "expectedHash": hash}),
        )
        .await
        .unwrap_err();
    assert_eq!(conflict["code"], -32602);
    let traversal = ws
        .call(
            "fs.read",
            json!({"threadId": thread_id, "path": "../secret.txt"}),
        )
        .await
        .unwrap_err();
    assert_eq!(traversal["code"], -32602);

    // Paramètres + restart session.
    let settings = ws.call("settings.get", json!({})).await.unwrap();
    assert!(!settings["providers"].as_array().unwrap().is_empty());
    let updated_settings = ws
        .call(
            "settings.update",
            json!({"defaults": {"followUpMode": "steer", "runtimeMode": "fullAccess", "useWorktree": true}}),
        )
        .await
        .unwrap();
    assert_eq!(updated_settings["defaults"]["followUpMode"], "steer");
    assert_eq!(updated_settings["defaults"]["useWorktree"], true);
    let restarted = ws
        .call("agent.restartSession", json!({"threadId": thread_id}))
        .await
        .unwrap();
    assert_eq!(restarted["cleared"], true);

    // Terminal serveur.
    let terminal = ws
        .call(
            "terminal.create",
            json!({"threadId": thread_id, "cols": 80, "rows": 24}),
        )
        .await
        .unwrap();
    let terminal_id = terminal["id"].as_str().unwrap().to_owned();
    tokio::time::sleep(Duration::from_millis(300)).await;
    ws.call(
        "terminal.input",
        json!({"threadId": thread_id, "terminalId": terminal_id, "data": "echo rucher-terminal\r"}),
    )
    .await
    .unwrap();
    let mut collected = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while !collected.contains("rucher-terminal") {
        assert!(
            tokio::time::Instant::now() < deadline,
            "sortie terminal non reçue: {collected:?}"
        );
        let output = ws
            .notification("terminal.output", |params| {
                params["terminalId"] == terminal_id
            })
            .await;
        if let Some(data) = output["params"]["data"].as_str() {
            collected.push_str(data);
        }
    }
    ws.call(
        "terminal.close",
        json!({"threadId": thread_id, "terminalId": terminal_id}),
    )
    .await
    .unwrap();
    let terminals = ws
        .call("terminal.list", json!({"threadId": thread_id}))
        .await
        .unwrap();
    assert!(terminals["terminals"].as_array().unwrap().is_empty());

    // Sous-agent (3e tour fake).
    ws.call(
        "thread.send",
        json!({"threadId": thread_id, "content": "Lance un sous-agent"}),
    )
    .await
    .unwrap();
    ws.notification("run.completed", |params| {
        params["thread"]["id"] == thread_id
    })
    .await;
    let detail = wait_for_detail(&mut ws, &thread_id, |detail| {
        !detail["subagents"].as_array().unwrap().is_empty()
    })
    .await;
    assert_eq!(detail["subagents"][0]["name"], "explorer");

    // Arrêt d'un run : les sous-agents actifs passent en `cancelled`.
    ws.call(
        "thread.send",
        json!({"threadId": thread_id, "content": "Tâche longue"}),
    )
    .await
    .unwrap();
    let detail = wait_for_detail(&mut ws, &thread_id, |detail| {
        detail["subagents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|subagent| subagent["id"] == "sub-long" && subagent["status"] == "running")
    })
    .await;
    assert!(
        detail["subagents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|subagent| subagent["name"] == "long-task")
    );
    ws.notification("subagent.updated", |params| {
        params["subagent"]["id"] == "sub-long" && params["subagent"]["status"] == "running"
    })
    .await;
    ws.call("thread.stop", json!({"threadId": thread_id}))
        .await
        .unwrap();
    let detail = wait_for_detail(&mut ws, &thread_id, |detail| {
        detail["subagents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|subagent| subagent["id"] == "sub-long" && subagent["status"] == "cancelled")
    })
    .await;
    assert!(
        detail["subagents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|subagent| subagent["id"] == "sub-long" && subagent["status"] == "cancelled")
    );

    // Archivage / désarchivage / listing.
    ws.call(
        "thread.archive",
        json!({"threadId": thread_id, "force": true}),
    )
    .await
    .unwrap();
    let active_list = ws.call("thread.list", json!({})).await.unwrap();
    assert!(
        !active_list["threads"]
            .as_array()
            .unwrap()
            .iter()
            .any(|thread| thread["id"] == thread_id)
    );
    let all_list = ws
        .call("thread.list", json!({"includeArchived": true}))
        .await
        .unwrap();
    assert!(
        all_list["threads"]
            .as_array()
            .unwrap()
            .iter()
            .any(|thread| thread["id"] == thread_id && thread["archived"] == true)
    );
    let unarchived = ws
        .call("thread.unarchive", json!({"threadId": thread_id}))
        .await
        .unwrap();
    assert_eq!(unarchived["archived"], false);
}

#[tokio::test]
async fn missing_project_directory_is_rejected_with_clear_error() {
    let server = start_server().await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();
    let project_dir = TempDir::new().unwrap();
    let project = ws
        .call(
            "project.add",
            json!({"path": project_dir.path().to_string_lossy()}),
        )
        .await
        .unwrap();
    let project_id = project["id"].as_str().unwrap().to_owned();
    let detail = ws
        .call(
            "thread.create",
            json!({
                "projectId": project_id,
                "title": "Thread valide",
                "providerId": "fake",
                "modelId": "fake-fast",
                "runtimeMode": "auto",
                "useWorktree": false
            }),
        )
        .await
        .unwrap();
    let thread_id = detail["id"].as_str().unwrap().to_owned();
    drop(project_dir);

    let models_err = ws
        .call(
            "provider.models",
            json!({"providerId": "fake", "projectId": project_id}),
        )
        .await
        .unwrap_err();
    assert_eq!(models_err["code"], -32602);
    assert!(
        models_err["message"]
            .as_str()
            .unwrap()
            .contains("répertoire du projet introuvable"),
        "message: {models_err}"
    );

    let create_err = ws
        .call(
            "thread.create",
            json!({
                "projectId": project_id,
                "title": "Thread invalide",
                "providerId": "fake",
                "modelId": "fake-fast",
                "runtimeMode": "auto",
                "useWorktree": false
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(create_err["code"], -32602);
    assert!(
        create_err["message"]
            .as_str()
            .unwrap()
            .contains("répertoire du projet introuvable"),
        "message: {create_err}"
    );

    let send_err = ws
        .call(
            "thread.send",
            json!({"threadId": thread_id, "content": "Salut"}),
        )
        .await
        .unwrap_err();
    assert_eq!(send_err["code"], -32602);
    assert!(
        send_err["message"]
            .as_str()
            .unwrap()
            .contains("répertoire du projet introuvable"),
        "message: {send_err}"
    );

    let update_err = ws
        .call(
            "thread.update",
            json!({"threadId": thread_id, "modelId": "fake-reasoning"}),
        )
        .await
        .unwrap_err();
    assert_eq!(update_err["code"], -32602);
    assert!(
        update_err["message"]
            .as_str()
            .unwrap()
            .contains("répertoire du projet introuvable"),
        "message: {update_err}"
    );
}

/// Provider ACP-like : reprise de session active, mais pas de rewind natif.
#[derive(Clone, Default)]
struct ContextProvider {
    start_resume_ids: Arc<Mutex<Vec<Option<String>>>>,
    prompts: Arc<Mutex<Vec<String>>>,
}

struct ContextSession {
    events: tokio::sync::mpsc::UnboundedSender<ProviderEvent>,
    prompts: Arc<Mutex<Vec<String>>>,
}

impl Provider for ContextProvider {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            id: "context".to_owned(),
            name: "Contexte".to_owned(),
            available: true,
            detail: None,
            capabilities: ProviderCapabilities {
                models: vec![ModelInfo::new("ctx-1", "Context 1")],
                resume: true,
                permission_modes: vec![RuntimeMode::Auto],
                steering: false,
                conversation_rollback: false,
                subagents: false,
            },
        }
    }

    fn start_session(
        &self,
        params: StartSessionParams,
        events: tokio::sync::mpsc::UnboundedSender<ProviderEvent>,
    ) -> ProviderFuture<'_, Result<Box<dyn ProviderSession>, ProviderError>> {
        self.start_resume_ids
            .lock()
            .unwrap()
            .push(params.resume_id.clone());
        let prompts = Arc::clone(&self.prompts);
        Box::pin(async move {
            Ok(Box::new(ContextSession { events, prompts }) as Box<dyn ProviderSession>)
        })
    }
}

impl ProviderSession for ContextSession {
    fn send_turn(&self, prompt: TurnPrompt) -> ProviderFuture<'_, Result<(), ProviderError>> {
        Box::pin(async move {
            self.prompts.lock().unwrap().push(prompt.text_only());
            let _ = self.events.send(ProviderEvent::TextDelta("ok".to_owned()));
            let _ = self
                .events
                .send(ProviderEvent::TurnCompleted { usage: None });
            Ok(())
        })
    }

    fn respond_permission(
        &self,
        _request_id: &str,
        _decision: rucher_protocol::PermissionDecision,
    ) -> ProviderFuture<'_, Result<(), ProviderError>> {
        Box::pin(async { Ok(()) })
    }

    fn cancel(&self) -> ProviderFuture<'_, Result<(), ProviderError>> {
        Box::pin(async { Ok(()) })
    }

    fn shutdown(&self) -> ProviderFuture<'_, Result<(), ProviderError>> {
        Box::pin(async { Ok(()) })
    }

    fn resume_id(&self) -> Option<String> {
        Some("ctx-native-session".to_owned())
    }
}

#[tokio::test]
async fn rewind_without_native_rollback_rebuilds_context_from_remaining_messages() {
    let provider = Arc::new(ContextProvider::default());
    let mut registry = ProviderRegistry::new();
    registry.register(provider.clone());
    let server = start_server_with_registry(registry).await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();
    let project = ws
        .call(
            "project.add",
            json!({"path": server.repo.path().to_string_lossy()}),
        )
        .await
        .unwrap();
    let detail = ws
        .call(
            "thread.create",
            json!({
                "projectId": project["id"],
                "title": "Context rewind",
                "providerId": "context",
                "modelId": "ctx-1",
                "runtimeMode": "auto",
                "useWorktree": false
            }),
        )
        .await
        .unwrap();
    let thread_id = detail["id"].as_str().unwrap().to_owned();

    for (index, content) in ["Premier", "Deuxième"].into_iter().enumerate() {
        ws.call(
            "thread.send",
            json!({"threadId": thread_id, "content": content}),
        )
        .await
        .unwrap();
        ws.notification("run.completed", |params| {
            params["run"]["status"] == "completed" && params["message"]["content"] == "ok"
        })
        .await;
        let detail = wait_for_detail(&mut ws, &thread_id, |detail| {
            detail["messages"].as_array().unwrap().len() == (index + 1) * 2
        })
        .await;
        assert_eq!(
            detail["messages"].as_array().unwrap().len(),
            (index + 1) * 2
        );
    }
    assert_eq!(
        *provider.start_resume_ids.lock().unwrap(),
        vec![None, Some("ctx-native-session".to_owned())]
    );
    let meta_key = format!("provider_session:{thread_id}");
    assert!(
        server
            .state
            .store
            .get_meta(meta_key.clone())
            .await
            .unwrap()
            .is_some()
    );

    let detail = ws
        .call("thread.get", json!({"threadId": thread_id}))
        .await
        .unwrap();
    let second_user = detail["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user")
        .nth(1)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let rewound = ws
        .call(
            "thread.rewind",
            json!({"threadId": thread_id, "fromMessageId": second_user, "restoreFiles": false}),
        )
        .await
        .unwrap();
    assert_eq!(rewound["messages"].as_array().unwrap().len(), 2);
    assert!(
        server
            .state
            .store
            .get_meta(meta_key)
            .await
            .unwrap()
            .is_none()
    );

    ws.call(
        "thread.send",
        json!({"threadId": thread_id, "content": "Troisième"}),
    )
    .await
    .unwrap();
    ws.notification("run.completed", |params| {
        params["run"]["status"] == "completed" && params["message"]["content"] == "ok"
    })
    .await;
    wait_for_detail(&mut ws, &thread_id, |detail| {
        detail["messages"].as_array().unwrap().len() == 4
    })
    .await;

    let starts = provider.start_resume_ids.lock().unwrap().clone();
    assert_eq!(starts.len(), 3);
    assert_eq!(starts[2], None, "la session provider doit repartir vierge");
    let prompts = provider.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 3);
    let last = prompts.last().unwrap();
    assert!(last.starts_with("[Contexte des messages précédents]\n"));
    assert!(last.contains("Utilisateur: Premier"));
    assert!(last.contains("Assistant: ok"));
    assert!(last.ends_with("Troisième"));
}

#[tokio::test]
async fn rollback_after_provider_switch_accepted_in_handoff_or_native() {
    let context = Arc::new(ContextProvider::default());
    let mut registry = ProviderRegistry::with_fake_echo();
    registry.register(context);
    let server = start_server_with_registry(registry).await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();
    let project = ws
        .call(
            "project.add",
            json!({"path": server.repo.path().to_string_lossy()}),
        )
        .await
        .unwrap();
    let project_id = project["id"].as_str().unwrap().to_owned();

    // 1) Thread créé sous fake (conversation_rollback=true), basculé sur context
    // (false) : le rollback de checkpoint passe en Handoff (accepté, session
    // invalidée) au lieu d'être refusé, malgré le booléen stocké à la création.
    let detail = ws
        .call(
            "thread.create",
            json!({
                "projectId": project_id,
                "title": "Rollback switch",
                "providerId": "fake",
                "modelId": "fake-fast",
                "runtimeMode": "auto",
                "useWorktree": true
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
    ws.notification("run.completed", |params| {
        params["thread"]["id"] == thread_id
    })
    .await;
    let detail = wait_for_detail(&mut ws, &thread_id, |detail| {
        !detail["checkpoints"].as_array().unwrap().is_empty()
    })
    .await;
    let checkpoint_id = detail["checkpoints"][0]["id"].as_str().unwrap().to_owned();

    ws.call(
        "thread.update",
        json!({
            "threadId": thread_id,
            "providerId": "context",
            "modelId": "ctx-1",
            "runtimeMode": "auto"
        }),
    )
    .await
    .unwrap();
    // Accepté en Handoff : la réponse est le ThreadDetail déjà tronqué à la
    // frontière du checkpoint (ici le seul run, donc aucun message retiré).
    let restored = ws
        .call(
            "thread.rollback",
            json!({"threadId": thread_id, "checkpointId": checkpoint_id}),
        )
        .await
        .unwrap();
    assert_eq!(restored["id"].as_str().unwrap(), thread_id);
    assert_eq!(restored["messages"].as_array().unwrap().len(), 2);
    assert_eq!(restored["runs"].as_array().unwrap().len(), 1);

    // 2) Thread créé sous context (false), basculé sur fake (true) : le rollback
    // doit être accepté malgré le booléen stocké à la création. Deux threads du
    // même dépôt créés à quelques millisecondes d'intervalle ont des UUID v7 au
    // même préfixe temporel : leurs worktrees doivent rester distincts.
    let detail = ws
        .call(
            "thread.create",
            json!({
                "projectId": project_id,
                "title": "Rollback switch inverse",
                "providerId": "context",
                "modelId": "ctx-1",
                "runtimeMode": "auto",
                "useWorktree": true
            }),
        )
        .await
        .unwrap();
    let reverse_id = detail["id"].as_str().unwrap().to_owned();
    ws.call(
        "thread.send",
        json!({"threadId": reverse_id, "content": "Bonjour"}),
    )
    .await
    .unwrap();
    ws.notification("run.completed", |params| {
        params["thread"]["id"] == reverse_id
    })
    .await;
    let detail = wait_for_detail(&mut ws, &reverse_id, |detail| {
        !detail["checkpoints"].as_array().unwrap().is_empty()
    })
    .await;
    let reverse_checkpoint = detail["checkpoints"][0]["id"].as_str().unwrap().to_owned();

    ws.call(
        "thread.update",
        json!({
            "threadId": reverse_id,
            "providerId": "fake",
            "modelId": "fake-fast",
            "runtimeMode": "auto"
        }),
    )
    .await
    .unwrap();
    ws.call(
        "thread.rollback",
        json!({"threadId": reverse_id, "checkpointId": reverse_checkpoint}),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn fork_from_first_user_message_places_worktree_at_baseline() {
    let server = start_server_with_registry(ProviderRegistry::with_fake_echo()).await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();
    let project = ws
        .call(
            "project.add",
            json!({"path": server.repo.path().to_string_lossy()}),
        )
        .await
        .unwrap();
    let project_id = project["id"].as_str().unwrap().to_owned();
    let detail = ws
        .call(
            "thread.create",
            json!({
                "projectId": project_id,
                "title": "Fork checkpoint",
                "providerId": "fake",
                "modelId": "fake-fast",
                "runtimeMode": "auto",
                "useWorktree": true
            }),
        )
        .await
        .unwrap();
    let thread_id = detail["id"].as_str().unwrap().to_owned();
    let wt = Path::new(detail["worktree"]["path"].as_str().unwrap()).to_path_buf();

    std::fs::write(wt.join("README.md"), "tour-1\n").unwrap();
    ws.call(
        "thread.send",
        json!({"threadId": thread_id, "content": "un"}),
    )
    .await
    .unwrap();
    ws.notification("run.completed", |params| {
        params["thread"]["id"] == thread_id
    })
    .await;
    let detail = wait_for_detail(&mut ws, &thread_id, |detail| {
        !detail["checkpoints"].as_array().unwrap().is_empty()
    })
    .await;
    let first_checkpoint = detail["checkpoints"][0]["commit"]
        .as_str()
        .unwrap()
        .to_owned();
    let first_user = detail["messages"][0]["id"].as_str().unwrap().to_owned();

    std::fs::write(wt.join("README.md"), "tour-2\n").unwrap();
    ws.call(
        "thread.send",
        json!({"threadId": thread_id, "content": "deux"}),
    )
    .await
    .unwrap();
    ws.notification("run.completed", |params| {
        params["thread"]["id"] == thread_id
    })
    .await;
    wait_for_detail(&mut ws, &thread_id, |detail| {
        detail["checkpoints"].as_array().unwrap().len() >= 2
    })
    .await;

    let forked = ws
        .call(
            "thread.fork",
            json!({
                "threadId": thread_id,
                "fromMessageId": first_user,
                "useWorktree": true
            }),
        )
        .await
        .unwrap();
    let fork_wt = Path::new(forked["worktree"]["path"].as_str().unwrap());
    assert_ne!(fork_wt, wt);
    // La copie ne contient que le message utilisateur du premier tour
    // (assistant exclu) : le checkpoint du tour N (état APRÈS le tour) ne
    // doit pas être choisi — le worktree démarre à la baseline (état
    // initial, avant le premier tour).
    assert_eq!(
        std::fs::read_to_string(fork_wt.join("README.md"))
            .unwrap()
            .trim(),
        "initial",
        "le worktree du fork démarre à la baseline, avant le premier tour"
    );
    let head = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(fork_wt)
        .output()
        .unwrap();
    assert!(head.status.success());
    assert_ne!(
        String::from_utf8_lossy(&head.stdout).trim(),
        first_checkpoint,
        "le checkpoint du premier tour ne doit pas être choisi"
    );
    // La copie ne contient que le premier message utilisateur.
    assert_eq!(forked["messages"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn archive_during_pending_restore_is_refused_without_touching_worktree() {
    let server = start_server_with_registry(ProviderRegistry::with_fake_echo()).await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();
    let project = ws
        .call(
            "project.add",
            json!({"path": server.repo.path().to_string_lossy()}),
        )
        .await
        .unwrap();
    let project_id = project["id"].as_str().unwrap().to_owned();
    let detail = ws
        .call(
            "thread.create",
            json!({
                "projectId": project_id,
                "title": "Archive pendant restore",
                "providerId": "fake",
                "modelId": "fake-fast",
                "runtimeMode": "auto",
                "useWorktree": true
            }),
        )
        .await
        .unwrap();
    let thread_id = detail["id"].as_str().unwrap().to_owned();
    let wt = Path::new(detail["worktree"]["path"].as_str().unwrap()).to_path_buf();

    for (file, content) in [("tour-1\n", "un"), ("tour-2\n", "deux")] {
        std::fs::write(wt.join("README.md"), file).unwrap();
        ws.call(
            "thread.send",
            json!({"threadId": thread_id, "content": content}),
        )
        .await
        .unwrap();
        ws.notification("run.completed", |params| {
            params["thread"]["id"] == thread_id
        })
        .await;
    }
    let detail = wait_for_detail(&mut ws, &thread_id, |detail| {
        detail["checkpoints"].as_array().unwrap().len() >= 2
    })
    .await;
    let checkpoint1: rucher_protocol::CheckpointId = detail["checkpoints"][0]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    // Arrêt des workers : la restauration soumise reste pending.
    server.shutdown.cancel();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let thread_uuid: ThreadId = thread_id.parse().unwrap();
    let restore_id = RestoreId::new();
    server
        .state
        .orchestrator
        .submit(
            Some(thread_uuid),
            DomainCommand::RestoreCheckpoint {
                restore_id,
                checkpoint_id: checkpoint1,
                conversation_rollback: false,
                agent_delegates: false,
            },
        )
        .await
        .unwrap();
    let detail = ws
        .call("thread.get", json!({"threadId": thread_id}))
        .await
        .unwrap();
    assert_eq!(
        detail["pendingRestore"].as_str().unwrap(),
        restore_id.to_string(),
        "pending_restore exposé dans le détail"
    );

    // Archivage pendant la restauration : refusé, worktree et thread intacts.
    let refused = ws
        .call("thread.archive", json!({"threadId": thread_id}))
        .await
        .unwrap_err();
    assert!(
        refused["message"]
            .as_str()
            .unwrap_or_default()
            .contains("thread is busy"),
        "refus ThreadBusy attendu: {refused}"
    );
    assert!(wt.exists(), "le worktree ne doit pas être supprimé");
    assert!(wt.join("README.md").exists());
    let detail = ws
        .call("thread.get", json!({"threadId": thread_id}))
        .await
        .unwrap();
    assert_eq!(detail["archived"], false);
    assert_eq!(detail["messages"].as_array().unwrap().len(), 4);
}

/// Provider lent pour vérifier que les requêtes WS ne bloquent pas la boucle.
struct SlowProvider;

impl Provider for SlowProvider {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            id: "slow".to_owned(),
            name: "Slow".to_owned(),
            available: true,
            detail: None,
            capabilities: ProviderCapabilities {
                models: vec![ModelInfo::new("slow-1", "Slow 1")],
                resume: false,
                permission_modes: Vec::new(),
                steering: false,
                conversation_rollback: false,
                subagents: false,
            },
        }
    }

    fn start_session(
        &self,
        _params: StartSessionParams,
        _events: tokio::sync::mpsc::UnboundedSender<ProviderEvent>,
    ) -> ProviderFuture<'_, Result<Box<dyn ProviderSession>, ProviderError>> {
        Box::pin(async { Err(ProviderError::Unavailable("slow: test".to_owned())) })
    }

    fn list_models(
        &self,
        _cwd: &Path,
    ) -> ProviderFuture<'_, Result<Vec<ModelInfo>, ProviderError>> {
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(400)).await;
            Ok(vec![ModelInfo::new("slow-1", "Slow 1")])
        })
    }
}

#[tokio::test]
async fn slow_request_does_not_block_other_ws_requests() {
    let mut registry = ProviderRegistry::with_fake_echo();
    registry.register(Arc::new(SlowProvider));
    let server = start_server_with_registry(registry).await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();
    let project = ws
        .call(
            "project.add",
            json!({"path": server.repo.path().to_string_lossy()}),
        )
        .await
        .unwrap();
    let project_id = project["id"].as_str().unwrap().to_owned();

    let slow_id = 1001u64;
    let fast_id = 1002u64;
    let slow = json!({
        "jsonrpc": "2.0",
        "id": slow_id,
        "method": "provider.models",
        "params": {"providerId": "slow", "projectId": project_id},
    });
    let fast = json!({
        "jsonrpc": "2.0",
        "id": fast_id,
        "method": "project.list",
        "params": {},
    });
    ws.stream
        .send(Message::Text(slow.to_string().into()))
        .await
        .unwrap();
    ws.stream
        .send(Message::Text(fast.to_string().into()))
        .await
        .unwrap();

    // La requête rapide doit répondre avant la lente : la boucle WS n'attend
    // plus la fin d'une requête avant de traiter les suivantes.
    let first = ws.next_message().await;
    assert_eq!(first["id"], fast_id, "premier message: {first}");
    let second = ws.next_message().await;
    assert_eq!(second["id"], slow_id, "second message: {second}");
    assert!(second.get("result").is_some(), "réponse lente: {second}");
}

#[tokio::test]
async fn terminal_close_kills_descendant_processes() {
    let server = start_server().await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();
    let project = ws
        .call(
            "project.add",
            json!({"path": server.repo.path().to_string_lossy()}),
        )
        .await
        .unwrap();
    let project_id = project["id"].as_str().unwrap().to_owned();
    let detail = ws
        .call(
            "thread.create",
            json!({
                "projectId": project_id,
                "title": "Terminal tree",
                "providerId": "fake",
                "modelId": "fake-fast",
                "runtimeMode": "auto",
                "useWorktree": false
            }),
        )
        .await
        .unwrap();
    let thread_id = detail["id"].as_str().unwrap().to_owned();

    let marker_dir = TempDir::new().unwrap();
    let marker = marker_dir.path().join("marker.txt");
    let terminal = ws
        .call(
            "terminal.create",
            json!({"threadId": thread_id, "cols": 80, "rows": 24}),
        )
        .await
        .unwrap();
    let terminal_id = terminal["id"].as_str().unwrap().to_owned();
    tokio::time::sleep(Duration::from_millis(300)).await;

    let command = if cfg!(windows) {
        format!(
            "echo ready & ping -n 3 127.0.0.1 >nul & echo alive> \"{}\"",
            marker.display()
        )
    } else {
        format!("echo ready; sleep 2; echo alive > '{}'", marker.display())
    };
    ws.call(
        "terminal.input",
        json!({"threadId": thread_id, "terminalId": terminal_id, "data": format!("{command}\r")}),
    )
    .await
    .unwrap();

    let mut collected = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while !collected.contains("ready") {
        assert!(
            tokio::time::Instant::now() < deadline,
            "sortie terminal non reçue: {collected:?}"
        );
        let output = ws
            .notification("terminal.output", |params| {
                params["terminalId"] == terminal_id
            })
            .await;
        if let Some(data) = output["params"]["data"].as_str() {
            collected.push_str(data);
        }
    }
    // Laisse le shell lancer le descendant (ping/sleep) avant de fermer.
    tokio::time::sleep(Duration::from_millis(400)).await;
    ws.call(
        "terminal.close",
        json!({"threadId": thread_id, "terminalId": terminal_id}),
    )
    .await
    .unwrap();

    // Sans kill de l'arbre, le descendant écrirait le marqueur vers ~2 s.
    tokio::time::sleep(Duration::from_millis(2400)).await;
    assert!(
        !marker.exists(),
        "un descendant du terminal a survécu à la fermeture: {}",
        marker.display()
    );
}

#[tokio::test]
async fn archive_refuses_queued_turn_and_preserves_worktree() {
    let registry = ProviderRegistry::with_fake(FakeScenario {
        turns: vec![FakeTurn {
            steps: vec![
                FakeStep::TextDelta {
                    text: "long".to_owned(),
                    delay_ms: 3_000,
                },
                FakeStep::Complete {
                    usage: None,
                    delay_ms: 0,
                },
            ],
        }],
    });
    let server = start_server_with_registry(registry).await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();
    let project = ws
        .call(
            "project.add",
            json!({"path": server.repo.path().to_string_lossy()}),
        )
        .await
        .unwrap();
    let detail = ws
        .call(
            "thread.create",
            json!({
                "projectId": project["id"],
                "title": "Archive busy",
                "providerId": "fake",
                "modelId": "fake-fast",
                "runtimeMode": "auto",
                "useWorktree": true
            }),
        )
        .await
        .unwrap();
    let thread_id = detail["id"].as_str().unwrap().to_owned();
    let worktree = detail["worktree"]["path"].as_str().unwrap().to_owned();

    ws.call(
        "thread.send",
        json!({"threadId": thread_id, "content": "premier"}),
    )
    .await
    .unwrap();
    ws.notification("run.started", |params| params["thread"]["id"] == thread_id)
        .await;
    let queued = ws
        .call(
            "thread.send",
            json!({"threadId": thread_id, "content": "en file"}),
        )
        .await
        .unwrap();
    assert_eq!(queued["queued"], true);

    let err = ws
        .call(
            "thread.archive",
            json!({"threadId": thread_id, "force": true}),
        )
        .await
        .unwrap_err();
    assert!(
        err["message"].as_str().unwrap_or_default().contains("busy"),
        "refus attendu pour thread occupé: {err}"
    );
    assert!(
        std::path::Path::new(&worktree).is_dir(),
        "le worktree doit être conservé quand l'archivage est refusé"
    );
    let detail = ws
        .call("thread.get", json!({"threadId": thread_id}))
        .await
        .unwrap();
    assert_eq!(detail["archived"], false);

    ws.call("thread.stop", json!({"threadId": thread_id}))
        .await
        .unwrap();
}

#[derive(Clone, Default)]
struct RollbackFailProvider;

struct RollbackFailSession {
    events: tokio::sync::mpsc::UnboundedSender<ProviderEvent>,
}

impl Provider for RollbackFailProvider {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            id: "rollbackfail".to_owned(),
            name: "Rollback fail".to_owned(),
            available: true,
            detail: None,
            capabilities: ProviderCapabilities {
                models: vec![ModelInfo::new("rb-1", "Rollback fail")],
                resume: true,
                permission_modes: vec![RuntimeMode::Auto],
                steering: false,
                conversation_rollback: true,
                subagents: false,
            },
        }
    }

    fn start_session(
        &self,
        _params: StartSessionParams,
        events: tokio::sync::mpsc::UnboundedSender<ProviderEvent>,
    ) -> ProviderFuture<'_, Result<Box<dyn ProviderSession>, ProviderError>> {
        Box::pin(
            async move { Ok(Box::new(RollbackFailSession { events }) as Box<dyn ProviderSession>) },
        )
    }

    fn rollback_conversation(
        &self,
        _thread_id: rucher_protocol::ThreadId,
        _resume_id: Option<String>,
        _turns: usize,
    ) -> ProviderFuture<'_, Result<(), ProviderError>> {
        Box::pin(async {
            Err(ProviderError::Protocol(
                "rollback provider refusé".to_owned(),
            ))
        })
    }
}

impl ProviderSession for RollbackFailSession {
    fn send_turn(&self, _prompt: TurnPrompt) -> ProviderFuture<'_, Result<(), ProviderError>> {
        Box::pin(async move {
            let _ = self.events.send(ProviderEvent::TextDelta("ok".to_owned()));
            let _ = self
                .events
                .send(ProviderEvent::TurnCompleted { usage: None });
            Ok(())
        })
    }

    fn respond_permission(
        &self,
        _request_id: &str,
        _decision: rucher_protocol::PermissionDecision,
    ) -> ProviderFuture<'_, Result<(), ProviderError>> {
        Box::pin(async { Ok(()) })
    }

    fn cancel(&self) -> ProviderFuture<'_, Result<(), ProviderError>> {
        Box::pin(async { Ok(()) })
    }

    fn shutdown(&self) -> ProviderFuture<'_, Result<(), ProviderError>> {
        Box::pin(async { Ok(()) })
    }

    fn resume_id(&self) -> Option<String> {
        Some("rollbackfail-session".to_owned())
    }
}

#[tokio::test]
async fn rewind_provider_failure_leaves_files_untouched() {
    let mut registry = ProviderRegistry::new();
    registry.register(Arc::new(RollbackFailProvider));
    let server = start_server_with_registry(registry).await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();
    let project = ws
        .call(
            "project.add",
            json!({"path": server.repo.path().to_string_lossy()}),
        )
        .await
        .unwrap();
    let detail = ws
        .call(
            "thread.create",
            json!({
                "projectId": project["id"],
                "title": "Rewind provider fail",
                "providerId": "rollbackfail",
                "modelId": "rb-1",
                "runtimeMode": "auto",
                "useWorktree": true
            }),
        )
        .await
        .unwrap();
    let thread_id = detail["id"].as_str().unwrap().to_owned();
    let worktree = detail["worktree"]["path"].as_str().unwrap().to_owned();
    let readme = std::path::Path::new(&worktree).join("README.md");
    std::fs::write(&readme, "etat-checkpoint\n").unwrap();

    ws.call(
        "thread.send",
        json!({"threadId": thread_id, "content": "premier"}),
    )
    .await
    .unwrap();
    ws.notification("run.completed", |params| {
        params["thread"]["id"] == thread_id
    })
    .await;
    let detail = wait_for_detail(&mut ws, &thread_id, |detail| {
        !detail["checkpoints"].as_array().unwrap().is_empty()
    })
    .await;
    assert_eq!(detail["messages"].as_array().unwrap().len(), 2);

    // Second tour : la cible du rewind (message utilisateur 2) a un checkpoint
    // antérieur valide (celui du tour 1), donc la restauration serait effective
    // si le provider n'échouait pas avant.
    std::fs::write(&readme, "etat-avant-tour2\n").unwrap();
    ws.call(
        "thread.send",
        json!({"threadId": thread_id, "content": "deuxième"}),
    )
    .await
    .unwrap();
    ws.notification("run.completed", |params| {
        params["thread"]["id"] == thread_id
    })
    .await;
    let detail = wait_for_detail(&mut ws, &thread_id, |detail| {
        detail["messages"].as_array().unwrap().len() == 4
            && detail["checkpoints"].as_array().unwrap().len() >= 2
    })
    .await;
    let user_message_id = detail["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "user")
        .nth(1)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let before_messages = detail["messages"].as_array().unwrap().len();

    // Modification postérieure au dernier checkpoint : elle ne doit pas être
    // écrasée puisque le rollback conversationnel provider échoue avant la
    // restauration.
    std::fs::write(&readme, "etat-courant\n").unwrap();
    let err = ws
        .call(
            "thread.rewind",
            json!({
                "threadId": thread_id,
                "fromMessageId": user_message_id,
                "restoreFiles": true
            }),
        )
        .await
        .unwrap_err();
    assert!(
        err["message"]
            .as_str()
            .unwrap_or_default()
            .contains("rollback provider refusé"),
        "erreur provider attendue: {err}"
    );
    assert_eq!(
        std::fs::read_to_string(&readme).unwrap(),
        "etat-courant\n",
        "les fichiers ne doivent pas être restaurés si le provider échoue"
    );
    let detail = ws
        .call("thread.get", json!({"threadId": thread_id}))
        .await
        .unwrap();
    assert_eq!(
        detail["messages"].as_array().unwrap().len(),
        before_messages
    );
}

#[tokio::test]
async fn terminal_exited_reports_real_exit_code() {
    let server = start_server().await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();
    let project = ws
        .call(
            "project.add",
            json!({"path": server.repo.path().to_string_lossy()}),
        )
        .await
        .unwrap();
    let detail = ws
        .call(
            "thread.create",
            json!({
                "projectId": project["id"],
                "title": "Terminal exit code",
                "providerId": "fake",
                "modelId": "fake-fast",
                "runtimeMode": "auto",
                "useWorktree": false
            }),
        )
        .await
        .unwrap();
    let thread_id = detail["id"].as_str().unwrap().to_owned();
    let terminal = ws
        .call(
            "terminal.create",
            json!({"threadId": thread_id, "cols": 80, "rows": 24}),
        )
        .await
        .unwrap();
    let terminal_id = terminal["id"].as_str().unwrap().to_owned();
    tokio::time::sleep(Duration::from_millis(300)).await;
    ws.call(
        "terminal.input",
        json!({"threadId": thread_id, "terminalId": terminal_id, "data": "echo READY\r"}),
    )
    .await
    .unwrap();
    let mut collected = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while !collected.contains("READY") {
        assert!(
            tokio::time::Instant::now() < deadline,
            "sortie terminal non re\u{e7}ue: {collected:?}"
        );
        let output = ws
            .notification("terminal.output", |params| {
                params["terminalId"] == terminal_id
            })
            .await;
        if let Some(data) = output["params"]["data"].as_str() {
            collected.push_str(data);
        }
    }
    ws.call(
        "terminal.input",
        json!({"threadId": thread_id, "terminalId": terminal_id, "data": "exit 7\r"}),
    )
    .await
    .unwrap();
    let exited = ws
        .notification("terminal.exited", |params| {
            params["terminalId"] == terminal_id
        })
        .await;
    assert_eq!(
        exited["params"]["code"], 7,
        "code de sortie r\u{e9}el attendu: {exited}"
    );
}

#[tokio::test]
async fn first_message_derives_default_thread_title() {
    let server = start_server().await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();
    let project = ws
        .call(
            "project.add",
            json!({"path": server.repo.path().to_string_lossy()}),
        )
        .await
        .unwrap();
    let project_id = project["id"].as_str().unwrap().to_owned();

    // Thread créé sans titre → titre par défaut.
    let detail = ws
        .call(
            "thread.create",
            json!({
                "projectId": project_id,
                "providerId": "fake",
                "modelId": "fake-fast",
                "runtimeMode": "auto",
                "useWorktree": false
            }),
        )
        .await
        .unwrap();
    assert_eq!(detail["title"], "Nouveau thread");
    let thread_id = detail["id"].as_str().unwrap().to_owned();

    // Premier message → titre dérivé du contenu.
    ws.call(
        "thread.send",
        json!({"threadId": thread_id, "content": "# Corriger le\n  parseur   JSON"}),
    )
    .await
    .unwrap();
    ws.notification("run.completed", |params| {
        params["thread"]["id"] == thread_id
    })
    .await;
    let detail = ws
        .call("thread.get", json!({"threadId": thread_id}))
        .await
        .unwrap();
    assert_eq!(detail["title"], "Corriger le parseur JSON");

    // Deuxième message → le titre ne change plus.
    ws.call(
        "thread.send",
        json!({"threadId": thread_id, "content": "Autre sujet complètement différent"}),
    )
    .await
    .unwrap();
    ws.notification("run.completed", |params| {
        params["thread"]["id"] == thread_id
    })
    .await;
    let detail = ws
        .call("thread.get", json!({"threadId": thread_id}))
        .await
        .unwrap();
    assert_eq!(detail["title"], "Corriger le parseur JSON");

    // Un titre explicite n'est jamais écrasé par le premier message.
    let titled = ws
        .call(
            "thread.create",
            json!({
                "projectId": project_id,
                "title": "Titre explicite",
                "providerId": "fake",
                "modelId": "fake-fast",
                "runtimeMode": "auto",
                "useWorktree": false
            }),
        )
        .await
        .unwrap();
    let titled_id = titled["id"].as_str().unwrap().to_owned();
    ws.call(
        "thread.send",
        json!({"threadId": titled_id, "content": "Premier message quelconque"}),
    )
    .await
    .unwrap();
    ws.notification("run.completed", |params| {
        params["thread"]["id"] == titled_id
    })
    .await;
    let detail = ws
        .call("thread.get", json!({"threadId": titled_id}))
        .await
        .unwrap();
    assert_eq!(detail["title"], "Titre explicite");
}

#[tokio::test]
async fn fs_mkdir_rename_move_delete_search_over_rpc() {
    let server = start_server().await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();
    let project = ws
        .call(
            "project.add",
            json!({"path": server.repo.path().to_string_lossy()}),
        )
        .await
        .unwrap();
    // Thread local (sans worktree) : workspace = racine du projet.
    let detail = ws
        .call(
            "thread.create",
            json!({
                "projectId": project["id"],
                "title": "FS",
                "providerId": "fake",
                "modelId": "fake-fast",
                "runtimeMode": "auto",
                "useWorktree": false
            }),
        )
        .await
        .unwrap();
    let thread_id = detail["id"].as_str().unwrap().to_owned();
    let root = server.repo.path();

    let mkdir = ws
        .call(
            "fs.mkdir",
            json!({"threadId": thread_id, "path": "dossier-test/sous"}),
        )
        .await
        .unwrap();
    assert_eq!(mkdir["path"], "dossier-test/sous");
    assert!(root.join("dossier-test/sous").is_dir());
    // Re-création d'un dossier existant → refus (InvalidParams).
    let exists = ws
        .call(
            "fs.mkdir",
            json!({"threadId": thread_id, "path": "dossier-test/sous"}),
        )
        .await
        .unwrap_err();
    assert_eq!(exists["code"], -32602, "{exists}");

    ws.call(
        "fs.write",
        json!({"threadId": thread_id, "path": "dossier-test/article.txt", "content": "Bonjour monde\ndeuxième ligne bonjour\n"}),
    )
    .await
    .unwrap();

    let renamed = ws
        .call(
            "fs.rename",
            json!({"threadId": thread_id, "path": "dossier-test/article.txt", "newPath": "dossier-test/renomme.txt"}),
        )
        .await
        .unwrap();
    assert_eq!(renamed["from"], "dossier-test/article.txt");
    assert_eq!(renamed["to"], "dossier-test/renomme.txt");
    assert!(root.join("dossier-test/renomme.txt").exists());

    let moved = ws
        .call(
            "fs.move",
            json!({"threadId": thread_id, "from": "dossier-test/renomme.txt", "to": "dossier-test/sous/deplace.txt"}),
        )
        .await
        .unwrap();
    assert_eq!(moved["to"], "dossier-test/sous/deplace.txt");
    assert!(root.join("dossier-test/sous/deplace.txt").exists());

    // Recherche littérale insensible (smart-case, minuscule).
    let search = ws
        .call(
            "fs.search",
            json!({"threadId": thread_id, "query": "bonjour", "path": "dossier-test"}),
        )
        .await
        .unwrap();
    let matches = search["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 2, "{search}");
    assert_eq!(matches[0]["path"], "dossier-test/sous/deplace.txt");
    assert_eq!(matches[0]["lineNumber"], 1);
    assert_eq!(matches[0]["column"], 1);
    assert_eq!(matches[1]["lineNumber"], 2);
    assert_eq!(search["filesScanned"], 1);

    // Dossier non vide sans recursive → refus ; avec recursive → supprimé.
    let refused = ws
        .call(
            "fs.delete",
            json!({"threadId": thread_id, "path": "dossier-test"}),
        )
        .await
        .unwrap_err();
    assert_eq!(refused["code"], -32602, "{refused}");
    let deleted = ws
        .call(
            "fs.delete",
            json!({"threadId": thread_id, "path": "dossier-test", "recursive": true}),
        )
        .await
        .unwrap();
    assert_eq!(deleted["path"], "dossier-test");
    assert!(!root.join("dossier-test").exists());
}

#[tokio::test]
async fn thread_export_markdown_and_json_over_rpc() {
    let server = start_server().await;
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();
    let project = ws
        .call(
            "project.add",
            json!({"path": server.repo.path().to_string_lossy()}),
        )
        .await
        .unwrap();
    let detail = ws
        .call(
            "thread.create",
            json!({
                "projectId": project["id"],
                "title": "Exporter ce thread",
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
        json!({"threadId": thread_id, "content": "Salut export"}),
    )
    .await
    .unwrap();
    ws.notification("run.completed", |params| {
        params["thread"]["id"] == thread_id
    })
    .await;

    let md = ws
        .call(
            "thread.export",
            json!({"threadId": thread_id, "format": "markdown"}),
        )
        .await
        .unwrap();
    assert_eq!(md["format"], "markdown");
    assert_eq!(md["filename"], "exporter-ce-thread.md");
    let content = md["content"].as_str().unwrap();
    assert!(content.starts_with("# Exporter ce thread"));
    assert!(content.contains("Salut export"));
    assert!(content.contains("Bonjour"), "{content}");

    // Format par défaut = markdown ; JSON explicite parsable.
    let default_format = ws
        .call("thread.export", json!({"threadId": thread_id}))
        .await
        .unwrap();
    assert_eq!(default_format["format"], "markdown");
    let exported_json = ws
        .call(
            "thread.export",
            json!({"threadId": thread_id, "format": "json"}),
        )
        .await
        .unwrap();
    assert_eq!(exported_json["filename"], "exporter-ce-thread.json");
    let parsed: Value = serde_json::from_str(exported_json["content"].as_str().unwrap()).unwrap();
    assert_eq!(parsed["thread"]["title"], "Exporter ce thread");
    assert!(parsed["exportedAt"].as_i64().unwrap() > 0);
}

#[tokio::test]
async fn thread_search_without_project_returns_results_from_two_projects() {
    let server = start_server().await;
    let second_repo = TempDir::new().unwrap();
    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
        .await
        .unwrap();

    let mut thread_ids = Vec::new();
    for repo_path in [server.repo.path(), second_repo.path()] {
        let project = ws
            .call("project.add", json!({"path": repo_path.to_string_lossy()}))
            .await
            .unwrap();
        let detail = ws
            .call(
                "thread.create",
                json!({
                    "projectId": project["id"],
                    "title": "Recherche globale",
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
            json!({"threadId": thread_id, "content": "motcleunique partout"}),
        )
        .await
        .unwrap();
        ws.notification("run.completed", |params| {
            params["thread"]["id"] == thread_id
        })
        .await;
        thread_ids.push(thread_id);
    }

    // Sans projectId : les deux threads (deux projets) sont retrouvés.
    let search = ws
        .call("thread.search", json!({"query": "motcleunique"}))
        .await
        .unwrap();
    let found: Vec<&str> = search["threads"]
        .as_array()
        .unwrap()
        .iter()
        .map(|thread| thread["id"].as_str().unwrap())
        .collect();
    for thread_id in &thread_ids {
        assert!(
            found.contains(&thread_id.as_str()),
            "thread {thread_id} absent des résultats globaux: {search}"
        );
    }
    let project_ids: std::collections::HashSet<&str> = search["threads"]
        .as_array()
        .unwrap()
        .iter()
        .map(|thread| thread["projectId"].as_str().unwrap())
        .collect();
    assert_eq!(project_ids.len(), 2, "deux projets attendus: {search}");
    let _ = &second_repo;
}

#[tokio::test]
async fn two_ws_clients_receive_identical_preserialized_notification_frames() {
    let server = start_server().await;
    let mut client_a = connect_ws(server.addr, &server.admin_token).await.unwrap();
    let mut client_b = connect_ws(server.addr, &server.admin_token).await.unwrap();
    for client in [&mut client_a, &mut client_b] {
        client
            .call("initialize", json!({"protocolVersion": PROTOCOL_VERSION}))
            .await
            .unwrap();
    }

    // Publication via `Orchestrator::publish` (même chemin que
    // provider_runtime/terminal) : la trame doit être sérialisée une fois et
    // diffusée identique aux deux connexions WS.
    let reason = format!("arret imminent {}", "x".repeat(2_000));
    let notification = Notification::new(
        NotificationMethod::ServerStopping,
        &ServerStopping {
            reason: Some(reason.clone()),
        },
    )
    .unwrap();
    server.state.orchestrator.publish(notification.clone());

    let raw_a = client_a.next_raw_notification("server.stopping").await;
    let raw_b = client_b.next_raw_notification("server.stopping").await;
    assert_eq!(raw_a, raw_b, "trames WS identiques entre clients");
    assert_eq!(raw_a, serde_json::to_string(&notification).unwrap());

    // JSON valide et params exploitables côté protocole.
    let parsed: Notification = serde_json::from_str(&raw_a).unwrap();
    assert_eq!(parsed.method, NotificationMethod::ServerStopping);
    let payload: ServerStopping = parsed.params_as().unwrap();
    assert_eq!(payload.reason.as_deref(), Some(reason.as_str()));

    // Les deux connexions restent utilisables après la notification.
    let projects = client_a.call("project.list", json!({})).await.unwrap();
    assert!(projects.get("projects").is_some());
}
