use rucher_core::{
    Command, CommandContext, DomainError, Effect, Event, RestoreStrategy, ThreadConfig,
    ThreadLifecycle, ThreadState, decide, effects_for,
};
use rucher_protocol::{
    CheckpointId, MessageId, MessageRole, PermissionDecision, PermissionId, ProjectId, RestoreId,
    Run, RunId, RunStatus, RuntimeMode, ThreadStatus, Usage, WorktreeInfo,
};

const START: i64 = 1_000;

fn config() -> ThreadConfig {
    ThreadConfig {
        project_id: ProjectId::new(),
        title: "Thread de test".to_owned(),
        provider_id: "fake".to_owned(),
        model_id: "fake-fast".to_owned(),
        model_variant: None,
        agent_id: None,
        runtime_mode: RuntimeMode::Auto,
        worktree: Some(WorktreeInfo {
            path: "/tmp/rucher/worktrees/test".to_owned(),
            branch: "rucher/test".to_owned(),
        }),
        conversation_rollback: true,
    }
}

struct Harness {
    state: ThreadState,
    now: i64,
    log: Vec<Event>,
}

impl Harness {
    fn new() -> Self {
        Self {
            state: ThreadState::new(),
            now: START,
            log: Vec::new(),
        }
    }

    fn with_thread() -> Self {
        let mut harness = Self::new();
        harness.execute(Command::CreateThread { config: config() });
        harness
    }

    fn with_thread_config(config: ThreadConfig) -> Self {
        let mut harness = Self::new();
        harness.execute(Command::CreateThread { config });
        harness
    }

    fn tick(&mut self) -> i64 {
        self.now += 10;
        self.now
    }

    fn execute(&mut self, command: Command) -> Vec<Event> {
        self.try_execute(command).expect("command should succeed")
    }

    fn try_execute(&mut self, command: Command) -> Result<Vec<Event>, DomainError> {
        let ctx = CommandContext::new(self.tick());
        let events = decide(&self.state, command, &ctx)?;
        self.state.apply_all(&events);
        self.state
            .check_invariants()
            .expect("domain invariants must hold");
        self.log.extend(events.iter().cloned());
        Ok(events)
    }

    fn active_run_id(&self) -> RunId {
        self.state.active_run.expect("an active run")
    }

    /// Envoie un message et retourne l'identifiant du run créé.
    fn send(&mut self, content: &str) -> RunId {
        let events = self.execute(Command::SendMessage {
            content: content.to_owned(),
            attachments: Vec::new(),
            mode: rucher_protocol::SendMode::Queue,
        });
        events
            .iter()
            .find_map(|event| match event {
                Event::TurnQueued { run } => Some(run.id),
                _ => None,
            })
            .expect("TurnQueued event")
    }

    fn complete_run(&mut self, run_id: RunId, content: &str) -> Vec<Event> {
        self.execute(Command::RunStarted { run_id });
        self.execute(Command::ProviderTurnCompleted {
            run_id,
            content: content.to_owned(),
            usage: Some(Usage {
                input_tokens: 10,
                output_tokens: 4,
            }),
        })
    }

    fn capture_checkpoint(&mut self, run_id: RunId) -> rucher_protocol::Checkpoint {
        self.execute(Command::CheckpointCaptured {
            run_id,
            commit: "4f2c1d9a".to_owned(),
            git_ref: format!("refs/rucher/checkpoints/{run_id}"),
        });
        self.state.checkpoints.last().cloned().expect("checkpoint")
    }
}

fn decide_error(state: &ThreadState, command: Command) -> DomainError {
    decide(state, command, &CommandContext::new(START)).unwrap_err()
}

fn queued_run(events: &[Event]) -> Run {
    events
        .iter()
        .find_map(|event| match event {
            Event::TurnQueued { run } => Some(run.clone()),
            _ => None,
        })
        .expect("TurnQueued event")
}

#[test]
fn create_thread_emits_thread_created_and_activates() {
    let mut harness = Harness::new();
    let events = harness.execute(Command::CreateThread { config: config() });
    assert!(matches!(events.as_slice(), [Event::ThreadCreated { .. }]));
    assert_eq!(harness.state.lifecycle, ThreadLifecycle::Active);
    assert_eq!(harness.state.thread_status(), ThreadStatus::Idle);
    assert!(harness.state.is_idle());

    let err = decide_error(&harness.state, Command::CreateThread { config: config() });
    assert_eq!(err, DomainError::ThreadAlreadyExists);
}

#[test]
fn invalid_thread_config_is_rejected() {
    let state = ThreadState::new();
    let cases = [
        ("title", {
            let mut config = config();
            config.title = "   ".to_owned();
            config
        }),
        ("provider", {
            let mut config = config();
            config.provider_id = String::new();
            config
        }),
        ("model", {
            let mut config = config();
            config.model_id = " ".to_owned();
            config
        }),
        ("modelVariant", {
            let mut config = config();
            config.model_variant = Some("  ".to_owned());
            config
        }),
    ];
    for (field, config) in cases {
        let err = decide(
            &state,
            Command::CreateThread { config },
            &CommandContext::new(START),
        )
        .unwrap_err();
        assert!(
            matches!(err, DomainError::InvalidConfig(ref message) if message.contains(field)),
            "unexpected error: {err:?}"
        );
    }
}

#[test]
fn every_non_create_command_is_rejected_on_a_new_thread() {
    let state = ThreadState::new();
    let run_id = RunId::new();
    let commands = vec![
        Command::ArchiveThread,
        Command::SendMessage {
            content: "Bonjour".to_owned(),
            attachments: Vec::new(),
            mode: rucher_protocol::SendMode::Queue,
        },
        Command::Stop,
        Command::RespondPermission {
            permission_id: PermissionId::new(),
            decision: PermissionDecision::AllowOnce,
        },
        Command::Rollback {
            checkpoint_id: CheckpointId::new(),
            conversation_rollback: true,
        },
        Command::RunStarted { run_id },
        Command::ProviderTurnCompleted {
            run_id,
            content: "ok".to_owned(),
            usage: None,
        },
        Command::ProviderTurnFailed {
            run_id,
            message: "boom".to_owned(),
        },
        Command::ProviderPermissionRequested {
            run_id,
            tool: "shell".to_owned(),
            detail: "ls".to_owned(),
            risk: None,
        },
        Command::RunCancelled { run_id },
        Command::InterruptRun { run_id },
        Command::CheckpointCaptured {
            run_id,
            commit: "abc".to_owned(),
            git_ref: "refs/rucher/checkpoints/x".to_owned(),
        },
    ];
    for command in commands {
        let label = format!("{command:?}");
        let err = decide_error(&state, command.clone());
        assert_eq!(err, DomainError::ThreadNotCreated, "command: {label}");
    }
}

#[test]
fn send_when_idle_promotes_run_and_requires_start_effect() {
    let mut harness = Harness::with_thread();
    let events = harness.execute(Command::SendMessage {
        content: "Bonjour".to_owned(),
        attachments: Vec::new(),
        mode: rucher_protocol::SendMode::Queue,
    });
    assert!(matches!(
        events.as_slice(),
        [
            Event::MessageAdded { message },
            Event::TurnQueued { .. },
            Event::RunPromoted { .. }
        ] if message.role == MessageRole::User
    ));
    let run_id = harness.active_run_id();
    assert_eq!(
        harness.state.active_run().unwrap().status,
        RunStatus::Queued
    );
    assert_eq!(harness.state.thread_status(), ThreadStatus::Running);
    assert!(harness.state.queue.is_empty());
    assert_eq!(harness.state.messages.len(), 1);
    assert_eq!(harness.state.messages[0].run_id, Some(run_id));

    let effects = effects_for(&events);
    assert_eq!(
        effects,
        vec![Effect::StartRun {
            thread_id: harness.state.id.unwrap(),
            run_id
        }]
    );
}

#[test]
fn empty_or_whitespace_message_is_rejected() {
    let mut harness = Harness::with_thread();
    for content in ["", "   ", "\n\t "].into_iter() {
        let err = harness
            .try_execute(Command::SendMessage {
                content: content.to_owned(),
                attachments: Vec::new(),
                mode: rucher_protocol::SendMode::Queue,
            })
            .unwrap_err();
        assert_eq!(err, DomainError::EmptyMessage);
    }
    assert!(harness.state.messages.is_empty());
    assert!(harness.state.active_run.is_none());
}

#[test]
fn empty_message_with_image_attachment_is_accepted() {
    let mut harness = Harness::with_thread();
    let events = harness.execute(Command::SendMessage {
        content: String::new(),
        attachments: vec![rucher_protocol::MessageAttachment::Image {
            blob: "a".repeat(64),
            mime_type: "image/png".to_owned(),
            label: Some("capture.png".to_owned()),
            size: 42,
        }],
        mode: rucher_protocol::SendMode::Queue,
    });
    assert!(matches!(
        events.as_slice(),
        [
            Event::MessageAdded { .. },
            Event::TurnQueued { .. },
            Event::RunPromoted { .. }
        ]
    ));
    assert_eq!(harness.state.messages.len(), 1);
    // L'état ne garde que les métadonnées ; le contenu vide et la pièce
    // jointe restent portés par l'événement émis.
    assert!(harness.state.messages[0].content.is_empty());
    assert!(harness.state.messages[0].attachments.is_empty());
    assert!(matches!(
        events.as_slice(),
        [Event::MessageAdded { message }, ..]
            if message.content.is_empty() && message.attachments.len() == 1
    ));
}

#[test]
fn run_started_moves_queued_run_to_running() {
    let mut harness = Harness::with_thread();
    let run_id = harness.send("Bonjour");
    let events = harness.execute(Command::RunStarted { run_id });
    assert!(matches!(events.as_slice(), [Event::RunStarted { .. }]));
    let run = harness.state.run(run_id).unwrap();
    assert_eq!(run.status, RunStatus::Running);
    assert!(run.started_at.is_some());
    assert!(effects_for(&events).is_empty());
}

#[test]
fn run_started_rejects_unknown_or_non_queued_runs() {
    let mut harness = Harness::with_thread();
    let run1 = harness.send("Bonjour");

    let unknown = RunId::new();
    assert_eq!(
        harness
            .try_execute(Command::RunStarted { run_id: unknown })
            .unwrap_err(),
        DomainError::RunNotFound(unknown)
    );

    // Le run est déjà actif mais pas encore démarqué : le second RunStarted échoue.
    harness.execute(Command::RunStarted { run_id: run1 });
    assert_eq!(
        harness
            .try_execute(Command::RunStarted { run_id: run1 })
            .unwrap_err(),
        DomainError::RunNotActive(run1)
    );

    // Un run en file n'est pas le run actif.
    let events = harness.execute(Command::SendMessage {
        content: "Suite".to_owned(),
        attachments: Vec::new(),
        mode: rucher_protocol::SendMode::Queue,
    });
    let run2 = queued_run(&events).id;
    assert_eq!(
        harness
            .try_execute(Command::RunStarted { run_id: run2 })
            .unwrap_err(),
        DomainError::RunNotActive(run2)
    );
}

#[test]
fn permission_request_and_response_resume_the_run() {
    let mut harness = Harness::with_thread();
    let run_id = harness.send("Lance les tests");
    harness.execute(Command::RunStarted { run_id });

    let events = harness.execute(Command::ProviderPermissionRequested {
        run_id,
        tool: "shell".to_owned(),
        detail: "cargo test".to_owned(),
        risk: Some("low".to_owned()),
    });
    assert!(matches!(
        events.as_slice(),
        [Event::PermissionRequested { permission }]
            if permission.tool == "shell" && permission.risk.as_deref() == Some("low")
    ));
    assert_eq!(
        harness.state.active_run().unwrap().status,
        RunStatus::WaitingPermission
    );
    assert_eq!(
        harness.state.thread_status(),
        ThreadStatus::WaitingPermission
    );
    let permission_id = harness.state.pending_permissions[0].id;

    let events = harness.execute(Command::RespondPermission {
        permission_id,
        decision: PermissionDecision::AllowOnce,
    });
    assert!(matches!(
        events.as_slice(),
        [Event::PermissionResolved {
            decision: PermissionDecision::AllowOnce,
            ..
        }]
    ));
    assert_eq!(
        harness.state.active_run().unwrap().status,
        RunStatus::Running
    );
    assert!(harness.state.pending_permissions.is_empty());
    assert_eq!(
        effects_for(&events),
        vec![Effect::RespondPermission {
            thread_id: harness.state.id.unwrap(),
            run_id,
            permission_id,
            decision: PermissionDecision::AllowOnce,
        }]
    );
}

#[test]
fn multiple_permissions_keep_run_waiting_until_all_are_resolved() {
    let mut harness = Harness::with_thread();
    let run_id = harness.send("Commande risquée");
    harness.execute(Command::RunStarted { run_id });
    harness.execute(Command::ProviderPermissionRequested {
        run_id,
        tool: "shell".to_owned(),
        detail: "rm -rf build".to_owned(),
        risk: Some("high".to_owned()),
    });
    harness.execute(Command::ProviderPermissionRequested {
        run_id,
        tool: "shell".to_owned(),
        detail: "git status".to_owned(),
        risk: None,
    });
    assert_eq!(harness.state.pending_permissions.len(), 2);

    let first = harness.state.pending_permissions[0].id;
    harness.execute(Command::RespondPermission {
        permission_id: first,
        decision: PermissionDecision::Deny,
    });
    assert_eq!(
        harness.state.active_run().unwrap().status,
        RunStatus::WaitingPermission
    );
    assert_eq!(harness.state.pending_permissions.len(), 1);

    let second = harness.state.pending_permissions[0].id;
    harness.execute(Command::RespondPermission {
        permission_id: second,
        decision: PermissionDecision::AllowSession,
    });
    assert_eq!(
        harness.state.active_run().unwrap().status,
        RunStatus::Running
    );
    assert!(harness.state.pending_permissions.is_empty());
}

#[test]
fn respond_permission_rejects_unknown_or_inactive_permissions() {
    let mut harness = Harness::with_thread();
    let unknown = PermissionId::new();
    assert_eq!(
        harness
            .try_execute(Command::RespondPermission {
                permission_id: unknown,
                decision: PermissionDecision::AllowOnce,
            })
            .unwrap_err(),
        DomainError::NoActiveRun
    );

    let run_id = harness.send("Lance");
    harness.execute(Command::RunStarted { run_id });
    assert_eq!(
        harness
            .try_execute(Command::RespondPermission {
                permission_id: unknown,
                decision: PermissionDecision::AllowOnce,
            })
            .unwrap_err(),
        DomainError::PermissionNotPending(unknown)
    );

    harness.execute(Command::ProviderPermissionRequested {
        run_id,
        tool: "shell".to_owned(),
        detail: "ls".to_owned(),
        risk: None,
    });
    let permission_id = harness.state.pending_permissions[0].id;
    harness.execute(Command::RespondPermission {
        permission_id,
        decision: PermissionDecision::AllowOnce,
    });
    // La permission n'est plus en attente : une seconde réponse est refusée.
    assert_eq!(
        harness
            .try_execute(Command::RespondPermission {
                permission_id,
                decision: PermissionDecision::Deny,
            })
            .unwrap_err(),
        DomainError::PermissionNotPending(permission_id)
    );
}

#[test]
fn sending_during_a_run_queues_a_turn_without_start_effect() {
    let mut harness = Harness::with_thread();
    let run1 = harness.send("Premier");
    harness.execute(Command::RunStarted { run_id: run1 });

    let events = harness.execute(Command::SendMessage {
        content: "Deuxième".to_owned(),
        attachments: Vec::new(),
        mode: rucher_protocol::SendMode::Queue,
    });
    assert!(matches!(
        events.as_slice(),
        [Event::MessageAdded { .. }, Event::TurnQueued { .. }]
    ));
    assert!(effects_for(&events).is_empty());
    assert_eq!(harness.state.queue.len(), 1);
    assert_eq!(harness.active_run_id(), run1);

    // Un troisième envoi pendant une permission en attente est aussi mis en file.
    harness.execute(Command::ProviderPermissionRequested {
        run_id: run1,
        tool: "shell".to_owned(),
        detail: "ls".to_owned(),
        risk: None,
    });
    let events = harness.execute(Command::SendMessage {
        content: "Troisième".to_owned(),
        attachments: Vec::new(),
        mode: rucher_protocol::SendMode::Queue,
    });
    assert!(matches!(
        events.as_slice(),
        [Event::MessageAdded { .. }, Event::TurnQueued { .. }]
    ));
    assert_eq!(harness.state.queue.len(), 2);
}

#[test]
fn completed_run_persists_assistant_message_and_promotes_next_turn() {
    let mut harness = Harness::with_thread();
    let thread_id = harness.state.id.unwrap();
    let run1 = harness.send("Premier");
    harness.execute(Command::RunStarted { run_id: run1 });
    let run2 = queued_run(&harness.execute(Command::SendMessage {
        content: "Deuxième".to_owned(),
        attachments: Vec::new(),
        mode: rucher_protocol::SendMode::Queue,
    }))
    .id;

    let events = harness.execute(Command::ProviderTurnCompleted {
        run_id: run1,
        content: "Réponse au premier".to_owned(),
        usage: Some(Usage {
            input_tokens: 120,
            output_tokens: 48,
        }),
    });
    assert!(matches!(
        events.as_slice(),
        [
            Event::RunCompleted {
                run_id,
                message: Some(message),
                usage: Some(usage),
                ..
            },
            Event::RunPromoted { run_id: promoted, .. }
        ] if *run_id == run1
            && *promoted == run2
            && message.role == MessageRole::Assistant
            && message.content == "Réponse au premier"
            && message.run_id == Some(run1)
            && usage.output_tokens == 48
    ));

    // Le checkpoint du run terminé est ordonné avant le démarrage du suivant.
    assert_eq!(
        effects_for(&events),
        vec![
            Effect::CaptureCheckpoint {
                thread_id,
                run_id: run1
            },
            Effect::StartRun {
                thread_id,
                run_id: run2
            },
        ]
    );

    let first = harness.state.run(run1).unwrap();
    assert_eq!(first.status, RunStatus::Completed);
    assert!(first.finished_at.is_some());
    assert_eq!(first.usage.unwrap().input_tokens, 120);
    assert_eq!(harness.active_run_id(), run2);
    assert!(harness.state.queue.is_empty());
    assert_eq!(harness.state.run(run2).unwrap().status, RunStatus::Queued);
    assert!(
        harness
            .state
            .messages
            .iter()
            .any(|message| message.role == MessageRole::Assistant && message.run_id == Some(run1))
    );

    // Sans tour en file, la complétion ne promeut rien.
    harness.execute(Command::RunStarted { run_id: run2 });
    let events = harness.execute(Command::ProviderTurnCompleted {
        run_id: run2,
        content: String::new(),
        usage: None,
    });
    assert!(matches!(events.as_slice(), [Event::RunCompleted { .. }]));
    assert!(harness.state.active_run.is_none());
    assert_eq!(harness.state.thread_status(), ThreadStatus::Idle);
}

#[test]
fn failed_run_records_error_promotes_next_and_captures_checkpoint() {
    let mut harness = Harness::with_thread();
    let thread_id = harness.state.id.unwrap();
    let run1 = harness.send("Premier");
    harness.execute(Command::RunStarted { run_id: run1 });
    let run2 = queued_run(&harness.execute(Command::SendMessage {
        content: "Deuxième".to_owned(),
        attachments: Vec::new(),
        mode: rucher_protocol::SendMode::Queue,
    }))
    .id;

    let events = harness.execute(Command::ProviderTurnFailed {
        run_id: run1,
        message: "provider crashed".to_owned(),
    });
    assert!(matches!(
        events.as_slice(),
        [Event::RunFailed { run_id, .. }, Event::RunPromoted { run_id: next, .. }]
            if *run_id == run1 && *next == run2
    ));
    // Tout run terminal capture un checkpoint (même en échec).
    assert_eq!(
        effects_for(&events),
        vec![
            Effect::CaptureCheckpoint {
                thread_id,
                run_id: run1
            },
            Effect::StartRun {
                thread_id,
                run_id: run2
            },
        ]
    );
    let failed = harness.state.run(run1).unwrap();
    assert_eq!(failed.status, RunStatus::Failed);
    assert_eq!(failed.error.as_deref(), Some("provider crashed"));
    assert!(failed.finished_at.is_some());
    assert_eq!(harness.state.active_run_id(), Some(run2));
}

#[test]
fn internal_run_cancelled_promotes_next_turn() {
    let mut harness = Harness::with_thread();
    let run1 = harness.send("Premier");
    harness.execute(Command::RunStarted { run_id: run1 });
    let run2 = queued_run(&harness.execute(Command::SendMessage {
        content: "Deuxième".to_owned(),
        attachments: Vec::new(),
        mode: rucher_protocol::SendMode::Queue,
    }))
    .id;

    let events = harness.execute(Command::RunCancelled { run_id: run1 });
    assert!(matches!(
        events.as_slice(),
        [Event::RunCancelled { run_id, .. }, Event::RunPromoted { run_id: next, .. }]
            if *run_id == run1 && *next == run2
    ));
    assert_eq!(
        harness.state.run(run1).unwrap().status,
        RunStatus::Cancelled
    );
    assert_eq!(harness.active_run_id(), run2);

    let unknown = RunId::new();
    assert_eq!(
        harness
            .try_execute(Command::RunCancelled { run_id: unknown })
            .unwrap_err(),
        DomainError::RunNotFound(unknown)
    );
    // Un run déjà terminé n'est plus actif.
    assert_eq!(
        harness
            .try_execute(Command::RunCancelled { run_id: run1 })
            .unwrap_err(),
        DomainError::RunNotActive(run1)
    );
}

#[test]
fn interrupt_run_marks_run_interrupted_and_promotes_next() {
    let mut harness = Harness::with_thread();
    let run1 = harness.send("Premier");
    harness.execute(Command::RunStarted { run_id: run1 });
    harness.execute(Command::ProviderPermissionRequested {
        run_id: run1,
        tool: "shell".to_owned(),
        detail: "ls".to_owned(),
        risk: None,
    });
    let run2 = queued_run(&harness.execute(Command::SendMessage {
        content: "Deuxième".to_owned(),
        attachments: Vec::new(),
        mode: rucher_protocol::SendMode::Queue,
    }))
    .id;

    let events = harness.execute(Command::InterruptRun { run_id: run1 });
    assert!(matches!(
        events.as_slice(),
        [Event::RunInterrupted { run_id, .. }, Event::RunPromoted { run_id: next, .. }]
            if *run_id == run1 && *next == run2
    ));
    assert_eq!(
        effects_for(&events),
        vec![
            Effect::CaptureCheckpoint {
                thread_id: harness.state.id.unwrap(),
                run_id: run1
            },
            Effect::StartRun {
                thread_id: harness.state.id.unwrap(),
                run_id: run2
            },
        ]
    );
    let interrupted = harness.state.run(run1).unwrap();
    assert_eq!(interrupted.status, RunStatus::Interrupted);
    assert!(interrupted.finished_at.is_some());
    assert!(harness.state.pending_permissions.is_empty());
    assert_eq!(harness.state.active_run_id(), Some(run2));

    // Statut final : InterruptRun refuse le run désormais inactif.
    assert_eq!(
        harness
            .try_execute(Command::InterruptRun { run_id: run1 })
            .unwrap_err(),
        DomainError::RunNotActive(run1)
    );
    let unknown = RunId::new();
    assert_eq!(
        harness
            .try_execute(Command::InterruptRun { run_id: unknown })
            .unwrap_err(),
        DomainError::RunNotFound(unknown)
    );
}

#[test]
fn stop_cancels_active_run_and_clears_queue() {
    let mut harness = Harness::with_thread();
    let run1 = harness.send("Premier");
    harness.execute(Command::RunStarted { run_id: run1 });
    harness.execute(Command::ProviderPermissionRequested {
        run_id: run1,
        tool: "shell".to_owned(),
        detail: "sleep 10".to_owned(),
        risk: None,
    });
    let run2 = queued_run(&harness.execute(Command::SendMessage {
        content: "Deuxième".to_owned(),
        attachments: Vec::new(),
        mode: rucher_protocol::SendMode::Queue,
    }))
    .id;
    let run3 = queued_run(&harness.execute(Command::SendMessage {
        content: "Troisième".to_owned(),
        attachments: Vec::new(),
        mode: rucher_protocol::SendMode::Queue,
    }))
    .id;
    assert_eq!(harness.state.queue.len(), 2);

    let events = harness.execute(Command::Stop);
    assert!(matches!(
        events.as_slice(),
        [
            Event::RunCancelled { run_id: first, .. },
            Event::RunCancelled { run_id: second, .. },
            Event::RunCancelled { run_id: third, .. },
        ] if *first == run1 && *second == run2 && *third == run3
    ));
    assert!(
        events
            .iter()
            .all(|event| !matches!(event, Event::RunPromoted { .. }))
    );

    assert!(harness.state.active_run.is_none());
    assert!(harness.state.queue.is_empty());
    assert!(harness.state.pending_permissions.is_empty());
    for run_id in [run1, run2, run3] {
        let run = harness.state.run(run_id).unwrap();
        assert_eq!(run.status, RunStatus::Cancelled);
        assert!(run.finished_at.is_some());
    }
    assert_eq!(harness.state.thread_status(), ThreadStatus::Idle);
    assert!(harness.state.is_idle());

    let effects = effects_for(&events);
    // Chaque run annulé : annulation provider + capture de checkpoint.
    assert_eq!(effects.len(), 6);
    assert_eq!(
        effects
            .iter()
            .filter(|effect| matches!(effect, Effect::CancelRun { .. }))
            .count(),
        3
    );
    assert_eq!(
        effects
            .iter()
            .filter(|effect| matches!(effect, Effect::CaptureCheckpoint { .. }))
            .count(),
        3
    );

    // Après Stop, un nouveau message démarre un nouveau run.
    let run4 = harness.send("Reprise");
    assert_eq!(harness.active_run_id(), run4);
    assert_eq!(harness.state.run(run4).unwrap().status, RunStatus::Queued);
}

#[test]
fn stop_without_active_run_is_rejected() {
    let mut harness = Harness::with_thread();
    assert_eq!(
        harness.try_execute(Command::Stop).unwrap_err(),
        DomainError::NoActiveRun
    );

    let run_id = harness.send("Bonjour");
    harness.complete_run(run_id, "Terminé");
    assert_eq!(
        harness.try_execute(Command::Stop).unwrap_err(),
        DomainError::NoActiveRun
    );
}

#[test]
fn provider_events_require_the_current_running_run() {
    let mut harness = Harness::with_thread();
    let run1 = harness.send("Premier");
    let run2 = queued_run(&harness.execute(Command::SendMessage {
        content: "Deuxième".to_owned(),
        attachments: Vec::new(),
        mode: rucher_protocol::SendMode::Queue,
    }))
    .id;

    // Le run actif est encore Queued : la complétion est refusée.
    assert_eq!(
        harness
            .try_execute(Command::ProviderTurnCompleted {
                run_id: run1,
                content: "trop tôt".to_owned(),
                usage: None,
            })
            .unwrap_err(),
        DomainError::RunNotActive(run1)
    );

    let unknown = RunId::new();
    for (run_id, expected) in [
        (run2, DomainError::RunNotActive(run2)),
        (unknown, DomainError::RunNotFound(unknown)),
    ] {
        assert_eq!(
            harness
                .try_execute(Command::ProviderTurnFailed {
                    run_id,
                    message: "boom".to_owned(),
                })
                .unwrap_err(),
            expected
        );
        assert_eq!(
            harness
                .try_execute(Command::ProviderPermissionRequested {
                    run_id,
                    tool: "shell".to_owned(),
                    detail: "ls".to_owned(),
                    risk: None,
                })
                .unwrap_err(),
            expected
        );
    }

    // Terminé, le run ne peut plus recevoir d'événements provider.
    harness.complete_run(run1, "ok");
    harness.execute(Command::RunStarted { run_id: run2 });
    assert_eq!(
        harness
            .try_execute(Command::ProviderTurnFailed {
                run_id: run1,
                message: "tardif".to_owned(),
            })
            .unwrap_err(),
        DomainError::RunNotActive(run1)
    );
}

#[test]
fn checkpoint_capture_requires_a_completed_run_and_is_idempotent() {
    let mut harness = Harness::with_thread();
    let run1 = harness.send("Bonjour");

    // Run encore Queued : refusé.
    assert_eq!(
        harness
            .try_execute(Command::CheckpointCaptured {
                run_id: run1,
                commit: "abc".to_owned(),
                git_ref: "refs/rucher/checkpoints/x".to_owned(),
            })
            .unwrap_err(),
        DomainError::RunNotCompleted(run1)
    );

    harness.execute(Command::RunStarted { run_id: run1 });
    assert_eq!(
        harness
            .try_execute(Command::CheckpointCaptured {
                run_id: run1,
                commit: "abc".to_owned(),
                git_ref: "refs/rucher/checkpoints/x".to_owned(),
            })
            .unwrap_err(),
        DomainError::RunNotCompleted(run1)
    );

    harness.execute(Command::ProviderTurnCompleted {
        run_id: run1,
        content: "Terminé".to_owned(),
        usage: None,
    });
    let checkpoint = harness.capture_checkpoint(run1);
    assert_eq!(checkpoint.run_id, run1);
    assert_eq!(checkpoint.commit, "4f2c1d9a");
    assert_eq!(checkpoint.thread_id, harness.state.id.unwrap());
    assert_eq!(harness.state.checkpoints.len(), 1);

    // Un second ack pour le même run est sans effet.
    let events = harness.execute(Command::CheckpointCaptured {
        run_id: run1,
        commit: "autre".to_owned(),
        git_ref: "refs/rucher/checkpoints/autre".to_owned(),
    });
    assert!(events.is_empty());
    assert_eq!(harness.state.checkpoints.len(), 1);

    let unknown = RunId::new();
    assert_eq!(
        harness
            .try_execute(Command::CheckpointCaptured {
                run_id: unknown,
                commit: "abc".to_owned(),
                git_ref: "refs/rucher/checkpoints/y".to_owned(),
            })
            .unwrap_err(),
        DomainError::RunNotFound(unknown)
    );
}

#[test]
fn rollback_requires_idle_thread_capability_and_known_checkpoint() {
    let mut harness = Harness::with_thread();
    let thread_id = harness.state.id.unwrap();
    let run1 = harness.send("Bonjour");
    harness.complete_run(run1, "Terminé");
    let checkpoint = harness.capture_checkpoint(run1);
    let restore_id = RestoreId::new();

    let events = harness.execute(Command::RestoreCheckpoint {
        restore_id,
        checkpoint_id: checkpoint.id,
        conversation_rollback: true,
        agent_delegates: false,
    });
    assert!(matches!(
        events.as_slice(),
        [Event::RestoreRequested { checkpoint_id: Some(cp), strategy: RestoreStrategy::Native, run_ids, message_ids, .. }]
            if *cp == checkpoint.id && run_ids.is_empty() && message_ids.is_empty()
    ));
    assert_eq!(
        effects_for(&events),
        vec![Effect::Restore {
            thread_id,
            restore_id,
            checkpoint_id: Some(checkpoint.id),
            run_ids: Vec::new(),
            strategy: RestoreStrategy::Native,
            restore_files: true,
        }]
    );
    // La demande seule ne tronque rien et occupe le thread.
    assert!(harness.state.pending_restore.is_some());
    assert_eq!(harness.state.messages.len(), 2);
    assert_eq!(
        harness
            .try_execute(Command::SendMessage {
                content: "pendant".to_owned(),
                attachments: Vec::new(),
                mode: rucher_protocol::SendMode::Queue,
            })
            .unwrap_err(),
        DomainError::ThreadBusy
    );
    assert_eq!(
        harness.try_execute(Command::ArchiveThread).unwrap_err(),
        DomainError::ThreadBusy
    );
    assert_eq!(
        harness
            .try_execute(Command::RestoreCheckpoint {
                restore_id: RestoreId::new(),
                checkpoint_id: checkpoint.id,
                conversation_rollback: true,
                agent_delegates: false,
            })
            .unwrap_err(),
        DomainError::ThreadBusy
    );

    // Échec : pending levé sans troncature.
    harness.execute(Command::RestoreFailed {
        restore_id,
        error: "boom".to_owned(),
    });
    assert!(harness.state.pending_restore.is_none());
    assert_eq!(harness.state.messages.len(), 2);

    // Checkpoint inconnu (thread au repos).
    let unknown = CheckpointId::new();
    assert_eq!(
        harness
            .try_execute(Command::RestoreCheckpoint {
                restore_id: RestoreId::new(),
                checkpoint_id: unknown,
                conversation_rollback: true,
                agent_delegates: false,
            })
            .unwrap_err(),
        DomainError::CheckpointNotFound(unknown)
    );

    // Run actif : refusé avant toute considération de checkpoint.
    harness.send("Encore");
    assert_eq!(
        harness
            .try_execute(Command::RestoreCheckpoint {
                restore_id: RestoreId::new(),
                checkpoint_id: checkpoint.id,
                conversation_rollback: true,
                agent_delegates: false,
            })
            .unwrap_err(),
        DomainError::ThreadBusy
    );
}

#[test]
fn rollback_without_native_capability_uses_handoff_not_refusal() {
    let mut harness = Harness::with_thread();
    let run1 = harness.send("Bonjour");
    harness.complete_run(run1, "Terminé");
    let checkpoint = harness.capture_checkpoint(run1);
    let mut run2 = harness.send("Encore");
    harness.complete_run(run2, "Suite");
    let messages_before = harness.state.messages.len();

    // Sans rollback conversationnel natif (ex. ACP), la restauration passe
    // en Handoff au lieu d'être refusée ; un agent délégant force aussi le
    // Handoff même si le provider sait rollback.
    for (conversation_rollback, agent_delegates) in [(false, false), (true, true)] {
        let restore_id = RestoreId::new();
        let events = harness.execute(Command::RestoreCheckpoint {
            restore_id,
            checkpoint_id: checkpoint.id,
            conversation_rollback,
            agent_delegates,
        });
        assert!(matches!(
            events.as_slice(),
            [Event::RestoreRequested { strategy: RestoreStrategy::Handoff, run_ids, .. }]
                if *run_ids == vec![run2]
        ));
        let completed = harness.execute(Command::RestoreCompleted { restore_id });
        assert!(matches!(
            completed.as_slice(),
            [Event::RestoreCompleted {
                strategy: RestoreStrategy::Handoff,
                ..
            }]
        ));
        assert_eq!(harness.state.messages.len(), messages_before - 2);
        assert!(harness.state.run(run2).is_none());
        assert!(harness.state.pending_restore.is_none());
        // Rejouer la complétion d'une restauration soldée est refusé.
        assert_eq!(
            harness
                .try_execute(Command::RestoreCompleted { restore_id })
                .unwrap_err(),
            DomainError::RestoreNotPending(restore_id)
        );
        // Recrée un second tour pour la combinaison suivante.
        run2 = harness.send("Encore");
        harness.complete_run(run2, "Suite");
    }
    // Le booléen stocké dans ThreadConfig ne change rien à la stratégie.
    let unknown = CheckpointId::new();
    assert_eq!(
        harness
            .try_execute(Command::RestoreCheckpoint {
                restore_id: RestoreId::new(),
                checkpoint_id: unknown,
                conversation_rollback: false,
                agent_delegates: false,
            })
            .unwrap_err(),
        DomainError::CheckpointNotFound(unknown)
    );
}

#[test]
fn restore_after_each_terminal_run_kind_and_forked_seed_messages() {
    // Après un run échoué/annulé/interrompu, restaurer au checkpoint précédent
    // retire exactement ce run et ses messages (par position).
    for terminal in ["failed", "cancelled", "interrupted"] {
        let mut harness = Harness::with_thread();
        let run1 = harness.send("Base");
        harness.complete_run(run1, "Base ok");
        let checkpoint = harness.capture_checkpoint(run1);
        let run2 = harness.send("À retirer");
        harness.execute(Command::RunStarted { run_id: run2 });
        match terminal {
            "failed" => {
                harness.execute(Command::ProviderTurnFailed {
                    run_id: run2,
                    message: "boom".to_owned(),
                });
            }
            "cancelled" => {
                harness.execute(Command::Stop);
            }
            _ => {
                harness.execute(Command::InterruptRun { run_id: run2 });
            }
        }
        let restore_id = RestoreId::new();
        let events = harness.execute(Command::RestoreCheckpoint {
            restore_id,
            checkpoint_id: checkpoint.id,
            conversation_rollback: false,
            agent_delegates: false,
        });
        assert!(
            matches!(
                events.as_slice(),
                [Event::RestoreRequested { run_ids, message_ids, .. }]
                    if *run_ids == vec![run2] && message_ids.len() == 1
            ),
            "{terminal}: {events:?}"
        );
        harness.execute(Command::RestoreCompleted { restore_id });
        assert!(harness.state.run(run2).is_none(), "{terminal}");
        assert_eq!(harness.state.messages.len(), 2, "{terminal}");
        assert!(harness.state.check_invariants().is_ok(), "{terminal}");
    }

    // Messages seedés d'un fork (`run_id: None`) : conservés avant la
    // frontière, retirés après (rewind au premier message seedé).
    let mut harness = Harness::with_thread();
    let thread_id = harness.state.id.unwrap();
    let seeded: Vec<rucher_protocol::Message> = ["graine-1", "graine-2"]
        .into_iter()
        .enumerate()
        .map(|(index, content)| rucher_protocol::Message {
            id: MessageId::new(),
            thread_id,
            run_id: None,
            role: if index == 0 {
                MessageRole::User
            } else {
                MessageRole::Assistant
            },
            content: content.to_owned(),
            usage: None,
            attachments: Vec::new(),
            created_at: 10 + index as i64,
        })
        .collect();
    let first_seed = seeded[0].id;
    harness.execute(Command::SeedMessages { messages: seeded });
    let run1 = harness.send("Tour");
    harness.complete_run(run1, "Réponse");
    let restore_id = RestoreId::new();
    let events = harness.execute(Command::RestoreToMessage {
        restore_id,
        from_message_id: first_seed,
        conversation_rollback: false,
        agent_delegates: false,
        restore_files: false,
    });
    assert!(
        matches!(
            events.as_slice(),
            [Event::RestoreRequested { run_ids, message_ids, .. }]
                if *run_ids == vec![run1] && message_ids.len() == 4
        ),
        "{events:?}"
    );
    harness.execute(Command::RestoreCompleted { restore_id });
    assert!(harness.state.messages.is_empty());
    assert!(harness.state.runs.is_empty());
    assert!(harness.state.check_invariants().is_ok());
}

#[test]
fn rewind_is_allowed_without_native_conversation_rollback() {
    let mut config = config();
    config.conversation_rollback = false;
    let mut harness = Harness::with_thread_config(config);
    let run1 = harness.send("Bonjour");
    harness.complete_run(run1, "Terminé");
    let run2 = harness.send("Encore");
    harness.complete_run(run2, "Suite");

    let second_user = harness
        .state
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::User)
        .nth(1)
        .expect("second message utilisateur")
        .id;
    // L'alias historique produit la même restauration unifiée (Handoff) ;
    // la troncature n'a lieu qu'à `RestoreCompleted`.
    let events = harness.execute(Command::RewindThread {
        from_message_id: second_user,
        restore_files: false,
    });
    let restore_id = match events.as_slice() {
        [
            Event::RestoreRequested {
                restore_id,
                strategy: RestoreStrategy::Handoff,
                message_ids,
                ..
            },
        ] => {
            assert!(message_ids.contains(&second_user));
            *restore_id
        }
        other => panic!("événements inattendus: {other:?}"),
    };
    assert_eq!(harness.state.messages.len(), 4);
    harness.execute(Command::RestoreCompleted { restore_id });
    assert_eq!(harness.state.messages.len(), 2);
    assert!(harness.state.messages.iter().all(|m| m.id != second_user));
}

#[test]
fn archive_thread_requires_idle_thread_and_blocks_future_commands() {
    let mut harness = Harness::with_thread();
    let run1 = harness.send("Bonjour");
    assert_eq!(
        harness.try_execute(Command::ArchiveThread).unwrap_err(),
        DomainError::ThreadBusy
    );

    harness.complete_run(run1, "Terminé");
    let checkpoint = harness.capture_checkpoint(run1);
    let events = harness.execute(Command::ArchiveThread);
    assert!(matches!(events.as_slice(), [Event::ThreadArchived { .. }]));
    assert_eq!(harness.state.lifecycle, ThreadLifecycle::Archived);
    assert!(!harness.state.has_active_run());
    assert!(harness.state.queue.is_empty());

    let thread_id = harness.state.id.unwrap();
    let run_id = RunId::new();
    let commands = vec![
        Command::CreateThread { config: config() },
        Command::ArchiveThread,
        Command::SendMessage {
            content: "Bonjour".to_owned(),
            attachments: Vec::new(),
            mode: rucher_protocol::SendMode::Queue,
        },
        Command::Stop,
        Command::RespondPermission {
            permission_id: PermissionId::new(),
            decision: PermissionDecision::AllowOnce,
        },
        Command::Rollback {
            checkpoint_id: checkpoint.id,
            conversation_rollback: true,
        },
        Command::RunStarted { run_id },
        Command::ProviderTurnCompleted {
            run_id,
            content: "ok".to_owned(),
            usage: None,
        },
        Command::ProviderTurnFailed {
            run_id,
            message: "boom".to_owned(),
        },
        Command::ProviderPermissionRequested {
            run_id,
            tool: "shell".to_owned(),
            detail: "ls".to_owned(),
            risk: None,
        },
        Command::RunCancelled { run_id },
        Command::InterruptRun { run_id },
        Command::CheckpointCaptured {
            run_id,
            commit: "abc".to_owned(),
            git_ref: format!("refs/rucher/checkpoints/{thread_id}"),
        },
    ];
    for command in commands {
        let label = format!("{command:?}");
        let expected = match command {
            Command::CreateThread { .. } => DomainError::ThreadAlreadyExists,
            _ => DomainError::ThreadArchived,
        };
        assert_eq!(decide_error(&harness.state, command), expected, "{label}");
    }
    assert!(harness.state.check_invariants().is_ok());
}

#[test]
fn full_lifecycle_keeps_domain_invariants() {
    let mut harness = Harness::with_thread();

    let run1 = harness.send("Analyse le dépôt");
    harness.execute(Command::RunStarted { run_id: run1 });
    harness.execute(Command::ProviderPermissionRequested {
        run_id: run1,
        tool: "shell".to_owned(),
        detail: "cargo test".to_owned(),
        risk: Some("low".to_owned()),
    });
    let run2 = queued_run(&harness.execute(Command::SendMessage {
        content: "Puis corrige le lint".to_owned(),
        attachments: Vec::new(),
        mode: rucher_protocol::SendMode::Queue,
    }))
    .id;
    let permission_id = harness.state.pending_permissions[0].id;
    harness.execute(Command::RespondPermission {
        permission_id,
        decision: PermissionDecision::AllowSession,
    });
    harness.execute(Command::ProviderTurnCompleted {
        run_id: run1,
        content: "Analyse terminée.".to_owned(),
        usage: Some(Usage {
            input_tokens: 50,
            output_tokens: 12,
        }),
    });
    let _checkpoint1 = harness.capture_checkpoint(run1);
    // run2 a été promu : on le démarre et on le termine.
    harness.execute(Command::RunStarted { run_id: run2 });
    harness.execute(Command::ProviderTurnCompleted {
        run_id: run2,
        content: "Lint corrigé.".to_owned(),
        usage: None,
    });
    let checkpoint2 = harness.capture_checkpoint(run2);

    // On démarre un run qu'on annule, puis on fait un rollback vers le checkpoint 2.
    let run3 = harness.send("Brouillon");
    harness.execute(Command::Stop);
    assert_eq!(
        harness.state.run(run3).unwrap().status,
        RunStatus::Cancelled
    );

    harness.execute(Command::Rollback {
        checkpoint_id: checkpoint2.id,
        conversation_rollback: true,
    });
    assert!(harness.state.check_invariants().is_ok());
    assert_eq!(harness.state.thread_status(), ThreadStatus::Idle);
    assert_eq!(
        harness
            .state
            .runs
            .iter()
            .map(|run| run.status)
            .collect::<Vec<_>>(),
        vec![
            RunStatus::Completed,
            RunStatus::Completed,
            RunStatus::Cancelled
        ]
    );
    assert_eq!(harness.state.checkpoints.len(), 2);
}

#[test]
fn events_and_effects_serialize_with_stable_tags() {
    let mut harness = Harness::with_thread();
    let run_id = harness.send("Bonjour");
    harness.execute(Command::RunStarted { run_id });
    let completion = harness.execute(Command::ProviderTurnCompleted {
        run_id,
        content: "Terminé".to_owned(),
        usage: None,
    });

    for event in &harness.log {
        let value = serde_json::to_value(event).unwrap();
        assert!(value.get("type").is_some(), "missing type tag: {value}");
        let back: Event = serde_json::from_value(value).unwrap();
        assert_eq!(&back, event);
    }
    let completed = harness
        .log
        .iter()
        .find(|event| matches!(event, Event::RunCompleted { .. }))
        .unwrap();
    assert_eq!(completed.kind(), "runCompleted");
    let value = serde_json::to_value(completed).unwrap();
    assert_eq!(
        value["threadId"],
        serde_json::json!(harness.state.id.unwrap().to_string())
    );
    assert_eq!(value["type"], "runCompleted");

    let effects = effects_for(&completion);
    assert!(matches!(
        effects.as_slice(),
        [Effect::CaptureCheckpoint { .. }]
    ));
    let effect_value = serde_json::to_value(&effects[0]).unwrap();
    assert_eq!(effect_value["type"], "captureCheckpoint");
    assert!(effect_value.get("threadId").is_some());
    let back: Effect = serde_json::from_value(effect_value).unwrap();
    assert_eq!(back, effects[0]);
    assert_eq!(effects[0].kind(), "captureCheckpoint");
    assert_eq!(effects[0].thread_id(), harness.state.id.unwrap());
}

fn update_agent(
    harness: &mut Harness,
    agent_id: Option<String>,
) -> Result<Vec<Event>, DomainError> {
    harness.try_execute(Command::UpdateThread {
        title: None,
        provider_id: None,
        model_id: None,
        model_variant: None,
        runtime_mode: None,
        agent_id,
    })
}

#[test]
fn agent_id_empty_is_rejected_on_create_and_update() {
    let mut blank = config();
    blank.agent_id = Some("   ".to_owned());
    let err = decide(
        &ThreadState::new(),
        Command::CreateThread { config: blank },
        &CommandContext::new(START),
    )
    .unwrap_err();
    assert_eq!(
        err,
        DomainError::InvalidConfig("agentId must not be empty".to_owned())
    );

    let mut harness = Harness::with_thread();
    assert_eq!(
        update_agent(&mut harness, Some(String::new())).unwrap_err(),
        DomainError::InvalidConfig("agentId must not be empty".to_owned())
    );
    // L'échec ne modifie pas l'état.
    assert_eq!(harness.state.config.as_ref().unwrap().agent_id, None);
}

#[test]
fn update_thread_sets_agent_id_and_apply_updates_config() {
    let mut harness = Harness::with_thread();
    let events = update_agent(&mut harness, Some("  orchestrator  ".to_owned())).unwrap();
    assert!(matches!(
        events.as_slice(),
        [Event::ThreadUpdated { agent_id: Some(id), .. }] if id == "orchestrator"
    ));
    assert_eq!(
        harness.state.config.as_ref().unwrap().agent_id.as_deref(),
        Some("orchestrator")
    );

    // `None` = inchangé : aucun événement si rien d'autre ne change.
    let events = update_agent(&mut harness, None).unwrap();
    assert!(events.is_empty());
    assert_eq!(
        harness.state.config.as_ref().unwrap().agent_id.as_deref(),
        Some("orchestrator")
    );

    // Même valeur après trim : no-op.
    let events = update_agent(&mut harness, Some("orchestrator".to_owned())).unwrap();
    assert!(events.is_empty());
}

#[test]
fn thread_updated_event_serializes_agent_id_in_camel_case() {
    let mut harness = Harness::with_thread();
    let events = update_agent(&mut harness, Some("explorer".to_owned())).unwrap();
    let value = serde_json::to_value(&events[0]).unwrap();
    assert_eq!(value["type"], "threadUpdated");
    assert_eq!(value["agentId"], "explorer");
    let back: Event = serde_json::from_value(value).unwrap();
    assert_eq!(back, events[0]);

    // Un ancien événement sans `agentId` reste déserialisable (agent None).
    let mut legacy: serde_json::Value = serde_json::to_value(&events[0]).unwrap();
    legacy.as_object_mut().unwrap().remove("agentId");
    let back: Event = serde_json::from_value(legacy).unwrap();
    assert!(matches!(back, Event::ThreadUpdated { agent_id: None, .. }));
}

/// Retrouve l'identifiant d'un message par son contenu dans le journal
/// d'événements émis : l'état RAM ne conserve plus le contenu.
fn message_id_by_content(harness: &Harness, content: &str) -> MessageId {
    event_message_content(harness, content)
        .map(|message| message.id)
        .unwrap_or_else(|| panic!("message absent: {content}"))
}

fn event_message_content<'a>(
    harness: &'a Harness,
    content: &str,
) -> Option<&'a rucher_protocol::Message> {
    harness.log.iter().find_map(|event| match event {
        Event::MessageAdded { message } if message.content == content => Some(message),
        Event::RunCompleted {
            message: Some(message),
            ..
        } if message.content == content => Some(message),
        _ => None,
    })
}

/// Contenu porté par les événements pour un identifiant de message encore
/// présent dans l'état (métadonnées seules).
fn content_by_message_id(harness: &Harness, id: MessageId) -> &str {
    harness
        .log
        .iter()
        .find_map(|event| match event {
            Event::MessageAdded { message } if message.id == id => Some(message.content.as_str()),
            Event::RunCompleted {
                message: Some(message),
                ..
            } if message.id == id => Some(message.content.as_str()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("contenu absent du journal pour {id}"))
}

#[test]
fn restore_checkpoint_with_queued_message_keeps_active_run_assistant() {
    // Le message utilisateur du run en file est inséré AVANT l'assistant du
    // run actif : restaurer le checkpoint du run actif doit retirer le run
    // en file et son message, sans toucher à l'assistant conservé.
    let mut harness = Harness::with_thread();
    let run1 = harness.send("un");
    let run2 = harness.send("deux");
    harness.complete_run(run1, "rep1");
    let checkpoint1 = harness.capture_checkpoint(run1);
    harness.complete_run(run2, "rep2");
    let u2 = message_id_by_content(&harness, "deux");
    let a2 = message_id_by_content(&harness, "rep2");
    let a1 = message_id_by_content(&harness, "rep1");

    let restore_id = RestoreId::new();
    let events = harness.execute(Command::RestoreCheckpoint {
        restore_id,
        checkpoint_id: checkpoint1.id,
        conversation_rollback: false,
        agent_delegates: false,
    });
    assert!(
        matches!(
            events.as_slice(),
            [Event::RestoreRequested { run_ids, message_ids, .. }]
                if *run_ids == vec![run2]
                    && message_ids.len() == 2
                    && message_ids.contains(&u2)
                    && message_ids.contains(&a2)
                    && !message_ids.contains(&a1)
        ),
        "{events:?}"
    );
    harness.execute(Command::RestoreCompleted { restore_id });
    // L'état ne garde que les métadonnées : les contenus restants sont
    // ceux portés par les événements émis pour ces identifiants.
    assert!(
        harness
            .state
            .messages
            .iter()
            .all(|message| message.content.is_empty())
    );
    let contents: Vec<&str> = harness
        .state
        .messages
        .iter()
        .map(|message| content_by_message_id(&harness, message.id))
        .collect();
    assert_eq!(contents, vec!["un", "rep1"]);
    assert!(harness.state.run(run2).is_none());
    assert!(harness.state.run(run1).is_some());
}

fn steer_harness() -> (
    Harness,
    RunId,
    RunId,
    RunId,
    rucher_protocol::Checkpoint,
    rucher_protocol::Checkpoint,
) {
    // run1 actif, run2 en file, run3 en `Steer` (promeut devant run2) :
    // exécution run1 → run3 → run2, création run1 → run2 → run3.
    let mut harness = Harness::with_thread();
    let run1 = harness.send("un");
    let run2 = harness.send("deux");
    let run3 = queued_run(&harness.execute(Command::SendMessage {
        content: "trois".to_owned(),
        attachments: Vec::new(),
        mode: rucher_protocol::SendMode::Steer,
    }))
    .id;
    harness.complete_run(run1, "rep1");
    let checkpoint1 = harness.capture_checkpoint(run1);
    harness.complete_run(run3, "rep3");
    let checkpoint3 = harness.capture_checkpoint(run3);
    harness.complete_run(run2, "rep2");
    (harness, run1, run2, run3, checkpoint1, checkpoint3)
}

#[test]
fn restore_checkpoint_after_steer_uses_execution_order() {
    let (mut harness, run1, run2, run3, _checkpoint1, checkpoint3) = steer_harness();
    let u2 = message_id_by_content(&harness, "deux");
    let a2 = message_id_by_content(&harness, "rep2");

    // Restaurer au checkpoint du run3 (exécuté deuxième) retire seul run2.
    let restore_id = RestoreId::new();
    let events = harness.execute(Command::RestoreCheckpoint {
        restore_id,
        checkpoint_id: checkpoint3.id,
        conversation_rollback: false,
        agent_delegates: false,
    });
    assert!(
        matches!(
            events.as_slice(),
            [Event::RestoreRequested { run_ids, message_ids, .. }]
                if *run_ids == vec![run2]
                    && message_ids.len() == 2
                    && message_ids.contains(&u2)
                    && message_ids.contains(&a2)
        ),
        "{events:?}"
    );
    harness.execute(Command::RestoreCompleted { restore_id });
    assert!(harness.state.run(run1).is_some());
    assert!(harness.state.run(run3).is_some());
    assert!(harness.state.run(run2).is_none());
}

#[test]
fn rewind_after_steer_uses_execution_order_and_preceding_checkpoint() {
    let (mut harness, _run1, run2, _run3, _checkpoint1, checkpoint3) = steer_harness();
    let u2 = message_id_by_content(&harness, "deux");

    // Rewind depuis le message du run2 (créé deuxième, exécuté dernier) :
    // seul run2 est retiré, et le checkpoint fichiers précédant est celui
    // du run3 (exécuté juste avant run2), pas celui du run1.
    let restore_id = RestoreId::new();
    let events = harness.execute(Command::RestoreToMessage {
        restore_id,
        from_message_id: u2,
        conversation_rollback: false,
        agent_delegates: false,
        restore_files: true,
    });
    assert!(
        matches!(
            events.as_slice(),
            [Event::RestoreRequested { run_ids, checkpoint_id: Some(cp), .. }]
                if *run_ids == vec![run2] && *cp == checkpoint3.id
        ),
        "{events:?}"
    );
    harness.execute(Command::RestoreCompleted { restore_id });
    assert!(harness.state.run(run2).is_none());
    assert_eq!(harness.state.messages.len(), 4);
}

#[test]
fn rewind_on_assistant_message_removes_its_whole_run() {
    let mut harness = Harness::with_thread();
    let run1 = harness.send("un");
    harness.complete_run(run1, "rep1");
    harness.capture_checkpoint(run1);
    let run2 = harness.send("deux");
    harness.complete_run(run2, "rep2");
    let a1 = message_id_by_content(&harness, "rep1");

    // Cibler l'assistant retire tout le run (dont son message utilisateur,
    // sinon orphelin d'un run supprimé) et les runs exécutés après.
    let restore_id = RestoreId::new();
    let events = harness.execute(Command::RestoreToMessage {
        restore_id,
        from_message_id: a1,
        conversation_rollback: false,
        agent_delegates: false,
        restore_files: true,
    });
    assert!(
        matches!(
            events.as_slice(),
            [Event::RestoreRequested { run_ids, message_ids, checkpoint_id, .. }]
                if run_ids.len() == 2
                    && run_ids.contains(&run1)
                    && run_ids.contains(&run2)
                    && message_ids.len() == 4
                    && checkpoint_id.is_none()
        ),
        "{events:?}"
    );
    harness.execute(Command::RestoreCompleted { restore_id });
    assert!(harness.state.messages.is_empty());
    assert!(harness.state.runs.is_empty());
    assert!(harness.state.check_invariants().is_ok());
}

#[test]
fn legacy_run_failed_without_thread_id_deserializes_deterministically() {
    use rucher_protocol::ThreadId;

    // Ancien payload persisté avant l'unification : pas de `threadId`.
    let payload = r#"{"type":"runFailed","runId":"0190a5c0-0000-7000-8000-000000000003","error":"boom","finishedAt":42}"#;
    let first: Event = serde_json::from_str(payload).unwrap();
    let second: Event = serde_json::from_str(payload).unwrap();
    assert_eq!(
        first, second,
        "le défaut doit être déterministe (nil, pas un UUID aléatoire)"
    );
    assert!(matches!(
        first,
        Event::RunFailed { thread_id, .. } if thread_id == ThreadId::nil()
    ));
}
