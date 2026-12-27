use std::io::{BufRead, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};

/// Petit binaire d'aide pour les tests de supervision cross-platform.
///
/// Modes :
/// - `sleep <ms>` : dort puis sort.
/// - `spawn-child <ms>` : imprime `ready`, attend une ligne sur stdin, lance un
///   petit-enfant `sleep <ms>` qui hérite de stdout, imprime `grandchild <pid>`,
///   puis dort.
/// - `stderr <count>` : écrit `count` lignes sur stderr (dont une très longue) puis sort.
/// - `acp` : serveur ACP minimal (JSON-RPC délimité par lignes sur stdio) pour
///   tester `AcpProvider` avec un vrai processus enfant.
fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("sleep") => {
            let ms = parse_ms(&args, 2);
            std::thread::sleep(Duration::from_millis(ms));
        }
        Some("spawn-child") => {
            let ms = parse_ms(&args, 2);
            println!("ready");
            let _ = std::io::stdout().flush();
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            let exe = std::env::current_exe().expect("current exe");
            let mut child = Command::new(exe)
                .arg("sleep")
                .arg(ms.to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit())
                .spawn()
                .expect("spawn grandchild");
            println!("grandchild {}", child.id());
            let _ = std::io::stdout().flush();
            let _ = child.wait();
        }
        Some("stderr") => {
            let count = args
                .get(2)
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(3);
            for index in 0..count {
                if index == 0 {
                    let long = "x".repeat(2000);
                    eprintln!("ligne-longue-{long}");
                } else {
                    eprintln!("ligne-{index}");
                }
            }
        }
        Some("acp") => run_acp_fixture(),
        _ => {
            eprintln!("usage: rucher-supervise-helper <sleep|spawn-child|stderr|acp> [arg]");
            std::process::exit(2);
        }
    }
}

/// Serveur ACP minimal : répond au handshake, ouvre une session, émet `OK`
/// avec un `usage` au prompt, et sort après `session/close`.
fn run_acp_fixture() {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut session_id = String::from("helper-session");
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            continue;
        };
        // Notification (sans `id`) : rien à répondre.
        let Some(id) = message.get("id").cloned() else {
            continue;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        if method == "session/close" {
            let response = json!({"jsonrpc": "2.0", "id": id, "result": {}});
            let _ = writeln!(stdout, "{response}");
            let _ = stdout.flush();
            break;
        }
        let result = match method {
            "initialize" => json!({
                "protocolVersion": 1,
                "agentCapabilities": {
                    "loadSession": true,
                    "sessionCapabilities": {"resume": {}, "close": {}}
                },
                "authMethods": []
            }),
            "session/new" => {
                session_id = "helper-session".to_owned();
                json!({ "sessionId": session_id })
            }
            "session/resume" | "session/load" => {
                if let Some(id) = params.get("sessionId").and_then(Value::as_str) {
                    session_id = id.to_owned();
                }
                json!({})
            }
            "session/set_config_option" => json!({ "configOptions": [] }),
            "session/prompt" => {
                let id = params
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or(&session_id)
                    .to_owned();
                let update = json!({
                    "jsonrpc": "2.0",
                    "method": "session/update",
                    "params": {
                        "sessionId": id,
                        "update": {
                            "sessionUpdate": "agent_message_chunk",
                            "content": {"type": "text", "text": "OK"}
                        }
                    }
                });
                let _ = writeln!(stdout, "{update}");
                let _ = stdout.flush();
                json!({
                    "stopReason": "end_turn",
                    "usage": {"inputTokens": 3, "outputTokens": 1}
                })
            }
            _ => json!({}),
        };
        let response = json!({"jsonrpc": "2.0", "id": id, "result": result});
        if writeln!(stdout, "{response}").is_err() {
            break;
        }
        let _ = stdout.flush();
    }
}

fn parse_ms(args: &[String], index: usize) -> u64 {
    args.get(index)
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(30_000)
}
