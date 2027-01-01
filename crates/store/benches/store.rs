//! Benchmarks des requêtes SQLite : lecture des projections et détail de thread.

use std::hint::black_box;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use rucher_core::{Event, ThreadConfig};
use rucher_protocol::{Message, MessageId, MessageRole, Project, ProjectId, RuntimeMode, ThreadId};
use rucher_store::{CommitBatch, Lane, Store};
use tempfile::TempDir;
use tokio::runtime::Runtime;

const THREADS: usize = 12;
const MESSAGES_PER_THREAD: usize = 40;

/// Jeu large (Étape 0) : 100 threads × 200 messages de ~4 Ko.
const LARGE_THREADS: usize = 100;
const LARGE_MESSAGES_PER_THREAD: usize = 200;
const LARGE_CONTENT_BYTES: usize = 4096;
/// Mot-clé présent uniquement dans le dernier thread : la recherche doit
/// balayer tous les threads avant de le trouver (pas de sortie anticipée).
const SEARCH_MARKER: &str = "signalunique";

struct Seeded {
    _dir: TempDir,
    store: Store,
    thread_ids: Vec<ThreadId>,
}

fn seeded_store(runtime: &Runtime) -> Seeded {
    let dir = TempDir::new().expect("tempdir");
    let store = Store::open(dir.path().join("bench.db")).expect("open store");
    let thread_ids = runtime.block_on(async {
        let project = Project {
            id: ProjectId::new(),
            name: "bench".to_owned(),
            path: "/repos/bench".to_owned(),
            created_at: 1,
            is_git: true,
        };
        store
            .insert_project(project.clone())
            .await
            .expect("project");
        let mut thread_ids = Vec::with_capacity(THREADS);
        for thread_index in 0..THREADS {
            let thread_id = ThreadId::new();
            let config = ThreadConfig {
                project_id: project.id,
                title: format!("Thread {thread_index}"),
                provider_id: "fake".to_owned(),
                model_id: "fake-fast".to_owned(),
                model_variant: None,
                agent_id: None,
                runtime_mode: RuntimeMode::Auto,
                worktree: None,
                conversation_rollback: true,
            };
            store
                .commit(
                    CommitBatch::new(thread_id, 1_000 + thread_index as i64).with_events(vec![
                        Event::ThreadCreated {
                            thread_id,
                            config,
                            created_at: 1_000 + thread_index as i64,
                        },
                    ]),
                )
                .await
                .expect("thread");
            for message_index in 0..MESSAGES_PER_THREAD {
                let created_at = 2_000 + message_index as i64;
                let message = Message {
                    id: MessageId::new(),
                    thread_id,
                    run_id: None,
                    role: if message_index % 2 == 0 {
                        MessageRole::User
                    } else {
                        MessageRole::Assistant
                    },
                    content: format!(
                        "Message {message_index} avec du contenu représentatif pour le transcript."
                    ),
                    usage: None,
                    attachments: Vec::new(),
                    created_at,
                };
                store
                    .commit(
                        CommitBatch::new(thread_id, created_at)
                            .with_events(vec![Event::MessageAdded { message }]),
                    )
                    .await
                    .expect("message");
            }
            thread_ids.push(thread_id);
        }
        thread_ids
    });
    Seeded {
        _dir: dir,
        store,
        thread_ids,
    }
}

/// Contenu déterministe d'environ `LARGE_CONTENT_BYTES` octets.
fn large_content(thread_index: usize, message_index: usize) -> String {
    let sentence = format!(
        "Thread {thread_index} message {message_index} : paragraphe représentatif du \
         transcript, avec des détails techniques, des compromis discutés et les \
         prochaines étapes envisagées par l'équipe. "
    );
    let mut content = String::with_capacity(LARGE_CONTENT_BYTES);
    while content.len() < LARGE_CONTENT_BYTES {
        content.push_str(&sentence);
    }
    let mut end = LARGE_CONTENT_BYTES.min(content.len());
    while !content.is_char_boundary(end) {
        end -= 1;
    }
    content.truncate(end);
    if thread_index == LARGE_THREADS - 1 {
        // Marqueur de recherche en tête du contenu du dernier thread.
        content.replace_range(..SEARCH_MARKER.len(), SEARCH_MARKER);
    }
    content
}

/// Base volumineuse : 100 threads × 200 messages de ~4 Ko, ensemencée par
/// lots (un commit par thread) pour garder le démarrage du bench raisonnable.
fn seeded_large_store(runtime: &Runtime) -> Seeded {
    let dir = TempDir::new().expect("tempdir");
    let store = Store::open(dir.path().join("bench-large.db")).expect("open store");
    let thread_ids = runtime.block_on(async {
        let project = Project {
            id: ProjectId::new(),
            name: "bench-large".to_owned(),
            path: "/repos/bench-large".to_owned(),
            created_at: 1,
            is_git: true,
        };
        store
            .insert_project(project.clone())
            .await
            .expect("project");
        let mut thread_ids = Vec::with_capacity(LARGE_THREADS);
        for thread_index in 0..LARGE_THREADS {
            let thread_id = ThreadId::new();
            let created_at = 1_000 + thread_index as i64;
            let config = ThreadConfig {
                project_id: project.id,
                title: format!("Thread volumineux {thread_index}"),
                provider_id: "fake".to_owned(),
                model_id: "fake-fast".to_owned(),
                model_variant: None,
                agent_id: None,
                runtime_mode: RuntimeMode::Auto,
                worktree: None,
                conversation_rollback: true,
            };
            let mut events = vec![Event::ThreadCreated {
                thread_id,
                config,
                created_at,
            }];
            for message_index in 0..LARGE_MESSAGES_PER_THREAD {
                events.push(Event::MessageAdded {
                    message: Message {
                        id: MessageId::new(),
                        thread_id,
                        run_id: None,
                        role: if message_index % 2 == 0 {
                            MessageRole::User
                        } else {
                            MessageRole::Assistant
                        },
                        content: large_content(thread_index, message_index),
                        usage: None,
                        attachments: Vec::new(),
                        created_at: 10_000 + message_index as i64,
                    },
                });
            }
            store
                .commit(CommitBatch::new(thread_id, created_at).with_events(events))
                .await
                .expect("thread volumineux");
            thread_ids.push(thread_id);
        }
        thread_ids
    });
    assert_eq!(thread_ids.len(), LARGE_THREADS);
    let seeded = Seeded {
        _dir: dir,
        store,
        thread_ids,
    };
    // Contrôles de cohérence du jeu (une seule fois, hors mesure).
    let threads = runtime
        .block_on(seeded.store.list_threads(true, None))
        .expect("liste volumineuse");
    assert_eq!(threads.len(), LARGE_THREADS);
    let detail = runtime
        .block_on(seeded.store.load_thread_detail(seeded.thread_ids[0]))
        .expect("détail volumineux")
        .expect("thread présent");
    assert_eq!(detail.messages.len(), LARGE_MESSAGES_PER_THREAD);
    assert!(
        detail
            .messages
            .iter()
            .all(|message| !message.content.is_empty())
    );
    seeded
}

fn bench_store(c: &mut Criterion) {
    let runtime = Runtime::new().expect("tokio runtime");
    let seeded = seeded_store(&runtime);

    let mut group = c.benchmark_group("store");
    group.bench_function("load_projections_12_threads_480_messages", |b| {
        b.iter(|| {
            let projections = runtime
                .block_on(seeded.store.load_projections())
                .expect("projections");
            black_box(projections);
        });
    });
    let thread_id = seeded.thread_ids[0];
    group.bench_function("load_thread_detail_40_messages", |b| {
        b.iter(|| {
            let detail = runtime
                .block_on(seeded.store.load_thread_detail(thread_id))
                .expect("detail");
            black_box(detail);
        });
    });
    group.bench_function("list_threads", |b| {
        b.iter(|| {
            let threads = runtime
                .block_on(seeded.store.list_threads(true, None))
                .expect("threads");
            black_box(threads);
        });
    });
    group.finish();

    // --- Jeu large : 100 threads × 200 messages de ~4 Ko -------------------
    let large = seeded_large_store(&runtime);
    let large_thread_id = large.thread_ids[0];
    // L'outbox doit être vide : aucun effet n'est ensemencé et `now = 0`
    // précède toute disponibilité éventuelle, donc `claim_outbox` ne
    // consomme jamais rien pendant la mesure.
    let claimed = runtime
        .block_on(large.store.claim_outbox(Lane::Provider, 0, 1_000))
        .expect("claim initial");
    assert!(claimed.is_none(), "l'outbox du jeu large doit être vide");

    let mut group = c.benchmark_group("store_large_100_threads_200_messages_4kb");
    group.bench_function("list_threads_include_archived", |b| {
        b.iter(|| {
            let threads = runtime
                .block_on(large.store.list_threads(true, None))
                .expect("threads");
            black_box(threads);
        });
    });
    group.bench_function("load_thread_detail_200_messages", |b| {
        b.iter(|| {
            let detail = runtime
                .block_on(large.store.load_thread_detail(large_thread_id))
                .expect("detail");
            black_box(detail);
        });
    });
    group.bench_function("load_thread_states", |b| {
        b.iter(|| {
            let states = runtime
                .block_on(large.store.load_thread_states())
                .expect("states");
            black_box(states);
        });
    });
    let mut commit_now = 100_000_i64;
    group.bench_function("commit_message_added_on_loaded_thread", |b| {
        b.iter_batched(
            || {
                commit_now += 1;
                Message {
                    id: MessageId::new(),
                    thread_id: large_thread_id,
                    run_id: None,
                    role: MessageRole::Assistant,
                    content: large_content(0, LARGE_MESSAGES_PER_THREAD),
                    usage: None,
                    attachments: Vec::new(),
                    created_at: commit_now,
                }
            },
            |message| {
                let now = message.created_at;
                runtime
                    .block_on(
                        large.store.commit(
                            CommitBatch::new(large_thread_id, now)
                                .with_events(vec![Event::MessageAdded { message }]),
                        ),
                    )
                    .expect("commit message");
                black_box(now);
            },
            BatchSize::SmallInput,
        );
    });
    group.bench_function("search_threads_marker_last_thread", |b| {
        b.iter(|| {
            let result = runtime
                .block_on(
                    large
                        .store
                        .search_threads(SEARCH_MARKER.to_owned(), None, true, None),
                )
                .expect("search");
            black_box(result);
        });
    });
    group.bench_function("claim_outbox_empty", |b| {
        b.iter(|| {
            let claimed = runtime
                .block_on(large.store.claim_outbox(Lane::Provider, 0, 1_000))
                .expect("claim");
            black_box(claimed);
        });
    });
    group.finish();
}

criterion_group!(benches, bench_store);
criterion_main!(benches);
