use std::sync::{Arc, Mutex};
use std::time::Duration;

use rucher_core::Effect;
use rucher_protocol::{CheckpointId, RunId, ThreadId};
use rucher_server::{EffectError, EffectExecutor, EffectWorker, WorkerConfig, now_ms};
use rucher_store::{CommitBatch, Lane, Store};
use tempfile::TempDir;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

fn temp_store() -> (TempDir, Store) {
    let dir = TempDir::new().unwrap();
    let store = Store::open(dir.path().join("rucher.db")).unwrap();
    (dir, store)
}

struct RecordingExecutor {
    calls: Mutex<Vec<Effect>>,
    fail: Mutex<Option<String>>,
}

impl RecordingExecutor {
    fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            fail: Mutex::new(None),
        }
    }

    fn calls(&self) -> Vec<Effect> {
        self.calls.lock().unwrap().clone()
    }
}

impl EffectExecutor for RecordingExecutor {
    async fn execute(&self, effect: Effect) -> Result<(), EffectError> {
        self.calls.lock().unwrap().push(effect);
        let failure = self.fail.lock().unwrap().clone();
        match failure {
            Some(message) => Err(EffectError::new(message)),
            None => Ok(()),
        }
    }
}

#[tokio::test]
async fn process_next_acks_success_and_requeues_failure() {
    let (_dir, store) = temp_store();
    let thread_id = ThreadId::new();
    let run_id = RunId::new();
    let start = Effect::StartRun { thread_id, run_id };
    let checkpoint = Effect::CaptureCheckpoint { thread_id, run_id };
    store
        .commit(
            CommitBatch::new(thread_id, now_ms())
                .with_effects(vec![start.clone(), checkpoint.clone()]),
        )
        .await
        .unwrap();

    let executor = Arc::new(RecordingExecutor::new());
    let worker = EffectWorker::new(
        store.clone(),
        Arc::clone(&executor),
        WorkerConfig {
            lease_ms: 5_000,
            poll_interval: Duration::from_millis(5),
        },
    );

    // Succès sur la voie provider : exécuté, puis acquitté.
    assert!(worker.process_next(Lane::Provider).await.unwrap());
    assert_eq!(executor.calls(), vec![start.clone()]);
    assert_eq!(
        store
            .claim_outbox(Lane::Provider, now_ms() + 60_000, 1_000)
            .await
            .unwrap(),
        None
    );
    // Plus rien à faire sur cette voie (l'effet VCS est dans une autre voie).
    assert!(!worker.process_next(Lane::Provider).await.unwrap());

    // Échec sur la voie vcs : l'effet est remis en attente avec backoff.
    *executor.fail.lock().unwrap() = Some("vcs indisponible".to_owned());
    assert!(worker.process_next(Lane::Vcs).await.unwrap());
    let ahead = now_ms() + 5_000;
    let retried = store
        .claim_outbox(Lane::Vcs, ahead, 5_000)
        .await
        .unwrap()
        .expect("effet remis en attente");
    assert_eq!(retried.effect, checkpoint);
    assert_eq!(retried.attempts, 2);
}

struct BlockingProviderExecutor {
    provider_started: Notify,
    release_provider: Notify,
    completed: Mutex<Vec<Effect>>,
}

impl EffectExecutor for BlockingProviderExecutor {
    async fn execute(&self, effect: Effect) -> Result<(), EffectError> {
        if let Effect::StartRun { .. } = &effect {
            self.provider_started.notify_one();
            self.release_provider.notified().await;
        }
        self.completed.lock().unwrap().push(effect);
        Ok(())
    }
}

async fn wait_until(mut predicate: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !predicate() {
        assert!(tokio::time::Instant::now() < deadline, "timeout");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn lanes_are_independent_so_a_blocked_provider_does_not_retain_vcs() {
    let (_dir, store) = temp_store();
    let thread_id = ThreadId::new();
    let run_id = RunId::new();
    let start = Effect::StartRun { thread_id, run_id };
    let checkpoint = Effect::CaptureCheckpoint { thread_id, run_id };
    let rollback = Effect::Rollback {
        thread_id,
        checkpoint_id: CheckpointId::new(),
        run_id,
    };
    store
        .commit(CommitBatch::new(thread_id, now_ms()).with_effects(vec![
            start.clone(),
            checkpoint.clone(),
            rollback.clone(),
        ]))
        .await
        .unwrap();

    let executor = Arc::new(BlockingProviderExecutor {
        provider_started: Notify::new(),
        release_provider: Notify::new(),
        completed: Mutex::new(Vec::new()),
    });
    let worker = Arc::new(EffectWorker::new(
        store.clone(),
        Arc::clone(&executor),
        WorkerConfig {
            lease_ms: 5_000,
            poll_interval: Duration::from_millis(5),
        },
    ));
    let shutdown = CancellationToken::new();
    let handles = worker.spawn(shutdown.clone());

    // La voie provider est bloquée dans StartRun…
    tokio::time::timeout(Duration::from_secs(5), executor.provider_started.notified())
        .await
        .expect("le provider doit démarrer");
    // … pendant que la voie vcs termine ses deux effets.
    wait_until(|| {
        let completed = executor.completed.lock().unwrap();
        completed.contains(&checkpoint) && completed.contains(&rollback)
    })
    .await;
    {
        let completed = executor.completed.lock().unwrap();
        assert!(!completed.contains(&start), "StartRun doit rester bloqué");
    }

    // On libère le provider : StartRun se termine à son tour.
    executor.release_provider.notify_one();
    wait_until(|| executor.completed.lock().unwrap().contains(&start)).await;
    handles.shutdown().await;
    assert!(shutdown.is_cancelled());
}
