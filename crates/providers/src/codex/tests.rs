use std::path::PathBuf;
use std::time::Duration;

use rucher_protocol::{PermissionDecision, RunId, RuntimeMode, ThreadId, Usage};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};
use tokio::sync::mpsc;
use tokio::time::timeout;

use super::*;
use crate::traits::{ProviderEvent, ProviderSession, TurnPrompt};

fn params(resume_id: Option<&str>) -> StartSessionParams {
    StartSessionParams {
        thread_id: ThreadId::new(),
        run_id: RunId::new(),
        cwd: PathBuf::from("/tmp/projet-test"),
        model_id: "codex-default".to_owned(),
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

/// Lit jusqu'à la prochaine requête (ignore les notifications comme `initialized`).
async fn read_request(lines: &mut BufReader<ReadHalf<DuplexStream>>) -> Value {
    loop {
        let message = read_json(lines).await;
        if message.get("id").is_some() && message.get("method").is_some() {
            return message;
        }
    }
}

async fn next_event(rx: &mut mpsc::UnboundedReceiver<ProviderEvent>) -> ProviderEvent {
    timeout(Duration::from_secs(3), rx.recv())
        .await
        .expect("timeout événement Codex")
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
async fn fixture_streams_deltas_tools_approval_and_usage() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_request(&mut agent_lines).await;
        assert_eq!(init["method"], "initialize");
        assert_eq!(init["params"]["clientInfo"]["name"], "rucher");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{"userAgent":"codex-test"}}),
        )
        .await;

        let start = read_request(&mut agent_lines).await;
        assert_eq!(start["method"], "thread/start");
        assert_eq!(start["params"]["cwd"], "/tmp/projet-test");
        assert!(start["params"].get("model").is_none());
        assert_eq!(start["params"]["approvalPolicy"], "on-request");
        assert_eq!(start["params"]["sandbox"], "workspace-write");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":start["id"],"result":{"thread":{"id":"thread-1"}}}),
        )
        .await;

        let turn = read_request(&mut agent_lines).await;
        assert_eq!(turn["method"], "turn/start");
        assert_eq!(turn["params"]["threadId"], "thread-1");
        assert_eq!(turn["params"]["input"][0]["text"], "Salut");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":turn["id"],"result":{"turn":{"id":"turn-1"}}}),
        )
        .await;

        for notification in [
            json!({"method":"turn/started","params":{"threadId":"thread-1","turn":{"id":"turn-1"}}}),
            json!({"method":"item/agentMessage/delta","params":{"threadId":"thread-1","delta":"Bonjour "}}),
            json!({"method":"item/reasoning/summaryTextDelta","params":{"threadId":"thread-1","delta":"Réfléchit"}}),
            json!({"method":"item/started","params":{"threadId":"thread-1","item":{"type":"commandExecution","id":"cmd-1","command":"cargo test","status":"inProgress"}}}),
            json!({"method":"item/completed","params":{"threadId":"thread-1","item":{"type":"commandExecution","id":"cmd-1","command":"cargo test","status":"completed"}}}),
            json!({"method":"future/notification","params":{}}),
        ] {
            write_json(
                &mut agent_out,
                &json!({"jsonrpc":"2.0","method":notification["method"],"params":notification["params"]}),
            )
            .await;
        }

        write_json(
            &mut agent_out,
            &json!({
                "jsonrpc":"2.0","id":501,"method":"item/commandExecution/requestApproval",
                "params":{"threadId":"thread-1","turnId":"turn-1","itemId":"cmd-1","command":"cargo test"}
            }),
        )
        .await;
        let approval = read_json(&mut agent_lines).await;
        assert_eq!(approval["id"], 501);
        assert_eq!(approval["result"], json!({"decision":"accept"}));

        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"threadId":"thread-1","delta":"monde"}}),
        )
        .await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","method":"turn/completed","params":{"threadId":"thread-1","turn":{"id":"turn-1","status":"completed","usage":{"inputTokens":7,"outputTokens":3}}}}),
        )
        .await;
    });

    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = CodexSession::connect(connection(client_stream), None, tx, &params(None))
        .await
        .unwrap();
    session.send_turn(TurnPrompt::text("Salut")).await.unwrap();

    let mut events = Vec::new();
    loop {
        let event = next_event(&mut rx).await;
        match event {
            ProviderEvent::PermissionRequested { id, tool, detail } => {
                assert_eq!(id, "501");
                assert_eq!(tool, "command");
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
            ProviderEvent::TurnStarted,
            ProviderEvent::TextDelta("Bonjour ".to_owned()),
            ProviderEvent::ThinkingDelta("Réfléchit".to_owned()),
            ProviderEvent::ToolCallStarted {
                id: "cmd-1".to_owned(),
                name: "commandExecution".to_owned(),
                summary: "cargo test".to_owned(),
            },
            ProviderEvent::ToolCallFinished {
                id: "cmd-1".to_owned(),
                ok: true,
                summary: "cargo test".to_owned(),
            },
            ProviderEvent::PermissionRequested {
                id: "501".to_owned(),
                tool: "command".to_owned(),
                detail: "cargo test".to_owned(),
            },
            ProviderEvent::TextDelta("monde".to_owned()),
            ProviderEvent::TurnCompleted {
                usage: Some(Usage {
                    input_tokens: 7,
                    output_tokens: 3,
                }),
            },
        ]
    );
    agent.await.unwrap();
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn fixture_resume_uses_thread_resume() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_request(&mut agent_lines).await;
        assert_eq!(init["method"], "initialize");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{}}),
        )
        .await;
        let resume = read_request(&mut agent_lines).await;
        assert_eq!(resume["method"], "thread/resume");
        assert_eq!(resume["params"]["threadId"], "thread-existant");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":resume["id"],"result":{"thread":{"id":"thread-existant"}}}),
        )
        .await;
    });
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = CodexSession::connect(
        connection(client_stream),
        None,
        tx,
        &params(Some("thread-existant")),
    )
    .await
    .unwrap();
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

#[tokio::test]
async fn fixture_cancel_sends_turn_interrupt() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_request(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{}}),
        )
        .await;
        let start = read_request(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":start["id"],"result":{"thread":{"id":"thread-1"}}}),
        )
        .await;
        let turn = read_request(&mut agent_lines).await;
        assert_eq!(turn["method"], "turn/start");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":turn["id"],"result":{"turn":{"id":"turn-1"}}}),
        )
        .await;
        let interrupt = read_request(&mut agent_lines).await;
        assert_eq!(interrupt["method"], "turn/interrupt");
        assert_eq!(interrupt["params"]["threadId"], "thread-1");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":interrupt["id"],"result":{}}),
        )
        .await;
    });
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = CodexSession::connect(connection(client_stream), None, tx, &params(None))
        .await
        .unwrap();
    session.send_turn(TurnPrompt::text("Long")).await.unwrap();
    // Laisse la réponse turn/start être traitée pour connaître turnId (optionnel).
    tokio::time::sleep(Duration::from_millis(30)).await;
    session.cancel().await.unwrap();
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

#[tokio::test]
async fn fixture_turn_failed_maps_error_message() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_request(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{}}),
        )
        .await;
        let start = read_request(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":start["id"],"result":{"thread":{"id":"thread-1"}}}),
        )
        .await;
        let turn = read_request(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":turn["id"],"result":{"turn":{"id":"turn-1"}}}),
        )
        .await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","method":"turn/completed","params":{"turn":{"id":"turn-1","status":"failed","error":{"message":"boom"}}}}),
        )
        .await;
    });
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = CodexSession::connect(connection(client_stream), None, tx, &params(None))
        .await
        .unwrap();
    session.send_turn(TurnPrompt::text("Salut")).await.unwrap();
    assert_eq!(
        next_event(&mut rx).await,
        ProviderEvent::TurnFailed {
            message: "boom".to_owned(),
        }
    );
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

#[tokio::test]
async fn fixture_applies_model_and_reasoning_effort() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_request(&mut agent_lines).await;
        assert_eq!(init["method"], "initialize");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{"userAgent":"codex-test"}}),
        )
        .await;
        let start = read_request(&mut agent_lines).await;
        assert_eq!(start["method"], "thread/start");
        assert_eq!(start["params"]["model"], "gpt-6-luna");
        assert_eq!(start["params"]["reasoningEffort"], "high");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":start["id"],"result":{"thread":{"id":"thread-2"}}}),
        )
        .await;
    });
    let mut session_params = params(None);
    session_params.model_id = "gpt-6-luna".to_owned();
    session_params.model_variant = Some("high".to_owned());
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = CodexSession::connect(connection(client_stream), None, tx, &session_params)
        .await
        .unwrap();
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

#[tokio::test]
async fn fixture_probe_catalog_lists_models_and_efforts() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_request(&mut agent_lines).await;
        assert_eq!(init["method"], "initialize");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{"userAgent":"codex-test"}}),
        )
        .await;
        let first = read_request(&mut agent_lines).await;
        assert_eq!(first["method"], "model/list");
        assert!(first["params"].get("cursor").is_none());
        write_json(
            &mut agent_out,
            &json!({
                "jsonrpc":"2.0","id":first["id"],"result":{
                    "data":[
                        {
                            "id":"gpt-6-luna",
                            "displayName":"GPT-6-Luna",
                            "description":"Fast model",
                            "hidden":false,
                            "supportedReasoningEfforts":[
                                {"reasoningEffort":"low","description":"Fast"},
                                {"reasoningEffort":"high","description":"Deep"},
                                {"reasoningEffort":"xhigh","description":"Extra"}
                            ]
                        },
                        {
                            "id":"modele-cache",
                            "hidden":true,
                            "supportedReasoningEfforts":[]
                        }
                    ],
                    "nextCursor":"page-2"
                }}
            ),
        )
        .await;
        let second = read_request(&mut agent_lines).await;
        assert_eq!(second["method"], "model/list");
        assert_eq!(second["params"]["cursor"], "page-2");
        write_json(
            &mut agent_out,
            &json!({
                "jsonrpc":"2.0","id":second["id"],"result":{
                    "data":[{
                        "id":"gpt-5.6-luna",
                        "displayName":"GPT-5.6-Luna",
                        "hidden":false,
                        "supportedReasoningEfforts":[
                            {"reasoningEffort":"medium","description":"Balanced"}
                        ]
                    }],
                    "nextCursor":null
                }}
            ),
        )
        .await;
    });
    let RpcConnection {
        client,
        incoming: _incoming,
    } = connection(client_stream);
    let models = probe_catalog_session(&client).await.unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].id, "gpt-6-luna");
    assert_eq!(models[0].name, "GPT-6-Luna");
    assert_eq!(
        models[0]
            .variants
            .iter()
            .map(|variant| (variant.id.as_str(), variant.name.as_str()))
            .collect::<Vec<_>>(),
        vec![("low", "Low"), ("high", "High"), ("xhigh", "XHigh")]
    );
    assert_eq!(models[1].id, "gpt-5.6-luna");
    assert_eq!(models[1].variants[0].id, "medium");
    agent.await.unwrap();
}

#[tokio::test]
#[ignore = "sonde réelle Codex app-server (catalogue modèles/efforts)"]
async fn probe_codex_catalog() {
    let provider = match std::env::var("RUCHER_TEST_CODEX_COMMAND") {
        Ok(command) if !command.trim().is_empty() && !command.eq_ignore_ascii_case("auto") => {
            CodexProvider::new(command, vec!["app-server".to_owned()])
        }
        _ => CodexProvider::auto(),
    };
    assert!(provider.info().available, "{:?}", provider.info().detail);
    let dir = tempfile::TempDir::new().unwrap();
    let models = timeout(Duration::from_secs(45), provider.list_models(dir.path()))
        .await
        .expect("timeout catalogue Codex")
        .expect("catalogue Codex");
    assert_eq!(models[0].id, "codex-default");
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
        .find(|model| model.id != "codex-default" && !model.variants.is_empty())
        .expect("modèle Codex avec efforts");
    let mut session_params = params(None);
    session_params.cwd = dir.path().to_path_buf();
    session_params.model_id = selected.id.clone();
    session_params.model_variant = Some(selected.variants[0].id.clone());
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = provider
        .start_session(session_params, tx)
        .await
        .expect("session Codex avec modèle + reasoningEffort");
    assert!(session.resume_id().is_some());
    session.shutdown().await.unwrap();
}

#[tokio::test]
#[ignore = "lance réellement Codex app-server (chatgpt connecté requis)"]
async fn real_codex_simple_turn() {
    let provider = match std::env::var("RUCHER_TEST_CODEX_COMMAND") {
        Ok(command) if !command.trim().is_empty() && !command.eq_ignore_ascii_case("auto") => {
            CodexProvider::new(command, vec!["app-server".to_owned()])
        }
        _ => CodexProvider::auto(),
    };
    assert!(provider.info().available, "{:?}", provider.info().detail);
    let cwd = std::env::var("RUCHER_TEST_CODEX_CWD")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut session_params = params(None);
    session_params.cwd = cwd;
    let session = provider
        .start_session(session_params, tx)
        .await
        .expect("start_session codex réel");
    session
        .send_turn(TurnPrompt::text("Réponds uniquement par le mot OK."))
        .await
        .expect("send_turn");
    let mut events = Vec::new();
    let result = timeout(Duration::from_secs(180), async {
        while let Some(event) = rx.recv().await {
            eprintln!("codex event: {event:?}");
            match &event {
                ProviderEvent::PermissionRequested { id, .. } => {
                    session
                        .respond_permission(id, PermissionDecision::Deny)
                        .await
                        .expect("respond_permission");
                }
                ProviderEvent::TurnCompleted { .. }
                | ProviderEvent::TurnFailed { .. }
                | ProviderEvent::Exited { .. } => {
                    events.push(event);
                    break;
                }
                _ => events.push(event),
            }
        }
    })
    .await;
    let _ = session.shutdown().await;
    result.expect("timeout codex réel");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ProviderEvent::TurnCompleted { .. })),
        "aucun TurnCompleted : {events:?}"
    );
    let text: String = events
        .iter()
        .filter_map(|event| match event {
            ProviderEvent::TextDelta(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(text.to_uppercase().contains("OK"), "texte reçu: {text:?}");
}

#[tokio::test]
#[ignore = "lance réellement Codex avec exécution de commande locale"]
async fn real_codex_tool_command_on_machine() {
    let Ok(command) = std::env::var("RUCHER_TEST_CODEX_COMMAND") else {
        eprintln!("RUCHER_TEST_CODEX_COMMAND non défini : test ignoré");
        return;
    };
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(dir.path().join("notes.txt"), "fichier de test\n").unwrap();
    let provider = CodexProvider::new(command, vec!["app-server".to_owned()]);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut session_params = params(None);
    session_params.cwd = dir.path().to_path_buf();
    session_params.runtime_mode = RuntimeMode::FullAccess;
    let session = provider
        .start_session(session_params, tx)
        .await
        .expect("start_session codex réel");
    session
        .send_turn(TurnPrompt::text(
            "Dans le répertoire courant, crée le fichier codex_real_test.txt contenant exactement OK \
             (utilise une commande shell), puis réponds DONE.",
        ))
        .await
        .expect("send_turn");
    let mut approvals = 0usize;
    let mut tools = Vec::new();
    let result = timeout(Duration::from_secs(240), async {
        while let Some(event) = rx.recv().await {
            eprintln!("codex tool event: {event:?}");
            match &event {
                ProviderEvent::PermissionRequested { id, .. } => {
                    approvals += 1;
                    session
                        .respond_permission(id, PermissionDecision::AllowOnce)
                        .await
                        .expect("respond_permission");
                }
                ProviderEvent::ToolCallStarted { name, .. }
                | ProviderEvent::ToolCallFinished { id: name, .. } => tools.push(name.clone()),
                ProviderEvent::TurnCompleted { .. } | ProviderEvent::TurnFailed { .. } => {
                    break;
                }
                _ => {}
            }
        }
    })
    .await;
    let _ = session.shutdown().await;
    result.expect("timeout codex réel avec outil");
    let created = dir.path().join("codex_real_test.txt");
    eprintln!(
        "approvals={approvals}, tools={tools:?}, file_exists={}, content={:?}",
        created.exists(),
        std::fs::read_to_string(&created).ok()
    );
    assert!(
        created.exists(),
        "Codex n'a pas créé le fichier via commande"
    );
    assert_eq!(
        std::fs::read_to_string(&created).unwrap().trim(),
        "OK",
        "contenu inattendu"
    );
}

#[tokio::test]
async fn fixture_windows_sandbox_not_ready_fails_before_thread_start() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_request(&mut agent_lines).await;
        assert_eq!(init["method"], "initialize");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{}}),
        )
        .await;
        let readiness = read_request(&mut agent_lines).await;
        assert_eq!(readiness["method"], "windowsSandbox/readiness");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":readiness["id"],"result":{"status":"notConfigured"}}),
        )
        .await;
    });
    let (tx, _rx) = mpsc::unbounded_channel();
    let result =
        CodexSession::connect_inner(connection(client_stream), None, tx, &params(None), true).await;
    let err = match result {
        Ok(_) => panic!("sandbox non configuré doit échouer"),
        Err(err) => err.to_string(),
    };
    assert!(err.contains("notConfigured"), "message: {err}");
    assert!(err.contains("FullAccess"), "message: {err}");
    agent.await.unwrap();
}

#[tokio::test]
async fn fixture_windows_sandbox_ready_allows_auto_session() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_request(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{}}),
        )
        .await;
        let readiness = read_request(&mut agent_lines).await;
        assert_eq!(readiness["method"], "windowsSandbox/readiness");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":readiness["id"],"result":{"status":"ready"}}),
        )
        .await;
        let start = read_request(&mut agent_lines).await;
        assert_eq!(start["method"], "thread/start");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":start["id"],"result":{"thread":{"id":"thread-1"}}}),
        )
        .await;
    });
    let (tx, _rx) = mpsc::unbounded_channel();
    let session =
        CodexSession::connect_inner(connection(client_stream), None, tx, &params(None), true)
            .await
            .expect("sandbox prêt");
    session.shutdown().await.unwrap();
    agent.await.unwrap();
}

#[tokio::test]
async fn rollback_thread_lists_turns_and_reverts_before_requested_turn() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_request(&mut agent_lines).await;
        assert_eq!(init["method"], "initialize");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{}}),
        )
        .await;
        let list = read_request(&mut agent_lines).await;
        assert_eq!(list["method"], "thread/turns/list");
        assert_eq!(list["params"]["threadId"], "thread-1");
        assert_eq!(list["params"]["limit"], 2);
        assert_eq!(list["params"]["sortDirection"], "desc");
        write_json(
            &mut agent_out,
            &json!({
                "jsonrpc":"2.0","id":list["id"],"result":{
                    "data":[{"id":"turn-3"},{"id":"turn-2"},{"id":"turn-1"}],
                    "nextCursor": null
                }
            }),
        )
        .await;
        let revert = read_request(&mut agent_lines).await;
        assert_eq!(revert["method"], "thread/revert");
        assert_eq!(revert["params"]["threadId"], "thread-1");
        assert_eq!(revert["params"]["beforeTurnId"], "turn-2");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":revert["id"],"result":{}}),
        )
        .await;
    });
    let RpcConnection { client, .. } = connection(client_stream);
    rollback_thread(&client, "thread-1", 2).await.unwrap();
    agent.await.unwrap();
}

#[tokio::test]
async fn rollback_thread_ignores_unmaterialized_thread() {
    let (client_stream, mut agent_lines, mut agent_out) = split_duplex();
    let agent = tokio::spawn(async move {
        let init = read_request(&mut agent_lines).await;
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":init["id"],"result":{}}),
        )
        .await;
        let list = read_request(&mut agent_lines).await;
        assert_eq!(list["method"], "thread/turns/list");
        write_json(
            &mut agent_out,
            &json!({"jsonrpc":"2.0","id":list["id"],"error":{"code":-32600,"message":"thread x is not materialized yet"}}),
        )
        .await;
    });
    let RpcConnection { client, .. } = connection(client_stream);
    rollback_thread(&client, "thread-x", 1).await.unwrap();
    agent.await.unwrap();
}

#[test]
fn codex_provider_defaults_to_app_server_and_reports_unavailable() {
    let provider = CodexProvider::new("rucher-codex-inexistant-xyz", Vec::new());
    let (command, args) = provider.command_line();
    assert_eq!(command, "rucher-codex-inexistant-xyz");
    assert_eq!(args, ["app-server"]);
    let info = provider.info();
    assert_eq!(info.id, "codex");
    assert!(!info.available);
    assert!(info.capabilities.resume);
}

#[tokio::test(start_paused = true)]
async fn handshake_times_out_when_agent_never_answers() {
    let (client_stream, _agent_lines, _agent_out) = split_duplex();
    let (tx, _rx) = mpsc::unbounded_channel();
    let result = CodexSession::connect(connection(client_stream), None, tx, &params(None)).await;
    match result {
        Ok(_) => panic!("un agent muet ne doit pas aboutir"),
        Err(err) => {
            let message = err.to_string();
            assert!(message.contains("initialize"), "message: {message}");
            assert!(message.contains("timeout"), "message: {message}");
        }
    }
}
