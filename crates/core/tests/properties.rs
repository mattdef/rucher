//! Property tests déterministes du domaine pur (`decide` + `apply_all`).
//!
//! Générateur pseudo-aléatoire maison (LCG/xorshift, sans dépendance externe) :
//! des séquences de commandes valides et invalides ne doivent jamais paniquer,
//! toujours respecter les invariants et rester déterministes.

use rucher_core::{
    Command, CommandContext, Event, ThreadConfig, ThreadLifecycle, ThreadState, decide, effects_for,
};
use rucher_protocol::{
    CheckpointId, Message, MessageAttachment, MessageId, MessageRole, PermissionDecision,
    PermissionId, ProjectId, RestoreId, RunId, RunStatus, RuntimeMode, SendMode, ThreadId, Usage,
    WorktreeInfo,
};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, limit: usize) -> usize {
        if limit == 0 {
            0
        } else {
            (self.next() % limit as u64) as usize
        }
    }

    fn bool(&mut self) -> bool {
        self.next() & 1 == 1
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

fn random_text(rng: &mut Rng) -> String {
    match rng.below(8) {
        0 => String::new(),
        1 => "   ".to_owned(),
        2 => "ok".to_owned(),
        3 => "é😀\n".to_owned(),
        4 => "x".repeat(300),
        5 => "ligne1\nligne2".to_owned(),
        6 => format!("message-{}", rng.below(10_000)),
        _ => "a".to_owned(),
    }
}

fn valid_config(rng: &mut Rng) -> ThreadConfig {
    ThreadConfig {
        project_id: ProjectId::new(),
        title: "Thread property".to_owned(),
        provider_id: "fake".to_owned(),
        model_id: "fake-fast".to_owned(),
        model_variant: None,
        agent_id: None,
        runtime_mode: *rng.pick(&[
            RuntimeMode::ReadOnly,
            RuntimeMode::Auto,
            RuntimeMode::AutoAcceptEdits,
            RuntimeMode::FullAccess,
        ]),
        worktree: rng.bool().then(|| WorktreeInfo {
            path: "/tmp/rucher/property".to_owned(),
            branch: "rucher/property".to_owned(),
        }),
        conversation_rollback: rng.bool(),
    }
}

fn maybe_invalid_config(rng: &mut Rng) -> ThreadConfig {
    let mut config = valid_config(rng);
    if rng.bool() {
        config.title = rng.pick(&["", "   ", "ok"]).to_string();
    }
    if rng.bool() {
        config.provider_id = rng.pick(&["", "  "]).to_string();
    }
    if rng.bool() {
        config.model_id = rng.pick(&["", "  "]).to_string();
    }
    config
}

fn maybe_opt(rng: &mut Rng) -> Option<String> {
    rng.bool().then(|| random_text(rng))
}

fn pick_run(rng: &mut Rng, state: &ThreadState) -> RunId {
    if !state.runs.is_empty() && rng.bool() {
        rng.pick(&state.runs).id
    } else {
        RunId::new()
    }
}

fn pick_message(rng: &mut Rng, state: &ThreadState) -> MessageId {
    if !state.messages.is_empty() && rng.bool() {
        rng.pick(&state.messages).id
    } else {
        MessageId::new()
    }
}

fn pick_permission(rng: &mut Rng, state: &ThreadState) -> PermissionId {
    if !state.pending_permissions.is_empty() && rng.bool() {
        rng.pick(&state.pending_permissions).id
    } else {
        PermissionId::new()
    }
}

fn pick_checkpoint(rng: &mut Rng, state: &ThreadState) -> CheckpointId {
    if !state.checkpoints.is_empty() && rng.bool() {
        rng.pick(&state.checkpoints).id
    } else {
        CheckpointId::new()
    }
}

fn random_attachments(rng: &mut Rng) -> Vec<MessageAttachment> {
    let mut attachments = Vec::new();
    if rng.bool() {
        attachments.push(MessageAttachment::File {
            path: random_text(rng),
            label: maybe_opt(rng),
        });
    }
    if rng.bool() {
        attachments.push(MessageAttachment::Quote {
            path: random_text(rng),
            start_line: rng.next() as u32,
            end_line: rng.next() as u32,
            snippet: random_text(rng),
            comment: maybe_opt(rng),
        });
    }
    attachments
}

fn random_messages(rng: &mut Rng, count: usize, thread_id: ThreadId) -> Vec<Message> {
    (0..count)
        .map(|_| Message {
            id: MessageId::new(),
            thread_id,
            run_id: rng.bool().then(RunId::new),
            role: *rng.pick(&[
                MessageRole::User,
                MessageRole::Assistant,
                MessageRole::System,
            ]),
            content: random_text(rng),
            usage: rng.bool().then(|| Usage {
                input_tokens: rng.next() % 10_000,
                output_tokens: rng.next() % 10_000,
            }),
            attachments: random_attachments(rng),
            created_at: rng.next() as i64,
        })
        .collect()
}

fn random_command(rng: &mut Rng, state: &ThreadState) -> Command {
    match rng.below(25) {
        0 => Command::CreateThread {
            config: if rng.bool() {
                valid_config(rng)
            } else {
                maybe_invalid_config(rng)
            },
        },
        1 => Command::ArchiveThread,
        2 => Command::UnarchiveThread,
        3 => Command::SendMessage {
            content: random_text(rng),
            attachments: random_attachments(rng),
            mode: if rng.bool() {
                SendMode::Queue
            } else {
                SendMode::Steer
            },
        },
        4 => Command::EditQueuedTurn {
            run_id: pick_run(rng, state),
            content: random_text(rng),
        },
        5 => Command::RemoveQueuedTurn {
            run_id: pick_run(rng, state),
        },
        6 => Command::PromoteQueuedTurn {
            run_id: pick_run(rng, state),
        },
        7 => Command::UpdateThread {
            title: maybe_opt(rng),
            provider_id: maybe_opt(rng),
            model_id: maybe_opt(rng),
            model_variant: rng.bool().then(|| maybe_opt(rng)),
            runtime_mode: rng.bool().then(|| {
                *rng.pick(&[
                    RuntimeMode::ReadOnly,
                    RuntimeMode::Auto,
                    RuntimeMode::AutoAcceptEdits,
                    RuntimeMode::FullAccess,
                ])
            }),
            agent_id: maybe_opt(rng),
        },
        8 => Command::OrganizeThread {
            title: maybe_opt(rng),
            pinned: rng.bool().then(|| rng.bool()),
            settled: rng.bool().then(|| rng.bool()),
            snoozed_until: rng.bool().then(|| rng.bool().then(|| rng.next() as i64)),
            mark_read: rng.bool(),
        },
        9 => {
            let count = rng.below(4);
            let thread_id = state.id.unwrap_or_default();
            Command::SeedMessages {
                messages: random_messages(rng, count, thread_id),
            }
        }
        10 => Command::RewindThread {
            from_message_id: pick_message(rng, state),
            restore_files: rng.bool(),
        },
        11 => Command::Stop,
        12 => Command::RespondPermission {
            permission_id: pick_permission(rng, state),
            decision: *rng.pick(&[
                PermissionDecision::AllowOnce,
                PermissionDecision::AllowSession,
                PermissionDecision::Deny,
            ]),
        },
        13 => Command::Rollback {
            checkpoint_id: pick_checkpoint(rng, state),
            conversation_rollback: rng.bool(),
        },
        14 => Command::RunStarted {
            run_id: pick_run(rng, state),
        },
        15 => Command::ProviderTurnCompleted {
            run_id: pick_run(rng, state),
            content: random_text(rng),
            usage: rng.bool().then(|| Usage {
                input_tokens: rng.next() % 10_000,
                output_tokens: rng.next() % 10_000,
            }),
        },
        16 => Command::ProviderTurnFailed {
            run_id: pick_run(rng, state),
            message: random_text(rng),
        },
        17 => Command::ProviderPermissionRequested {
            run_id: pick_run(rng, state),
            tool: random_text(rng),
            detail: random_text(rng),
            risk: maybe_opt(rng),
        },
        18 => Command::RunCancelled {
            run_id: pick_run(rng, state),
        },
        19 => Command::InterruptRun {
            run_id: pick_run(rng, state),
        },
        20 => Command::CheckpointCaptured {
            run_id: pick_run(rng, state),
            commit: format!("{:040x}", rng.next()),
            git_ref: format!("refs/rucher/checkpoints/{}", rng.next()),
        },
        21 => Command::RestoreCheckpoint {
            restore_id: RestoreId::new(),
            checkpoint_id: pick_checkpoint(rng, state),
            conversation_rollback: rng.bool(),
            agent_delegates: rng.bool(),
        },
        22 => Command::RestoreToMessage {
            restore_id: RestoreId::new(),
            from_message_id: pick_message(rng, state),
            conversation_rollback: rng.bool(),
            agent_delegates: rng.bool(),
            restore_files: rng.bool(),
        },
        23 => Command::RestoreCompleted {
            restore_id: state
                .pending_restore
                .as_ref()
                .map(|pending| pending.restore_id)
                .unwrap_or_default(),
        },
        _ => Command::RestoreFailed {
            restore_id: state
                .pending_restore
                .as_ref()
                .map(|pending| pending.restore_id)
                .unwrap_or_default(),
            error: "restore refusée (propriétés)".to_owned(),
        },
    }
}

/// Commande qui fait progresser un état valide (pour atteindre des états profonds).
fn sensible_command(rng: &mut Rng, state: &ThreadState) -> Option<Command> {
    match state.lifecycle {
        ThreadLifecycle::New => Some(Command::CreateThread {
            config: valid_config(rng),
        }),
        ThreadLifecycle::Archived => Some(Command::UnarchiveThread),
        ThreadLifecycle::Active => {
            if let Some(pending) = &state.pending_restore {
                return Some(if rng.bool() {
                    Command::RestoreCompleted {
                        restore_id: pending.restore_id,
                    }
                } else {
                    Command::RestoreFailed {
                        restore_id: pending.restore_id,
                        error: "restore refusée (propriétés)".to_owned(),
                    }
                });
            }
            if let Some(active_id) = state.active_run {
                let run = state.run(active_id)?;
                match run.status {
                    RunStatus::Queued => Some(Command::RunStarted { run_id: active_id }),
                    RunStatus::Running => {
                        if rng.bool() {
                            Some(Command::ProviderTurnCompleted {
                                run_id: active_id,
                                content: random_text(rng),
                                usage: None,
                            })
                        } else {
                            Some(Command::ProviderPermissionRequested {
                                run_id: active_id,
                                tool: "shell".to_owned(),
                                detail: "ls".to_owned(),
                                risk: None,
                            })
                        }
                    }
                    RunStatus::WaitingPermission => {
                        let permission = state.pending_permissions.first()?.id;
                        Some(Command::RespondPermission {
                            permission_id: permission,
                            decision: PermissionDecision::AllowOnce,
                        })
                    }
                    _ => None,
                }
            } else if rng.bool() {
                Some(Command::SendMessage {
                    content: random_text(rng),
                    attachments: Vec::new(),
                    mode: SendMode::Queue,
                })
            } else if let Some(checkpoint) = state.checkpoints.last() {
                Some(Command::Rollback {
                    checkpoint_id: checkpoint.id,
                    conversation_rollback: true,
                })
            } else if let Some(message) = state.messages.last() {
                Some(Command::RewindThread {
                    from_message_id: message.id,
                    restore_files: false,
                })
            } else {
                Some(Command::CheckpointCaptured {
                    run_id: RunId::new(),
                    commit: "abcdef1".to_owned(),
                    git_ref: "refs/rucher/checkpoints/property".to_owned(),
                })
            }
        }
    }
}

#[derive(Default)]
struct Coverage {
    created: bool,
    queued: bool,
    completed: bool,
    permission: bool,
    checkpoint: bool,
    rewound: bool,
    rollback: bool,
}

#[test]
fn randomized_command_sequences_preserve_invariants_and_determinism() {
    let mut coverage = Coverage::default();
    for seed in 0..16u64 {
        let mut rng = Rng::new(0x5EED + seed);
        let mut state = ThreadState::new();
        for step in 0..250usize {
            let command = if rng.below(10) < 4 {
                sensible_command(&mut rng, &state)
                    .unwrap_or_else(|| random_command(&mut rng, &state))
            } else {
                random_command(&mut rng, &state)
            };
            let ctx = CommandContext::new(1_000 + step as i64 * 10);
            let first = decide(&state, command.clone(), &ctx);
            let second = decide(&state, command.clone(), &ctx);
            assert_eq!(
                first, second,
                "decide doit être déterministe (seed={seed}, step={step}, cmd={command:?})"
            );
            if let Ok(events) = first {
                let effects = effects_for(&events);
                let expected_thread = state.id.unwrap_or(ctx.thread_id);
                for event in &events {
                    let _ = event.at();
                    let _ = event.kind();
                    match event {
                        Event::ThreadCreated { .. } => coverage.created = true,
                        Event::TurnQueued { .. } => coverage.queued = true,
                        Event::RunCompleted { .. } => coverage.completed = true,
                        Event::PermissionRequested { .. } => coverage.permission = true,
                        Event::CheckpointRecorded { .. } => coverage.checkpoint = true,
                        Event::ThreadRewound { .. } => coverage.rewound = true,
                        Event::RestoreRequested { .. } => coverage.rollback = true,
                        _ => {}
                    }
                }
                for effect in &effects {
                    assert_eq!(
                        effect.thread_id(),
                        expected_thread,
                        "effet d'un autre thread (seed={seed}, step={step})"
                    );
                }
                let mut next = state.clone();
                next.apply_all(&events);
                next.check_invariants().unwrap_or_else(|err| {
                    panic!("invariants rompus (seed={seed}, step={step}, cmd={command:?}): {err}")
                });
                state = next;
            }
        }
    }
    assert!(coverage.created, "aucun ThreadCreated généré");
    assert!(coverage.queued, "aucun TurnQueued généré");
    assert!(coverage.completed, "aucun RunCompleted généré");
    assert!(coverage.permission, "aucune PermissionRequested générée");
    assert!(coverage.checkpoint, "aucun CheckpointRecorded généré");
    assert!(coverage.rollback, "aucun RestoreRequested généré");
}
