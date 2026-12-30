use std::path::Path;

use std::sync::Arc;

use rucher_core::{Command, Effect};
use rucher_protocol::{CheckpointId, RunId, ThreadId};
use rucher_providers::ProviderRegistry;
use rucher_store::Store;
use rucher_vcs::Vcs;

use crate::{EffectError, EffectExecutor, Orchestrator};

const MAX_CHECKPOINTS_PER_THREAD: usize = 10;

/// Exécuteur d'effets VCS : capture de checkpoints et rollback des fichiers.
pub struct VcsExecutor {
    vcs: Arc<Vcs>,
    orchestrator: Orchestrator,
    store: Store,
    registry: Option<Arc<ProviderRegistry>>,
}

impl VcsExecutor {
    pub fn new(vcs: Arc<Vcs>, orchestrator: Orchestrator, store: Store) -> Self {
        Self {
            vcs,
            orchestrator,
            store,
            registry: None,
        }
    }

    /// Permet le rollback conversationnel provider avant la restauration Git.
    pub fn with_registry(mut self, registry: Arc<ProviderRegistry>) -> Self {
        self.registry = Some(registry);
        self
    }

    async fn capture_checkpoint(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
    ) -> Result<(), EffectError> {
        let detail = self
            .store
            .load_thread_detail(thread_id)
            .await
            .map_err(|err| EffectError::new(err.to_string()))?
            .ok_or_else(|| EffectError::new(format!("thread {thread_id} introuvable")))?;
        let Some(worktree) = detail.summary.worktree.as_ref() else {
            // Thread sans worktree : pas de snapshot Git.
            return Ok(());
        };
        let path = Path::new(&worktree.path);
        if !path.exists() {
            return Err(EffectError::new(format!(
                "worktree introuvable: {}",
                worktree.path
            )));
        }
        let checkpoint = self
            .vcs
            .capture_checkpoint(path, thread_id, run_id)
            .await
            .map_err(|err| EffectError::new(err.to_string()))?;
        self.orchestrator
            .submit_internal(
                thread_id,
                Command::CheckpointCaptured {
                    run_id,
                    commit: checkpoint.commit,
                    git_ref: checkpoint.git_ref,
                },
            )
            .await
            .map_err(|err| EffectError::new(err.to_string()))?;
        self.prune_old_checkpoints(thread_id, path).await;
        Ok(())
    }

    async fn prune_old_checkpoints(&self, thread_id: ThreadId, worktree: &Path) {
        let Ok(Some(detail)) = self.store.load_thread_detail(thread_id).await else {
            return;
        };
        if detail.checkpoints.len() <= MAX_CHECKPOINTS_PER_THREAD {
            return;
        }
        let excess = detail.checkpoints.len() - MAX_CHECKPOINTS_PER_THREAD;
        for checkpoint in detail.checkpoints.iter().take(excess) {
            match self
                .vcs
                .delete_checkpoint_ref(worktree, &checkpoint.git_ref)
                .await
            {
                Ok(()) => {
                    if let Err(err) = self.store.delete_checkpoint(checkpoint.id).await {
                        tracing::warn!(error = %err, "failed to delete checkpoint projection");
                    }
                }
                Err(err) => {
                    tracing::warn!(git_ref = %checkpoint.git_ref, error = %err, "failed to delete checkpoint ref");
                }
            }
        }
    }

    async fn rollback(
        &self,
        thread_id: ThreadId,
        checkpoint_id: CheckpointId,
    ) -> Result<(), EffectError> {
        let detail = self
            .store
            .load_thread_detail(thread_id)
            .await
            .map_err(|err| EffectError::new(err.to_string()))?
            .ok_or_else(|| EffectError::new(format!("thread {thread_id} introuvable")))?;
        let checkpoint = detail
            .checkpoints
            .iter()
            .find(|checkpoint| checkpoint.id == checkpoint_id)
            .ok_or_else(|| EffectError::new(format!("checkpoint {checkpoint_id} introuvable")))?;
        let Some(worktree) = detail.summary.worktree.as_ref() else {
            return Ok(());
        };
        let path = Path::new(&worktree.path);
        if !path.exists() {
            return Err(EffectError::new(format!(
                "worktree introuvable: {}",
                worktree.path
            )));
        }
        // 1) Rollback conversationnel provider AVANT tout accès filesystem.
        if let Some(registry) = &self.registry {
            let provider_id = detail.summary.provider_id.clone();
            let turns = detail
                .runs
                .iter()
                .filter(|run| run.created_at > checkpoint.created_at && run.started_at.is_some())
                .count();
            // Garde de sécurité : un agent délégant ne doit jamais déclencher
            // de rollback conversationnel natif (plusieurs tours par run).
            let agent_delegates = detail
                .summary
                .agent_id
                .as_deref()
                .and_then(|id| registry.agents().get(id))
                .is_some_and(|agent| agent.delegates);
            if let Some(provider) = registry.get(&provider_id)
                && provider.info().capabilities.conversation_rollback
                && !agent_delegates
                && turns > 0
            {
                let resume_id =
                    crate::provider_runtime::stored_resume_id(&self.store, thread_id, &provider_id)
                        .await;
                provider
                    .rollback_conversation(thread_id, resume_id, turns)
                    .await
                    .map_err(|err| {
                        EffectError::new(format!("rollback conversationnel provider échoué: {err}"))
                    })?;
            }
        }
        // 2) Restauration des fichiers suivis.
        self.vcs
            .restore_checkpoint(path, &checkpoint.commit)
            .await
            .map_err(|err| EffectError::new(err.to_string()))?;
        Ok(())
    }
}

impl EffectExecutor for VcsExecutor {
    async fn execute(&self, effect: Effect) -> Result<(), EffectError> {
        match effect {
            Effect::CaptureCheckpoint { thread_id, run_id } => {
                self.capture_checkpoint(thread_id, run_id).await
            }
            Effect::Rollback {
                thread_id,
                checkpoint_id,
                ..
            } => self.rollback(thread_id, checkpoint_id).await,
            Effect::StartRun { .. }
            | Effect::CancelRun { .. }
            | Effect::RespondPermission { .. } => Ok(()),
        }
    }
}
