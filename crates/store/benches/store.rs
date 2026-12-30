//! Benchmarks des requêtes SQLite : lecture des projections et détail de thread.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use rucher_core::{Event, ThreadConfig};
use rucher_protocol::{Message, MessageId, MessageRole, Project, ProjectId, RuntimeMode, ThreadId};
use rucher_store::{CommitBatch, Store};
use tempfile::TempDir;
use tokio::runtime::Runtime;

const THREADS: usize = 12;
const MESSAGES_PER_THREAD: usize = 40;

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
                .block_on(seeded.store.list_threads(true))
                .expect("threads");
            black_box(threads);
        });
    });
    group.finish();
}

criterion_group!(benches, bench_store);
criterion_main!(benches);
