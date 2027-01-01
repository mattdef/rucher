use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use rucher_core::Effect;
use rucher_store::{Lane, Store, StoreError};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{error, warn};

use crate::now_ms;

/// Erreur d'exécution d'un effet (déclenche un retry avec backoff dans l'outbox).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct EffectError {
    pub message: String,
}

impl EffectError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// Exécuteur des effets outbox (providers, VCS ou simulation de test).
pub trait EffectExecutor: Send + Sync + 'static {
    fn execute(&self, effect: Effect) -> impl Future<Output = Result<(), EffectError>> + Send;
}

/// Réglages des workers d'effets.
#[derive(Debug, Clone)]
pub struct WorkerConfig {
    /// Durée du bail avant qu'un effet loué puisse être repris.
    pub lease_ms: i64,
    /// Intervalle de sondage quand aucune voie n'a d'effet prêt.
    pub poll_interval: Duration,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            lease_ms: 30_000,
            poll_interval: Duration::from_millis(25),
        }
    }
}

/// Consomme l'outbox et exécute les effets, une voie par tâche.
pub struct EffectWorker<E: EffectExecutor> {
    store: Store,
    executor: Arc<E>,
    config: WorkerConfig,
}

impl<E: EffectExecutor> EffectWorker<E> {
    pub fn new(store: Store, executor: Arc<E>, config: WorkerConfig) -> Self {
        Self {
            store,
            executor,
            config,
        }
    }

    pub fn config(&self) -> &WorkerConfig {
        &self.config
    }

    /// Réclame et exécute au plus un effet de la voie `lane`.
    ///
    /// Retourne `true` si un effet a été traité (succès → ack, échec → retry).
    pub async fn process_next(&self, lane: Lane) -> Result<bool, StoreError> {
        let now = now_ms();
        let Some(item) = self
            .store
            .claim_outbox(lane, now, self.config.lease_ms)
            .await?
        else {
            return Ok(false);
        };

        let outcome = self.executor.execute(item.effect.clone()).await;
        match outcome {
            Ok(()) => {
                if let Err(err) = self.store.ack_outbox(item.id).await {
                    error!(outbox_id = item.id, error = %err, "failed to ack outbox item");
                }
            }
            Err(err) => {
                let message = err.to_string();
                match self
                    .store
                    .retry_outbox(item.id, now_ms(), message.clone())
                    .await
                {
                    Ok(outcome) => warn!(
                        outbox_id = item.id,
                        effect = item.effect.kind(),
                        ?outcome,
                        error = %message,
                        "effect failed, scheduled according to outbox policy"
                    ),
                    Err(retry_err) => error!(
                        outbox_id = item.id,
                        error = %retry_err,
                        "failed to retry outbox item"
                    ),
                }
            }
        }
        Ok(true)
    }

    /// Lance une tâche par voie (`provider` et `vcs`) avec le jeton d'arrêt.
    pub fn spawn(self: Arc<Self>, shutdown: CancellationToken) -> WorkerHandles {
        self.spawn_for(&Lane::ALL, shutdown)
    }

    /// Lance une seule tâche par voie demandée (ex. un exécuteur par voie).
    pub fn spawn_for(
        self: Arc<Self>,
        lanes: &[Lane],
        shutdown: CancellationToken,
    ) -> WorkerHandles {
        let mut handles = Vec::with_capacity(lanes.len());
        for lane in lanes.iter().copied() {
            let worker = Arc::clone(&self);
            let lane_shutdown = shutdown.clone();
            handles.push(tokio::spawn(async move {
                lane_loop(worker, lane, lane_shutdown).await;
            }));
        }
        WorkerHandles { shutdown, handles }
    }
}

async fn lane_loop<E: EffectExecutor>(
    worker: Arc<EffectWorker<E>>,
    lane: Lane,
    shutdown: CancellationToken,
) {
    let notifier = worker.store.outbox_notifier();
    let base = worker.config.poll_interval;
    // Backoff idle progressif : base (25 ms par défaut) doublée à chaque
    // attente pleine, jusqu'à 500 ms (au moins la base configurée).
    let max_idle = Duration::from_millis(500).max(base);
    let mut idle = base;
    loop {
        if shutdown.is_cancelled() {
            break;
        }
        // Enregistrer l'attente AVANT le claim : un commit survenant
        // pendant `process_next` réveille ce futur déjà enregistré
        // (`notify_waiters`), aucun réveil perdu entre claim à vide et attente.
        let notified = notifier.notified();
        tokio::pin!(notified);
        let _ = notified.as_mut().enable();
        match worker.process_next(lane).await {
            Ok(true) => {
                idle = base;
                continue;
            }
            Ok(false) => {
                tokio::select! {
                    () = shutdown.cancelled() => break,
                    _ = &mut notified => {
                        idle = base;
                    }
                    () = tokio::time::sleep(idle) => {
                        idle = idle.checked_mul(2).unwrap_or(max_idle).min(max_idle);
                    }
                }
            }
            Err(err) => {
                error!(%lane, error = %err, "outbox worker error");
                tokio::select! {
                    () = shutdown.cancelled() => break,
                    _ = &mut notified => {
                        idle = base;
                    }
                    () = tokio::time::sleep(idle) => {
                        idle = idle.checked_mul(2).unwrap_or(max_idle).min(max_idle);
                    }
                }
            }
        }
    }
}

/// Poignée d'arrêt des workers d'effets.
pub struct WorkerHandles {
    shutdown: CancellationToken,
    handles: Vec<JoinHandle<()>>,
}

impl WorkerHandles {
    /// Annule les boucles et attend leur terminaison.
    pub async fn shutdown(self) {
        self.shutdown.cancel();
        for handle in self.handles {
            let _ = handle.await;
        }
    }

    /// Annule sans attendre (utile en fin de test).
    pub fn cancel(&self) {
        self.shutdown.cancel();
    }

    /// Vrai si la boucle a été annulée.
    pub fn is_cancelled(&self) -> bool {
        self.shutdown.is_cancelled()
    }
}
