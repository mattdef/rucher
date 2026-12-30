use std::path::PathBuf;
use std::time::Duration;

use rucher_protocol::{PermissionDecision, RunId, RuntimeMode, ThreadId};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};
use tokio::sync::mpsc;
use tokio::time::timeout;

use super::AcpFlavor;
use super::catalog::probe_catalog_session;
use super::provider::AcpProvider;
use super::session::AcpSession;
use super::support::is_auth_required;
use crate::jsonrpc_stdio::{JsonRpcError, RpcConnection, spawn_jsonrpc};
use crate::traits::{Provider, ProviderEvent, ProviderSession, StartSessionParams, TurnPrompt};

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
            json!({"sessionId":"sess-1","update":{"sessionUpdate":"plan","entries":[{"content":"Lire le fichier","status":"completed"},{"content":"Modifier le code","status":"in_progress","priority":"high"}]}}),
            json!({"sessionId":"sess-1","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"compact","description":"Résumer la conversation","input":{"hint":"<instructions>"}},{"name":"help","description":"Afficher l'aide"}]}}),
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
        AcpFlavor::Generic,
        None,
        false,
        std::sync::Arc::new(std::sync::Mutex::new(None)),
    )
    .await
    .unwrap();
    session.send_turn(TurnPrompt::text("Salut")).await.unwrap();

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
            ProviderEvent::PlanUpdated {
                entries: vec![
                    rucher_protocol::PlanEntry {
                        content: "Lire le fichier".to_owned(),
                        status: rucher_protocol::PlanEntryStatus::Completed,
                        priority: None,
                    },
                    rucher_protocol::PlanEntry {
                        content: "Modifier le code".to_owned(),
                        status: rucher_protocol::PlanEntryStatus::InProgress,
                        priority: Some("high".to_owned()),
                    },
                ],
            },
            ProviderEvent::AvailableCommandsUpdated {
                commands: vec![
                    rucher_protocol::ProviderCommand {
                        name: "compact".to_owned(),
                        description: "Résumer la conversation".to_owned(),
                        input_hint: Some("<instructions>".to_owned()),
                    },
                    rucher_protocol::ProviderCommand {
                        name: "help".to_owned(),
                        description: "Afficher l'aide".to_owned(),
                        input_hint: None,
                    },
                ],
            },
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
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{
                "protocolVersion":1,
                "agentCapabilities":{"loadSession":true}
            }}),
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
        AcpFlavor::Generic,
        None,
        false,
        std::sync::Arc::new(std::sync::Mutex::new(None)),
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
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{
                "protocolVersion":1,
                "agentCapabilities":{"loadSession":true}
            }}),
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
        AcpFlavor::Generic,
        None,
        false,
        std::sync::Arc::new(std::sync::Mutex::new(None)),
    )
    .await
    .unwrap();
    assert!(
        rx.try_recv().is_err(),
        "les chunks de replay de session/load ne doivent pas être émis"
    );

    session
        .send_turn(TurnPrompt::text("Nouvelle question"))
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
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{
                "protocolVersion":1,
                "agentCapabilities":{"loadSession":true}
            }}),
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
        AcpFlavor::Generic,
        None,
        false,
        std::sync::Arc::new(std::sync::Mutex::new(None)),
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
        AcpFlavor::Generic,
        None,
        false,
        std::sync::Arc::new(std::sync::Mutex::new(None)),
    )
    .await
    .unwrap();
    session.send_turn(TurnPrompt::text("Salut")).await.unwrap();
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
        AcpFlavor::Generic,
        None,
        false,
        std::sync::Arc::new(std::sync::Mutex::new(None)),
    )
    .await
    .unwrap();
    session.send_turn(TurnPrompt::text("Salut")).await.unwrap();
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
        .send_turn(TurnPrompt::text("Réponds uniquement par le mot OK."))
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
        .send_turn(TurnPrompt::text("Réponds uniquement par OK."))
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
        .send_turn(TurnPrompt::text("Réponds uniquement par le mot OK."))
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
        .send_turn(TurnPrompt::text(
            "Dans le répertoire courant, crée le fichier opencode_real_test.txt contenant exactement OK \
             avec une commande shell, puis réponds DONE.",
        ))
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
        .send_turn(TurnPrompt::text("Réponds uniquement par OK."))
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
        AcpFlavor::Generic,
        None,
        false,
        std::sync::Arc::new(std::sync::Mutex::new(None)),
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
    let (models, session_id) = probe_catalog_session(
        &client,
        std::path::Path::new("/tmp/projet-test"),
        AcpFlavor::Generic,
        None,
        false,
    )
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

fn antigravity_initialize_result() -> Value {
    json!({
        "protocolVersion": 1,
        "agentCapabilities": {
            "loadSession": true,
            "sessionCapabilities": {"resume": {}, "close": {}}
        },
        "authMethods": [
            {"id": "oauth-personal", "name": "Continue with Google"},
            {"id": "gemini-api-key", "name": "Gemini API key"}
        ]
    })
}

fn antigravity_params(resume_id: Option<&str>) -> StartSessionParams {
    let mut params = params(resume_id);
    params.model_id = "antigravity-default".to_owned();
    params
}

#[test]
fn antigravity_provider_capabilities_follow_safe_mode_mapping() {
    let dir = tempfile::TempDir::new().unwrap();
    let exe = dir
        .path()
        .join(if cfg!(windows) { "agy.exe" } else { "agy" });
    std::fs::write(&exe, b"stub").unwrap();
    let program = exe.to_string_lossy().into_owned();

    let provider = AcpProvider::antigravity(program.clone(), Vec::new());
    let info = provider.info();
    assert_eq!(info.id, "antigravity");
    assert_eq!(info.name, "Google Antigravity");
    assert!(info.available);
    assert!(info.capabilities.resume);
    assert!(!info.capabilities.conversation_rollback);
    assert!(!info.capabilities.subagents);
    assert_eq!(info.capabilities.models[0].id, "antigravity-default");
    assert_eq!(
        info.capabilities.permission_modes,
        vec![
            RuntimeMode::ReadOnly,
            RuntimeMode::AutoAcceptEdits,
            RuntimeMode::Auto
        ]
    );
    assert_eq!(provider.args, vec!["acp".to_owned()]);
    assert!(
        provider
            .extra_env
            .iter()
            .any(|(key, value)| key == "AGY_CLI_DISABLE_AUTO_UPDATE" && value == "true")
            || std::env::var_os("AGY_CLI_DISABLE_AUTO_UPDATE").is_some()
    );

    let bypass = AcpProvider::antigravity(
        program,
        vec![
            "acp".to_owned(),
            "--dangerously-skip-permissions".to_owned(),
        ],
    );
    assert_eq!(
        bypass.info().capabilities.permission_modes,
        vec![
            RuntimeMode::ReadOnly,
            RuntimeMode::AutoAcceptEdits,
            RuntimeMode::Auto,
            RuntimeMode::FullAccess
        ]
    );
}

#[test]
fn auth_required_discriminates_transport_closed_errors() {
    assert!(is_auth_required(&JsonRpcError {
        code: -32000,
        message: "Authentication required".to_owned(),
        data: None,
    }));
    assert!(!is_auth_required(&JsonRpcError::closed()));
    assert!(!is_auth_required(&JsonRpcError::timeout(
        "session/new",
        Duration::from_secs(1)
    )));
    assert!(!is_auth_required(&JsonRpcError {
        code: -32602,
        message: "Session not found".to_owned(),
        data: None,
    }));
}

#[tokio::test]
async fn fixture_antigravity_applies_model_thought_level_and_mode() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        assert_eq!(init["method"], "initialize");
        assert_eq!(init["params"]["protocolVersion"], 1);
        assert!(
            init["params"]["clientCapabilities"]
                .get("subagents")
                .is_none(),
            "l'extension subagents ne doit pas être annoncée à Antigravity"
        );
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result": antigravity_initialize_result()}),
        )
        .await;

        let new = read_json(&mut agent_lines).await;
        assert_eq!(new["method"], "session/new");
        write_json(
            &mut agent_out,
            &json!({
                "jsonrpc":"2.0","id":new["id"],"result":{
                    "sessionId":"sess-ag",
                    "configOptions":[
                        {"id":"model","name":"Model","category":"model","type":"select","currentValue":"gemini-flash","options":[
                            {"group":"gemini","name":"Gemini","options":[
                                {"value":"gemini-pro","name":"Gemini Pro"},
                                {"value":"gemini-flash","name":"Gemini Flash"}
                            ]}
                        ]},
                        {"id":"thought_level","name":"Thinking level","type":"select","currentValue":"Low","options":[
                            {"value":"Low","name":"Low"},
                            {"value":"High","name":"High"}
                        ]},
                        {"id":"mode","name":"Mode","category":"mode","type":"select","currentValue":"plan","options":[
                            {"value":"default","name":"Default"},
                            {"value":"accept-edits","name":"Accept edits"},
                            {"value":"auto","name":"Auto"},
                            {"value":"plan","name":"Plan"}
                        ]}
                    ]
                }}
            ),
        )
        .await;

        let set_model = read_json(&mut agent_lines).await;
        assert_eq!(set_model["method"], "session/set_config_option");
        assert_eq!(set_model["params"]["configId"], "model");
        assert_eq!(set_model["params"]["value"], "gemini-pro");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_model["id"],"result":{"configOptions":[
                {"id":"model","category":"model","type":"select","currentValue":"gemini-pro","options":[
                    {"value":"gemini-pro","name":"Gemini Pro"},
                    {"value":"gemini-flash","name":"Gemini Flash"}
                ]},
                {"id":"thought_level","type":"select","currentValue":"Low","options":[
                    {"value":"Max","name":"Max"},
                    {"value":"High","name":"High"}
                ]},
                {"id":"mode","category":"mode","type":"select","currentValue":"plan","options":[
                    {"value":"default","name":"Default"},
                    {"value":"accept-edits","name":"Accept edits"},
                    {"value":"auto","name":"Auto"},
                    {"value":"plan","name":"Plan"}
                ]}
            ]}}),
        )
        .await;

        let set_level = read_json(&mut agent_lines).await;
        assert_eq!(set_level["method"], "session/set_config_option");
        assert_eq!(set_level["params"]["configId"], "thought_level");
        assert_eq!(set_level["params"]["value"], "High");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_level["id"],"result":{"configOptions":[
                {"id":"mode","category":"mode","type":"select","currentValue":"plan","options":[
                    {"value":"default","name":"Default"},
                    {"value":"auto","name":"Auto"},
                    {"value":"plan","name":"Plan"}
                ]}
            ]}}),
        )
        .await;

        let set_mode = read_json(&mut agent_lines).await;
        assert_eq!(set_mode["method"], "session/set_config_option");
        assert_eq!(set_mode["params"]["configId"], "mode");
        assert_eq!(set_mode["params"]["value"], "auto");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_mode["id"],"result":{"configOptions":[]}}),
        )
        .await;

        let cancel = read_json(&mut agent_lines).await;
        assert_eq!(cancel["method"], "session/cancel");
        let close = read_json(&mut agent_lines).await;
        assert_eq!(close["method"], "session/close");
        assert_eq!(close["params"]["sessionId"], "sess-ag");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":close["id"],"result":{}}),
        )
        .await;
    });

    let mut session_params = antigravity_params(None);
    session_params.model_id = "gemini-pro".to_owned();
    session_params.model_variant = Some("High".to_owned());
    session_params.runtime_mode = RuntimeMode::Auto;
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = AcpSession::connect(
        connection(client_stream),
        None,
        tx,
        &session_params,
        "antigravity-default",
        AcpFlavor::Antigravity,
        None,
        false,
        std::sync::Arc::new(std::sync::Mutex::new(None)),
    )
    .await
    .unwrap();
    assert_eq!(session.resume_id().as_deref(), Some("sess-ag"));
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

#[tokio::test]
async fn fixture_antigravity_auto_falls_back_to_default_when_unavailable() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result": antigravity_initialize_result()}),
        )
        .await;
        let new = read_json(&mut agent_lines).await;
        assert_eq!(new["method"], "session/new");
        write_json(
            &mut agent_out,
            &json!({
                "jsonrpc":"2.0","id":new["id"],"result":{
                    "sessionId":"sess-ag",
                    "configOptions":[
                        {"id":"mode","category":"mode","type":"select","currentValue":"plan","options":[
                            {"value":"plan","name":"Plan"},
                            {"value":"default","name":"Default"},
                            {"value":"accept-edits","name":"Accept edits"}
                        ]}
                    ]
                }}
            ),
        )
        .await;
        let set_mode = read_json(&mut agent_lines).await;
        assert_eq!(set_mode["method"], "session/set_config_option");
        assert_eq!(set_mode["params"]["configId"], "mode");
        assert_eq!(set_mode["params"]["value"], "default");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_mode["id"],"result":{"configOptions":[]}}),
        )
        .await;
        let cancel = read_json(&mut agent_lines).await;
        assert_eq!(cancel["method"], "session/cancel");
        let close = read_json(&mut agent_lines).await;
        assert_eq!(close["method"], "session/close");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":close["id"],"result":{}}),
        )
        .await;
    });

    let mut session_params = antigravity_params(None);
    session_params.runtime_mode = RuntimeMode::Auto;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = AcpSession::connect(
        connection(client_stream),
        None,
        tx,
        &session_params,
        "antigravity-default",
        AcpFlavor::Antigravity,
        None,
        false,
        std::sync::Arc::new(std::sync::Mutex::new(None)),
    )
    .await
    .unwrap();
    match next_event(&mut rx).await {
        ProviderEvent::Stderr(message) => {
            assert!(message.contains("auto"), "{message}");
            assert!(message.contains("default"), "{message}");
        }
        other => panic!("avertissement Stderr attendu, reçu: {other:?}"),
    }
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

#[tokio::test]
async fn fixture_antigravity_readonly_requires_plan() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result": antigravity_initialize_result()}),
        )
        .await;
        let new = read_json(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":new["id"],"result":{
                "sessionId":"sess-ag",
                "configOptions":[{"id":"mode","category":"mode","type":"select","currentValue":"default","options":[
                    {"value":"default"},{"value":"auto"}
                ]}]
            }}),
        )
        .await;
    });
    let mut session_params = antigravity_params(None);
    session_params.runtime_mode = RuntimeMode::ReadOnly;
    let (tx, _rx) = mpsc::unbounded_channel();
    let error = AcpSession::connect(
        connection(client_stream),
        None,
        tx,
        &session_params,
        "antigravity-default",
        AcpFlavor::Antigravity,
        None,
        false,
        std::sync::Arc::new(std::sync::Mutex::new(None)),
    )
    .await
    .err()
    .expect("plan requis en lecture seule");
    assert!(error.to_string().contains("plan"), "{error}");
    agent.await.unwrap();
}

#[tokio::test]
async fn fixture_antigravity_prefers_session_resume_without_replay() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result": antigravity_initialize_result()}),
        )
        .await;
        let resume = read_json(&mut agent_lines).await;
        assert_eq!(resume["method"], "session/resume");
        assert_eq!(resume["params"]["sessionId"], "sess-ag-keep");
        assert_eq!(resume["params"]["cwd"], "/tmp/projet-test");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":resume["id"],"result":{}}),
        )
        .await;
        // Aucun set_config_option : une réponse sans `configOptions` est tolérée
        // et ne provoque pas de repli sur une nouvelle session.
        let cancel = read_json(&mut agent_lines).await;
        assert_eq!(cancel["method"], "session/cancel");
        assert_eq!(cancel["params"]["sessionId"], "sess-ag-keep");
        let close = read_json(&mut agent_lines).await;
        assert_eq!(close["method"], "session/close");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":close["id"],"result":{}}),
        )
        .await;
    });
    let mut session_params = antigravity_params(Some("sess-ag-keep"));
    session_params.model_id = "gemini-pro".to_owned();
    session_params.model_variant = Some("High".to_owned());
    session_params.runtime_mode = RuntimeMode::Auto;
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = AcpSession::connect(
        connection(client_stream),
        None,
        tx,
        &session_params,
        "antigravity-default",
        AcpFlavor::Antigravity,
        None,
        false,
        std::sync::Arc::new(std::sync::Mutex::new(None)),
    )
    .await
    .unwrap();
    assert_eq!(session.resume_id().as_deref(), Some("sess-ag-keep"));
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

#[tokio::test]
async fn fixture_antigravity_load_missing_configoptions_keeps_resume_id() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{
                "protocolVersion":1,
                "agentCapabilities":{"loadSession":true}
            }}),
        )
        .await;
        let load = read_json(&mut agent_lines).await;
        assert_eq!(load["method"], "session/load");
        assert_eq!(load["params"]["sessionId"], "sess-ag-load");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":load["id"],"result":{}}),
        )
        .await;
        let cancel = read_json(&mut agent_lines).await;
        assert_eq!(cancel["method"], "session/cancel");
        let close = read_json(&mut agent_lines).await;
        assert_eq!(close["method"], "session/close");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":close["id"],"result":{}}),
        )
        .await;
    });
    let mut session_params = antigravity_params(Some("sess-ag-load"));
    session_params.model_id = "gemini-pro".to_owned();
    session_params.model_variant = Some("High".to_owned());
    session_params.runtime_mode = RuntimeMode::Auto;
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = AcpSession::connect(
        connection(client_stream),
        None,
        tx,
        &session_params,
        "antigravity-default",
        AcpFlavor::Antigravity,
        None,
        false,
        std::sync::Arc::new(std::sync::Mutex::new(None)),
    )
    .await
    .unwrap();
    assert_eq!(session.resume_id().as_deref(), Some("sess-ag-load"));
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

#[tokio::test]
async fn fixture_antigravity_auth_required_is_actionable() {
    for resume_id in [None, Some("sess-old")] {
        let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
        let agent = tokio::spawn(async move {
            let init = read_json(&mut agent_lines).await;
            write_json(
                &mut agent_out,
                &json!({"jsonrpc":"2.0","id":init["id"],"result": antigravity_initialize_result()}),
            )
            .await;
            let open = read_json(&mut agent_lines).await;
            if resume_id.is_some() {
                assert_eq!(open["method"], "session/resume");
            } else {
                assert_eq!(open["method"], "session/new");
            }
            write_json(
                &mut agent_out,
                &json!({
                    "jsonrpc":"2.0","id":open["id"],
                    "error":{"code":-32000,"message":"Authentication required"}
                }),
            )
            .await;
        });
        let session_params = antigravity_params(resume_id);
        let (tx, _rx) = mpsc::unbounded_channel();
        let error = AcpSession::connect(
            connection(client_stream),
            None,
            tx,
            &session_params,
            "antigravity-default",
            AcpFlavor::Antigravity,
            None,
            false,
            std::sync::Arc::new(std::sync::Mutex::new(None)),
        )
        .await
        .err()
        .expect("authentification requise");
        let message = error.to_string();
        assert!(message.contains("agy login"), "{message}");
        agent.await.unwrap();
    }
}

#[tokio::test]
async fn fixture_antigravity_api_key_env_auth_retry() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result": antigravity_initialize_result()}),
        )
        .await;
        let first_new = read_json(&mut agent_lines).await;
        assert_eq!(first_new["method"], "session/new");
        write_json(
            &mut agent_out,
            &json!({
                "jsonrpc":"2.0","id":first_new["id"],
                "error":{"code":-32000,"message":"Authentication required"}
            }),
        )
        .await;
        let auth = read_json(&mut agent_lines).await;
        assert_eq!(auth["method"], "authenticate");
        assert_eq!(auth["params"]["methodId"], "gemini-api-key");
        assert!(
            !auth["params"].to_string().contains("GEMINI_API_KEY"),
            "la clé ne doit jamais transiter en JSON : {}",
            auth["params"]
        );
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":auth["id"],"result":{}}),
        )
        .await;
        let second_new = read_json(&mut agent_lines).await;
        assert_eq!(second_new["method"], "session/new");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":second_new["id"],"result":{
                "sessionId":"sess-key",
                "configOptions":[
                    {"id":"model","category":"model","currentValue":"gemini-pro","options":[
                        {"value":"gemini-pro"}
                    ]},
                    {"id":"mode","category":"mode","currentValue":"accept-edits","options":[
                        {"value":"accept-edits"},{"value":"default"},{"value":"plan"}
                    ]}
                ]
            }}),
        )
        .await;
        let cancel = read_json(&mut agent_lines).await;
        assert_eq!(cancel["method"], "session/cancel");
        let close = read_json(&mut agent_lines).await;
        assert_eq!(close["method"], "session/close");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":close["id"],"result":{}}),
        )
        .await;
    });
    let mut session_params = antigravity_params(None);
    session_params.runtime_mode = RuntimeMode::AutoAcceptEdits;
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = AcpSession::connect(
        connection(client_stream),
        None,
        tx,
        &session_params,
        "antigravity-default",
        AcpFlavor::Antigravity,
        None,
        true,
        std::sync::Arc::new(std::sync::Mutex::new(None)),
    )
    .await
    .unwrap();
    assert_eq!(session.resume_id().as_deref(), Some("sess-key"));
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

#[tokio::test]
async fn fixture_antigravity_explicit_auth_method_precedes_session_new() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{
                "protocolVersion":1,
                "authMethods":[
                    {"id":"oauth-personal","name":"Continue with Google"},
                    {"id":"terminal-login","name":"Log in from the terminal","type":"terminal"}
                ]
            }}),
        )
        .await;
        let auth = read_json(&mut agent_lines).await;
        assert_eq!(auth["method"], "authenticate");
        assert_eq!(auth["params"]["methodId"], "oauth-personal");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":auth["id"],"result":{}}),
        )
        .await;
        let new = read_json(&mut agent_lines).await;
        assert_eq!(new["method"], "session/new");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":new["id"],"result":{
                "sessionId":"sess-oauth",
                "configOptions":[{"id":"mode","category":"mode","currentValue":"accept-edits","options":[
                    {"value":"accept-edits"},{"value":"default"},{"value":"plan"}
                ]}]
            }}),
        )
        .await;
        let cancel = read_json(&mut agent_lines).await;
        assert_eq!(cancel["method"], "session/cancel");
        let close = read_json(&mut agent_lines).await;
        assert_eq!(close["method"], "session/close");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":close["id"],"result":{}}),
        )
        .await;
    });
    let mut session_params = antigravity_params(None);
    session_params.runtime_mode = RuntimeMode::AutoAcceptEdits;
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = AcpSession::connect(
        connection(client_stream),
        None,
        tx,
        &session_params,
        "antigravity-default",
        AcpFlavor::Antigravity,
        Some("oauth-personal"),
        false,
        std::sync::Arc::new(std::sync::Mutex::new(None)),
    )
    .await
    .unwrap();
    session.shutdown().await.unwrap();
    agent.await.unwrap();

    // Une méthode `terminal` n'est jamais passée à `authenticate`.
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{
                "protocolVersion":1,
                "authMethods":[{"id":"terminal-login","name":"Terminal","type":"terminal"}]
            }}),
        )
        .await;
    });
    let (tx, _rx) = mpsc::unbounded_channel();
    let error = AcpSession::connect(
        connection(client_stream),
        None,
        tx,
        &antigravity_params(None),
        "antigravity-default",
        AcpFlavor::Antigravity,
        Some("terminal-login"),
        false,
        std::sync::Arc::new(std::sync::Mutex::new(None)),
    )
    .await
    .err()
    .expect("méthode terminal refusée");
    assert!(error.to_string().contains("terminal"), "{error}");
    agent.await.unwrap();
}

#[tokio::test]
async fn fixture_antigravity_probe_catalog_models_and_thought_levels() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        assert_eq!(init["method"], "initialize");
        assert!(
            init["params"]["clientCapabilities"]
                .get("subagents")
                .is_none()
        );
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result": antigravity_initialize_result()}),
        )
        .await;
        let auth = read_json(&mut agent_lines).await;
        assert_eq!(auth["method"], "authenticate");
        assert_eq!(auth["params"]["methodId"], "gemini-api-key");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":auth["id"],"result":{}}),
        )
        .await;
        let new = read_json(&mut agent_lines).await;
        assert_eq!(new["method"], "session/new");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":new["id"],"result":{
                "sessionId":"sess-probe-ag",
                "configOptions":[
                    {"id":"model","category":"model","currentValue":"gemini-flash","options":[
                        {"group":"gemini","name":"Gemini","options":[
                            {"value":"gemini-flash","name":"Gemini Flash"},
                            {"value":"gemini-pro","name":"Gemini Pro"},
                            {"value":"gemini-broken","name":"Gemini Broken"}
                        ]}
                    ]},
                    {"id":"thought_level","currentValue":"Low","options":[
                        {"value":"Low","name":"Low"},
                        {"value":"High","name":"High"}
                    ]}
                ]
            }}),
        )
        .await;

        let set_pro = read_json(&mut agent_lines).await;
        assert_eq!(set_pro["method"], "session/set_config_option");
        assert_eq!(set_pro["params"]["configId"], "model");
        assert_eq!(set_pro["params"]["value"], "gemini-pro");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_pro["id"],"result":{"configOptions":[
                {"id":"model","category":"model","currentValue":"gemini-pro","options":[
                    {"value":"gemini-flash"},{"value":"gemini-pro"},{"value":"gemini-broken"}
                ]},
                {"id":"thought_level","currentValue":"Max","options":[
                    {"value":"Max","name":"Max"},
                    {"value":"High","name":"High"}
                ]}
            ]}}),
        )
        .await;

        let set_broken = read_json(&mut agent_lines).await;
        assert_eq!(set_broken["params"]["value"], "gemini-broken");
        write_json(
            &mut agent_out,
            &json!({
                "jsonrpc":"2.0","id":set_broken["id"],
                "error":{"code":-32602,"message":"model unavailable"}
            }),
        )
        .await;
    });
    let RpcConnection {
        client,
        incoming: _incoming,
    } = connection(client_stream);
    let (models, session_id) = probe_catalog_session(
        &client,
        std::path::Path::new("/tmp/projet-test"),
        AcpFlavor::Antigravity,
        Some("gemini-api-key"),
        false,
    )
    .await
    .unwrap();
    assert_eq!(session_id.as_deref(), Some("sess-probe-ag"));
    assert_eq!(models.len(), 3);
    assert_eq!(models[0].id, "gemini-flash");
    assert_eq!(
        models[0]
            .variants
            .iter()
            .map(|variant| variant.id.as_str())
            .collect::<Vec<_>>(),
        vec!["Low", "High"]
    );
    assert_eq!(models[1].id, "gemini-pro");
    assert_eq!(
        models[1]
            .variants
            .iter()
            .map(|variant| variant.id.as_str())
            .collect::<Vec<_>>(),
        vec!["Max", "High"]
    );
    assert!(models[2].variants.is_empty());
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

fn antigravity_program() -> String {
    match std::env::var("RUCHER_TEST_ANTIGRAVITY_COMMAND") {
        Ok(command) if !command.trim().is_empty() && !command.eq_ignore_ascii_case("auto") => {
            command
        }
        _ => {
            crate::binary::resolve_antigravity_command(None)
                .expect("agy introuvable")
                .program
        }
    }
}

fn antigravity_args() -> Vec<String> {
    match std::env::var("RUCHER_TEST_ANTIGRAVITY_ARGS") {
        Ok(args) if !args.trim().is_empty() => args.split_whitespace().map(str::to_owned).collect(),
        _ => Vec::new(),
    }
}

async fn collect_antigravity_turn(
    session: &dyn ProviderSession,
    rx: &mut mpsc::UnboundedReceiver<ProviderEvent>,
    timeout_secs: u64,
) -> Vec<ProviderEvent> {
    let mut events = Vec::new();
    let result = timeout(Duration::from_secs(timeout_secs), async {
        while let Some(event) = rx.recv().await {
            eprintln!("antigravity event: {event:?}");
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
    result.expect("timeout tour Antigravity");
    events
}

fn turn_text(events: &[ProviderEvent]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::TextDelta(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
#[ignore = "sonde réelle Antigravity CLI (agy acp, authentifié requis)"]
async fn probe_antigravity_handshake() {
    let provider = AcpProvider::antigravity(antigravity_program(), antigravity_args());
    assert!(
        provider.info().available,
        "agy introuvable: {:?}",
        provider.info().detail
    );
    let dir = tempfile::TempDir::new().unwrap();
    let mut session_params = antigravity_params(None);
    session_params.cwd = dir.path().to_path_buf();
    session_params.runtime_mode = RuntimeMode::AutoAcceptEdits;
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = provider
        .start_session(session_params, tx)
        .await
        .expect("handshake + session/new Antigravity");
    assert!(session.resume_id().is_some());
    session.shutdown().await.unwrap();

    // `ReadOnly` doit être appliqué via le mode `plan` (jamais laissé permissif).
    let mut readonly_params = antigravity_params(None);
    readonly_params.cwd = dir.path().to_path_buf();
    readonly_params.runtime_mode = RuntimeMode::ReadOnly;
    let (tx2, _rx2) = mpsc::unbounded_channel();
    let readonly = provider
        .start_session(readonly_params, tx2)
        .await
        .expect("session Antigravity en mode ReadOnly (plan)");
    readonly.shutdown().await.unwrap();

    // `Auto` → `auto` si proposé, sinon repli `default` averti (jamais bloquant).
    let mut auto_params = antigravity_params(None);
    auto_params.cwd = dir.path().to_path_buf();
    auto_params.runtime_mode = RuntimeMode::Auto;
    let (tx3, mut rx3) = mpsc::unbounded_channel();
    let auto_session = provider
        .start_session(auto_params, tx3)
        .await
        .expect("session Antigravity en mode Auto");
    if let Ok(Some(ProviderEvent::Stderr(warning))) =
        timeout(Duration::from_millis(200), rx3.recv()).await
    {
        eprintln!("avertissement mode Auto: {warning}");
    }
    auto_session.shutdown().await.unwrap();
}

#[tokio::test]
#[ignore = "sonde réelle Antigravity CLI (catalogue modèles/thought_level)"]
async fn probe_antigravity_catalog() {
    let provider = AcpProvider::antigravity(antigravity_program(), antigravity_args());
    assert!(
        provider.info().available,
        "agy introuvable: {:?}",
        provider.info().detail
    );
    let dir = tempfile::TempDir::new().unwrap();
    let models = timeout(Duration::from_secs(90), provider.list_models(dir.path()))
        .await
        .expect("timeout catalogue Antigravity")
        .expect("catalogue Antigravity");
    assert_eq!(models[0].id, "antigravity-default");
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
        .find(|model| model.id != "antigravity-default")
        .expect("modèle Antigravity réel");
    let mut session_params = antigravity_params(None);
    session_params.cwd = dir.path().to_path_buf();
    session_params.model_id = selected.id.clone();
    session_params.model_variant = selected.variants.first().map(|variant| variant.id.clone());
    session_params.runtime_mode = RuntimeMode::AutoAcceptEdits;
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = provider
        .start_session(session_params, tx)
        .await
        .expect("session Antigravity avec modèle + variant");
    assert!(session.resume_id().is_some());
    session.shutdown().await.unwrap();
}

#[tokio::test]
#[ignore = "lance réellement Antigravity CLI (agy installé/authentifié requis)"]
async fn real_antigravity_simple_turn() {
    let provider = AcpProvider::antigravity(antigravity_program(), antigravity_args());
    assert!(
        provider.info().available,
        "agy introuvable: {:?}",
        provider.info().detail
    );
    let dir = tempfile::TempDir::new().unwrap();
    let mut session_params = antigravity_params(None);
    session_params.cwd = dir.path().to_path_buf();
    session_params.runtime_mode = RuntimeMode::AutoAcceptEdits;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = provider
        .start_session(session_params, tx)
        .await
        .expect("start_session Antigravity réel");
    session
        .send_turn(TurnPrompt::text("Réponds uniquement par le mot OK."))
        .await
        .expect("send_turn Antigravity");
    let events = collect_antigravity_turn(&*session, &mut rx, 180).await;
    let _ = session.shutdown().await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ProviderEvent::TurnCompleted { .. })),
        "aucun TurnCompleted Antigravity: {events:?}"
    );
    let text = turn_text(&events);
    assert!(
        text.to_uppercase().contains("OK"),
        "texte Antigravity: {text:?}"
    );
}

#[tokio::test]
#[ignore = "sonde réelle Antigravity CLI (reprise session/resume + mémoire inter-processus)"]
async fn probe_antigravity_resume() {
    let provider = AcpProvider::antigravity(antigravity_program(), antigravity_args());
    assert!(
        provider.info().available,
        "agy introuvable: {:?}",
        provider.info().detail
    );
    assert!(provider.info().capabilities.resume);
    let dir = tempfile::TempDir::new().unwrap();
    let mut first = antigravity_params(None);
    first.cwd = dir.path().to_path_buf();
    first.runtime_mode = RuntimeMode::AutoAcceptEdits;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = provider
        .start_session(first.clone(), tx)
        .await
        .expect("session Antigravity initiale");
    let resume_id = session.resume_id().expect("resume_id Antigravity");
    session
        .send_turn(TurnPrompt::text(
            "Mémorise le mot ZEBRA7. Réponds uniquement par le mot OK.",
        ))
        .await
        .expect("send_turn Antigravity tour 1");
    let events = collect_antigravity_turn(&*session, &mut rx, 180).await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ProviderEvent::TurnCompleted { .. })),
        "tour 1 non terminé: {events:?}"
    );
    session.shutdown().await.unwrap();

    // Nouveau processus `agy` : la reprise doit conserver le même identifiant de
    // session (assertion stricte, contrairement au repli silencieux session/new).
    let mut resumed_params = first.clone();
    resumed_params.resume_id = Some(resume_id.clone());
    let (tx2, mut rx2) = mpsc::unbounded_channel();
    let resumed = provider
        .start_session(resumed_params, tx2)
        .await
        .expect("reprise Antigravity");
    assert_eq!(resumed.resume_id().as_deref(), Some(resume_id.as_str()));
    resumed
        .send_turn(TurnPrompt::text(
            "Quel mot t'ai-je demandé de mémoriser ? Réponds uniquement par ce mot.",
        ))
        .await
        .expect("send_turn Antigravity tour 2");
    let events = collect_antigravity_turn(&*resumed, &mut rx2, 180).await;
    let _ = resumed.shutdown().await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ProviderEvent::TurnCompleted { .. })),
        "tour 2 non terminé: {events:?}"
    );
    let text = turn_text(&events).to_uppercase();
    assert!(
        text.contains("ZEBRA7"),
        "mémoire de session perdue après reprise (texte: {text:?})"
    );
}

#[tokio::test]
#[ignore = "lance réellement Antigravity CLI avec outil/permission"]
async fn real_antigravity_tool_command_on_machine() {
    let provider = AcpProvider::antigravity(antigravity_program(), antigravity_args());
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(dir.path().join("notes.txt"), "fichier de test\n").unwrap();
    let mut session_params = antigravity_params(None);
    session_params.cwd = dir.path().to_path_buf();
    session_params.runtime_mode = RuntimeMode::AutoAcceptEdits;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = provider
        .start_session(session_params, tx)
        .await
        .expect("start_session Antigravity réel");
    session
        .send_turn(TurnPrompt::text(
            "Dans le répertoire courant, crée le fichier antigravity_real_test.txt contenant exactement OK \
             avec une commande shell, puis réponds DONE.",
        ))
        .await
        .expect("send_turn Antigravity");
    let mut approvals = 0usize;
    let result = timeout(Duration::from_secs(180), async {
        while let Some(event) = rx.recv().await {
            eprintln!("antigravity tool event: {event:?}");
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
    result.expect("timeout Antigravity outil");
    let created = dir.path().join("antigravity_real_test.txt");
    eprintln!(
        "approvals={approvals}, file_exists={}, content={:?}",
        created.exists(),
        std::fs::read_to_string(&created).ok()
    );
    assert!(
        created.exists(),
        "Antigravity n'a pas créé le fichier via commande"
    );
    assert_eq!(std::fs::read_to_string(&created).unwrap().trim(), "OK");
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
        AcpFlavor::Generic,
        None,
        false,
        std::sync::Arc::new(std::sync::Mutex::new(None)),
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
