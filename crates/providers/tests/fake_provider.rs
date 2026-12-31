use std::time::Duration;

use rucher_protocol::{PermissionDecision, RunId, RuntimeMode, ThreadId, Usage};
use rucher_providers::{
    FakeProvider, FakeScenario, FakeStep, FakeTurn, Provider, ProviderConfig, ProviderError,
    ProviderEvent, ProviderRegistry, ProvidersConfig, StartSessionParams, TurnPrompt,
};
use tokio::sync::mpsc;

fn params() -> StartSessionParams {
    StartSessionParams {
        thread_id: ThreadId::new(),
        run_id: RunId::new(),
        cwd: std::env::temp_dir(),
        model_id: "fake-fast".to_owned(),
        model_variant: None,
        runtime_mode: RuntimeMode::Auto,
        resume_id: None,
    }
}

async fn next_event(rx: &mut mpsc::UnboundedReceiver<ProviderEvent>) -> ProviderEvent {
    tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("timeout en attente d'événement provider")
        .expect("canal provider fermé")
}

async fn collect_turn(rx: &mut mpsc::UnboundedReceiver<ProviderEvent>) -> Vec<ProviderEvent> {
    let mut events = Vec::new();
    loop {
        let event = next_event(rx).await;
        let terminal = matches!(
            event,
            ProviderEvent::TurnCompleted { .. }
                | ProviderEvent::TurnFailed { .. }
                | ProviderEvent::Exited { .. }
        );
        events.push(event);
        if terminal {
            return events;
        }
    }
}

fn text(text: &str) -> FakeStep {
    FakeStep::TextDelta {
        text: text.to_owned(),
        delay_ms: 0,
    }
}

#[tokio::test]
async fn json_scenario_streams_thinking_text_tools_and_usage() {
    let source = r#"{
        "turns": [{
            "steps": [
                {"type": "thinkingDelta", "text": "je réfléchis"},
                {"type": "textDelta", "text": "Bonjour "},
                {"type": "toolCallStarted", "id": "t1", "name": "read", "summary": "README.md"},
                {"type": "toolCallFinished", "id": "t1", "ok": true, "summary": "lu"},
                {"type": "textDelta", "text": "le monde"},
                {"type": "complete", "usage": {"inputTokens": 10, "outputTokens": 4}}
            ]
        }]
    }"#;
    let provider = FakeProvider::from_json_str(source).unwrap();
    let info = provider.info();
    assert_eq!(info.id, "fake");
    assert!(info.available);
    assert!(info.capabilities.resume);
    assert!(info.capabilities.conversation_rollback);
    assert!(
        info.capabilities
            .models
            .iter()
            .any(|model| model.id == "fake-fast")
    );
    assert_eq!(provider.remaining_scripted_turns(), 1);

    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = provider.start_session(params(), tx).await.unwrap();
    session.send_turn(TurnPrompt::text("Salut")).await.unwrap();
    let events = collect_turn(&mut rx).await;
    assert_eq!(provider.remaining_scripted_turns(), 0);
    assert_eq!(
        events,
        vec![
            ProviderEvent::ThinkingDelta("je réfléchis".to_owned()),
            ProviderEvent::TextDelta("Bonjour ".to_owned()),
            ProviderEvent::ToolCallStarted {
                id: "t1".to_owned(),
                name: "read".to_owned(),
                summary: "README.md".to_owned(),
            },
            ProviderEvent::ToolCallFinished {
                id: "t1".to_owned(),
                ok: true,
                summary: "lu".to_owned(),
            },
            ProviderEvent::TextDelta("le monde".to_owned()),
            ProviderEvent::TurnCompleted {
                usage: Some(Usage {
                    input_tokens: 10,
                    output_tokens: 4,
                }),
            },
        ]
    );
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn toml_scenario_works_and_echo_fallback_is_used_after_exhaustion() {
    let source = r#"
[[turns]]
[[turns.steps]]
type = "textDelta"
text = "Un"
[[turns.steps]]
type = "textDelta"
text = " deux"
[[turns.steps]]
type = "complete"
"#;
    let scenario = FakeScenario::from_toml_str(source).unwrap();
    assert_eq!(scenario.turns.len(), 1);
    let provider = FakeProvider::new(scenario);

    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = provider.start_session(params(), tx).await.unwrap();
    session
        .send_turn(TurnPrompt::text("Premier"))
        .await
        .unwrap();
    assert_eq!(
        collect_turn(&mut rx).await,
        vec![
            ProviderEvent::TextDelta("Un".to_owned()),
            ProviderEvent::TextDelta(" deux".to_owned()),
            ProviderEvent::TurnCompleted { usage: None },
        ]
    );
    session.shutdown().await.unwrap();

    // Le scénario est épuisé : le provider répond par défaut.
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = provider.start_session(params(), tx).await.unwrap();
    session.send_turn(TurnPrompt::text("Salut")).await.unwrap();
    assert_eq!(
        collect_turn(&mut rx).await,
        vec![
            ProviderEvent::TextDelta("Fake response: Salut".to_owned()),
            ProviderEvent::TurnCompleted { usage: None },
        ]
    );
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn permission_request_pauses_until_valid_response_and_deny_fails_turn() {
    let provider = FakeProvider::new(FakeScenario {
        turns: vec![
            FakeTurn {
                steps: vec![
                    FakeStep::PermissionRequest {
                        id: "p-1".to_owned(),
                        tool: "shell".to_owned(),
                        detail: "cargo test".to_owned(),
                        delay_ms: 0,
                    },
                    text("ok"),
                    FakeStep::Complete {
                        usage: None,
                        delay_ms: 0,
                    },
                ],
            },
            FakeTurn {
                steps: vec![
                    FakeStep::PermissionRequest {
                        id: "p-2".to_owned(),
                        tool: "shell".to_owned(),
                        detail: "rm -rf".to_owned(),
                        delay_ms: 0,
                    },
                    text("jamais"),
                    FakeStep::Complete {
                        usage: None,
                        delay_ms: 0,
                    },
                ],
            },
        ],
    });

    // Tour 1 : identifiant inconnu refusé, puis autorisation.
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = provider.start_session(params(), tx).await.unwrap();
    session.send_turn(TurnPrompt::text("Lance")).await.unwrap();
    assert_eq!(
        next_event(&mut rx).await,
        ProviderEvent::PermissionRequested {
            id: "p-1".to_owned(),
            tool: "shell".to_owned(),
            detail: "cargo test".to_owned(),
        }
    );
    assert_eq!(
        session
            .respond_permission("inconnu", PermissionDecision::AllowOnce)
            .await,
        Err(ProviderError::UnknownPermission("inconnu".to_owned()))
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(50), rx.recv())
            .await
            .is_err(),
        "le tour doit rester en attente tant que la permission n'est pas résolue"
    );
    session
        .respond_permission("p-1", PermissionDecision::AllowSession)
        .await
        .unwrap();
    assert_eq!(
        collect_turn(&mut rx).await,
        vec![
            ProviderEvent::TextDelta("ok".to_owned()),
            ProviderEvent::TurnCompleted { usage: None },
        ]
    );
    session.shutdown().await.unwrap();

    // Tour 2 : refus → échec du tour.
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = provider.start_session(params(), tx).await.unwrap();
    session.send_turn(TurnPrompt::text("Danger")).await.unwrap();
    assert_eq!(
        next_event(&mut rx).await,
        ProviderEvent::PermissionRequested {
            id: "p-2".to_owned(),
            tool: "shell".to_owned(),
            detail: "rm -rf".to_owned(),
        }
    );
    session
        .respond_permission("p-2", PermissionDecision::Deny)
        .await
        .unwrap();
    assert_eq!(
        collect_turn(&mut rx).await,
        vec![ProviderEvent::TurnFailed {
            message: "permission denied by user".to_owned(),
        }]
    );
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn error_exit_cancel_and_closed_session_behaviours() {
    let provider = FakeProvider::new(FakeScenario {
        turns: vec![
            FakeTurn {
                steps: vec![FakeStep::Error {
                    message: "boom".to_owned(),
                    delay_ms: 0,
                }],
            },
            FakeTurn {
                steps: vec![FakeStep::Exit {
                    code: Some(3),
                    delay_ms: 0,
                }],
            },
            FakeTurn {
                steps: vec![
                    text("début"),
                    FakeStep::TextDelta {
                        text: "tard".to_owned(),
                        delay_ms: 5_000,
                    },
                    FakeStep::Complete {
                        usage: None,
                        delay_ms: 0,
                    },
                ],
            },
        ],
    });

    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = provider.start_session(params(), tx).await.unwrap();
    session.send_turn(TurnPrompt::text("1")).await.unwrap();
    assert_eq!(
        collect_turn(&mut rx).await,
        vec![ProviderEvent::TurnFailed {
            message: "boom".to_owned(),
        }]
    );
    session.shutdown().await.unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = provider.start_session(params(), tx).await.unwrap();
    session.send_turn(TurnPrompt::text("2")).await.unwrap();
    assert_eq!(
        collect_turn(&mut rx).await,
        vec![ProviderEvent::Exited { code: Some(3) }]
    );
    session.shutdown().await.unwrap();

    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = provider.start_session(params(), tx).await.unwrap();
    session.send_turn(TurnPrompt::text("3")).await.unwrap();
    assert_eq!(
        next_event(&mut rx).await,
        ProviderEvent::TextDelta("début".to_owned())
    );
    session.cancel().await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), rx.recv())
            .await
            .is_err(),
        "plus aucun événement après cancel"
    );
    session.shutdown().await.unwrap();
    assert_eq!(
        session.send_turn(TurnPrompt::text("après")).await,
        Err(ProviderError::SessionClosed)
    );
}

#[tokio::test]
async fn scenario_file_and_provider_registry_from_config() {
    let dir = tempfile::TempDir::new().unwrap();
    let scenario_path = dir.path().join("scenario.json");
    std::fs::write(
        &scenario_path,
        r#"{"turns":[{"steps":[{"type":"textDelta","text":"depuis fichier"},{"type":"complete"}]}]}"#,
    )
    .unwrap();

    let toml_source = format!(
        "[providers.fake]\nenabled = true\nscenario = '{}'\n",
        scenario_path.display()
    );
    let config = ProvidersConfig::from_toml_str(&toml_source).unwrap();
    assert_eq!(
        config.providers.get("fake"),
        Some(&ProviderConfig {
            enabled: Some(true),
            command: None,
            args: Vec::new(),
            scenario: Some(scenario_path.display().to_string()),
        })
    );

    let registry = ProviderRegistry::from_config(&config).unwrap();
    let list = registry.list();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, "fake");
    assert!(list[0].available);
    assert!(registry.get("fake").is_some());
    assert!(registry.get("inconnu").is_none());

    let provider = registry.get("fake").unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = provider.start_session(params(), tx).await.unwrap();
    session.send_turn(TurnPrompt::text("x")).await.unwrap();
    assert_eq!(
        collect_turn(&mut rx).await,
        vec![
            ProviderEvent::TextDelta("depuis fichier".to_owned()),
            ProviderEvent::TurnCompleted { usage: None },
        ]
    );
    session.shutdown().await.unwrap();

    // Scénario introuvable → erreur explicite.
    let missing = ProvidersConfig {
        providers: [(
            "fake".to_owned(),
            ProviderConfig {
                enabled: Some(true),
                scenario: Some(dir.path().join("absent.json").display().to_string()),
                ..ProviderConfig::default()
            },
        )]
        .into_iter()
        .collect(),
    };
    assert!(matches!(
        ProviderRegistry::from_config(&missing),
        Err(ProviderError::ScenarioIo(_))
    ));

    // Scénario invalide → erreur de parsing.
    let invalid_path = dir.path().join("invalid.json");
    std::fs::write(&invalid_path, "{not json").unwrap();
    let invalid = ProvidersConfig {
        providers: [(
            "fake".to_owned(),
            ProviderConfig {
                enabled: Some(true),
                scenario: Some(invalid_path.display().to_string()),
                ..ProviderConfig::default()
            },
        )]
        .into_iter()
        .collect(),
    };
    assert!(matches!(
        ProviderRegistry::from_config(&invalid),
        Err(ProviderError::InvalidScenario(_))
    ));
}

#[test]
fn registry_from_config_registers_vibe_with_explicit_binary() {
    use std::collections::BTreeMap;

    let dir = tempfile::TempDir::new().unwrap();
    let exe = dir.path().join("vibe-acp.exe");
    std::fs::write(&exe, b"stub").unwrap();
    let config = ProvidersConfig {
        providers: BTreeMap::from([(
            "vibe".to_owned(),
            ProviderConfig {
                enabled: Some(true),
                command: Some(exe.to_string_lossy().into_owned()),
                args: Vec::new(),
                scenario: None,
            },
        )]),
    };
    let registry = ProviderRegistry::from_config(&config).unwrap();
    let infos = registry.list();
    assert_eq!(infos.len(), 1);
    assert_eq!(infos[0].id, "vibe");
    assert_eq!(infos[0].name, "Mistral Vibe");
    assert!(infos[0].available);
    assert!(infos[0].capabilities.resume);
    assert!(infos[0].capabilities.subagents);
    assert_eq!(infos[0].capabilities.models[0].id, "vibe-default");
    let provider = registry.get("vibe").unwrap();
    assert_eq!(provider.info().id, "vibe");
}

#[test]
fn registry_from_config_registers_opencode_with_explicit_binary() {
    use std::collections::BTreeMap;

    let dir = tempfile::TempDir::new().unwrap();
    let exe = dir.path().join("opencode.exe");
    std::fs::write(&exe, b"stub").unwrap();
    let config = ProvidersConfig {
        providers: BTreeMap::from([(
            "opencode".to_owned(),
            ProviderConfig {
                enabled: Some(true),
                command: Some(exe.to_string_lossy().into_owned()),
                args: Vec::new(),
                scenario: None,
            },
        )]),
    };
    let registry = ProviderRegistry::from_config(&config).unwrap();
    let infos = registry.list();
    assert_eq!(infos.len(), 1);
    assert_eq!(infos[0].id, "opencode");
    assert_eq!(infos[0].name, "OpenCode");
    assert!(infos[0].available);
    assert!(infos[0].capabilities.resume);
    assert_eq!(infos[0].capabilities.models[0].id, "opencode-default");
    assert_eq!(registry.get("opencode").unwrap().info().id, "opencode");
}

#[test]
fn registry_from_config_registers_antigravity_with_explicit_binary() {
    use std::collections::BTreeMap;

    let dir = tempfile::TempDir::new().unwrap();
    let exe = dir
        .path()
        .join(if cfg!(windows) { "agy.exe" } else { "agy" });
    std::fs::write(&exe, b"stub").unwrap();
    let config = ProvidersConfig {
        providers: BTreeMap::from([(
            "antigravity".to_owned(),
            ProviderConfig {
                enabled: Some(true),
                command: Some(exe.to_string_lossy().into_owned()),
                args: Vec::new(),
                scenario: None,
            },
        )]),
    };
    let registry = ProviderRegistry::from_config(&config).unwrap();
    let infos = registry.list();
    assert_eq!(infos.len(), 1);
    assert_eq!(infos[0].id, "antigravity");
    assert_eq!(infos[0].name, "Google Antigravity");
    assert!(infos[0].available);
    assert_eq!(infos[0].detail.as_deref(), Some("source: config"));
    assert!(infos[0].capabilities.resume);
    assert!(!infos[0].capabilities.conversation_rollback);
    assert_eq!(
        infos[0].capabilities.permission_modes,
        vec![
            RuntimeMode::ReadOnly,
            RuntimeMode::AutoAcceptEdits,
            RuntimeMode::Auto
        ]
    );
    assert_eq!(infos[0].capabilities.models[0].id, "antigravity-default");
    let provider = registry.get("antigravity").unwrap();
    assert_eq!(provider.info().id, "antigravity");

    // `--dangerously-skip-permissions` explicite expose FullAccess.
    let bypass = ProvidersConfig {
        providers: BTreeMap::from([(
            "antigravity".to_owned(),
            ProviderConfig {
                enabled: Some(true),
                command: Some(exe.to_string_lossy().into_owned()),
                args: vec![
                    "acp".to_owned(),
                    "--dangerously-skip-permissions".to_owned(),
                ],
                scenario: None,
            },
        )]),
    };
    let bypass_registry = ProviderRegistry::from_config(&bypass).unwrap();
    assert_eq!(
        bypass_registry.list()[0].capabilities.permission_modes,
        vec![
            RuntimeMode::ReadOnly,
            RuntimeMode::AutoAcceptEdits,
            RuntimeMode::Auto,
            RuntimeMode::FullAccess
        ]
    );

    // Désactivé explicitement : absent du registre.
    let disabled = ProvidersConfig {
        providers: BTreeMap::from([(
            "antigravity".to_owned(),
            ProviderConfig {
                enabled: Some(false),
                ..ProviderConfig::default()
            },
        )]),
    };
    assert!(ProviderRegistry::from_config(&disabled).unwrap().is_empty());
}

#[test]
fn registry_from_config_registers_claude_with_explicit_binary() {
    use std::collections::BTreeMap;

    let dir = tempfile::TempDir::new().unwrap();
    let exe = dir.path().join(if cfg!(windows) {
        "claude-agent-acp.exe"
    } else {
        "claude-agent-acp"
    });
    std::fs::write(&exe, b"stub").unwrap();
    let config = ProvidersConfig {
        providers: BTreeMap::from([(
            "claude".to_owned(),
            ProviderConfig {
                enabled: Some(true),
                command: Some(exe.to_string_lossy().into_owned()),
                args: Vec::new(),
                scenario: None,
            },
        )]),
    };
    let registry = ProviderRegistry::from_config(&config).unwrap();
    let infos = registry.list();
    assert_eq!(infos.len(), 1);
    assert_eq!(infos[0].id, "claude");
    assert_eq!(infos[0].name, "Claude CLI");
    assert!(infos[0].available);
    assert_eq!(infos[0].detail.as_deref(), Some("source: config"));
    assert!(infos[0].capabilities.resume);
    assert!(infos[0].capabilities.subagents);
    assert!(!infos[0].capabilities.conversation_rollback);
    assert_eq!(
        infos[0].capabilities.permission_modes,
        vec![
            RuntimeMode::ReadOnly,
            RuntimeMode::AutoAcceptEdits,
            RuntimeMode::Auto
        ]
    );
    assert_eq!(infos[0].capabilities.models[0].id, "claude-default");
    let provider = registry.get("claude").unwrap();
    assert_eq!(provider.info().id, "claude");

    // `--dangerously-skip-permissions` explicite expose FullAccess.
    let bypass = ProvidersConfig {
        providers: BTreeMap::from([(
            "claude".to_owned(),
            ProviderConfig {
                enabled: Some(true),
                command: Some(exe.to_string_lossy().into_owned()),
                args: vec!["--dangerously-skip-permissions".to_owned()],
                scenario: None,
            },
        )]),
    };
    let bypass_registry = ProviderRegistry::from_config(&bypass).unwrap();
    assert_eq!(
        bypass_registry.list()[0].capabilities.permission_modes,
        vec![
            RuntimeMode::ReadOnly,
            RuntimeMode::AutoAcceptEdits,
            RuntimeMode::Auto,
            RuntimeMode::FullAccess
        ]
    );

    // Désactivé explicitement : absent du registre.
    let disabled = ProvidersConfig {
        providers: BTreeMap::from([(
            "claude".to_owned(),
            ProviderConfig {
                enabled: Some(false),
                ..ProviderConfig::default()
            },
        )]),
    };
    assert!(ProviderRegistry::from_config(&disabled).unwrap().is_empty());
}

#[test]
fn registry_from_config_registers_deepseek_with_explicit_binary() {
    use std::collections::BTreeMap;

    let dir = tempfile::TempDir::new().unwrap();
    let exe = dir
        .path()
        .join(if cfg!(windows) { "dsh.exe" } else { "dsh" });
    std::fs::write(&exe, b"stub").unwrap();
    let config = ProvidersConfig {
        providers: BTreeMap::from([(
            "deepseek".to_owned(),
            ProviderConfig {
                enabled: Some(true),
                command: Some(exe.to_string_lossy().into_owned()),
                args: Vec::new(),
                scenario: None,
            },
        )]),
    };
    let registry = ProviderRegistry::from_config(&config).unwrap();
    let infos = registry.list();
    assert_eq!(infos.len(), 1);
    assert_eq!(infos[0].id, "deepseek");
    assert_eq!(infos[0].name, "DeepSeek Harness");
    assert!(infos[0].available);
    assert_eq!(infos[0].detail.as_deref(), Some("source: config"));
    assert!(infos[0].capabilities.resume);
    assert!(!infos[0].capabilities.subagents);
    assert!(!infos[0].capabilities.conversation_rollback);
    assert_eq!(
        infos[0].capabilities.permission_modes,
        vec![RuntimeMode::Auto],
        "pas de modes ACP chez DSH : seul Auto est exposé"
    );
    assert_eq!(infos[0].capabilities.models[0].id, "deepseek-default");
    let provider = registry.get("deepseek").unwrap();
    assert_eq!(provider.info().id, "deepseek");

    // Désactivé explicitement : absent du registre.
    let disabled = ProvidersConfig {
        providers: BTreeMap::from([(
            "deepseek".to_owned(),
            ProviderConfig {
                enabled: Some(false),
                ..ProviderConfig::default()
            },
        )]),
    };
    assert!(ProviderRegistry::from_config(&disabled).unwrap().is_empty());
}

#[test]
fn registry_from_config_registers_grok_with_explicit_binary() {
    use std::collections::BTreeMap;

    let dir = tempfile::TempDir::new().unwrap();
    let exe = dir
        .path()
        .join(if cfg!(windows) { "grok.exe" } else { "grok" });
    std::fs::write(&exe, b"stub").unwrap();
    let config = ProvidersConfig {
        providers: BTreeMap::from([(
            "grok".to_owned(),
            ProviderConfig {
                enabled: Some(true),
                command: Some(exe.to_string_lossy().into_owned()),
                args: Vec::new(),
                scenario: None,
            },
        )]),
    };
    let registry = ProviderRegistry::from_config(&config).unwrap();
    let infos = registry.list();
    assert_eq!(infos.len(), 1);
    assert_eq!(infos[0].id, "grok");
    assert_eq!(infos[0].name, "Grok Build");
    assert!(infos[0].available);
    assert_eq!(infos[0].detail.as_deref(), Some("source: config"));
    assert!(infos[0].capabilities.resume);
    assert!(!infos[0].capabilities.subagents);
    assert!(!infos[0].capabilities.conversation_rollback);
    assert_eq!(
        infos[0].capabilities.permission_modes,
        vec![
            RuntimeMode::ReadOnly,
            RuntimeMode::AutoAcceptEdits,
            RuntimeMode::Auto
        ]
    );
    assert_eq!(infos[0].capabilities.models[0].id, "grok-default");

    // Opt-in FullAccess explicite via les args.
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
        let bypass = ProvidersConfig {
            providers: BTreeMap::from([(
                "grok".to_owned(),
                ProviderConfig {
                    enabled: Some(true),
                    command: Some(exe.to_string_lossy().into_owned()),
                    args,
                    scenario: None,
                },
            )]),
        };
        let bypass_registry = ProviderRegistry::from_config(&bypass).unwrap();
        assert_eq!(
            bypass_registry.list()[0].capabilities.permission_modes,
            vec![
                RuntimeMode::ReadOnly,
                RuntimeMode::AutoAcceptEdits,
                RuntimeMode::Auto,
                RuntimeMode::FullAccess
            ]
        );
    }

    // Désactivé explicitement : absent du registre.
    let disabled = ProvidersConfig {
        providers: BTreeMap::from([(
            "grok".to_owned(),
            ProviderConfig {
                enabled: Some(false),
                ..ProviderConfig::default()
            },
        )]),
    };
    assert!(ProviderRegistry::from_config(&disabled).unwrap().is_empty());
}

#[test]
fn registry_from_config_registers_kimi_with_explicit_binary() {
    use std::collections::BTreeMap;

    let dir = tempfile::TempDir::new().unwrap();
    let exe = dir
        .path()
        .join(if cfg!(windows) { "kimi.exe" } else { "kimi" });
    std::fs::write(&exe, b"stub").unwrap();
    let config = ProvidersConfig {
        providers: BTreeMap::from([(
            "kimi".to_owned(),
            ProviderConfig {
                enabled: Some(true),
                command: Some(exe.to_string_lossy().into_owned()),
                args: Vec::new(),
                scenario: None,
            },
        )]),
    };
    let registry = ProviderRegistry::from_config(&config).unwrap();
    let infos = registry.list();
    assert_eq!(infos.len(), 1);
    assert_eq!(infos[0].id, "kimi");
    assert_eq!(infos[0].name, "Kimi Code");
    assert!(infos[0].available);
    assert_eq!(infos[0].detail.as_deref(), Some("source: config"));
    assert!(infos[0].capabilities.resume);
    assert!(!infos[0].capabilities.subagents);
    assert!(!infos[0].capabilities.conversation_rollback);
    assert_eq!(
        infos[0].capabilities.permission_modes,
        vec![
            RuntimeMode::ReadOnly,
            RuntimeMode::AutoAcceptEdits,
            RuntimeMode::Auto,
            RuntimeMode::FullAccess
        ]
    );
    assert_eq!(infos[0].capabilities.models[0].id, "kimi-default");
    assert_eq!(registry.get("kimi").unwrap().info().id, "kimi");

    // Désactivé explicitement : absent du registre.
    let disabled = ProvidersConfig {
        providers: BTreeMap::from([(
            "kimi".to_owned(),
            ProviderConfig {
                enabled: Some(false),
                ..ProviderConfig::default()
            },
        )]),
    };
    assert!(ProviderRegistry::from_config(&disabled).unwrap().is_empty());
}

#[test]
fn registry_from_config_registers_muse_with_explicit_binary() {
    use std::collections::BTreeMap;

    let dir = tempfile::TempDir::new().unwrap();
    let exe = dir
        .path()
        .join(if cfg!(windows) { "muse.exe" } else { "muse" });
    std::fs::write(&exe, b"stub").unwrap();
    let config = ProvidersConfig {
        providers: BTreeMap::from([(
            "muse".to_owned(),
            ProviderConfig {
                enabled: Some(true),
                command: Some(exe.to_string_lossy().into_owned()),
                args: Vec::new(),
                scenario: None,
            },
        )]),
    };
    let registry = ProviderRegistry::from_config(&config).unwrap();
    let infos = registry.list();
    assert_eq!(infos.len(), 1);
    assert_eq!(infos[0].id, "muse");
    assert_eq!(infos[0].name, "Muse Code");
    assert!(infos[0].available);
    assert_eq!(infos[0].detail.as_deref(), Some("source: config"));
    assert!(infos[0].capabilities.resume);
    assert!(!infos[0].capabilities.subagents);
    assert!(!infos[0].capabilities.conversation_rollback);
    assert_eq!(
        infos[0].capabilities.permission_modes,
        vec![RuntimeMode::Auto, RuntimeMode::FullAccess],
        "Muse n'expose ni ReadOnly ni AutoAcceptEdits"
    );
    assert_eq!(infos[0].capabilities.models[0].id, "muse-default");
    assert_eq!(registry.get("muse").unwrap().info().id, "muse");

    let disabled = ProvidersConfig {
        providers: BTreeMap::from([(
            "muse".to_owned(),
            ProviderConfig {
                enabled: Some(false),
                ..ProviderConfig::default()
            },
        )]),
    };
    assert!(ProviderRegistry::from_config(&disabled).unwrap().is_empty());
}

#[test]
fn registry_from_config_registers_copilot_with_explicit_binary() {
    use std::collections::BTreeMap;

    let dir = tempfile::TempDir::new().unwrap();
    let exe = dir.path().join(if cfg!(windows) {
        "copilot.exe"
    } else {
        "copilot"
    });
    std::fs::write(&exe, b"stub").unwrap();
    let config = ProvidersConfig {
        providers: BTreeMap::from([(
            "copilot".to_owned(),
            ProviderConfig {
                enabled: Some(true),
                command: Some(exe.to_string_lossy().into_owned()),
                args: Vec::new(),
                scenario: None,
            },
        )]),
    };
    let registry = ProviderRegistry::from_config(&config).unwrap();
    let infos = registry.list();
    assert_eq!(infos.len(), 1);
    assert_eq!(infos[0].id, "copilot");
    assert_eq!(infos[0].name, "GitHub Copilot");
    assert!(infos[0].available);
    assert_eq!(infos[0].detail.as_deref(), Some("source: config"));
    assert!(infos[0].capabilities.resume);
    assert!(!infos[0].capabilities.subagents);
    assert!(!infos[0].capabilities.conversation_rollback);
    assert_eq!(
        infos[0].capabilities.permission_modes,
        vec![
            RuntimeMode::ReadOnly,
            RuntimeMode::Auto,
            RuntimeMode::FullAccess
        ],
        "Copilot n'expose pas AutoAcceptEdits"
    );
    assert_eq!(infos[0].capabilities.models[0].id, "copilot-default");
    assert_eq!(registry.get("copilot").unwrap().info().id, "copilot");

    let disabled = ProvidersConfig {
        providers: BTreeMap::from([(
            "copilot".to_owned(),
            ProviderConfig {
                enabled: Some(false),
                ..ProviderConfig::default()
            },
        )]),
    };
    assert!(ProviderRegistry::from_config(&disabled).unwrap().is_empty());
}

#[test]
fn registry_from_config_registers_zcode_with_explicit_binary() {
    use std::collections::BTreeMap;

    let dir = tempfile::TempDir::new().unwrap();
    let exe = dir.path().join(if cfg!(windows) {
        "zcode-acp-server.cmd"
    } else {
        "zcode-acp-server"
    });
    std::fs::write(&exe, b"stub").unwrap();
    let config = ProvidersConfig {
        providers: BTreeMap::from([(
            "zcode".to_owned(),
            ProviderConfig {
                enabled: Some(true),
                command: Some(exe.to_string_lossy().into_owned()),
                args: Vec::new(),
                scenario: None,
            },
        )]),
    };
    let registry = ProviderRegistry::from_config(&config).unwrap();
    let infos = registry.list();
    assert_eq!(infos.len(), 1);
    assert_eq!(infos[0].id, "zcode");
    assert_eq!(infos[0].name, "Z.ai ZCode");
    assert!(infos[0].available);
    assert_eq!(infos[0].detail.as_deref(), Some("source: config"));
    assert!(infos[0].capabilities.resume);
    assert!(!infos[0].capabilities.subagents);
    assert!(!infos[0].capabilities.conversation_rollback);
    assert_eq!(
        infos[0].capabilities.permission_modes,
        vec![
            RuntimeMode::ReadOnly,
            RuntimeMode::AutoAcceptEdits,
            RuntimeMode::Auto,
            RuntimeMode::FullAccess
        ]
    );
    assert_eq!(infos[0].capabilities.models[0].id, "zcode-default");
    assert_eq!(registry.get("zcode").unwrap().info().id, "zcode");

    // Args explicites transmis tels quels (alternative zcode-acp server).
    let explicit = ProvidersConfig {
        providers: BTreeMap::from([(
            "zcode".to_owned(),
            ProviderConfig {
                enabled: Some(true),
                command: Some("zcode-acp".to_owned()),
                args: vec!["server".to_owned()],
                scenario: None,
            },
        )]),
    };
    let explicit_registry = ProviderRegistry::from_config(&explicit).unwrap();
    assert_eq!(explicit_registry.list()[0].id, "zcode");
    assert!(!explicit_registry.list()[0].available);

    let disabled = ProvidersConfig {
        providers: BTreeMap::from([(
            "zcode".to_owned(),
            ProviderConfig {
                enabled: Some(false),
                ..ProviderConfig::default()
            },
        )]),
    };
    assert!(ProviderRegistry::from_config(&disabled).unwrap().is_empty());
}

#[test]
fn registry_from_config_registers_acp_and_codex() {
    use std::collections::BTreeMap;

    let config = ProvidersConfig {
        providers: BTreeMap::from([
            (
                "acp".to_owned(),
                ProviderConfig {
                    command: Some("rucher-acp-binaire-inexistant-xyz".to_owned()),
                    args: vec!["--acp".to_owned()],
                    ..ProviderConfig::default()
                },
            ),
            (
                "codex".to_owned(),
                ProviderConfig {
                    enabled: Some(true),
                    command: Some("rucher-codex-inexistant-xyz".to_owned()),
                    ..ProviderConfig::default()
                },
            ),
        ]),
    };
    let registry = ProviderRegistry::from_config(&config).unwrap();
    let list = registry.list();
    let ids: Vec<&str> = list.iter().map(|info| info.id.as_str()).collect();
    assert_eq!(ids, vec!["acp", "codex"]);
    assert!(list.iter().all(|info| !info.available));
    assert!(registry.get("acp").is_some());
    assert!(registry.get("codex").is_some());
}

#[test]
fn registry_with_fake_lists_capabilities() {
    let registry = ProviderRegistry::with_fake_echo();
    let infos = registry.list();
    assert_eq!(infos.len(), 1);
    let info = &infos[0];
    assert_eq!(info.id, "fake");
    assert_eq!(info.name, "Fake provider");
    assert_eq!(
        info.capabilities.permission_modes,
        vec![
            RuntimeMode::ReadOnly,
            RuntimeMode::Auto,
            RuntimeMode::FullAccess
        ]
    );
    assert!(info.capabilities.steering);
    assert!(info.capabilities.resume);
    assert!(info.capabilities.conversation_rollback);
    let json = serde_json::to_value(info).unwrap();
    assert_eq!(json["id"], "fake");
    assert!(json["capabilities"]["models"].is_array());
    assert_eq!(json["capabilities"]["conversationRollback"], true);
}
