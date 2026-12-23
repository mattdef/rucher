use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rucher_providers::{FakeScenario, FakeStep, FakeTurn, ProviderRegistry};
use rucher_server::{
    AppState, AuthState, EffectWorker, Orchestrator, ProviderRuntime, Scopes, WorkerConfig, serve,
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
    let registry = Arc::new(ProviderRegistry::with_fake(FakeScenario {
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
        ],
    }));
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
    let shutdown = CancellationToken::new();
    let _workers = worker.spawn(shutdown.clone());
    std::mem::forget(_workers);

    let (auth_inner, admin_token) = AuthState::new();
    let auth = Arc::new(auth_inner);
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
        let message = tokio::time::timeout(Duration::from_secs(5), self.stream.next())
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
            json!({"protocolVersion": 1, "clientName": "test"}),
        )
        .await
        .unwrap();
    assert_eq!(init["protocolVersion"], 1);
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
    let read_only = server.auth.issue_token(Scopes::READ);
    let mut read_ws = connect_ws(server.addr, &read_only).await.unwrap();
    read_ws
        .call("initialize", json!({"protocolVersion": 1}))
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

#[tokio::test]
async fn local_directory_project_runs_without_git_and_rejects_worktree() {
    let server = start_server().await;
    let local = TempDir::new().unwrap();
    std::fs::write(local.path().join("notes.txt"), "local\n").unwrap();

    let mut ws = connect_ws(server.addr, &server.admin_token).await.unwrap();
    ws.call("initialize", json!({"protocolVersion": 1}))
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
