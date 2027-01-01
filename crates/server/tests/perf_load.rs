//! Test de charge RPC (Étape 0, ignoré par défaut) : pendant un long run
//! du provider `fake` (~5 000 deltas texte/réflexion + appels d'outils),
//! mesure la latence de `thread.list`, `thread.get`, `fs.list` et
//! `thread.search`, et affiche p50/p95/p99 par méthode.
//!
//! Exécution manuelle :
//! `cargo test -p rucher-server --test perf_load rpc_latency_under_fake_stream -- --ignored --nocapture`

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use rucher_protocol::PROTOCOL_VERSION;
use rucher_providers::{FakeScenario, FakeStep, FakeTurn, ProviderRegistry};
use rucher_server::{
    AppState, AuthState, EffectWorker, Orchestrator, ProviderRuntime, SharedRegistry, VcsExecutor,
    WorkerConfig, WorkerHandles, serve,
};
use rucher_store::Store;
use rucher_vcs::Vcs;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tokio_util::sync::CancellationToken;

struct TestServer {
    addr: std::net::SocketAddr,
    admin_token: String,
    shutdown: CancellationToken,
    _provider_workers: WorkerHandles,
    _vcs_workers: WorkerHandles,
    repo: TempDir,
    _data: TempDir,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
        self._provider_workers.cancel();
        self._vcs_workers.cancel();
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

/// Scénario long : 5 000 deltas alternés (texte/réflexion, 1 ms chacun),
/// un appel d'outil toutes les 100 étapes, puis complétion.
fn long_scenario() -> FakeScenario {
    let mut steps = Vec::with_capacity(5_200);
    for index in 0..5_000 {
        if index % 100 == 50 {
            steps.push(FakeStep::ToolCallStarted {
                id: format!("tool-{index}"),
                name: "read_file".to_owned(),
                summary: format!("lecture {index}"),
                delay_ms: 0,
            });
            steps.push(FakeStep::ToolCallFinished {
                id: format!("tool-{index}"),
                ok: true,
                summary: format!("lu {index}"),
                delay_ms: 0,
            });
        }
        if index % 2 == 0 {
            steps.push(FakeStep::TextDelta {
                text: format!("mot{index} "),
                delay_ms: 1,
            });
        } else {
            steps.push(FakeStep::ThinkingDelta {
                text: format!("réflexion {index} "),
                delay_ms: 1,
            });
        }
    }
    steps.push(FakeStep::Complete {
        usage: None,
        delay_ms: 0,
    });
    FakeScenario {
        turns: vec![FakeTurn { steps }],
    }
}

async fn start_server() -> TestServer {
    let registry = ProviderRegistry::with_fake(long_scenario());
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
    let provider_workers = worker.spawn_for(&[rucher_store::Lane::Provider], shutdown.clone());
    let vcs_workers = vcs_worker.spawn_for(&[rucher_store::Lane::Vcs], shutdown.clone());

    let (auth_inner, admin_token) = AuthState::new().unwrap();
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
        shutdown,
        _provider_workers: provider_workers,
        _vcs_workers: vcs_workers,
        repo,
        _data: data,
        task,
    }
}

struct WsClient {
    stream: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next_id: u64,
    pending: Vec<Value>,
}

impl WsClient {
    async fn next_message(&mut self) -> Value {
        let message = tokio::time::timeout(Duration::from_secs(10), self.stream.next())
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

    /// Attend une notification de méthode donnée en jetant les autres.
    async fn wait_notification(&mut self, method: &str) {
        loop {
            let message = self.next_message().await;
            if message["method"] == method {
                return;
            }
        }
    }
}

async fn connect_ws(addr: std::net::SocketAddr, token: &str) -> WsClient {
    let mut request = format!("ws://{addr}/ws").into_client_request().unwrap();
    request
        .headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse().unwrap());
    let (stream, _) = connect_async(request).await.unwrap();
    WsClient {
        stream,
        next_id: 0,
        pending: Vec::new(),
    }
}

fn percentile(sorted: &[Duration], pct: f64) -> Duration {
    if sorted.is_empty() {
        return Duration::ZERO;
    }
    let index = ((sorted.len() - 1) as f64 * pct / 100.0).round() as usize;
    sorted[index.min(sorted.len() - 1)]
}

fn run_finished(detail: &Value) -> bool {
    let Some(runs) = detail["runs"].as_array() else {
        return false;
    };
    !runs.is_empty()
        && runs.iter().all(|run| {
            matches!(
                run["status"].as_str(),
                Some("completed" | "failed" | "cancelled" | "interrupted")
            )
        })
}

fn fmt_ms(duration: Duration) -> String {
    format!("{:.3}", duration.as_secs_f64() * 1_000.0)
}

/// Latences RPC pendant un run `fake` long. Voir l'en-tête du fichier
/// pour la commande d'exécution.
#[ignore = "test de charge manuel : cargo test -p rucher-server --test perf_load rpc_latency_under_fake_stream -- --ignored --nocapture"]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rpc_latency_under_fake_stream() {
    let server = start_server().await;
    let mut ctrl = connect_ws(server.addr, &server.admin_token).await;
    ctrl.call(
        "initialize",
        json!({"protocolVersion": PROTOCOL_VERSION, "clientName": "perf-load"}),
    )
    .await
    .unwrap();
    let project = ctrl
        .call(
            "project.add",
            json!({"path": server.repo.path().to_string_lossy()}),
        )
        .await
        .unwrap();
    let project_id = project["id"].as_str().unwrap().to_owned();
    let detail = ctrl
        .call(
            "thread.create",
            json!({
                "projectId": project_id,
                "title": "Charge perf",
                "providerId": "fake",
                "modelId": "fake-fast",
                "runtimeMode": "auto",
                "useWorktree": false
            }),
        )
        .await
        .unwrap();
    let thread_id = detail["id"].as_str().unwrap().to_owned();

    ctrl.call(
        "thread.send",
        json!({"threadId": thread_id, "content": "Charge perf motunique"}),
    )
    .await
    .unwrap();
    ctrl.wait_notification("run.started").await;

    // Client dédié aux mesures : ses notifications (deltas du run) sont
    // jetées après chaque appel pour borner la mémoire du harnais.
    let mut meas = connect_ws(server.addr, &server.admin_token).await;
    meas.call(
        "initialize",
        json!({"protocolVersion": PROTOCOL_VERSION, "clientName": "perf-load-mesure"}),
    )
    .await
    .unwrap();

    let calls: [(&str, &str, Value); 4] = [
        ("thread.list", "thread.list", json!({})),
        ("thread.get", "thread.get", json!({"threadId": thread_id})),
        ("fs.list", "fs.list", json!({"threadId": thread_id})),
        (
            "thread.search",
            "thread.search",
            json!({"query": "motunique"}),
        ),
    ];
    let mut durations: [Vec<Duration>; 4] = Default::default();
    let loop_start = Instant::now();
    let mut completed = false;
    let mut rounds = 0usize;
    while !completed && loop_start.elapsed() < Duration::from_secs(30) && rounds < 5_000 {
        rounds += 1;
        for (index, (name, method, params)) in calls.iter().enumerate() {
            let started = Instant::now();
            let result =
                tokio::time::timeout(Duration::from_secs(10), meas.call(method, params.clone()))
                    .await
                    .unwrap_or_else(|_| panic!("timeout RPC {method} au round {rounds}"))
                    .unwrap_or_else(|error| {
                        panic!("RPC {method} en erreur au round {rounds}: {error}")
                    });
            durations[index].push(started.elapsed());
            meas.pending.clear();
            if *name == "thread.get" {
                completed = run_finished(&result);
            }
        }
    }
    let elapsed = loop_start.elapsed();

    println!(
        "rpc_latency_under_fake_stream: scenario=5000_deltas_plus_outils rounds={rounds} \
         duree_boucle={:.3}s run_termine={completed}",
        elapsed.as_secs_f64()
    );
    for ((name, _, _), samples) in calls.iter().zip(durations.iter()) {
        assert!(
            !samples.is_empty(),
            "aucun échantillon collecté pour {name}"
        );
        let mut sorted = samples.clone();
        sorted.sort();
        println!(
            "rpc_latency_under_fake_stream {name}: n={} p50={}ms p95={}ms p99={}ms max={}ms",
            sorted.len(),
            fmt_ms(percentile(&sorted, 50.0)),
            fmt_ms(percentile(&sorted, 95.0)),
            fmt_ms(percentile(&sorted, 99.0)),
            fmt_ms(sorted[sorted.len() - 1]),
        );
    }

    if !completed {
        // Borne dure atteinte avant la fin du run : on l'arrête proprement.
        let _ = tokio::time::timeout(
            Duration::from_secs(30),
            ctrl.call("thread.stop", json!({"threadId": thread_id})),
        )
        .await;
    }
}
