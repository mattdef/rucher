//! Benchmarks du domaine pur : `decide` et `effects_for` sur un thread chargé.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use rucher_core::{Command, CommandContext, ThreadConfig, ThreadState, decide, effects_for};
use rucher_protocol::{ProjectId, RuntimeMode, SendMode, Usage};

fn config() -> ThreadConfig {
    ThreadConfig {
        project_id: ProjectId::new(),
        title: "Benchmark".to_owned(),
        provider_id: "fake".to_owned(),
        model_id: "fake-fast".to_owned(),
        model_variant: None,
        agent_id: None,
        runtime_mode: RuntimeMode::Auto,
        worktree: None,
        conversation_rollback: true,
    }
}

fn send(content: &str) -> Command {
    Command::SendMessage {
        content: content.to_owned(),
        attachments: Vec::new(),
        mode: SendMode::Queue,
    }
}

fn seeded_state(turns: usize) -> ThreadState {
    let mut state = ThreadState::new();
    let mut now = 1_000_i64;
    let mut apply = |state: &mut ThreadState, command: Command| {
        now += 10;
        let ctx = CommandContext::new(now);
        let events = decide(state, command, &ctx).expect("commande valide");
        state.apply_all(&events);
    };
    apply(&mut state, Command::CreateThread { config: config() });
    for index in 0..turns {
        apply(&mut state, send(&format!("message {index}")));
        let run_id = state.active_run.expect("run actif");
        apply(&mut state, Command::RunStarted { run_id });
        apply(
            &mut state,
            Command::ProviderTurnCompleted {
                run_id,
                content: "réponse de l'assistant avec un peu de texte".to_owned(),
                usage: Some(Usage {
                    input_tokens: 120,
                    output_tokens: 48,
                }),
            },
        );
    }
    state
}

fn bench_decide(c: &mut Criterion) {
    let state = seeded_state(20);
    let mut now = 100_000_i64;
    c.bench_function("decide/send_message_after_20_turns", |b| {
        b.iter(|| {
            now += 1;
            let ctx = CommandContext::new(now);
            let events = decide(&state, send("Nouveau message"), &ctx).expect("décision");
            black_box(events);
        });
    });

    let mut active_state = seeded_state(20);
    let ctx = CommandContext::new(100_000);
    let events = decide(&active_state, send("En cours"), &ctx).expect("send");
    active_state.apply_all(&events);
    let run_id = active_state.active_run.expect("run actif");
    let events = decide(&active_state, Command::RunStarted { run_id }, &ctx).expect("start");
    active_state.apply_all(&events);
    c.bench_function("decide/provider_turn_completed", |b| {
        b.iter(|| {
            let ctx = CommandContext::new(now);
            let events = decide(
                &active_state,
                Command::ProviderTurnCompleted {
                    run_id,
                    content: "réponse de l'assistant avec un peu de texte".to_owned(),
                    usage: Some(Usage {
                        input_tokens: 120,
                        output_tokens: 48,
                    }),
                },
                &ctx,
            )
            .expect("décision");
            black_box(events);
        });
    });

    c.bench_function("effects_for/send_message", |b| {
        let ctx = CommandContext::new(now);
        let events = decide(&state, send("Nouveau message"), &ctx).expect("décision");
        b.iter(|| {
            black_box(effects_for(black_box(&events)));
        });
    });
}

criterion_group!(benches, bench_decide);
criterion_main!(benches);
