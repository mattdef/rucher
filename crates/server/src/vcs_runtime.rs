use std::path::{Path, PathBuf};

use std::sync::Arc;

use rucher_core::{Command, DomainError, Effect, RestoreStrategy};
use rucher_protocol::{CheckpointId, RestoreId, RunId, ThreadDetail, ThreadId};
use rucher_store::Store;
use rucher_vcs::Vcs;

use crate::registry::SharedRegistry;
use crate::{EffectError, EffectExecutor, Orchestrator, OrchestratorError};

const MAX_CHECKPOINTS_PER_THREAD: usize = 10;

/// Exécuteur d'effets VCS : capture de checkpoints et rollback des fichiers.
pub struct VcsExecutor {
    vcs: Arc<Vcs>,
    orchestrator: Orchestrator,
    store: Store,
    registry: Option<SharedRegistry>,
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
    pub fn with_registry(mut self, registry: impl Into<SharedRegistry>) -> Self {
        self.registry = Some(registry.into());
        self
    }

    /// Dépôt Git du thread : son worktree s'il en a un, sinon le répertoire
    /// du projet quand celui-ci est un dépôt Git (thread créé avec
    /// `useWorktree=false`). `None` pour un projet local sans Git (no-op).
    async fn git_repo_path(&self, detail: &ThreadDetail) -> Result<Option<PathBuf>, EffectError> {
        self.git_repo_path_for(detail.summary.worktree.as_ref(), detail.summary.project_id)
            .await
    }

    /// Variante ciblée de [`VcsExecutor::git_repo_path`] depuis les métadonnées
    /// Git du thread (`thread_git_info`, table `threads` uniquement).
    async fn git_repo_path_for(
        &self,
        worktree: Option<&rucher_protocol::WorktreeInfo>,
        project_id: rucher_protocol::ProjectId,
    ) -> Result<Option<PathBuf>, EffectError> {
        if let Some(worktree) = worktree {
            return Ok(Some(PathBuf::from(&worktree.path)));
        }
        match self.store.get_project(project_id).await {
            Ok(Some(project)) if project.is_git => Ok(Some(PathBuf::from(project.path))),
            Ok(_) => Ok(None),
            Err(err) => Err(EffectError::new(err.to_string())),
        }
    }

    async fn capture_checkpoint(
        &self,
        thread_id: ThreadId,
        run_id: RunId,
    ) -> Result<(), EffectError> {
        // Requêtes ciblées uniquement (ni le détail complet ni ses messages) :
        // existence du thread + chemin Git via `thread_git_info`, existence
        // du run via `get_run`.
        let info = self
            .store
            .thread_git_info(thread_id)
            .await
            .map_err(|err| EffectError::new(err.to_string()))?
            .ok_or_else(|| EffectError::new(format!("thread {thread_id} introuvable")))?;
        // Idempotence : un run déjà tronqué par une restauration entre-temps
        // n'a plus de checkpoint à capturer (ack, pas de retry jusqu'à dead).
        if self
            .store
            .get_run(thread_id, run_id)
            .await
            .map_err(|err| EffectError::new(err.to_string()))?
            .is_none()
        {
            return Ok(());
        }
        let Some(path) = self
            .git_repo_path_for(info.worktree.as_ref(), info.project_id)
            .await?
        else {
            // Projet local sans Git : pas de snapshot Git.
            return Ok(());
        };
        if !path.exists() {
            return Err(EffectError::new(format!(
                "dépôt Git introuvable: {}",
                path.display()
            )));
        }
        let path = path.as_path();
        let checkpoint = self
            .vcs
            .capture_checkpoint(path, thread_id, run_id)
            .await
            .map_err(|err| EffectError::new(err.to_string()))?;
        match self
            .orchestrator
            .submit_internal(
                thread_id,
                Command::CheckpointCaptured {
                    run_id,
                    commit: checkpoint.commit,
                    git_ref: checkpoint.git_ref,
                },
            )
            .await
        {
            Ok(_) => {}
            // Run supprimé entre la capture et le commit : ack idempotent.
            Err(OrchestratorError::Domain(DomainError::RunNotFound(_))) => return Ok(()),
            Err(err) => return Err(EffectError::new(err.to_string())),
        }
        self.prune_old_checkpoints(thread_id, path).await;
        Ok(())
    }

    async fn prune_old_checkpoints(&self, thread_id: ThreadId, git_path: &Path) {
        // Liste ciblée des checkpoints (même ordre que le détail : les plus
        // anciens d'abord), sans charger threads/messages/runs.
        let Ok(Some(checkpoints)) = self.store.list_checkpoints(thread_id).await else {
            return;
        };
        if checkpoints.len() <= MAX_CHECKPOINTS_PER_THREAD {
            return;
        }
        let excess = checkpoints.len() - MAX_CHECKPOINTS_PER_THREAD;
        for checkpoint in checkpoints.iter().take(excess) {
            match self
                .vcs
                .delete_checkpoint_ref(git_path, &checkpoint.git_ref)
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

    fn native_marker(restore_id: RestoreId) -> String {
        format!("restore_native_done:{restore_id}")
    }

    fn git_marker(restore_id: RestoreId) -> String {
        format!("restore_git_done:{restore_id}")
    }

    async fn marker_done(&self, key: &str) -> bool {
        match self.store.get_meta(key.to_owned()).await {
            Ok(value) => value.is_some(),
            Err(err) => {
                tracing::warn!(key, error = %err, "failed to read restore marker");
                false
            }
        }
    }

    async fn set_marker(&self, key: &str) {
        if let Err(err) = self.store.set_meta(key.to_owned(), "1".to_owned()).await {
            tracing::warn!(key, error = %err, "failed to persist restore marker");
        }
    }

    async fn clear_markers(&self, restore_id: RestoreId) {
        for key in [
            Self::native_marker(restore_id),
            Self::git_marker(restore_id),
        ] {
            if let Err(err) = self.store.delete_meta(key.clone()).await {
                tracing::warn!(key, error = %err, "failed to clear restore marker");
            }
        }
    }

    /// Compensation symétrique après un rollback provider déjà appliqué mais
    /// une restauration Git échouée (ou un `RestoreCompleted` rejeté alors
    /// que le domaine est resté intact) : l'arbre de sécurité est restauré
    /// pour recoller au domaine intact, et la session provider — déjà
    /// tronquée côté provider — est invalidée pour forcer une reconstruction
    /// Handoff au prochain tour.
    async fn compensate_after_native(
        &self,
        thread_id: ThreadId,
        git_path: Option<&Path>,
        safety_commit: Option<&str>,
    ) {
        if let Err(err) = self
            .store
            .delete_meta(format!("provider_session:{thread_id}"))
            .await
        {
            tracing::warn!(%thread_id, error = %err, "failed to invalidate provider session during restore compensation");
        }
        if let (Some(path), Some(safety)) = (git_path, safety_commit)
            && let Err(err) = self.vcs.restore_checkpoint_exact(path, safety, None).await
        {
            tracing::warn!(%thread_id, error = %err, "failed to restore safety snapshot during restore compensation");
        }
    }

    /// Signale l'échec d'une restauration au domaine et acquitte l'effet
    /// (pas de retry outbox : l'échec est visible via `RestoreFailed`).
    /// Une restauration déjà soldée (`RestoreNotPending`) ou un thread
    /// disparu sont acquittés : la restauration n'est plus bloquée.
    async fn fail_restore(
        &self,
        thread_id: ThreadId,
        restore_id: RestoreId,
        error: String,
    ) -> Result<(), EffectError> {
        match self
            .orchestrator
            .submit_internal(thread_id, Command::RestoreFailed { restore_id, error })
            .await
        {
            Ok(_) => Ok(()),
            Err(
                OrchestratorError::Domain(DomainError::RestoreNotPending(_))
                | OrchestratorError::ThreadNotFound(_),
            ) => Ok(()),
            Err(err) => Err(EffectError::new(err.to_string())),
        }
    }

    /// Exécuteur unique de restauration : snapshot de sécurité → rollback
    /// conversationnel natif (si stratégie `Native`) → restauration Git
    /// exacte → `RestoreCompleted`/`RestoreFailed` dans le domaine.
    ///
    /// Idempotent sous retry outbox : restauration déjà soldée acquittée
    /// sans mutation, safety réutilisée, marqueurs natif/Git persistés pour
    /// ne jamais rejouer un rollback déjà appliqué, erreurs systématiquement
    /// converties en `RestoreFailed` (sauf échec transitoire du commit
    /// terminal, rejoué sans répétition des mutations).
    async fn restore(
        &self,
        thread_id: ThreadId,
        restore_id: RestoreId,
        checkpoint_id: Option<CheckpointId>,
        run_ids: Vec<RunId>,
        strategy: RestoreStrategy,
        restore_files: bool,
    ) -> Result<(), EffectError> {
        let detail = match self.store.load_thread_detail(thread_id).await {
            Ok(Some(detail)) => detail,
            Ok(None) => {
                return self
                    .fail_restore(
                        thread_id,
                        restore_id,
                        format!("thread {thread_id} introuvable"),
                    )
                    .await;
            }
            Err(err) => {
                return self
                    .fail_restore(
                        thread_id,
                        restore_id,
                        format!("chargement du thread échoué: {err}"),
                    )
                    .await;
            }
        };
        // Idempotence (retry outbox) : restauration déjà soldée par une
        // tentative précédente, ou effet périmé pour une autre restauration
        // → acquitter sans rien refaire (ni resnapshot de sécurité, ni
        // double rollback provider, ni seconde troncature).
        if detail.summary.pending_restore != Some(restore_id) {
            tracing::warn!(
                %thread_id,
                %restore_id,
                pending = ?detail.summary.pending_restore,
                "restore effect for a restore that is no longer pending; acking as no-op"
            );
            return Ok(());
        }
        // Dépôt Git : worktree du thread, sinon dépôt projet (thread sans
        // worktree d'un projet Git). `None` = projet local sans Git.
        let git_path = match self.git_repo_path(&detail).await {
            Ok(path) => path,
            Err(err) => {
                return self
                    .fail_restore(
                        thread_id,
                        restore_id,
                        format!("résolution du dépôt Git échouée: {err}"),
                    )
                    .await;
            }
        };
        // Le dépôt n'est validé que si des fichiers sont restaurés : un
        // rewind purement conversationnel réussit sans dépôt Git.
        if restore_files
            && let Some(path) = &git_path
            && !path.exists()
        {
            return self
                .fail_restore(
                    thread_id,
                    restore_id,
                    format!("dépôt Git introuvable: {}", path.display()),
                )
                .await;
        }

        // Commit cible : checkpoint explicite, sinon baseline du dépôt.
        let mut target_commit: Option<String> = None;
        if restore_files {
            if let Some(checkpoint_id) = checkpoint_id {
                match detail
                    .checkpoints
                    .iter()
                    .find(|checkpoint| checkpoint.id == checkpoint_id)
                {
                    Some(checkpoint) => target_commit = Some(checkpoint.commit.clone()),
                    None => {
                        return self
                            .fail_restore(
                                thread_id,
                                restore_id,
                                format!("checkpoint {checkpoint_id} introuvable"),
                            )
                            .await;
                    }
                }
            }
            if target_commit.is_none()
                && let Some(path) = &git_path
            {
                match self
                    .vcs
                    .resolve_ref(path, &Vcs::baseline_ref(thread_id))
                    .await
                {
                    Ok(commit) => target_commit = commit,
                    Err(err) => {
                        return self
                            .fail_restore(
                                thread_id,
                                restore_id,
                                format!("résolution de la baseline échouée: {err}"),
                            )
                            .await;
                    }
                }
            }
            if git_path.is_some() && target_commit.is_none() {
                return self
                    .fail_restore(
                        thread_id,
                        restore_id,
                        "aucun checkpoint ni baseline disponible pour restaurer les fichiers"
                            .to_owned(),
                    )
                    .await;
            }
        }

        // 1) Snapshot de sécurité non destructif, avant toute écriture (pas
        // de restauration de fichiers → pas de snapshot). `capture_safety`
        // est idempotent par `restore_id` : un retry réutilise la ref
        // existante au lieu de la réécrire avec l'arbre déjà restauré.
        let mut safety_commit: Option<String> = None;
        if restore_files && let Some(path) = &git_path {
            match self.vcs.capture_safety(path, thread_id, restore_id).await {
                Ok(safety) => safety_commit = Some(safety.commit),
                Err(err) => {
                    return self
                        .fail_restore(
                            thread_id,
                            restore_id,
                            format!("snapshot de sécurité impossible: {err}"),
                        )
                        .await;
                }
            }
            if let Err(err) = self.vcs.prune_safety_refs(path, thread_id, 5).await {
                tracing::warn!(error = %err, "failed to prune safety refs");
            }
        }

        // 2) Rollback conversationnel natif AVANT la restauration Git : son
        //    échec laisse fichiers et messages intacts. Ordre retenu :
        //    safety → natif → Git exact → commit domaine. Un échec Git
        //    après natif est compensé (étape 3) ; un marqueur persistant
        //    empêche un retry de rejouer le rollback une seconde fois.
        let native_key = Self::native_marker(restore_id);
        let mut native_applied =
            strategy == RestoreStrategy::Native && self.marker_done(&native_key).await;
        if strategy == RestoreStrategy::Native
            && !native_applied
            && let Some(registry) = &self.registry
        {
            let provider_id = detail.summary.provider_id.clone();
            let turns = detail
                .runs
                .iter()
                .filter(|run| run_ids.contains(&run.id) && run.started_at.is_some())
                .count();
            if turns > 0
                && let Some(provider) = registry.get(&provider_id)
            {
                let resume_id =
                    crate::provider_runtime::stored_resume_id(&self.store, thread_id, &provider_id)
                        .await;
                if let Err(err) = provider
                    .rollback_conversation(thread_id, resume_id, turns)
                    .await
                {
                    return self
                        .fail_restore(
                            thread_id,
                            restore_id,
                            format!("rollback conversationnel provider échoué: {err}"),
                        )
                        .await;
                }
                self.set_marker(&native_key).await;
                native_applied = true;
            }
        }

        // 3) Restauration Git exacte (sans objet si pas de dépôt Git). En cas
        //    d'échec après un rollback natif appliqué, compensation
        //    symétrique avant `RestoreFailed` : restaurer la safety et
        //    invalider la session provider (voir `compensate_after_native`).
        let git_key = Self::git_marker(restore_id);
        if restore_files
            && !self.marker_done(&git_key).await
            && let (Some(path), Some(commit)) = (&git_path, &target_commit)
        {
            match self
                .vcs
                .restore_checkpoint_exact(path, commit, safety_commit.as_deref())
                .await
            {
                Ok(()) => self.set_marker(&git_key).await,
                Err(err) => {
                    if native_applied {
                        self.compensate_after_native(
                            thread_id,
                            git_path.as_deref(),
                            safety_commit.as_deref(),
                        )
                        .await;
                    }
                    let failed = self
                        .fail_restore(
                            thread_id,
                            restore_id,
                            format!("restauration Git échouée: {err}"),
                        )
                        .await;
                    if failed.is_ok() {
                        self.clear_markers(restore_id).await;
                    }
                    return failed;
                }
            }
        }

        // 4) Succès : troncature (+ invalidation Handoff) dans la transaction
        //    de commit de `RestoreCompleted`. Un échec de commit transitoire
        //    est rejoué par l'outbox en mode idempotent (pending encore
        //    présent, marqueurs natif/Git déjà posés, safety réutilisée) ;
        //    un rejet `RestoreNotPending` signifie déjà soldé — si le
        //    domaine est resté intact (runs toujours présents), compenser
        //    par la safety, sinon acquitter sans toucher au disque.
        match self
            .orchestrator
            .submit_internal(thread_id, Command::RestoreCompleted { restore_id })
            .await
        {
            Ok(_) => {}
            Err(OrchestratorError::Domain(DomainError::RestoreNotPending(_))) => {
                let intact = self
                    .store
                    .load_thread_detail(thread_id)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|fresh| fresh.runs.iter().any(|run| run_ids.contains(&run.id)));
                if intact && native_applied {
                    self.compensate_after_native(
                        thread_id,
                        git_path.as_deref(),
                        safety_commit.as_deref(),
                    )
                    .await;
                }
            }
            Err(err) => return Err(EffectError::new(err.to_string())),
        }

        // 5) Nettoyage des refs des checkpoints des runs retirés, seulement
        //    après le commit réussi (best-effort) : un crash avant ne laisse
        //    que des refs orphelines, jamais un domaine divergen­t.
        if let Some(path) = &git_path
            && path.exists()
        {
            for checkpoint in &detail.checkpoints {
                if run_ids.contains(&checkpoint.run_id)
                    && let Err(err) = self
                        .vcs
                        .delete_checkpoint_ref(path, &checkpoint.git_ref)
                        .await
                {
                    tracing::warn!(git_ref = %checkpoint.git_ref, error = %err, "failed to delete removed checkpoint ref");
                }
            }
        }
        self.clear_markers(restore_id).await;
        Ok(())
    }

    /// Ancien effet `Rollback` (rejoué depuis des logs/outbox persistés
    /// avant l'unification) : restauration Git simple, sans machine à
    /// états de restauration. Conservé uniquement pour ce rejeu legacy ;
    /// tout nouveau flux passe par `Effect::Restore` ci-dessus.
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
        let Some(path) = self.git_repo_path(&detail).await? else {
            // Projet local sans Git : no-op.
            return Ok(());
        };
        if !path.exists() {
            return Err(EffectError::new(format!(
                "dépôt Git introuvable: {}",
                path.display()
            )));
        }
        let path = path.as_path();
        // 1) Rollback conversationnel provider AVANT tout accès filesystem.
        if let Some(registry) = &self.registry {
            let provider_id = detail.summary.provider_id.clone();
            let frontier = detail
                .runs
                .iter()
                .position(|run| run.id == checkpoint.run_id)
                .unwrap_or(usize::MAX);
            let turns = detail
                .runs
                .iter()
                .enumerate()
                .filter(|(index, run)| *index > frontier && run.started_at.is_some())
                .count();
            // Garde de sécurité : un agent délégant ne doit jamais déclencher
            // de rollback conversationnel natif (plusieurs tours par run).
            let agent_delegates = match detail.summary.agent_id.as_deref() {
                Some(agent_id) => registry
                    .agents()
                    .get(agent_id)
                    .is_some_and(|agent| agent.delegates),
                None => false,
            };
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
            Effect::Restore {
                thread_id,
                restore_id,
                checkpoint_id,
                run_ids,
                strategy,
                restore_files,
            } => {
                self.restore(
                    thread_id,
                    restore_id,
                    checkpoint_id,
                    run_ids,
                    strategy,
                    restore_files,
                )
                .await
            }
            Effect::StartRun { .. }
            | Effect::CancelRun { .. }
            | Effect::RespondPermission { .. } => Ok(()),
        }
    }
}
