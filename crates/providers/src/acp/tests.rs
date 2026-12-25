use std::path::PathBuf;
use std::time::Duration;

use rucher_protocol::{PermissionDecision, RunId, RuntimeMode, ThreadId};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};
use tokio::sync::mpsc;
use tokio::time::timeout;

use super::*;
use crate::traits::{ProviderEvent, ProviderSession};

fn params(resume_id: Option<&str>) -> StartSessionParams {
    StartSessionParams {
        thread_id: ThreadId::new(),
        run_id: RunId::new(),
        cwd: PathBuf::from("/tmp/projet-test"),
        model_id: "acp-default".to_owned(),
        model_variant: None,
        runtime_mode: RuntimeMode::Auto,
        resume_id: resume_id.map(str::to_owned),
    }
}

async fn read_json(lines: &mut BufReader<ReadHalf<DuplexStream>>) -> Value {
    let mut line = String::new();
    timeout(Duration::from_secs(2), lines.read_line(&mut line))
        .await
        .expect("timeout lecture agent")
        .expect("read_line");
    serde_json::from_str(line.trim()).expect("json valide")
}

async fn write_json(writer: &mut WriteHalf<DuplexStream>, value: &Value) {
    let mut line = serde_json::to_string(value).unwrap();
    line.push('\n');
    writer.write_all(line.as_bytes()).await.unwrap();
    writer.flush().await.unwrap();
}

async fn next_event(rx: &mut mpsc::UnboundedReceiver<ProviderEvent>) -> ProviderEvent {
    timeout(Duration::from_secs(3), rx.recv())
        .await
        .expect("timeout événement ACP")
        .expect("canal fermé")
}

fn split_duplex() -> (
    DuplexStream,
    BufReader<ReadHalf<DuplexStream>>,
    WriteHalf<DuplexStream>,
) {
    let (client, agent) = tokio::io::duplex(64 * 1024);
    let (agent_read, agent_write) = tokio::io::split(agent);
    (client, BufReader::new(agent_read), agent_write)
}

fn connection(client: DuplexStream) -> RpcConnection {
    let (read, write) = tokio::io::split(client);
    spawn_jsonrpc(read, write)
}

#[tokio::test]
async fn fixture_streams_updates_tools_and_permission_request() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        assert_eq!(init["method"], "initialize");
        assert_eq!(init["params"]["protocolVersion"], 1);
        assert_eq!(init["params"]["clientCapabilities"]["subagents"], json!({}));
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{"protocolVersion":1}}),
        )
        .await;

        let new = read_json(&mut agent_lines).await;
        assert_eq!(new["method"], "session/new");
        assert_eq!(new["params"]["cwd"], "/tmp/projet-test");
        assert_eq!(new["params"]["mcpServers"], json!([]));
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":new["id"],"result":{"sessionId":"sess-1"}}),
        )
        .await;

        let prompt = read_json(&mut agent_lines).await;
        assert_eq!(prompt["method"], "session/prompt");
        assert_eq!(prompt["params"]["sessionId"], "sess-1");
        assert_eq!(prompt["params"]["prompt"][0]["text"], "Salut");

        let updates = [
            // Mise à jour d'une autre session : doit être ignorée.
            json!({"sessionId":"autre","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"ignoré"}}}),
            json!({"sessionId":"sess-1","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Réfléchit"}}}),
            json!({"sessionId":"sess-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Bonjour "}}}),
            json!({"sessionId":"sess-1","update":{"sessionUpdate":"plan","entries":[]}}),
            json!({"sessionId":"sess-1","update":{"sessionUpdate":"tool_call","toolCallId":"call-1","title":"Lire README","kind":"read"}}),
            json!({"sessionId":"sess-1","update":{"sessionUpdate":"tool_call_update","toolCallId":"call-1","status":"in_progress"}}),
            json!({"sessionId":"sess-1","update":{"sessionUpdate":"tool_call_update","toolCallId":"call-1","status":"completed"}}),
            json!({"sessionId":"sess-1","update":{"sessionUpdate":"subagent_update","sessionId":"child-1","title":"Explorateur","description":"Explore le dépôt","state":{"state":"running"}}}),
            json!({"sessionId":"sess-1","update":{"sessionUpdate":"subagent_update","sessionId":"child-1","state":{"state":"idle","stopReason":"end_turn"}}}),
        ];
        for params in updates {
            write_json(
                &mut agent_out,
                &json!({"jsonrpc":"2.0","method":"session/update","params":params}),
            )
            .await;
        }

        write_json(
            &mut agent_out,
            &json!({
                "jsonrpc":"2.0","id":77,"method":"session/request_permission",
                "params":{
                    "sessionId":"sess-1",
                    "toolCall":{"toolCallId":"call-1","title":"Exécuter","kind":"execute","rawInput":{"command":"cargo test"}},
                    "options":[
                        {"optionId":"once","name":"Une fois","kind":"allow_once"},
                        {"optionId":"always","name":"Toujours","kind":"allow_always"},
                        {"optionId":"no","name":"Refuser","kind":"reject_once"}
                    ]
                }
            }),
        )
        .await;

        let reply = read_json(&mut agent_lines).await;
        assert_eq!(reply["id"], 77);
        assert_eq!(reply["result"]["outcome"]["outcome"], "selected");
        assert_eq!(reply["result"]["outcome"]["optionId"], "once");

        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"monde"}}}}),
        )
        .await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":prompt["id"],"result":{"stopReason":"end_turn"}}),
        )
        .await;
        // L'agent reste vivant jusqu'à l'arrêt de la session.
        let cancel = read_json(&mut agent_lines).await;
        assert_eq!(cancel["method"], "session/cancel");
        assert_eq!(cancel["params"]["sessionId"], "sess-1");
    });

    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = AcpSession::connect(
        connection(client_stream),
        None,
        tx,
        &params(None),
        "acp-default",
    )
    .await
    .unwrap();
    session.send_turn("Salut".to_owned()).await.unwrap();

    let mut events = Vec::new();
    loop {
        let event = next_event(&mut rx).await;
        match event {
            ProviderEvent::PermissionRequested { id, tool, detail } => {
                assert_eq!(id, "77");
                assert_eq!(tool, "Exécuter");
                assert_eq!(detail, "cargo test");
                session
                    .respond_permission(&id, PermissionDecision::AllowOnce)
                    .await
                    .unwrap();
                events.push(ProviderEvent::PermissionRequested { id, tool, detail });
            }
            ProviderEvent::TurnCompleted { .. } => {
                events.push(event);
                break;
            }
            other => events.push(other),
        }
    }
    assert_eq!(
        events,
        vec![
            ProviderEvent::ThinkingDelta("Réfléchit".to_owned()),
            ProviderEvent::TextDelta("Bonjour ".to_owned()),
            ProviderEvent::ToolCallStarted {
                id: "call-1".to_owned(),
                name: "read".to_owned(),
                summary: "Lire README".to_owned(),
            },
            ProviderEvent::ToolCallFinished {
                id: "call-1".to_owned(),
                ok: true,
                summary: "completed".to_owned(),
            },
            ProviderEvent::SubagentUpdated {
                id: "child-1".to_owned(),
                name: "Explorateur".to_owned(),
                status: rucher_protocol::SubagentStatus::Running,
                summary: Some("Explore le dépôt".to_owned()),
            },
            ProviderEvent::SubagentUpdated {
                id: "child-1".to_owned(),
                name: "Explorateur".to_owned(),
                status: rucher_protocol::SubagentStatus::Completed,
                summary: Some("Explore le dépôt".to_owned()),
            },
            ProviderEvent::PermissionRequested {
                id: "77".to_owned(),
                tool: "Exécuter".to_owned(),
                detail: "cargo test".to_owned(),
            },
            ProviderEvent::TextDelta("monde".to_owned()),
            ProviderEvent::TurnCompleted { usage: None },
        ]
    );
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

#[tokio::test]
async fn fixture_uses_session_load_when_resume_id_is_set() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        assert_eq!(init["method"], "initialize");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{"protocolVersion":1}}),
        )
        .await;
        let load = read_json(&mut agent_lines).await;
        assert_eq!(load["method"], "session/load");
        assert_eq!(load["params"]["sessionId"], "sess-existante");
        assert_eq!(load["params"]["cwd"], "/tmp/projet-test");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":load["id"],"result":{}}),
        )
        .await;
        let cancel = read_json(&mut agent_lines).await;
        assert_eq!(cancel["method"], "session/cancel");
        assert_eq!(cancel["params"]["sessionId"], "sess-existante");
    });
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = AcpSession::connect(
        connection(client_stream),
        None,
        tx,
        &params(Some("sess-existante")),
        "acp-default",
    )
    .await
    .unwrap();
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

#[tokio::test]
async fn fixture_ignores_session_load_replay_notifications() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{"protocolVersion":1}}),
        )
        .await;

        let load = read_json(&mut agent_lines).await;
        assert_eq!(load["method"], "session/load");
        // Certains agents (OpenCode) rejouent tout l'historique via session/update
        // avant de répondre à session/load.
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-reprise","update":{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"ancienne question"}}}}),
        )
        .await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-reprise","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"ancienne réponse"}}}}),
        )
        .await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":load["id"],"result":{}}),
        )
        .await;

        let prompt = read_json(&mut agent_lines).await;
        assert_eq!(prompt["method"], "session/prompt");
        assert_eq!(prompt["params"]["prompt"][0]["text"], "Nouvelle question");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-reprise","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"nouvelle réponse"}}}}),
        )
        .await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":prompt["id"],"result":{"stopReason":"end_turn"}}),
        )
        .await;

        let cancel = read_json(&mut agent_lines).await;
        assert_eq!(cancel["method"], "session/cancel");
    });

    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = AcpSession::connect(
        connection(client_stream),
        None,
        tx,
        &params(Some("sess-reprise")),
        "acp-default",
    )
    .await
    .unwrap();
    assert!(
        rx.try_recv().is_err(),
        "les chunks de replay de session/load ne doivent pas être émis"
    );

    session
        .send_turn("Nouvelle question".to_owned())
        .await
        .unwrap();
    let mut events = Vec::new();
    loop {
        let event = next_event(&mut rx).await;
        match event {
            ProviderEvent::TurnCompleted { .. } => {
                events.push(event);
                break;
            }
            other => events.push(other),
        }
    }
    assert_eq!(
        events,
        vec![
            ProviderEvent::TextDelta("nouvelle réponse".to_owned()),
            ProviderEvent::TurnCompleted { usage: None },
        ]
    );
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

#[tokio::test]
async fn fixture_falls_back_to_session_new_when_load_fails() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{"protocolVersion":1}}),
        )
        .await;
        let load = read_json(&mut agent_lines).await;
        assert_eq!(load["method"], "session/load");
        assert_eq!(load["params"]["sessionId"], "sess-old");
        write_json(
            &mut agent_out,
            &json!({
                "jsonrpc":"2.0","id":load["id"],
                "error":{"code":-32602,"message":"Session not found: sess-old"}
            }),
        )
        .await;
        let new = read_json(&mut agent_lines).await;
        assert_eq!(new["method"], "session/new");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":new["id"],"result":{"sessionId":"sess-new"}}),
        )
        .await;
        let cancel = read_json(&mut agent_lines).await;
        assert_eq!(cancel["method"], "session/cancel");
        assert_eq!(cancel["params"]["sessionId"], "sess-new");
    });
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = AcpSession::connect(
        connection(client_stream),
        None,
        tx,
        &params(Some("sess-old")),
        "acp-default",
    )
    .await
    .expect("repli session/new");
    assert_eq!(session.resume_id().as_deref(), Some("sess-new"));
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

#[tokio::test]
async fn fixture_connection_closed_mid_turn_emits_turn_failed() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{"protocolVersion":1}}),
        )
        .await;
        let new = read_json(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":new["id"],"result":{"sessionId":"sess-1"}}),
        )
        .await;
        let _prompt = read_json(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"partiel"}}}}),
        )
        .await;
        // L'agent meurt sans répondre à session/prompt.
    });
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = AcpSession::connect(
        connection(client_stream),
        None,
        tx,
        &params(None),
        "acp-default",
    )
    .await
    .unwrap();
    session.send_turn("Salut".to_owned()).await.unwrap();
    assert_eq!(
        next_event(&mut rx).await,
        ProviderEvent::TextDelta("partiel".to_owned())
    );
    match next_event(&mut rx).await {
        ProviderEvent::TurnFailed { message } => {
            assert!(message.contains("connection closed"), "{message}");
        }
        other => panic!("TurnFailed attendu, reçu: {other:?}"),
    }
    agent.await.unwrap();
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn fixture_cancel_sends_session_cancel_and_suppresses_completion() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{"protocolVersion":1}}),
        )
        .await;
        let new = read_json(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":new["id"],"result":{"sessionId":"sess-1"}}),
        )
        .await;
        let _prompt = read_json(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"début"}}}}),
        )
        .await;
        let cancel = read_json(&mut agent_lines).await;
        assert_eq!(cancel["method"], "session/cancel");
        assert_eq!(cancel["params"]["sessionId"], "sess-1");
        tokio::time::sleep(Duration::from_millis(50)).await;
        // Même si l'agent émettait un chunk tardif, la session annulée l'ignore.
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"tardif"}}}}),
        )
        .await;
    });
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = AcpSession::connect(
        connection(client_stream),
        None,
        tx,
        &params(None),
        "acp-default",
    )
    .await
    .unwrap();
    session.send_turn("Salut".to_owned()).await.unwrap();
    assert_eq!(
        next_event(&mut rx).await,
        ProviderEvent::TextDelta("début".to_owned())
    );
    session.cancel().await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(event)) = timeout(Duration::from_millis(30), rx.recv()).await {
            assert!(
                !matches!(
                    event,
                    ProviderEvent::TurnCompleted { .. } | ProviderEvent::TurnFailed { .. }
                ),
                "aucun événement terminal ne doit être émis après cancel: {event:?}"
            );
            assert!(
                !matches!(event, ProviderEvent::TextDelta(ref text) if text == "tardif"),
                "les deltas tardifs doivent être ignorés après cancel"
            );
        }
    }
    agent.await.unwrap();
    session.shutdown().await.unwrap();
}

#[tokio::test]
#[ignore = "lance réellement vibe-acp (Vibe CLI authentifié requis)"]
async fn real_vibe_acp_simple_turn() {
    let exe = std::env::var("RUCHER_TEST_VIBE_ACP_COMMAND").unwrap_or_else(|_| {
        let home = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".to_owned());
        format!("{home}\\.local\\bin\\vibe-acp.exe")
    });
    let provider = AcpProvider::new(exe.clone(), Vec::new());
    assert!(
        provider.info().available,
        "vibe-acp introuvable: {:?}",
        provider.info().detail
    );
    let dir = tempfile::TempDir::new().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut session_params = params(None);
    session_params.cwd = dir.path().to_path_buf();
    let session = provider
        .start_session(session_params, tx)
        .await
        .expect("start_session ACP Vibe réel");
    session
        .send_turn("Réponds uniquement par le mot OK.".to_owned())
        .await
        .expect("send_turn Vibe");
    let mut events = Vec::new();
    let result = timeout(Duration::from_secs(120), async {
        while let Some(event) = rx.recv().await {
            eprintln!("vibe event: {event:?}");
            match &event {
                ProviderEvent::PermissionRequested { id, .. } => {
                    session
                        .respond_permission(id, PermissionDecision::AllowOnce)
                        .await
                        .expect("respond_permission");
                }
                ProviderEvent::TurnCompleted { .. } | ProviderEvent::TurnFailed { .. } => {
                    events.push(event);
                    break;
                }
                _ => events.push(event),
            }
        }
    })
    .await;
    let _ = session.shutdown().await;
    result.expect("timeout Vibe ACP");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ProviderEvent::TurnCompleted { .. })),
        "aucun TurnCompleted Vibe: {events:?}"
    );
    let text: String = events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::TextDelta(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(text.to_uppercase().contains("OK"), "texte Vibe: {text:?}");
}

#[tokio::test]
#[ignore = "sonde réelle vibe-acp (handshake + session/new)"]
async fn probe_vibe_acp_handshake() {
    let exe = std::env::var("RUCHER_TEST_VIBE_ACP_COMMAND").unwrap_or_else(|_| {
        let home = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".to_owned());
        format!("{home}\\.local\\bin\\vibe-acp.exe")
    });
    let provider = AcpProvider::vibe(exe, Vec::new());
    assert!(
        provider.info().available,
        "vibe-acp introuvable: {:?}",
        provider.info().detail
    );
    let dir = tempfile::TempDir::new().unwrap();
    let mut session_params = params(None);
    session_params.cwd = dir.path().to_path_buf();
    session_params.model_id = "vibe-default".to_owned();
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = provider
        .start_session(session_params, tx)
        .await
        .expect("handshake + session/new Vibe");
    assert!(session.resume_id().is_some());
    session.shutdown().await.unwrap();
}

#[tokio::test]
#[ignore = "sonde réelle vibe-acp (catalogue modèles/variants)"]
async fn probe_vibe_acp_catalog() {
    let exe = std::env::var("RUCHER_TEST_VIBE_ACP_COMMAND").unwrap_or_else(|_| {
        let home = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".to_owned());
        format!("{home}\\.local\\bin\\vibe-acp.exe")
    });
    let provider = AcpProvider::vibe(exe, Vec::new());
    assert!(
        provider.info().available,
        "vibe-acp introuvable: {:?}",
        provider.info().detail
    );
    let dir = tempfile::TempDir::new().unwrap();
    let models = timeout(Duration::from_secs(45), provider.list_models(dir.path()))
        .await
        .expect("timeout catalogue Vibe")
        .expect("catalogue Vibe");
    assert_eq!(models[0].id, "vibe-default");
    assert!(models.len() > 1, "modèles: {models:?}");
    for model in &models {
        eprintln!(
            "model={} name={} variants={:?}",
            model.id,
            model.name,
            model
                .variants
                .iter()
                .map(|variant| variant.id.as_str())
                .collect::<Vec<_>>()
        );
    }
    let selected = models
        .iter()
        .find(|model| model.id != "vibe-default" && !model.variants.is_empty())
        .expect("modèle Vibe avec variants");
    let mut session_params = params(None);
    session_params.cwd = dir.path().to_path_buf();
    session_params.model_id = selected.id.clone();
    session_params.model_variant = Some(selected.variants[0].id.clone());
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = provider
        .start_session(session_params, tx)
        .await
        .expect("session Vibe avec modèle + variant");
    assert!(session.resume_id().is_some());
    session.shutdown().await.unwrap();
}

#[tokio::test]
#[ignore = "sonde réelle vibe-acp (reprise session/load)"]
async fn probe_vibe_acp_resume() {
    let exe = std::env::var("RUCHER_TEST_VIBE_ACP_COMMAND").unwrap_or_else(|_| {
        let home = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".to_owned());
        format!("{home}\\.local\\bin\\vibe-acp.exe")
    });
    let provider = AcpProvider::vibe(exe, Vec::new());
    assert!(
        provider.info().available,
        "vibe-acp introuvable: {:?}",
        provider.info().detail
    );
    assert!(provider.info().capabilities.resume);
    let dir = tempfile::TempDir::new().unwrap();
    let mut first = params(None);
    first.cwd = dir.path().to_path_buf();
    first.model_id = "vibe-default".to_owned();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = provider
        .start_session(first, tx)
        .await
        .expect("session Vibe initiale");
    let resume_id = session.resume_id().expect("resume_id Vibe");
    // Vibe ne persiste la session qu'après un premier message.
    session
        .send_turn("Réponds uniquement par OK.".to_owned())
        .await
        .expect("send_turn Vibe");
    let _ = timeout(Duration::from_secs(120), async {
        while let Some(event) = rx.recv().await {
            eprintln!("vibe resume probe event: {event:?}");
            if matches!(
                event,
                ProviderEvent::TurnCompleted { .. } | ProviderEvent::TurnFailed { .. }
            ) {
                break;
            }
        }
    })
    .await;
    session.shutdown().await.unwrap();

    let mut resumed_params = params(Some(&resume_id));
    resumed_params.cwd = dir.path().to_path_buf();
    resumed_params.model_id = "vibe-default".to_owned();
    let (tx2, _rx2) = mpsc::unbounded_channel();
    let resumed = provider
        .start_session(resumed_params, tx2)
        .await
        .expect("session/load Vibe");
    assert_eq!(resumed.resume_id().as_deref(), Some(resume_id.as_str()));
    resumed.shutdown().await.unwrap();
}

#[tokio::test]
#[ignore = "lance réellement `opencode acp` (OpenCode installé/authentifié requis)"]
async fn real_opencode_acp_simple_turn() {
    let program = match std::env::var("RUCHER_TEST_OPENCODE_COMMAND") {
        Ok(command) if !command.trim().is_empty() && !command.eq_ignore_ascii_case("auto") => {
            command
        }
        _ => {
            crate::binary::resolve_opencode_command(None)
                .expect("opencode introuvable")
                .program
        }
    };
    let provider = AcpProvider::opencode(program, vec!["acp".to_owned()]);
    assert!(
        provider.info().available,
        "opencode introuvable: {:?}",
        provider.info().detail
    );
    let dir = tempfile::TempDir::new().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut session_params = params(None);
    session_params.cwd = dir.path().to_path_buf();
    session_params.model_id = "opencode-default".to_owned();
    let session = provider
        .start_session(session_params, tx)
        .await
        .expect("start_session ACP OpenCode réel");
    session
        .send_turn("Réponds uniquement par le mot OK.".to_owned())
        .await
        .expect("send_turn OpenCode");
    let mut events = Vec::new();
    let result = timeout(Duration::from_secs(180), async {
        while let Some(event) = rx.recv().await {
            eprintln!("opencode event: {event:?}");
            match &event {
                ProviderEvent::PermissionRequested { id, .. } => {
                    session
                        .respond_permission(id, PermissionDecision::AllowOnce)
                        .await
                        .expect("respond_permission");
                }
                ProviderEvent::TurnCompleted { .. } | ProviderEvent::TurnFailed { .. } => {
                    events.push(event);
                    break;
                }
                _ => events.push(event),
            }
        }
    })
    .await;
    let _ = session.shutdown().await;
    result.expect("timeout OpenCode ACP");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ProviderEvent::TurnCompleted { .. })),
        "aucun TurnCompleted OpenCode: {events:?}"
    );
    let text: String = events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::TextDelta(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        text.to_uppercase().contains("OK"),
        "texte OpenCode: {text:?}"
    );
}

#[tokio::test]
#[ignore = "lance réellement `opencode acp` avec outil/permission"]
async fn real_opencode_acp_tool_command_on_machine() {
    let program = match std::env::var("RUCHER_TEST_OPENCODE_COMMAND") {
        Ok(command) if !command.trim().is_empty() && !command.eq_ignore_ascii_case("auto") => {
            command
        }
        _ => {
            crate::binary::resolve_opencode_command(None)
                .expect("opencode introuvable")
                .program
        }
    };
    let provider = AcpProvider::opencode(program, vec!["acp".to_owned()]);
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(dir.path().join("notes.txt"), "fichier de test\n").unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut session_params = params(None);
    session_params.cwd = dir.path().to_path_buf();
    session_params.model_id = "opencode-default".to_owned();
    let session = provider
        .start_session(session_params, tx)
        .await
        .expect("start_session OpenCode réel");
    session
        .send_turn(
            "Dans le répertoire courant, crée le fichier opencode_real_test.txt contenant exactement OK \
             avec une commande shell, puis réponds DONE."
                .to_owned(),
        )
        .await
        .expect("send_turn OpenCode");
    let mut approvals = 0usize;
    let result = timeout(Duration::from_secs(180), async {
        while let Some(event) = rx.recv().await {
            eprintln!("opencode tool event: {event:?}");
            match &event {
                ProviderEvent::PermissionRequested { id, .. } => {
                    approvals += 1;
                    session
                        .respond_permission(id, PermissionDecision::AllowOnce)
                        .await
                        .expect("respond_permission");
                }
                ProviderEvent::TurnCompleted { .. } | ProviderEvent::TurnFailed { .. } => break,
                _ => {}
            }
        }
    })
    .await;
    let _ = session.shutdown().await;
    result.expect("timeout OpenCode outil");
    let created = dir.path().join("opencode_real_test.txt");
    eprintln!(
        "approvals={approvals}, file_exists={}, content={:?}",
        created.exists(),
        std::fs::read_to_string(&created).ok()
    );
    assert!(
        created.exists(),
        "OpenCode n'a pas créé le fichier via commande"
    );
    assert_eq!(std::fs::read_to_string(&created).unwrap().trim(), "OK");
}

#[tokio::test]
#[ignore = "sonde réelle `opencode acp` (session/load)"]
async fn probe_opencode_acp_session_load() {
    let program = match std::env::var("RUCHER_TEST_OPENCODE_COMMAND") {
        Ok(command) if !command.trim().is_empty() && !command.eq_ignore_ascii_case("auto") => {
            command
        }
        _ => {
            crate::binary::resolve_opencode_command(None)
                .expect("opencode introuvable")
                .program
        }
    };
    let provider = AcpProvider::opencode(program, vec!["acp".to_owned()]);
    let dir = tempfile::TempDir::new().unwrap();
    let mut session_params = params(None);
    session_params.cwd = dir.path().to_path_buf();
    session_params.model_id = "opencode-default".to_owned();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = provider
        .start_session(session_params.clone(), tx)
        .await
        .expect("session OpenCode");
    let resume_id = session.resume_id().expect("sessionId OpenCode");
    session
        .send_turn("Réponds uniquement par OK.".to_owned())
        .await
        .unwrap();
    let _ = timeout(Duration::from_secs(120), async {
        while let Some(event) = rx.recv().await {
            if matches!(
                event,
                ProviderEvent::TurnCompleted { .. } | ProviderEvent::TurnFailed { .. }
            ) {
                break;
            }
        }
    })
    .await;
    session.shutdown().await.unwrap();

    session_params.resume_id = Some(resume_id.clone());
    let (tx2, _rx2) = mpsc::unbounded_channel();
    let resumed = provider.start_session(session_params, tx2).await;
    match resumed {
        Ok(session) => {
            eprintln!("opencode session/load OK: {resume_id}");
            session.shutdown().await.unwrap();
        }
        Err(err) => {
            eprintln!("opencode session/load ERREUR: {err}");
            panic!("session/load OpenCode échoué: {err}");
        }
    }
}

#[tokio::test]
async fn fixture_applies_model_variant_and_mode() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{"protocolVersion":1}}),
        )
        .await;

        let new = read_json(&mut agent_lines).await;
        assert_eq!(new["method"], "session/new");
        write_json(
            &mut agent_out,
            &json!({
                "jsonrpc":"2.0","id":new["id"],"result":{
                    "sessionId":"sess-1",
                    "configOptions":[
                        {"id":"model","name":"Model","category":"model","type":"select","currentValue":"prov/a","options":[
                            {"value":"prov/a","name":"Prov / A"},
                            {"value":"prov/b","name":"Prov / B"}
                        ]},
                        {"id":"thinking","name":"Thinking","category":"thought_level","type":"select","currentValue":"default","options":[
                            {"value":"low","name":"Low"},
                            {"value":"default","name":"Default"}
                        ]},
                        {"id":"mode","name":"Mode","category":"mode","type":"select","currentValue":"plan","options":[
                            {"value":"plan","name":"Plan"},
                            {"value":"build","name":"Build"}
                        ]}
                    ]
                }}
            ),
        )
        .await;

        let set_model = read_json(&mut agent_lines).await;
        assert_eq!(set_model["method"], "session/set_config_option");
        assert_eq!(set_model["params"]["configId"], "model");
        assert_eq!(set_model["params"]["value"], "prov/b");
        write_json(
            &mut agent_out,
            &json!({
                "jsonrpc":"2.0","id":set_model["id"],"result":{"configOptions":[
                    {"id":"model","category":"model","type":"select","currentValue":"prov/b","options":[
                        {"value":"prov/a","name":"Prov / A"},
                        {"value":"prov/b","name":"Prov / B"}
                    ]},
                    {"id":"thinking","category":"thought_level","type":"select","currentValue":"default","options":[
                        {"value":"low","name":"Low"},
                        {"value":"max","name":"Max"},
                        {"value":"default","name":"Default"}
                    ]},
                    {"id":"mode","category":"mode","type":"select","currentValue":"plan","options":[
                        {"value":"plan","name":"Plan"},
                        {"value":"build","name":"Build"}
                    ]}
                ]}}
            ),
        )
        .await;

        let set_effort = read_json(&mut agent_lines).await;
        assert_eq!(set_effort["method"], "session/set_config_option");
        assert_eq!(set_effort["params"]["configId"], "thinking");
        assert_eq!(set_effort["params"]["value"], "max");
        write_json(
            &mut agent_out,
            &json!({
                "jsonrpc":"2.0","id":set_effort["id"],"result":{"configOptions":[
                    {"id":"mode","category":"mode","type":"select","currentValue":"plan","options":[
                        {"value":"plan","name":"Plan"},
                        {"value":"build","name":"Build"}
                    ]}
                ]}}
            ),
        )
        .await;

        let set_mode = read_json(&mut agent_lines).await;
        assert_eq!(set_mode["method"], "session/set_config_option");
        assert_eq!(set_mode["params"]["configId"], "mode");
        assert_eq!(set_mode["params"]["value"], "build");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_mode["id"],"result":{"configOptions":[]}}),
        )
        .await;

        let cancel = read_json(&mut agent_lines).await;
        assert_eq!(cancel["method"], "session/cancel");
    });

    let mut session_params = params(None);
    session_params.model_id = "prov/b".to_owned();
    session_params.model_variant = Some("max".to_owned());
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = AcpSession::connect(
        connection(client_stream),
        None,
        tx,
        &session_params,
        "acp-default",
    )
    .await
    .unwrap();
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

#[tokio::test]
async fn fixture_probe_catalog_lists_models_and_variants() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{"protocolVersion":1}}),
        )
        .await;

        let new = read_json(&mut agent_lines).await;
        assert_eq!(new["method"], "session/new");
        write_json(
            &mut agent_out,
            &json!({
                "jsonrpc":"2.0","id":new["id"],"result":{
                    "sessionId":"sess-probe",
                    "configOptions":[
                        {"id":"model","category":"model","type":"select","currentValue":"prov/a","options":[
                            {"value":"prov/a","name":"Prov / A"},
                            {"value":"prov/b","name":"Prov / B"}
                        ]},
                        {"id":"effort","category":"thought_level","type":"select","currentValue":"default","options":[
                            {"value":"high","name":"High"},
                            {"value":"default","name":"Default"}
                        ]}
                    ]
                }}
            ),
        )
        .await;

        let set_model = read_json(&mut agent_lines).await;
        assert_eq!(set_model["method"], "session/set_config_option");
        assert_eq!(set_model["params"]["configId"], "model");
        assert_eq!(set_model["params"]["value"], "prov/b");
        write_json(
            &mut agent_out,
            &json!({
                "jsonrpc":"2.0","id":set_model["id"],"result":{"configOptions":[
                    {"id":"model","category":"model","type":"select","currentValue":"prov/b","options":[
                        {"value":"prov/a","name":"Prov / A"},
                        {"value":"prov/b","name":"Prov / B"}
                    ]},
                    {"id":"effort","category":"thought_level","type":"select","currentValue":"default","options":[
                        {"value":"low","name":"Low"},
                        {"value":"max","name":"Max"},
                        {"value":"default","name":"Default"}
                    ]}
                ]}}
            ),
        )
        .await;
    });

    let RpcConnection {
        client,
        incoming: _incoming,
    } = connection(client_stream);
    let (models, session_id) =
        probe_catalog_session(&client, std::path::Path::new("/tmp/projet-test"))
            .await
            .unwrap();
    assert_eq!(session_id.as_deref(), Some("sess-probe"));
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].id, "prov/a");
    assert_eq!(models[0].name, "Prov / A");
    assert_eq!(
        models[0]
            .variants
            .iter()
            .map(|variant| variant.id.as_str())
            .collect::<Vec<_>>(),
        vec!["high"]
    );
    assert_eq!(models[1].id, "prov/b");
    assert_eq!(
        models[1]
            .variants
            .iter()
            .map(|variant| (variant.id.as_str(), variant.name.as_str()))
            .collect::<Vec<_>>(),
        vec![("low", "Low"), ("max", "Max")]
    );
    agent.await.unwrap();
}

#[tokio::test]
#[ignore = "sonde réelle `opencode acp` (catalogue modèles/variants)"]
async fn probe_opencode_acp_catalog() {
    let program = match std::env::var("RUCHER_TEST_OPENCODE_COMMAND") {
        Ok(command) if !command.trim().is_empty() && !command.eq_ignore_ascii_case("auto") => {
            command
        }
        _ => {
            crate::binary::resolve_opencode_command(None)
                .expect("opencode introuvable")
                .program
        }
    };
    let provider = AcpProvider::opencode(program, vec!["acp".to_owned()]);
    let dir = tempfile::TempDir::new().unwrap();
    let models = timeout(Duration::from_secs(45), provider.list_models(dir.path()))
        .await
        .expect("timeout catalogue OpenCode")
        .expect("catalogue OpenCode");
    assert!(models.len() > 1, "modèles: {models:?}");
    assert_eq!(models[0].id, "opencode-default");
    for model in &models {
        eprintln!(
            "model={} name={} variants={:?}",
            model.id,
            model.name,
            model
                .variants
                .iter()
                .map(|variant| variant.id.as_str())
                .collect::<Vec<_>>()
        );
    }
    assert!(
        models.iter().any(|model| !model.variants.is_empty()),
        "aucun variant détecté: {models:?}"
    );

    // Vérifie que le modèle + variant choisis sont acceptés à la création de session.
    let selected = models
        .iter()
        .find(|model| model.id != "opencode-default" && !model.variants.is_empty())
        .expect("modèle avec variant");
    let mut session_params = params(None);
    session_params.cwd = dir.path().to_path_buf();
    session_params.model_id = selected.id.clone();
    session_params.model_variant = Some(selected.variants[0].id.clone());
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = provider
        .start_session(session_params, tx)
        .await
        .expect("session OpenCode avec modèle + variant");
    assert!(session.resume_id().is_some());
    session.shutdown().await.unwrap();
}

#[test]
fn missing_binary_marks_provider_unavailable() {
    let provider = AcpProvider::new("rucher-acp-binaire-inexistant-xyz", Vec::new());
    let info = provider.info();
    assert_eq!(info.id, "acp");
    assert!(!info.available);
    assert!(info.detail.unwrap().contains("introuvable"));
}

#[tokio::test(start_paused = true)]
async fn handshake_times_out_when_agent_never_answers() {
    // L'agent garde ses extrémités ouvertes mais ne répond jamais à `initialize`.
    let (client_stream, _agent_lines, _agent_out) = split_duplex();
    let (tx, _rx) = mpsc::unbounded_channel();
    let result = AcpSession::connect(
        connection(client_stream),
        None,
        tx,
        &params(None),
        "acp-default",
    )
    .await;
    match result {
        Ok(_) => panic!("un agent muet ne doit pas aboutir"),
        Err(err) => {
            let message = err.to_string();
            assert!(message.contains("initialize"), "message: {message}");
            assert!(message.contains("timeout"), "message: {message}");
        }
    }
}
