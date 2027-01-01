use std::path::PathBuf;
use std::time::Duration;

use rucher_protocol::{PermissionDecision, RunId, RuntimeMode, ThreadId};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};

use tokio::sync::{Notify, mpsc};
use tokio::time::timeout;

use super::AcpFlavor;
use super::catalog::probe_catalog_session;
use super::provider::AcpProvider;
use super::session::AcpSession;
use super::support::{is_auth_required, select_grok_auth_method};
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
    // Garde-fou anti-blocage uniquement (l'agent de test répond en local).
    timeout(Duration::from_secs(10), lines.read_line(&mut line))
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
    // Garde-fou anti-blocage uniquement.
    timeout(Duration::from_secs(10), rx.recv())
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
    let session = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &params(None),
        default_model_id: "acp-default",
        flavor: AcpFlavor::Generic,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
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
    let session = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &params(Some("sess-existante")),
        default_model_id: "acp-default",
        flavor: AcpFlavor::Generic,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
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
    let session = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &params(Some("sess-reprise")),
        default_model_id: "acp-default",
        flavor: AcpFlavor::Generic,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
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
    let session = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &params(Some("sess-old")),
        default_model_id: "acp-default",
        flavor: AcpFlavor::Generic,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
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
    let session = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &params(None),
        default_model_id: "acp-default",
        flavor: AcpFlavor::Generic,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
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
    // Barrières déterministes agent <-> test : aucun `sleep`, aucun délai
    // utilisé comme preuve d'absence. Les timeouts ci-dessous ne sont que
    // des garde-fous anti-blocage.
    const HANG_GUARD: Duration = Duration::from_secs(30);
    let cancel_seen = Arc::new(Notify::new());
    let release_late = Arc::new(Notify::new());
    let late_sent = Arc::new(Notify::new());
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn({
        let cancel_seen = Arc::clone(&cancel_seen);
        let release_late = Arc::clone(&release_late);
        let late_sent = Arc::clone(&late_sent);
        async move {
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
            let prompt = read_json(&mut agent_lines).await;
            write_json(
                &mut agent_out,
                &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"début"}}}}),
            )
            .await;
            let cancel = read_json(&mut agent_lines).await;
            assert_eq!(cancel["method"], "session/cancel");
            assert_eq!(cancel["params"]["sessionId"], "sess-1");
            cancel_seen.notify_one();
            // Attend que le test ait confirmé la réception de `session/cancel`
            // avant d'émettre quoi que ce soit d'autre.
            release_late.notified().await;
            // Même si l'agent émet un chunk tardif (puis répond au prompt),
            // la session annulée doit ignorer les deux.
            write_json(
                &mut agent_out,
                &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"tardif"}}}}),
            )
            .await;
            write_json(
                &mut agent_out,
                &json!({"jsonrpc":"2.0","id":prompt["id"],"result":{}}),
            )
            .await;
            late_sent.notify_one();
        }
    });
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &params(None),
        default_model_id: "acp-default",
        flavor: AcpFlavor::Generic,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
    .await
    .unwrap();
    session.send_turn(TurnPrompt::text("Salut")).await.unwrap();
    assert_eq!(
        next_event(&mut rx).await,
        ProviderEvent::TextDelta("début".to_owned())
    );
    session.cancel().await.unwrap();
    timeout(HANG_GUARD, cancel_seen.notified())
        .await
        .expect("garde-fou : l'agent n'a pas reçu session/cancel");
    // `cancel()` pose le drapeau d'annulation avant d'envoyer la
    // notification : dès `cancel_seen`, tout update ultérieur est en
    // régime supprimé. On libère alors le chunk tardif et la réponse au
    // prompt, puis la fin de la tâche agent ferme le duplex (EOF ordonné
    // après ces deux lignes).
    release_late.notify_one();
    timeout(HANG_GUARD, late_sent.notified())
        .await
        .expect("garde-fou : l'agent n'a pas émis le chunk tardif");
    timeout(HANG_GUARD, agent)
        .await
        .expect("garde-fou : tâche agent bloquée")
        .unwrap();
    // L'EOF ordonné garantit que la boucle d'événements a drainé le chunk
    // tardif avant d'émettre `Exited` (annulée, elle n'émet pas de
    // `TurnFailed` terminal). Recevoir `Exited` prouve donc le traitement,
    // sans aucun délai d'attente : tout événement reçu avant lui doit être
    // absent de la liste interdite.
    let mut exited = false;
    while !exited {
        let event = timeout(HANG_GUARD, rx.recv())
            .await
            .expect("garde-fou : Exited attendu après l'EOF de l'agent")
            .expect("canal fermé avant Exited");
        match event {
            ProviderEvent::Exited { .. } => exited = true,
            other => panic!(
                "aucun événement ne doit être émis après cancel \
                 (chunk tardif ignoré, aucun terminal) : {other:?}"
            ),
        }
    }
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
    let session = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &session_params,
        default_model_id: "acp-default",
        flavor: AcpFlavor::Generic,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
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
fn claude_provider_capabilities_follow_safe_mode_mapping() {
    let dir = tempfile::TempDir::new().unwrap();
    let exe = dir.path().join(if cfg!(windows) {
        "claude-agent-acp.exe"
    } else {
        "claude-agent-acp"
    });
    std::fs::write(&exe, b"stub").unwrap();
    let program = exe.to_string_lossy().into_owned();

    let provider = AcpProvider::claude(program.clone(), Vec::new());
    let info = provider.info();
    assert_eq!(info.id, "claude");
    assert_eq!(info.name, "Claude CLI");
    assert!(info.available);
    assert!(info.capabilities.resume);
    assert!(!info.capabilities.conversation_rollback);
    assert!(info.capabilities.subagents);
    assert_eq!(info.capabilities.models[0].id, "claude-default");
    assert_eq!(
        info.capabilities.permission_modes,
        vec![
            RuntimeMode::ReadOnly,
            RuntimeMode::AutoAcceptEdits,
            RuntimeMode::Auto
        ]
    );
    assert!(provider.args.is_empty(), "aucun argument par défaut");

    let bypass = AcpProvider::claude(program, vec!["--dangerously-skip-permissions".to_owned()]);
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
fn deepseek_provider_capabilities_and_default_args() {
    let dir = tempfile::TempDir::new().unwrap();
    let exe = dir
        .path()
        .join(if cfg!(windows) { "dsh.exe" } else { "dsh" });
    std::fs::write(&exe, b"stub").unwrap();
    let program = exe.to_string_lossy().into_owned();

    let provider = AcpProvider::deepseek(program.clone(), Vec::new());
    let info = provider.info();
    assert_eq!(info.id, "deepseek");
    assert_eq!(info.name, "DeepSeek Harness");
    assert!(info.available);
    assert!(info.capabilities.resume);
    assert!(!info.capabilities.conversation_rollback);
    assert!(!info.capabilities.subagents);
    assert_eq!(info.capabilities.models[0].id, "deepseek-default");
    assert_eq!(
        info.capabilities.permission_modes,
        vec![RuntimeMode::Auto],
        "pas de modes ACP chez DSH : seul Auto est exposé"
    );
    assert_eq!(
        provider.args,
        vec!["--profile".to_owned(), "acp".to_owned()]
    );

    // Un args explicite remplace le défaut et est utilisé tel quel.
    let explicit = AcpProvider::deepseek(
        program,
        vec![
            "--profile".to_owned(),
            "acp".to_owned(),
            "--extra".to_owned(),
        ],
    );
    assert_eq!(
        explicit.args,
        vec![
            "--profile".to_owned(),
            "acp".to_owned(),
            "--extra".to_owned()
        ]
    );
    assert_eq!(
        explicit.info().capabilities.permission_modes,
        vec![RuntimeMode::Auto]
    );
}

#[test]
fn grok_provider_capabilities_and_default_args() {
    let dir = tempfile::TempDir::new().unwrap();
    let exe = dir
        .path()
        .join(if cfg!(windows) { "grok.exe" } else { "grok" });
    std::fs::write(&exe, b"stub").unwrap();
    let program = exe.to_string_lossy().into_owned();

    let provider = AcpProvider::grok(program.clone(), Vec::new());
    let info = provider.info();
    assert_eq!(info.id, "grok");
    assert_eq!(info.name, "Grok Build");
    assert!(info.available);
    assert!(info.capabilities.resume);
    assert!(!info.capabilities.conversation_rollback);
    assert!(!info.capabilities.subagents);
    assert_eq!(info.capabilities.models[0].id, "grok-default");
    assert_eq!(
        info.capabilities.permission_modes,
        vec![
            RuntimeMode::ReadOnly,
            RuntimeMode::AutoAcceptEdits,
            RuntimeMode::Auto
        ]
    );
    assert_eq!(provider.args, vec!["agent".to_owned(), "stdio".to_owned()]);

    // Opt-in FullAccess explicites.
    for args in [
        vec![
            "agent".to_owned(),
            "--always-approve".to_owned(),
            "stdio".to_owned(),
        ],
        vec!["agent".to_owned(), "--yolo".to_owned(), "stdio".to_owned()],
        vec![
            "agent".to_owned(),
            "--permission-mode=bypassPermissions".to_owned(),
            "stdio".to_owned(),
        ],
        vec![
            "agent".to_owned(),
            "--permission-mode".to_owned(),
            "bypassPermissions".to_owned(),
            "stdio".to_owned(),
        ],
    ] {
        let bypass = AcpProvider::grok(program.clone(), args);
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

    // Un args explicite remplace tout le défaut.
    let explicit = AcpProvider::grok(
        program,
        vec![
            "agent".to_owned(),
            "--model".to_owned(),
            "x".to_owned(),
            "stdio".to_owned(),
        ],
    );
    assert_eq!(
        explicit.args,
        vec![
            "agent".to_owned(),
            "--model".to_owned(),
            "x".to_owned(),
            "stdio".to_owned()
        ]
    );
    assert!(
        !explicit
            .info()
            .capabilities
            .permission_modes
            .contains(&RuntimeMode::FullAccess)
    );
}

#[test]
fn kimi_provider_capabilities_and_default_args() {
    let dir = tempfile::TempDir::new().unwrap();
    let exe = dir
        .path()
        .join(if cfg!(windows) { "kimi.exe" } else { "kimi" });
    std::fs::write(&exe, b"stub").unwrap();
    let program = exe.to_string_lossy().into_owned();

    let provider = AcpProvider::kimi(program.clone(), Vec::new());
    let info = provider.info();
    assert_eq!(info.id, "kimi");
    assert_eq!(info.name, "Kimi Code");
    assert!(info.available);
    assert!(info.capabilities.resume);
    assert!(!info.capabilities.conversation_rollback);
    assert!(!info.capabilities.subagents);
    assert_eq!(info.capabilities.models[0].id, "kimi-default");
    assert_eq!(
        info.capabilities.permission_modes,
        vec![
            RuntimeMode::ReadOnly,
            RuntimeMode::AutoAcceptEdits,
            RuntimeMode::Auto,
            RuntimeMode::FullAccess
        ]
    );
    assert_eq!(provider.args, vec!["acp".to_owned()]);

    let explicit = AcpProvider::kimi(program, vec!["--profile".to_owned(), "acp".to_owned()]);
    assert_eq!(
        explicit.args,
        vec!["--profile".to_owned(), "acp".to_owned()]
    );
}

#[test]
fn grok_auth_method_selection_prefers_xai_key_then_cached_token() {
    let init = json!({
        "authMethods": [
            {"id": "xai.api_key", "name": "XAI API key"},
            {"id": "cached_token", "name": "Cached token"},
            {"id": "grok.com", "name": "Login", "type": "terminal"}
        ]
    });
    // Clé API présente + annoncée : xai.api_key.
    assert_eq!(select_grok_auth_method(&init, true), Some("xai.api_key"));
    // Sans clé : cached_token.
    assert_eq!(select_grok_auth_method(&init, false), Some("cached_token"));

    let cached_only = json!({"authMethods": [{"id": "cached_token"}]});
    assert_eq!(
        select_grok_auth_method(&cached_only, true),
        Some("cached_token")
    );

    let api_key_only = json!({"authMethods": [{"id": "xai.api_key"}]});
    assert_eq!(select_grok_auth_method(&api_key_only, false), None);

    // Aucune méthode agent annoncée (seule la terminale interactive).
    let terminal_only = json!({"authMethods": [{"id": "grok.com", "type": "terminal"}]});
    assert_eq!(select_grok_auth_method(&terminal_only, true), None);
    assert_eq!(select_grok_auth_method(&json!({}), true), None);
}

#[test]
fn muse_provider_capabilities_and_default_args() {
    let dir = tempfile::TempDir::new().unwrap();
    let exe = dir
        .path()
        .join(if cfg!(windows) { "muse.exe" } else { "muse" });
    std::fs::write(&exe, b"stub").unwrap();
    let program = exe.to_string_lossy().into_owned();

    let provider = AcpProvider::muse(program.clone(), Vec::new());
    let info = provider.info();
    assert_eq!(info.id, "muse");
    assert_eq!(info.name, "Muse Code");
    assert!(info.available);
    assert!(info.capabilities.resume);
    assert!(!info.capabilities.conversation_rollback);
    assert!(!info.capabilities.subagents);
    assert_eq!(info.capabilities.models[0].id, "muse-default");
    assert_eq!(
        info.capabilities.permission_modes,
        vec![RuntimeMode::Auto, RuntimeMode::FullAccess]
    );
    assert_eq!(provider.args, vec!["acp".to_owned()]);

    let explicit = AcpProvider::muse(
        program,
        vec![
            "acp".to_owned(),
            "--trust-workspace".to_owned(),
            "--no-session-log".to_owned(),
        ],
    );
    assert_eq!(
        explicit.args,
        vec![
            "acp".to_owned(),
            "--trust-workspace".to_owned(),
            "--no-session-log".to_owned()
        ]
    );
}

#[test]
fn copilot_provider_capabilities_and_default_args() {
    let dir = tempfile::TempDir::new().unwrap();
    let exe = dir.path().join(if cfg!(windows) {
        "copilot.exe"
    } else {
        "copilot"
    });
    std::fs::write(&exe, b"stub").unwrap();
    let program = exe.to_string_lossy().into_owned();

    let provider = AcpProvider::copilot(program.clone(), Vec::new());
    let info = provider.info();
    assert_eq!(info.id, "copilot");
    assert_eq!(info.name, "GitHub Copilot");
    assert!(info.available);
    assert!(info.capabilities.resume);
    assert!(!info.capabilities.conversation_rollback);
    assert!(!info.capabilities.subagents);
    assert_eq!(info.capabilities.models[0].id, "copilot-default");
    assert_eq!(
        info.capabilities.permission_modes,
        vec![
            RuntimeMode::ReadOnly,
            RuntimeMode::Auto,
            RuntimeMode::FullAccess
        ]
    );
    assert_eq!(
        provider.args,
        vec!["--acp".to_owned(), "--stdio".to_owned()]
    );

    let explicit = AcpProvider::copilot(program, vec!["--acp".to_owned()]);
    assert_eq!(explicit.args, vec!["--acp".to_owned()]);
}

fn muse_initialize_result() -> Value {
    json!({
        "protocolVersion": 1,
        "agentCapabilities": {
            "loadSession": true,
            "sessionCapabilities": {"list": {}, "resume": {}}
        },
        "authMethods": [
            {"id": "muse-login", "name": "Log in to Muse", "type": "terminal"}
        ]
    })
}

fn muse_params(resume_id: Option<&str>) -> StartSessionParams {
    let mut params = params(resume_id);
    params.model_id = "muse-default".to_owned();
    params
}

#[tokio::test]
async fn fixture_muse_applies_model_effort_and_on_request_mode() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        assert_eq!(init["method"], "initialize");
        assert!(
            init["params"]["clientCapabilities"]
                .get("subagents")
                .is_none(),
            "l'extension subagents ne doit pas être annoncée à Muse Code"
        );
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result": muse_initialize_result()}),
        )
        .await;
        // Aucun authenticate automatique : le message suivant est session/new.
        let new = read_json(&mut agent_lines).await;
        assert_eq!(new["method"], "session/new");
        write_json(
            &mut agent_out,
            &json!({
                "jsonrpc":"2.0","id":new["id"],"result":{
                    "sessionId":"sess-muse",
                    "configOptions":[
                        {"id":"model","name":"Model","category":"model","type":"select","currentValue":"muse-a","options":[
                            {"value":"muse-a"},{"value":"muse-b"}
                        ]},
                        {"id":"effort","name":"Effort","category":"thought_level","type":"select","currentValue":"low","options":[
                            {"value":"low"},{"value":"high"}
                        ]},
                        {"id":"mode","name":"Mode","category":"mode","type":"select","currentValue":"promptUnmatched","options":[
                            {"value":"promptUnmatched"},{"value":"onRequest"},{"value":"allowAll"},{"value":"denyUnmatched"}
                        ]}
                    ]
                }}
            ),
        )
        .await;
        let set_model = read_json(&mut agent_lines).await;
        assert_eq!(set_model["method"], "session/set_config_option");
        assert_eq!(set_model["params"]["configId"], "model");
        assert_eq!(set_model["params"]["value"], "muse-b");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_model["id"],"result":{"configOptions":[
                {"id":"model","category":"model","type":"select","currentValue":"muse-b","options":[{"value":"muse-a"},{"value":"muse-b"}]},
                {"id":"effort","category":"thought_level","type":"select","currentValue":"low","options":[{"value":"low"},{"value":"high"}]},
                {"id":"mode","category":"mode","type":"select","currentValue":"promptUnmatched","options":[{"value":"promptUnmatched"},{"value":"onRequest"},{"value":"allowAll"}]}
            ]}}),
        )
        .await;
        let set_effort = read_json(&mut agent_lines).await;
        assert_eq!(set_effort["method"], "session/set_config_option");
        assert_eq!(set_effort["params"]["configId"], "effort");
        assert_eq!(set_effort["params"]["value"], "high");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_effort["id"],"result":{"configOptions":[
                {"id":"mode","category":"mode","type":"select","currentValue":"promptUnmatched","options":[{"value":"promptUnmatched"},{"value":"onRequest"},{"value":"allowAll"}]}
            ]}}),
        )
        .await;
        let set_mode = read_json(&mut agent_lines).await;
        assert_eq!(set_mode["method"], "session/set_config_option");
        assert_eq!(set_mode["params"]["configId"], "mode");
        assert_eq!(set_mode["params"]["value"], "onRequest");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_mode["id"],"result":{"configOptions":[]}}),
        )
        .await;
        let prompt = read_json(&mut agent_lines).await;
        assert_eq!(prompt["method"], "session/prompt");
        assert_eq!(prompt["params"]["prompt"][0]["text"], "Salut Muse");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-muse","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Bonjour de Muse"}}}}),
        )
        .await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":prompt["id"],"result":{"stopReason":"end_turn"}}),
        )
        .await;
        // Pas de session/close (non annoncé par Muse) : seul cancel au shutdown.
        let cancel = read_json(&mut agent_lines).await;
        assert_eq!(cancel["method"], "session/cancel");
        assert_eq!(cancel["params"]["sessionId"], "sess-muse");
    });

    let mut session_params = muse_params(None);
    session_params.model_id = "muse-b".to_owned();
    session_params.model_variant = Some("high".to_owned());
    session_params.runtime_mode = RuntimeMode::Auto;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &session_params,
        default_model_id: "muse-default",
        flavor: AcpFlavor::Muse,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
    .await
    .unwrap();
    assert_eq!(session.resume_id().as_deref(), Some("sess-muse"));
    session
        .send_turn(TurnPrompt::text("Salut Muse"))
        .await
        .unwrap();
    let mut events = Vec::new();
    loop {
        let event = next_event(&mut rx).await;
        let done = matches!(event, ProviderEvent::TurnCompleted { .. });
        events.push(event);
        if done {
            break;
        }
    }
    assert_eq!(
        events,
        vec![
            ProviderEvent::TextDelta("Bonjour de Muse".to_owned()),
            ProviderEvent::TurnCompleted { usage: None },
        ]
    );
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

#[tokio::test]
async fn fixture_muse_not_logged_in_error_is_actionable() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result": muse_initialize_result()}),
        )
        .await;
        let new = read_json(&mut agent_lines).await;
        assert_eq!(new["method"], "session/new");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":new["id"],"error":{"code":-32002,"message":"Please log in to Muse before opening a session"}}),
        )
        .await;
    });
    let (tx, _rx) = mpsc::unbounded_channel();
    let error = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &muse_params(None),
        default_model_id: "muse-default",
        flavor: AcpFlavor::Muse,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
    .await
    .err()
    .expect("erreur d'auth Muse actionnable");
    let message = error.to_string();
    assert!(message.contains("muse login"), "{message}");
    assert!(message.contains("META_API_KEY"), "{message}");
    agent.await.unwrap();
}

const COPILOT_AGENT_URL: &str = "https://agentclientprotocol.com/protocol/session-modes#agent";
const COPILOT_PLAN_URL: &str = "https://agentclientprotocol.com/protocol/session-modes#plan";

fn copilot_initialize_result() -> Value {
    json!({
        "protocolVersion": 1,
        "agentCapabilities": {
            "loadSession": true,
            "sessionCapabilities": {"resume": {}, "close": {}}
        },
        "authMethods": []
    })
}

fn copilot_params(resume_id: Option<&str>) -> StartSessionParams {
    let mut params = params(resume_id);
    params.model_id = "copilot-default".to_owned();
    params
}

#[tokio::test]
async fn fixture_copilot_auto_turns_allow_all_off_then_agent_mode() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        assert_eq!(init["method"], "initialize");
        assert!(
            init["params"]["clientCapabilities"]
                .get("subagents")
                .is_none(),
            "l'extension subagents ne doit pas être annoncée à GitHub Copilot"
        );
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result": copilot_initialize_result()}),
        )
        .await;
        let new = read_json(&mut agent_lines).await;
        assert_eq!(new["method"], "session/new");
        write_json(
            &mut agent_out,
            &json!({
                "jsonrpc":"2.0","id":new["id"],"result":{
                    "sessionId":"sess-copilot",
                    "configOptions":[
                        {"id":"model","name":"Model","category":"model","type":"select","currentValue":"copilot-a","options":[
                            {"value":"copilot-a"},{"value":"copilot-b"}
                        ]},
                        {"id":"reasoning_effort","name":"Reasoning effort","category":"thought_level","type":"select","currentValue":"","options":[
                            {"value":"","name":"Default"},{"value":"low"},{"value":"high"}
                        ]},
                        {"id":"mode","name":"Mode","category":"mode","type":"select","currentValue":COPILOT_PLAN_URL,"options":[
                            {"value":COPILOT_AGENT_URL},{"value":COPILOT_PLAN_URL}
                        ]},
                        {"id":"allow_all","name":"Allow all","category":"permissions","type":"select","currentValue":"on","options":[
                            {"value":"on"},{"value":"off"}
                        ]}
                    ]
                }}
            ),
        )
        .await;
        let set_model = read_json(&mut agent_lines).await;
        assert_eq!(set_model["method"], "session/set_config_option");
        assert_eq!(set_model["params"]["configId"], "model");
        assert_eq!(set_model["params"]["value"], "copilot-b");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_model["id"],"result":{"configOptions":[
                {"id":"model","category":"model","type":"select","currentValue":"copilot-b","options":[{"value":"copilot-a"},{"value":"copilot-b"}]},
                {"id":"reasoning_effort","category":"thought_level","type":"select","currentValue":"","options":[{"value":"low"},{"value":"high"}]},
                {"id":"mode","category":"mode","type":"select","currentValue":COPILOT_PLAN_URL,"options":[{"value":COPILOT_AGENT_URL},{"value":COPILOT_PLAN_URL}]},
                {"id":"allow_all","category":"permissions","type":"select","currentValue":"on","options":[{"value":"on"},{"value":"off"}]}
            ]}}),
        )
        .await;
        let set_effort = read_json(&mut agent_lines).await;
        assert_eq!(set_effort["method"], "session/set_config_option");
        assert_eq!(set_effort["params"]["configId"], "reasoning_effort");
        assert_eq!(set_effort["params"]["value"], "high");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_effort["id"],"result":{"configOptions":[
                {"id":"mode","category":"mode","type":"select","currentValue":COPILOT_PLAN_URL,"options":[{"value":COPILOT_AGENT_URL},{"value":COPILOT_PLAN_URL}]},
                {"id":"allow_all","category":"permissions","type":"select","currentValue":"on","options":[{"value":"on"},{"value":"off"}]}
            ]}}),
        )
        .await;
        // Ordre sûr Auto : allow_all off d'abord…
        let set_allow = read_json(&mut agent_lines).await;
        assert_eq!(set_allow["method"], "session/set_config_option");
        assert_eq!(set_allow["params"]["configId"], "allow_all");
        assert_eq!(set_allow["params"]["value"], "off");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_allow["id"],"result":{"configOptions":[
                {"id":"mode","category":"mode","type":"select","currentValue":COPILOT_PLAN_URL,"options":[{"value":COPILOT_AGENT_URL},{"value":COPILOT_PLAN_URL}]},
                {"id":"allow_all","category":"permissions","type":"select","currentValue":"off","options":[{"value":"on"},{"value":"off"}]}
            ]}}),
        )
        .await;
        // …puis le mode agent (URL).
        let set_mode = read_json(&mut agent_lines).await;
        assert_eq!(set_mode["method"], "session/set_config_option");
        assert_eq!(set_mode["params"]["configId"], "mode");
        assert_eq!(set_mode["params"]["value"], COPILOT_AGENT_URL);
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_mode["id"],"result":{"configOptions":[]}}),
        )
        .await;
        let prompt = read_json(&mut agent_lines).await;
        assert_eq!(prompt["method"], "session/prompt");
        assert_eq!(prompt["params"]["prompt"][0]["text"], "Salut Copilot");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-copilot","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Bonjour de Copilot"}}}}),
        )
        .await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":prompt["id"],"result":{"stopReason":"end_turn"}}),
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

    let mut session_params = copilot_params(None);
    session_params.model_id = "copilot-b".to_owned();
    session_params.model_variant = Some("high".to_owned());
    session_params.runtime_mode = RuntimeMode::Auto;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &session_params,
        default_model_id: "copilot-default",
        flavor: AcpFlavor::Copilot,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
    .await
    .unwrap();
    assert_eq!(session.resume_id().as_deref(), Some("sess-copilot"));
    session
        .send_turn(TurnPrompt::text("Salut Copilot"))
        .await
        .unwrap();
    let mut events = Vec::new();
    loop {
        let event = next_event(&mut rx).await;
        let done = matches!(event, ProviderEvent::TurnCompleted { .. });
        events.push(event);
        if done {
            break;
        }
    }
    assert_eq!(
        events,
        vec![
            ProviderEvent::TextDelta("Bonjour de Copilot".to_owned()),
            ProviderEvent::TurnCompleted { usage: None },
        ]
    );
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

#[tokio::test]
async fn fixture_copilot_full_access_turns_allow_all_on() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result": copilot_initialize_result()}),
        )
        .await;
        let new = read_json(&mut agent_lines).await;
        assert_eq!(new["method"], "session/new");
        write_json(
            &mut agent_out,
            &json!({
                "jsonrpc":"2.0","id":new["id"],"result":{
                    "sessionId":"sess-copilot-full",
                    "configOptions":[
                        {"id":"mode","category":"mode","type":"select","currentValue":COPILOT_AGENT_URL,"options":[
                            {"value":COPILOT_AGENT_URL},{"value":COPILOT_PLAN_URL}
                        ]},
                        {"id":"allow_all","category":"permissions","type":"select","currentValue":"off","options":[
                            {"value":"on"},{"value":"off"}
                        ]}
                    ]
                }}
            ),
        )
        .await;
        // Mode agent déjà courant : seul allow_all = on est envoyé.
        let set_allow = read_json(&mut agent_lines).await;
        assert_eq!(set_allow["method"], "session/set_config_option");
        assert_eq!(set_allow["params"]["configId"], "allow_all");
        assert_eq!(set_allow["params"]["value"], "on");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_allow["id"],"result":{"configOptions":[]}}),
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

    let mut session_params = copilot_params(None);
    session_params.runtime_mode = RuntimeMode::FullAccess;
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &session_params,
        default_model_id: "copilot-default",
        flavor: AcpFlavor::Copilot,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
    .await
    .unwrap();
    assert_eq!(session.resume_id().as_deref(), Some("sess-copilot-full"));
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

#[test]
fn zcode_provider_capabilities_and_default_args() {
    let dir = tempfile::TempDir::new().unwrap();
    let exe = dir.path().join(if cfg!(windows) {
        "zcode-acp-server.cmd"
    } else {
        "zcode-acp-server"
    });
    std::fs::write(&exe, b"stub").unwrap();
    let program = exe.to_string_lossy().into_owned();

    let provider = AcpProvider::zcode(program.clone(), Vec::new());
    let info = provider.info();
    assert_eq!(info.id, "zcode");
    assert_eq!(info.name, "Z.ai ZCode");
    assert!(info.available);
    assert!(info.capabilities.resume);
    assert!(!info.capabilities.conversation_rollback);
    assert!(!info.capabilities.subagents);
    assert_eq!(info.capabilities.models[0].id, "zcode-default");
    assert_eq!(
        info.capabilities.permission_modes,
        vec![
            RuntimeMode::ReadOnly,
            RuntimeMode::AutoAcceptEdits,
            RuntimeMode::Auto,
            RuntimeMode::FullAccess
        ]
    );
    assert!(provider.args.is_empty(), "aucun argument par défaut");

    let explicit = AcpProvider::zcode("zcode-acp".to_owned(), vec!["server".to_owned()]);
    assert_eq!(explicit.args, vec!["server".to_owned()]);
    let _ = program;
}

fn zcode_initialize_result() -> Value {
    json!({
        "protocolVersion": 1,
        "agentCapabilities": {
            "loadSession": true,
            "promptCapabilities": {"image": true},
            "sessionCapabilities": {"resume": {}, "close": {}}
        },
        "authMethods": [
            {"id": "zcode-credentials", "name": "ZCode credentials"}
        ]
    })
}

fn zcode_params(resume_id: Option<&str>) -> StartSessionParams {
    let mut params = params(resume_id);
    params.model_id = "zcode-default".to_owned();
    params
}

#[tokio::test]
async fn fixture_zcode_authenticates_credentials_and_applies_config() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        assert_eq!(init["method"], "initialize");
        assert!(
            init["params"]["clientCapabilities"]
                .get("subagents")
                .is_none(),
            "l'extension subagents ne doit pas être annoncée au pont ZCode"
        );
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result": zcode_initialize_result()}),
        )
        .await;

        // Auth automatique du pont : zcode-credentials, sans _meta.headless.
        let auth = read_json(&mut agent_lines).await;
        assert_eq!(auth["method"], "authenticate");
        assert_eq!(auth["params"]["methodId"], "zcode-credentials");
        assert!(auth["params"].get("_meta").is_none());
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":auth["id"],"result":{}}),
        )
        .await;

        let new = read_json(&mut agent_lines).await;
        assert_eq!(new["method"], "session/new");
        write_json(
            &mut agent_out,
            &json!({
                "jsonrpc":"2.0","id":new["id"],"result":{
                    "sessionId":"sess-zcode",
                    "configOptions":[
                        {"id":"model","name":"Model","category":"model","type":"select","currentValue":"zai\\GLM-5","options":[
                            {"value":"zai\\GLM-5","name":"GLM-5"},
                            {"value":"zai\\GLM-5-Turbo","name":"GLM-5 Turbo"}
                        ]},
                        {"id":"thought","name":"Thought","category":"thought_level","type":"select","currentValue":"low","options":[
                            {"value":"low"},{"value":"high"}
                        ]},
                        {"id":"mode","name":"Mode","category":"mode","type":"select","currentValue":"build","options":[
                            {"value":"plan"},{"value":"build"},{"value":"edit"},{"value":"guarded"},{"value":"yolo"}
                        ]}
                    ]
                }}
            ),
        )
        .await;

        let set_model = read_json(&mut agent_lines).await;
        assert_eq!(set_model["method"], "session/set_config_option");
        assert_eq!(set_model["params"]["configId"], "model");
        assert_eq!(set_model["params"]["value"], "zai\\GLM-5-Turbo");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_model["id"],"result":{"configOptions":[
                {"id":"model","category":"model","type":"select","currentValue":"zai\\GLM-5-Turbo","options":[{"value":"zai\\GLM-5"},{"value":"zai\\GLM-5-Turbo"}]},
                {"id":"thought","category":"thought_level","type":"select","currentValue":"low","options":[{"value":"low"},{"value":"high"}]},
                {"id":"mode","category":"mode","type":"select","currentValue":"build","options":[{"value":"plan"},{"value":"build"},{"value":"edit"},{"value":"yolo"}]}
            ]}}),
        )
        .await;

        let set_thought = read_json(&mut agent_lines).await;
        assert_eq!(set_thought["method"], "session/set_config_option");
        assert_eq!(set_thought["params"]["configId"], "thought");
        assert_eq!(set_thought["params"]["value"], "high");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_thought["id"],"result":{"configOptions":[
                {"id":"mode","category":"mode","type":"select","currentValue":"build","options":[{"value":"plan"},{"value":"build"},{"value":"edit"},{"value":"yolo"}]}
            ]}}),
        )
        .await;

        let set_mode = read_json(&mut agent_lines).await;
        assert_eq!(set_mode["method"], "session/set_config_option");
        assert_eq!(set_mode["params"]["configId"], "mode");
        assert_eq!(set_mode["params"]["value"], "edit");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_mode["id"],"result":{"configOptions":[]}}),
        )
        .await;

        let prompt = read_json(&mut agent_lines).await;
        assert_eq!(prompt["method"], "session/prompt");
        assert_eq!(prompt["params"]["prompt"][0]["text"], "Salut ZCode");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-zcode","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Bonjour de ZCode"}}}}),
        )
        .await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":prompt["id"],"result":{"stopReason":"end_turn"}}),
        )
        .await;

        let cancel = read_json(&mut agent_lines).await;
        assert_eq!(cancel["method"], "session/cancel");
        let close = read_json(&mut agent_lines).await;
        assert_eq!(close["method"], "session/close");
        assert_eq!(close["params"]["sessionId"], "sess-zcode");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":close["id"],"result":{}}),
        )
        .await;
    });

    let mut session_params = zcode_params(None);
    session_params.model_id = "zai\\GLM-5-Turbo".to_owned();
    session_params.model_variant = Some("high".to_owned());
    session_params.runtime_mode = RuntimeMode::AutoAcceptEdits;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &session_params,
        default_model_id: "zcode-default",
        flavor: AcpFlavor::Zcode,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
    .await
    .unwrap();
    assert_eq!(session.resume_id().as_deref(), Some("sess-zcode"));
    session
        .send_turn(TurnPrompt::text("Salut ZCode"))
        .await
        .unwrap();
    let mut events = Vec::new();
    loop {
        let event = next_event(&mut rx).await;
        let done = matches!(event, ProviderEvent::TurnCompleted { .. });
        events.push(event);
        if done {
            break;
        }
    }
    assert_eq!(
        events,
        vec![
            ProviderEvent::TextDelta("Bonjour de ZCode".to_owned()),
            ProviderEvent::TurnCompleted { usage: None },
        ]
    );
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

#[tokio::test]
async fn fixture_zcode_credentials_auth_failure_is_actionable() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result": zcode_initialize_result()}),
        )
        .await;
        let auth = read_json(&mut agent_lines).await;
        assert_eq!(auth["method"], "authenticate");
        assert_eq!(auth["params"]["methodId"], "zcode-credentials");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":auth["id"],"error":{"code":-32000,"message":"No ZCode credentials available"}}),
        )
        .await;
    });
    let (tx, _rx) = mpsc::unbounded_channel();
    let error = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &zcode_params(None),
        default_model_id: "zcode-default",
        flavor: AcpFlavor::Zcode,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
    .await
    .err()
    .expect("auth ZCode requise actionnable");
    let message = error.to_string();
    assert!(message.contains("zcode-acp setup"), "{message}");
    assert!(message.contains("~/.zcode"), "{message}");
    agent.await.unwrap();
}

#[tokio::test]
async fn fixture_claude_applies_accept_edits_mode() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        assert_eq!(init["method"], "initialize");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{"protocolVersion":1}}),
        )
        .await;
        let new = read_json(&mut agent_lines).await;
        assert_eq!(new["method"], "session/new");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":new["id"],"result":{
                "sessionId":"sess-claude",
                "configOptions":[
                    {"id":"mode","name":"Mode","category":"mode","type":"select","currentValue":"default","options":[
                        {"value":"default","name":"Default"},
                        {"value":"acceptEdits","name":"Accept edits"},
                        {"value":"bypassPermissions","name":"Bypass permissions"},
                        {"value":"plan","name":"Plan"}
                    ]}
                ]
            }}),
        )
        .await;
        let set_mode = read_json(&mut agent_lines).await;
        assert_eq!(set_mode["method"], "session/set_config_option");
        assert_eq!(set_mode["params"]["configId"], "mode");
        assert_eq!(set_mode["params"]["value"], "acceptEdits");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_mode["id"],"result":{"configOptions":[]}}),
        )
        .await;
        let cancel = read_json(&mut agent_lines).await;
        assert_eq!(cancel["method"], "session/cancel");
    });
    let mut session_params = params(None);
    session_params.model_id = "claude-default".to_owned();
    session_params.runtime_mode = RuntimeMode::AutoAcceptEdits;
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &session_params,
        default_model_id: "claude-default",
        flavor: AcpFlavor::Claude,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
    .await
    .unwrap();
    assert_eq!(session.resume_id().as_deref(), Some("sess-claude"));
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

#[test]
fn deepseek_account_patch_args_remap_official_model() {
    let dir = tempfile::TempDir::new().unwrap();
    let exe = dir
        .path()
        .join(if cfg!(windows) { "dsh.exe" } else { "dsh" });
    std::fs::write(&exe, b"stub").unwrap();
    let program = exe.to_string_lossy().into_owned();

    // Args avec l'overlay compte Desktop : le remap s'applique aux threads
    // existants sélectionnés sur `deepseek-official`. C'est ce remap que
    // `AcpProvider::start_session` applique à `params.model_id` avant
    // `AcpSession::connect`/`apply_acp_config` (le fixture duplex DeepSeek
    // ci-dessous couvre l'envoi du modèle ainsi remappé).
    let overlay = dir.path().join(crate::binary::DEEPSEEK_ACCOUNT_PATCH_FILE);
    let provider = AcpProvider::deepseek(
        program.clone(),
        vec![
            "--profile".to_owned(),
            "acp".to_owned(),
            "--patch".to_owned(),
            overlay.to_string_lossy().into_owned(),
        ],
    );
    assert!(crate::binary::deepseek_uses_account_patch(&provider.args));
    assert_eq!(
        crate::binary::remap_deepseek_account_model("[\"deepseek-official\",\"deepseek-flash\"]"),
        "[\"deepseek-account\",\"deepseek-flash\"]"
    );
    assert_eq!(
        crate::binary::remap_deepseek_account_model(
            "[\"deepseek-official\",\"deepseek-v4-flash\"]"
        ),
        "[\"deepseek-account\",\"deepseek-v4-flash\"]"
    );

    // Sans overlay compte : pas de remap (comportement actuel inchangé).
    let plain = AcpProvider::deepseek(program, Vec::new());
    assert!(!crate::binary::deepseek_uses_account_patch(&plain.args));
}

fn deepseek_initialize_result() -> Value {
    json!({
        "protocolVersion": 1,
        "agentCapabilities": {
            "sessionCapabilities": {"close": {}, "list": {}, "resume": {}}
        },
        "authMethods": []
    })
}

fn deepseek_params(resume_id: Option<&str>) -> StartSessionParams {
    let mut params = params(resume_id);
    params.model_id = "deepseek-default".to_owned();
    params
}

#[tokio::test]
async fn fixture_deepseek_configures_grouped_model_and_reasoning_effort() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        assert_eq!(init["method"], "initialize");
        assert_eq!(init["params"]["protocolVersion"], 1);
        assert!(
            init["params"]["clientCapabilities"]
                .get("subagents")
                .is_none(),
            "l'extension subagents ne doit pas être annoncée à DeepSeek Harness"
        );
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result": deepseek_initialize_result()}),
        )
        .await;

        let new = read_json(&mut agent_lines).await;
        assert_eq!(new["method"], "session/new");
        write_json(
            &mut agent_out,
            &json!({
                "jsonrpc":"2.0","id":new["id"],"result":{
                    "sessionId":"sess-dsh",
                    "configOptions":[
                        {"id":"model","name":"Model","category":"model","type":"select","currentValue":"[\"deepseek-official\",\"deepseek-v4-pro\"]","options":[
                            {"group":"deepseek-official","name":"DeepSeek Official","options":[
                                {"value":"[\"deepseek-official\",\"deepseek-v4-pro\"]","name":"DeepSeek V4 Pro"},
                                {"value":"[\"deepseek-official\",\"deepseek-v4-flash\"]","name":"DeepSeek V4 Flash"}
                            ]}
                        ]},
                        {"id":"reasoning_effort","name":"Reasoning effort","category":"thought_level","type":"select","currentValue":"","options":[
                            {"value":"","name":"Provider default"},
                            {"value":"low","name":"Low"},
                            {"value":"high","name":"High"}
                        ]}
                    ]
                }}
            ),
        )
        .await;

        let set_model = read_json(&mut agent_lines).await;
        assert_eq!(set_model["method"], "session/set_config_option");
        assert_eq!(set_model["params"]["sessionId"], "sess-dsh");
        assert_eq!(set_model["params"]["configId"], "model");
        assert_eq!(
            set_model["params"]["value"], "[\"deepseek-official\",\"deepseek-v4-flash\"]",
            "la valeur opaque JSON du modèle est transmise telle quelle"
        );
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_model["id"],"result":{"configOptions":[
                {"id":"model","category":"model","type":"select","currentValue":"[\"deepseek-official\",\"deepseek-v4-flash\"]","options":[
                    {"value":"[\"deepseek-official\",\"deepseek-v4-pro\"]","name":"DeepSeek V4 Pro"},
                    {"value":"[\"deepseek-official\",\"deepseek-v4-flash\"]","name":"DeepSeek V4 Flash"}
                ]},
                {"id":"reasoning_effort","category":"thought_level","type":"select","currentValue":"","options":[
                    {"value":"","name":"Provider default"},
                    {"value":"low","name":"Low"},
                    {"value":"high","name":"High"}
                ]}
            ]}}),
        )
        .await;

        let set_effort = read_json(&mut agent_lines).await;
        assert_eq!(set_effort["method"], "session/set_config_option");
        assert_eq!(set_effort["params"]["configId"], "reasoning_effort");
        assert_eq!(set_effort["params"]["value"], "high");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_effort["id"],"result":{"configOptions":[
                {"id":"model","category":"model","type":"select","currentValue":"[\"deepseek-official\",\"deepseek-v4-flash\"]","options":[
                    {"value":"[\"deepseek-official\",\"deepseek-v4-pro\"]","name":"DeepSeek V4 Pro"},
                    {"value":"[\"deepseek-official\",\"deepseek-v4-flash\"]","name":"DeepSeek V4 Flash"}
                ]},
                {"id":"reasoning_effort","category":"thought_level","type":"select","currentValue":"high","options":[
                    {"value":"","name":"Provider default"},
                    {"value":"low","name":"Low"},
                    {"value":"high","name":"High"}
                ]}
            ]}}),
        )
        .await;

        // Pas de mode ACP chez DSH : aucun set_config_option "mode" ne suit ;
        // le prompt arrive directement.
        let prompt = read_json(&mut agent_lines).await;
        assert_eq!(prompt["method"], "session/prompt");
        assert_eq!(prompt["params"]["sessionId"], "sess-dsh");
        assert_eq!(prompt["params"]["prompt"][0]["text"], "Salut DSH");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-dsh","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Bonjour de DSH"}}}}),
        )
        .await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":prompt["id"],"result":{"stopReason":"end_turn"}}),
        )
        .await;

        let cancel = read_json(&mut agent_lines).await;
        assert_eq!(cancel["method"], "session/cancel");
        assert_eq!(cancel["params"]["sessionId"], "sess-dsh");
        let close = read_json(&mut agent_lines).await;
        assert_eq!(close["method"], "session/close");
        assert_eq!(close["params"]["sessionId"], "sess-dsh");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":close["id"],"result":{}}),
        )
        .await;
    });

    let mut session_params = deepseek_params(None);
    session_params.model_id = "[\"deepseek-official\",\"deepseek-v4-flash\"]".to_owned();
    session_params.model_variant = Some("high".to_owned());
    session_params.runtime_mode = RuntimeMode::Auto;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &session_params,
        default_model_id: "deepseek-default",
        flavor: AcpFlavor::DeepSeek,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
    .await
    .unwrap();
    assert_eq!(session.resume_id().as_deref(), Some("sess-dsh"));
    session
        .send_turn(TurnPrompt::text("Salut DSH"))
        .await
        .unwrap();
    let mut events = Vec::new();
    loop {
        let event = next_event(&mut rx).await;
        let done = matches!(event, ProviderEvent::TurnCompleted { .. });
        events.push(event);
        if done {
            break;
        }
    }
    assert_eq!(
        events,
        vec![
            ProviderEvent::TextDelta("Bonjour de DSH".to_owned()),
            ProviderEvent::TurnCompleted { usage: None },
        ]
    );
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

fn grok_initialize_result() -> Value {
    json!({
        "protocolVersion": 1,
        "agentCapabilities": {
            "loadSession": true,
            "promptCapabilities": {"image": true},
            "sessionCapabilities": {"close": {}, "resume": {}}
        },
        "authMethods": [
            {"id": "cached_token", "name": "Cached token"}
        ]
    })
}

fn grok_params(resume_id: Option<&str>) -> StartSessionParams {
    let mut params = params(resume_id);
    params.model_id = "grok-default".to_owned();
    params
}

#[tokio::test]
async fn fixture_grok_authenticates_cached_token_headless_and_applies_config() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        assert_eq!(init["method"], "initialize");
        assert_eq!(init["params"]["protocolVersion"], 1);
        assert!(
            init["params"]["clientCapabilities"]
                .get("subagents")
                .is_none(),
            "l'extension subagents ne doit pas être annoncée à Grok Build"
        );
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result": grok_initialize_result()}),
        )
        .await;

        // Auth automatique : seule `cached_token` est annoncée.
        let auth = read_json(&mut agent_lines).await;
        assert_eq!(auth["method"], "authenticate");
        assert_eq!(auth["params"]["methodId"], "cached_token");
        assert_eq!(auth["params"]["_meta"]["headless"], true);
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":auth["id"],"result":{}}),
        )
        .await;

        let new = read_json(&mut agent_lines).await;
        assert_eq!(new["method"], "session/new");
        write_json(
            &mut agent_out,
            &json!({
                "jsonrpc":"2.0","id":new["id"],"result":{
                    "sessionId":"sess-grok",
                    "configOptions":[
                        {"id":"model","name":"Model","category":"model","type":"select","currentValue":"grok-a","options":[
                            {"value":"grok-a","name":"Grok A"},
                            {"value":"grok-b","name":"Grok B"}
                        ]},
                        {"id":"reasoning_effort","name":"Reasoning effort","category":"thought_level","type":"select","currentValue":"","options":[
                            {"value":"","name":"Provider default"},
                            {"value":"low","name":"Low"},
                            {"value":"high","name":"High"}
                        ]},
                        {"id":"mode","name":"Mode","category":"mode","type":"select","currentValue":"default","options":[
                            {"value":"default","name":"Default"},
                            {"value":"acceptEdits","name":"Accept edits"},
                            {"value":"plan","name":"Plan"},
                            {"value":"bypassPermissions","name":"Bypass"}
                        ]}
                    ]
                }}
            ),
        )
        .await;

        let set_model = read_json(&mut agent_lines).await;
        assert_eq!(set_model["method"], "session/set_config_option");
        assert_eq!(set_model["params"]["configId"], "model");
        assert_eq!(set_model["params"]["value"], "grok-b");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_model["id"],"result":{"configOptions":[
                {"id":"model","category":"model","type":"select","currentValue":"grok-b","options":[
                    {"value":"grok-a"},{"value":"grok-b"}
                ]},
                {"id":"reasoning_effort","category":"thought_level","type":"select","currentValue":"","options":[
                    {"value":"low"},{"value":"high"},{"value":"xhigh"}
                ]},
                {"id":"mode","category":"mode","type":"select","currentValue":"default","options":[
                    {"value":"default"},{"value":"acceptEdits"},{"value":"plan"}
                ]}
            ]}}),
        )
        .await;

        let set_effort = read_json(&mut agent_lines).await;
        assert_eq!(set_effort["method"], "session/set_config_option");
        assert_eq!(set_effort["params"]["configId"], "reasoning_effort");
        assert_eq!(set_effort["params"]["value"], "high");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_effort["id"],"result":{"configOptions":[
                {"id":"mode","category":"mode","type":"select","currentValue":"default","options":[
                    {"value":"default"},{"value":"acceptEdits"},{"value":"plan"}
                ]}
            ]}}),
        )
        .await;

        let set_mode = read_json(&mut agent_lines).await;
        assert_eq!(set_mode["method"], "session/set_config_option");
        assert_eq!(set_mode["params"]["configId"], "mode");
        assert_eq!(set_mode["params"]["value"], "acceptEdits");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_mode["id"],"result":{"configOptions":[]}}),
        )
        .await;

        let prompt = read_json(&mut agent_lines).await;
        assert_eq!(prompt["method"], "session/prompt");
        assert_eq!(prompt["params"]["prompt"][0]["text"], "Salut Grok");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-grok","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Bonjour de Grok"}}}}),
        )
        .await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":prompt["id"],"result":{"stopReason":"end_turn"}}),
        )
        .await;

        let cancel = read_json(&mut agent_lines).await;
        assert_eq!(cancel["method"], "session/cancel");
        let close = read_json(&mut agent_lines).await;
        assert_eq!(close["method"], "session/close");
        assert_eq!(close["params"]["sessionId"], "sess-grok");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":close["id"],"result":{}}),
        )
        .await;
    });

    let mut session_params = grok_params(None);
    session_params.model_id = "grok-b".to_owned();
    session_params.model_variant = Some("high".to_owned());
    session_params.runtime_mode = RuntimeMode::AutoAcceptEdits;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &session_params,
        default_model_id: "grok-default",
        flavor: AcpFlavor::Grok,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
    .await
    .unwrap();
    assert_eq!(session.resume_id().as_deref(), Some("sess-grok"));
    session
        .send_turn(TurnPrompt::text("Salut Grok"))
        .await
        .unwrap();
    let mut events = Vec::new();
    loop {
        let event = next_event(&mut rx).await;
        let done = matches!(event, ProviderEvent::TurnCompleted { .. });
        events.push(event);
        if done {
            break;
        }
    }
    assert_eq!(
        events,
        vec![
            ProviderEvent::TextDelta("Bonjour de Grok".to_owned()),
            ProviderEvent::TurnCompleted { usage: None },
        ]
    );
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

fn kimi_initialize_result() -> Value {
    json!({
        "protocolVersion": 1,
        "agentCapabilities": {
            "loadSession": true,
            "promptCapabilities": {"image": true},
            "sessionCapabilities": {"list": {}, "resume": {}, "close": {}, "delete": {}, "fork": {}, "additionalDirectories": {}}
        },
        "authMethods": [
            {"id": "login", "name": "Login", "type": "terminal"}
        ]
    })
}

fn kimi_params(resume_id: Option<&str>) -> StartSessionParams {
    let mut params = params(resume_id);
    params.model_id = "kimi-default".to_owned();
    params
}

#[tokio::test]
async fn fixture_kimi_skips_terminal_auth_and_applies_config_mode() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        assert_eq!(init["method"], "initialize");
        assert_eq!(init["params"]["protocolVersion"], 1);
        assert!(
            init["params"]["clientCapabilities"]
                .get("subagents")
                .is_none(),
            "l'extension subagents ne doit pas être annoncée à Kimi Code"
        );
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result": kimi_initialize_result()}),
        )
        .await;

        // La méthode terminale `login` n'est jamais appelée via authenticate :
        // le message suivant doit être session/new.
        let new = read_json(&mut agent_lines).await;
        assert_eq!(new["method"], "session/new");
        write_json(
            &mut agent_out,
            &json!({
                "jsonrpc":"2.0","id":new["id"],"result":{
                    "sessionId":"sess-kimi",
                    "configOptions":[
                        {"id":"model","name":"Model","category":"model","type":"select","currentValue":"kimi-a","options":[
                            {"value":"kimi-a","name":"Kimi A"},
                            {"value":"kimi-b","name":"Kimi B"}
                        ]},
                        {"id":"thinking","name":"Thinking","category":"thought_level","type":"select","currentValue":"on","options":[
                            {"value":"off","name":"Off"},
                            {"value":"on","name":"On"},
                            {"value":"high","name":"High"}
                        ]},
                        {"id":"mode","name":"Mode","category":"mode","type":"select","currentValue":"default","options":[
                            {"value":"default","name":"Default"},
                            {"value":"plan","name":"Plan"},
                            {"value":"yolo","name":"YOLO"},
                            {"value":"auto","name":"Auto"}
                        ]}
                    ]
                }}
            ),
        )
        .await;

        let set_model = read_json(&mut agent_lines).await;
        assert_eq!(set_model["method"], "session/set_config_option");
        assert_eq!(set_model["params"]["configId"], "model");
        assert_eq!(set_model["params"]["value"], "kimi-b");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_model["id"],"result":{"configOptions":[
                {"id":"model","category":"model","type":"select","currentValue":"kimi-b","options":[
                    {"value":"kimi-a"},{"value":"kimi-b"}
                ]},
                {"id":"thinking","category":"thought_level","type":"select","currentValue":"on","options":[
                    {"value":"off"},{"value":"on"},{"value":"high"}
                ]},
                {"id":"mode","category":"mode","type":"select","currentValue":"default","options":[
                    {"value":"default"},{"value":"plan"},{"value":"yolo"},{"value":"auto"}
                ]}
            ]}}),
        )
        .await;

        let set_thinking = read_json(&mut agent_lines).await;
        assert_eq!(set_thinking["method"], "session/set_config_option");
        assert_eq!(set_thinking["params"]["configId"], "thinking");
        assert_eq!(set_thinking["params"]["value"], "high");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_thinking["id"],"result":{"configOptions":[
                {"id":"mode","category":"mode","type":"select","currentValue":"default","options":[
                    {"value":"default"},{"value":"plan"},{"value":"yolo"},{"value":"auto"}
                ]}
            ]}}),
        )
        .await;

        let set_mode = read_json(&mut agent_lines).await;
        assert_eq!(set_mode["method"], "session/set_config_option");
        assert_eq!(set_mode["params"]["configId"], "mode");
        assert_eq!(set_mode["params"]["value"], "yolo");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_mode["id"],"result":{"configOptions":[]}}),
        )
        .await;

        let prompt = read_json(&mut agent_lines).await;
        assert_eq!(prompt["method"], "session/prompt");
        assert_eq!(prompt["params"]["prompt"][0]["text"], "Salut Kimi");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"sess-kimi","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Bonjour de Kimi"}}}}),
        )
        .await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":prompt["id"],"result":{"stopReason":"end_turn"}}),
        )
        .await;

        let cancel = read_json(&mut agent_lines).await;
        assert_eq!(cancel["method"], "session/cancel");
        let close = read_json(&mut agent_lines).await;
        assert_eq!(close["method"], "session/close");
        assert_eq!(close["params"]["sessionId"], "sess-kimi");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":close["id"],"result":{}}),
        )
        .await;
    });

    let mut session_params = kimi_params(None);
    session_params.model_id = "kimi-b".to_owned();
    session_params.model_variant = Some("high".to_owned());
    session_params.runtime_mode = RuntimeMode::AutoAcceptEdits;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &session_params,
        default_model_id: "kimi-default",
        flavor: AcpFlavor::Kimi,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
    .await
    .unwrap();
    assert_eq!(session.resume_id().as_deref(), Some("sess-kimi"));
    session
        .send_turn(TurnPrompt::text("Salut Kimi"))
        .await
        .unwrap();
    let mut events = Vec::new();
    loop {
        let event = next_event(&mut rx).await;
        let done = matches!(event, ProviderEvent::TurnCompleted { .. });
        events.push(event);
        if done {
            break;
        }
    }
    assert_eq!(
        events,
        vec![
            ProviderEvent::TextDelta("Bonjour de Kimi".to_owned()),
            ProviderEvent::TurnCompleted { usage: None },
        ]
    );
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

#[tokio::test]
async fn fixture_kimi_resume_applies_top_level_mode_via_set_mode() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_json(&mut agent_lines).await;
        assert_eq!(init["method"], "initialize");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result": kimi_initialize_result()}),
        )
        .await;
        let resume = read_json(&mut agent_lines).await;
        assert_eq!(resume["method"], "session/resume");
        assert_eq!(resume["params"]["sessionId"], "sess-kimi-resume");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":resume["id"],"result":{
                "sessionId":"sess-kimi-resume",
                "configOptions":[
                    {"id":"model","category":"model","type":"select","currentValue":"kimi-a","options":[
                        {"value":"kimi-a"}
                    ]}
                ],
                "modes":{
                    "currentModeId":"plan",
                    "availableModes":[
                        {"id":"default","name":"Default"},
                        {"id":"plan","name":"Plan"},
                        {"id":"yolo","name":"YOLO"}
                    ]
                }
            }}),
        )
        .await;
        let set_mode = read_json(&mut agent_lines).await;
        assert_eq!(set_mode["method"], "session/set_mode");
        assert_eq!(set_mode["params"]["sessionId"], "sess-kimi-resume");
        assert_eq!(set_mode["params"]["modeId"], "default");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":set_mode["id"],"result":{}}),
        )
        .await;
        let cancel = read_json(&mut agent_lines).await;
        assert_eq!(cancel["method"], "session/cancel");
        assert_eq!(cancel["params"]["sessionId"], "sess-kimi-resume");
        let close = read_json(&mut agent_lines).await;
        assert_eq!(close["method"], "session/close");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":close["id"],"result":{}}),
        )
        .await;
    });

    let mut session_params = kimi_params(Some("sess-kimi-resume"));
    session_params.runtime_mode = RuntimeMode::Auto;
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &session_params,
        default_model_id: "kimi-default",
        flavor: AcpFlavor::Kimi,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
    .await
    .unwrap();
    assert_eq!(session.resume_id().as_deref(), Some("sess-kimi-resume"));
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

fn claude_program() -> String {
    match std::env::var("RUCHER_TEST_CLAUDE_COMMAND") {
        Ok(command) if !command.trim().is_empty() && !command.eq_ignore_ascii_case("auto") => {
            command
        }
        _ => {
            crate::binary::resolve_claude_command(None)
                .expect("claude-agent-acp introuvable")
                .program
        }
    }
}

fn claude_params(resume_id: Option<&str>) -> StartSessionParams {
    let mut params = params(resume_id);
    params.model_id = "claude-default".to_owned();
    params
}

#[tokio::test]
#[ignore = "sonde réelle Claude CLI via claude-agent-acp (installé/authentifié requis)"]
async fn probe_claude_handshake() {
    let program = claude_program();
    let args = match std::env::var("RUCHER_TEST_CLAUDE_ARGS") {
        Ok(args) if !args.trim().is_empty() => args.split_whitespace().map(str::to_owned).collect(),
        _ => Vec::new(),
    };
    let provider = AcpProvider::claude(program, args);
    assert!(
        provider.info().available,
        "claude-agent-acp introuvable: {:?}",
        provider.info().detail
    );
    let dir = tempfile::TempDir::new().unwrap();
    let mut session_params = claude_params(None);
    session_params.cwd = dir.path().to_path_buf();
    session_params.runtime_mode = RuntimeMode::AutoAcceptEdits;
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = provider
        .start_session(session_params, tx)
        .await
        .expect("handshake + session/new Claude");
    assert!(session.resume_id().is_some());
    session.shutdown().await.unwrap();
}

fn deepseek_program() -> String {
    match std::env::var("RUCHER_TEST_DEEPSEEK_COMMAND") {
        Ok(command) if !command.trim().is_empty() && !command.eq_ignore_ascii_case("auto") => {
            command
        }
        _ => {
            crate::binary::resolve_deepseek_command(None)
                .expect("dsh introuvable")
                .program
        }
    }
}

#[tokio::test]
#[ignore = "sonde réelle DeepSeek Harness via dsh --profile acp (installé/authentifié requis)"]
async fn probe_deepseek_handshake() {
    let provider = AcpProvider::deepseek(deepseek_program(), Vec::new());
    assert!(
        provider.info().available,
        "dsh introuvable: {:?}",
        provider.info().detail
    );
    assert_eq!(
        provider.args,
        vec!["--profile".to_owned(), "acp".to_owned()]
    );
    let dir = tempfile::TempDir::new().unwrap();
    let mut session_params = deepseek_params(None);
    session_params.cwd = dir.path().to_path_buf();
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = provider
        .start_session(session_params, tx)
        .await
        .expect("handshake + session/new DeepSeek Harness");
    assert!(session.resume_id().is_some());
    session.shutdown().await.unwrap();
}

fn grok_program() -> String {
    match std::env::var("RUCHER_TEST_GROK_COMMAND") {
        Ok(command) if !command.trim().is_empty() && !command.eq_ignore_ascii_case("auto") => {
            command
        }
        _ => {
            crate::binary::resolve_grok_command(None)
                .expect("grok introuvable")
                .program
        }
    }
}

fn grok_args() -> Vec<String> {
    match std::env::var("RUCHER_TEST_GROK_ARGS") {
        Ok(args) if !args.trim().is_empty() => args.split_whitespace().map(str::to_owned).collect(),
        _ => Vec::new(),
    }
}

#[tokio::test]
#[ignore = "sonde réelle Grok Build via `grok agent stdio` (installé/authentifié requis)"]
async fn probe_grok_handshake() {
    let provider = AcpProvider::grok(grok_program(), grok_args());
    assert!(
        provider.info().available,
        "grok introuvable: {:?}",
        provider.info().detail
    );
    if grok_args().is_empty() {
        assert_eq!(provider.args, vec!["agent".to_owned(), "stdio".to_owned()]);
    }
    let dir = tempfile::TempDir::new().unwrap();
    let mut session_params = grok_params(None);
    session_params.cwd = dir.path().to_path_buf();
    session_params.runtime_mode = RuntimeMode::AutoAcceptEdits;
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = provider
        .start_session(session_params, tx)
        .await
        .expect("handshake + session/new Grok Build");
    assert!(session.resume_id().is_some());
    session.shutdown().await.unwrap();
}

fn kimi_program() -> String {
    match std::env::var("RUCHER_TEST_KIMI_COMMAND") {
        Ok(command) if !command.trim().is_empty() && !command.eq_ignore_ascii_case("auto") => {
            command
        }
        _ => {
            crate::binary::resolve_kimi_command(None)
                .expect("kimi introuvable")
                .program
        }
    }
}

#[tokio::test]
#[ignore = "sonde réelle Kimi Code via `kimi acp` (installé/authentifié requis)"]
async fn probe_kimi_handshake() {
    let provider = AcpProvider::kimi(kimi_program(), Vec::new());
    assert!(
        provider.info().available,
        "kimi introuvable: {:?}",
        provider.info().detail
    );
    assert_eq!(provider.args, vec!["acp".to_owned()]);
    let dir = tempfile::TempDir::new().unwrap();
    let mut session_params = kimi_params(None);
    session_params.cwd = dir.path().to_path_buf();
    session_params.runtime_mode = RuntimeMode::AutoAcceptEdits;
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = provider
        .start_session(session_params, tx)
        .await
        .expect("handshake + session/new Kimi Code");
    assert!(session.resume_id().is_some());
    session.shutdown().await.unwrap();
}

fn muse_program() -> String {
    match std::env::var("RUCHER_TEST_MUSE_COMMAND") {
        Ok(command) if !command.trim().is_empty() && !command.eq_ignore_ascii_case("auto") => {
            command
        }
        _ => {
            crate::binary::resolve_muse_command(None)
                .expect("muse introuvable")
                .program
        }
    }
}

#[tokio::test]
#[ignore = "sonde réelle Muse Code via `muse acp` (installé/authentifié requis)"]
async fn probe_muse_handshake() {
    let provider = AcpProvider::muse(muse_program(), Vec::new());
    assert!(
        provider.info().available,
        "muse introuvable: {:?}",
        provider.info().detail
    );
    assert_eq!(provider.args, vec!["acp".to_owned()]);
    let dir = tempfile::TempDir::new().unwrap();
    let mut session_params = muse_params(None);
    session_params.cwd = dir.path().to_path_buf();
    session_params.runtime_mode = RuntimeMode::Auto;
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = provider
        .start_session(session_params, tx)
        .await
        .expect("handshake + session/new Muse Code");
    assert!(session.resume_id().is_some());
    session.shutdown().await.unwrap();
}

fn copilot_program() -> String {
    match std::env::var("RUCHER_TEST_COPILOT_COMMAND") {
        Ok(command) if !command.trim().is_empty() && !command.eq_ignore_ascii_case("auto") => {
            command
        }
        _ => {
            crate::binary::resolve_copilot_command(None)
                .expect("copilot introuvable")
                .program
        }
    }
}

#[tokio::test]
#[ignore = "sonde réelle GitHub Copilot via `copilot --acp --stdio` (installé/authentifié requis)"]
async fn probe_copilot_handshake() {
    let provider = AcpProvider::copilot(copilot_program(), Vec::new());
    assert!(
        provider.info().available,
        "copilot introuvable: {:?}",
        provider.info().detail
    );
    assert_eq!(
        provider.args,
        vec!["--acp".to_owned(), "--stdio".to_owned()]
    );
    let dir = tempfile::TempDir::new().unwrap();
    let mut session_params = copilot_params(None);
    session_params.cwd = dir.path().to_path_buf();
    session_params.runtime_mode = RuntimeMode::Auto;
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = provider
        .start_session(session_params, tx)
        .await
        .expect("handshake + session/new GitHub Copilot");
    assert!(session.resume_id().is_some());
    session.shutdown().await.unwrap();
}

fn zcode_program() -> String {
    match std::env::var("RUCHER_TEST_ZCODE_COMMAND") {
        Ok(command) if !command.trim().is_empty() && !command.eq_ignore_ascii_case("auto") => {
            command
        }
        _ => {
            crate::binary::resolve_zcode_command(None)
                .expect("zcode-acp-server introuvable")
                .program
        }
    }
}

#[tokio::test]
#[ignore = "sonde réelle Z.ai ZCode via pont zcode-acp-server (installé/authentifié requis)"]
async fn probe_zcode_handshake() {
    let args = match std::env::var("RUCHER_TEST_ZCODE_ARGS") {
        Ok(args) if !args.trim().is_empty() => args.split_whitespace().map(str::to_owned).collect(),
        _ => Vec::new(),
    };
    let provider = AcpProvider::zcode(zcode_program(), args);
    assert!(
        provider.info().available,
        "zcode-acp-server introuvable: {:?}",
        provider.info().detail
    );
    let dir = tempfile::TempDir::new().unwrap();
    let mut session_params = zcode_params(None);
    session_params.cwd = dir.path().to_path_buf();
    session_params.runtime_mode = RuntimeMode::Auto;
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = provider
        .start_session(session_params, tx)
        .await
        .expect("handshake + session/new ZCode");
    assert!(session.resume_id().is_some());
    session.shutdown().await.unwrap();
}

/// Tour réel complet via le registre Rucher : config `[providers.deepseek]`
/// en mode auto (args vides → `--profile acp` + auto-patch compte Desktop si
/// le login `deepseek-account-platform/default` est présent dans
/// `$DSH_HOME/.credentials.yaml`), démarrage de session, prompt simple.
/// Valide le chemin complet (registre → résolution Desktop → auto-patch →
/// session → tour), pas seulement le handshake.
#[tokio::test]
#[ignore = "lance réellement dsh --profile acp (DeepSeek authentifié requis)"]
async fn real_deepseek_simple_turn_via_registry() {
    let config =
        crate::registry::ProvidersConfig::from_toml_str("[providers.deepseek]\nenabled = true\n")
            .expect("config deepseek");
    let registry =
        crate::registry::ProviderRegistry::from_config(&config).expect("registre deepseek");
    let provider = registry
        .get("deepseek")
        .expect("provider deepseek dans le registre");
    assert!(
        provider.info().available,
        "dsh introuvable: {:?}",
        provider.info().detail
    );
    let dir = tempfile::TempDir::new().unwrap();
    let mut session_params = deepseek_params(None);
    session_params.cwd = dir.path().to_path_buf();
    session_params.runtime_mode = RuntimeMode::Auto;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = provider
        .start_session(session_params, tx)
        .await
        .expect("start_session DeepSeek via registre");
    session
        .send_turn(TurnPrompt::text("Réponds uniquement par le mot OK."))
        .await
        .expect("send_turn DeepSeek");
    let mut events = Vec::new();
    let result = timeout(Duration::from_secs(120), async {
        while let Some(event) = rx.recv().await {
            eprintln!("deepseek event: {event:?}");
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
    result.expect("timeout DeepSeek ACP (tour réel via registre)");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ProviderEvent::TurnCompleted { .. })),
        "aucun TurnCompleted DeepSeek: {events:?}"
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
        "texte DeepSeek: {text:?}"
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
    let session = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &session_params,
        default_model_id: "antigravity-default",
        flavor: AcpFlavor::Antigravity,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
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
    let session = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &session_params,
        default_model_id: "antigravity-default",
        flavor: AcpFlavor::Antigravity,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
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
    let error = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &session_params,
        default_model_id: "antigravity-default",
        flavor: AcpFlavor::Antigravity,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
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
    let session = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &session_params,
        default_model_id: "antigravity-default",
        flavor: AcpFlavor::Antigravity,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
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
    let session = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &session_params,
        default_model_id: "antigravity-default",
        flavor: AcpFlavor::Antigravity,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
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
        let error = AcpSession::connect(super::session::AcpConnectParams {
            conn: connection(client_stream),
            supervisor: None,
            events: tx,
            params: &session_params,
            default_model_id: "antigravity-default",
            flavor: AcpFlavor::Antigravity,
            auth_method: None,
            env_gemini_api_key: false,
            image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
        })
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
    let session = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &session_params,
        default_model_id: "antigravity-default",
        flavor: AcpFlavor::Antigravity,
        auth_method: None,
        env_gemini_api_key: true,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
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
    let session = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &session_params,
        default_model_id: "antigravity-default",
        flavor: AcpFlavor::Antigravity,
        auth_method: Some("oauth-personal"),
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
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
    let error = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &antigravity_params(None),
        default_model_id: "antigravity-default",
        flavor: AcpFlavor::Antigravity,
        auth_method: Some("terminal-login"),
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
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
    let result = AcpSession::connect(super::session::AcpConnectParams {
        conn: connection(client_stream),
        supervisor: None,
        events: tx,
        params: &params(None),
        default_model_id: "acp-default",
        flavor: AcpFlavor::Generic,
        auth_method: None,
        env_gemini_api_key: false,
        image_capability: std::sync::Arc::new(std::sync::Mutex::new(None)),
    })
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
