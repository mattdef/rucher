use std::path::PathBuf;
use std::time::Duration;

use rucher_protocol::{PermissionDecision, RunId, RuntimeMode, ThreadId, Usage};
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
        model_id: "codex-default".to_owned(),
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
        assert_eq!(start["params"]["model"], "codex-default");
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
    session.send_turn("Salut".to_owned()).await.unwrap();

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
    session.send_turn("Long".to_owned()).await.unwrap();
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
    session.send_turn("Salut".to_owned()).await.unwrap();
    assert_eq!(
        next_event(&mut rx).await,
        ProviderEvent::TurnFailed {
            message: "boom".to_owned(),
        }
    );
    session.shutdown().await.unwrap();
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
