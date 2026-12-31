use std::collections::{HashSet, VecDeque};

use rucher_protocol::{
    Checkpoint, CheckpointId, Message, MessageId, PermissionRequest, RestoreId, Run, RunId,
    RunStatus, ThreadId, ThreadStatus,
};
use serde::{Deserialize, Serialize};

use crate::event::{Event, RestoreStrategy};

/// Restauration en cours (time travel) : posée par `RestoreRequested`, levée
/// par `RestoreCompleted` (avec troncature des identifiants portés) ou par
/// `RestoreFailed` (sans troncature). Tant qu'elle est active, le thread est
/// occupé (`send_message`/`archive_thread` refusés par `decide`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRestore {
    pub restore_id: RestoreId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_id: Option<CheckpointId>,
    pub run_ids: Vec<RunId>,
    pub message_ids: Vec<MessageId>,
    pub strategy: RestoreStrategy,
    #[serde(default)]
    pub restore_files: bool,
}

/// Cycle de vie d'un thread dans le domaine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThreadLifecycle {
    /// Thread pas encore créé (état initial avant `ThreadCreated`).
    #[default]
    New,
    Active,
    Archived,
}

use rucher_protocol::{ProjectId, RuntimeMode, WorktreeInfo};

/// Configuration d'un thread, fixée à sa création puis modifiable via `UpdateThread`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadConfig {
    pub project_id: ProjectId,
    pub title: String,
    pub provider_id: String,
    pub model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_variant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub runtime_mode: RuntimeMode,
    /// Worktree Git associé (créé par le serveur avant l'émission de l'événement).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<WorktreeInfo>,
    /// Capacité du provider au moment de la création (rollback conversationnel).
    pub conversation_rollback: bool,
}

/// État pur d'un thread : messages, runs, permissions en attente et file de tours.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ThreadState {
    pub lifecycle: ThreadLifecycle,
    pub id: Option<ThreadId>,
    pub config: Option<ThreadConfig>,
    pub messages: Vec<Message>,
    pub runs: Vec<Run>,
    /// Run actif (Queued, Running ou WaitingPermission).
    pub active_run: Option<RunId>,
    /// Runs en attente derrière le run actif (ordre de la file).
    pub queue: VecDeque<RunId>,
    pub pending_permissions: Vec<PermissionRequest>,
    pub checkpoints: Vec<Checkpoint>,
    /// Restauration en cours (`RestoreRequested` non soldé), le cas échéant.
    pub pending_restore: Option<PendingRestore>,
}

impl ThreadState {
    /// État initial d'un thread pas encore créé.
    pub fn new() -> Self {
        Self::default()
    }

    pub fn run(&self, run_id: RunId) -> Option<&Run> {
        self.runs.iter().find(|run| run.id == run_id)
    }

    fn run_mut(&mut self, run_id: RunId) -> Option<&mut Run> {
        self.runs.iter_mut().find(|run| run.id == run_id)
    }

    pub fn active_run(&self) -> Option<&Run> {
        self.active_run.and_then(|run_id| self.run(run_id))
    }

    pub fn active_run_id(&self) -> Option<RunId> {
        self.active_run
    }

    pub fn has_active_run(&self) -> bool {
        self.active_run.is_some()
    }

    /// Vrai si le thread est actif, sans run actif, sans file ni restauration.
    pub fn is_idle(&self) -> bool {
        self.lifecycle == ThreadLifecycle::Active
            && self.active_run.is_none()
            && self.queue.is_empty()
            && self.pending_restore.is_none()
    }

    /// Statut observable du thread pour les résumés et badges du TUI.
    pub fn thread_status(&self) -> ThreadStatus {
        match self.active_run().map(|run| run.status) {
            Some(RunStatus::WaitingPermission) => ThreadStatus::WaitingPermission,
            Some(RunStatus::Queued | RunStatus::Running) => ThreadStatus::Running,
            _ => ThreadStatus::Idle,
        }
    }

    /// Applique un événement à l'état. Fonction pure et déterministe.
    pub fn apply(&mut self, event: &Event) {
        match event {
            Event::ThreadCreated {
                thread_id, config, ..
            } => {
                self.lifecycle = ThreadLifecycle::Active;
                self.id = Some(*thread_id);
                self.config = Some(config.clone());
            }
            Event::ThreadUpdated {
                title,
                provider_id,
                model_id,
                model_variant,
                agent_id,
                runtime_mode,
                ..
            } => {
                if let Some(config) = self.config.as_mut() {
                    config.title = title.clone();
                    config.provider_id = provider_id.clone();
                    config.model_id = model_id.clone();
                    config.model_variant = model_variant.clone();
                    config.agent_id = agent_id.clone();
                    config.runtime_mode = *runtime_mode;
                }
            }
            Event::ThreadOrganized { .. } => {}
            Event::ThreadArchived { .. } => {
                self.lifecycle = ThreadLifecycle::Archived;
            }
            Event::ThreadUnarchived { .. } => {
                if self.lifecycle == ThreadLifecycle::Archived {
                    self.lifecycle = ThreadLifecycle::Active;
                }
            }
            Event::MessageAdded { message } => {
                self.messages.push(message.clone());
            }
            Event::TurnQueued { run } => {
                self.runs.push(run.clone());
                self.queue.push_back(run.id);
            }
            Event::QueuedTurnEdited {
                run_id, content, ..
            } => {
                if let Some(message) = self.messages.iter_mut().find(|message| {
                    message.run_id == Some(*run_id)
                        && message.role == rucher_protocol::MessageRole::User
                }) {
                    message.content = content.clone();
                }
            }
            Event::QueuedTurnRemoved { run_id, .. } => {
                self.queue.retain(|id| id != run_id);
                self.runs.retain(|run| run.id != *run_id);
                self.messages
                    .retain(|message| message.run_id != Some(*run_id));
            }
            Event::RunPromoted { run_id, .. } => {
                if let Some(position) = self.queue.iter().position(|id| id == run_id) {
                    self.queue.remove(position);
                }
                self.active_run = Some(*run_id);
            }
            Event::QueuedTurnPromoted { run_id, .. } => {
                if let Some(position) = self.queue.iter().position(|id| id == run_id) {
                    self.queue.remove(position);
                    self.queue.push_front(*run_id);
                }
            }
            Event::ThreadRewound {
                from_message_id, ..
            } => {
                if let Some(index) = self
                    .messages
                    .iter()
                    .position(|message| message.id == *from_message_id)
                {
                    let removed_messages: Vec<Message> = self.messages.drain(index..).collect();
                    let mut removed_runs: HashSet<RunId> = HashSet::new();
                    for message in &removed_messages {
                        if let Some(run_id) = message.run_id {
                            removed_runs.insert(run_id);
                        }
                    }
                    self.runs.retain(|run| !removed_runs.contains(&run.id));
                    self.queue.retain(|id| !removed_runs.contains(id));
                    self.checkpoints
                        .retain(|checkpoint| !removed_runs.contains(&checkpoint.run_id));
                    self.pending_permissions
                        .retain(|permission| !removed_runs.contains(&permission.run_id));
                    if self.active_run.is_some_and(|id| removed_runs.contains(&id)) {
                        self.active_run = None;
                    }
                }
            }
            Event::RunStarted { run_id, started_at } => {
                if let Some(run) = self.run_mut(*run_id) {
                    run.status = RunStatus::Running;
                    run.started_at = Some(*started_at);
                }
            }
            Event::PermissionRequested { permission } => {
                self.pending_permissions.push(permission.clone());
                if let Some(run) = self.run_mut(permission.run_id) {
                    run.status = RunStatus::WaitingPermission;
                }
            }
            Event::PermissionResolved { permission_id, .. } => {
                self.pending_permissions
                    .retain(|item| item.id != *permission_id);
                if self.pending_permissions.is_empty()
                    && let Some(active_id) = self.active_run
                    && let Some(run) = self.run_mut(active_id)
                    && run.status == RunStatus::WaitingPermission
                {
                    run.status = RunStatus::Running;
                }
            }
            Event::RunCompleted {
                run_id,
                message,
                usage,
                finished_at,
                ..
            } => {
                if let Some(run) = self.run_mut(*run_id) {
                    run.status = RunStatus::Completed;
                    run.error = None;
                    run.usage = *usage;
                    run.finished_at = Some(*finished_at);
                }
                if let Some(message) = message {
                    self.messages.push(message.clone());
                }
                self.finish_active(*run_id);
            }
            Event::RunFailed {
                run_id,
                error,
                finished_at,
                ..
            } => {
                if let Some(run) = self.run_mut(*run_id) {
                    run.status = RunStatus::Failed;
                    run.error = Some(error.clone());
                    run.finished_at = Some(*finished_at);
                }
                self.finish_active(*run_id);
            }
            Event::RunCancelled {
                run_id,
                finished_at,
                ..
            } => {
                if let Some(run) = self.run_mut(*run_id) {
                    run.status = RunStatus::Cancelled;
                    run.finished_at = Some(*finished_at);
                }
                self.finish_active(*run_id);
                self.queue.retain(|id| id != run_id);
            }
            Event::RunInterrupted {
                run_id,
                finished_at,
                ..
            } => {
                if let Some(run) = self.run_mut(*run_id) {
                    run.status = RunStatus::Interrupted;
                    run.finished_at = Some(*finished_at);
                }
                self.finish_active(*run_id);
                self.queue.retain(|id| id != run_id);
            }
            Event::CheckpointRecorded { checkpoint } => {
                self.checkpoints.push(checkpoint.clone());
            }
            // Compatibilité de rejeu : les anciens `RollbackRequested` déjà
            // persistés ne tronquaient rien (l'exécution était un effet
            // séparé) ; on conserve ce comportement pour les anciens logs.
            Event::RollbackRequested { .. } => {}
            Event::RestoreRequested {
                restore_id,
                checkpoint_id,
                run_ids,
                message_ids,
                strategy,
                restore_files,
                ..
            } => {
                // Aucune troncature tant que la restauration n'est pas soldée.
                self.pending_restore = Some(PendingRestore {
                    restore_id: *restore_id,
                    checkpoint_id: *checkpoint_id,
                    run_ids: run_ids.clone(),
                    message_ids: message_ids.clone(),
                    strategy: *strategy,
                    restore_files: *restore_files,
                });
            }
            Event::RestoreCompleted {
                restore_id,
                run_ids,
                message_ids,
                ..
            } => {
                if self
                    .pending_restore
                    .as_ref()
                    .is_some_and(|pending| pending.restore_id == *restore_id)
                {
                    let removed_runs: HashSet<RunId> = run_ids.iter().copied().collect();
                    let removed_messages: HashSet<MessageId> =
                        message_ids.iter().copied().collect();
                    self.messages
                        .retain(|message| !removed_messages.contains(&message.id));
                    self.runs.retain(|run| !removed_runs.contains(&run.id));
                    self.queue.retain(|id| !removed_runs.contains(id));
                    self.checkpoints
                        .retain(|checkpoint| !removed_runs.contains(&checkpoint.run_id));
                    self.pending_permissions
                        .retain(|permission| !removed_runs.contains(&permission.run_id));
                    if self.active_run.is_some_and(|id| removed_runs.contains(&id)) {
                        self.active_run = None;
                    }
                    self.pending_restore = None;
                }
            }
            Event::RestoreFailed { restore_id, .. } => {
                if self
                    .pending_restore
                    .as_ref()
                    .is_some_and(|pending| pending.restore_id == *restore_id)
                {
                    self.pending_restore = None;
                }
            }
        }
    }

    /// Applique une séquence d'événements dans l'ordre.
    pub fn apply_all(&mut self, events: &[Event]) {
        for event in events {
            self.apply(event);
        }
    }

    fn finish_active(&mut self, run_id: RunId) {
        if self.active_run == Some(run_id) {
            self.active_run = None;
        }
        self.pending_permissions
            .retain(|item| item.run_id != run_id);
    }

    /// Vérifie les invariants du domaine (utile en tests et en debug).
    pub fn check_invariants(&self) -> Result<(), String> {
        match self.lifecycle {
            ThreadLifecycle::New => {
                if self.id.is_some()
                    || self.config.is_some()
                    || !self.messages.is_empty()
                    || !self.runs.is_empty()
                    || !self.queue.is_empty()
                    || !self.pending_permissions.is_empty()
                    || !self.checkpoints.is_empty()
                    || self.pending_restore.is_some()
                {
                    return Err("new thread must be empty".to_owned());
                }
                return Ok(());
            }
            ThreadLifecycle::Active | ThreadLifecycle::Archived => {
                if self.id.is_none() || self.config.is_none() {
                    return Err("created thread must have an id and a config".to_owned());
                }
            }
        }

        let mut seen_runs = HashSet::new();
        for run in &self.runs {
            if !seen_runs.insert(run.id) {
                return Err("duplicate run id".to_owned());
            }
        }

        match self.active_run {
            Some(active_id) => {
                let Some(active) = self.run(active_id) else {
                    return Err("active run missing from runs".to_owned());
                };
                if active.status.is_terminal() {
                    return Err("active run must not be terminal".to_owned());
                }
                if self.lifecycle == ThreadLifecycle::Archived {
                    return Err("archived thread must not have an active run".to_owned());
                }
            }
            None => {
                if !self.queue.is_empty() {
                    return Err("queue must be empty without an active run".to_owned());
                }
            }
        }

        let mut seen_queue = HashSet::new();
        for queued_id in &self.queue {
            if self.active_run == Some(*queued_id) {
                return Err("active run must not be in the queue".to_owned());
            }
            if !seen_queue.insert(*queued_id) {
                return Err("duplicate run id in queue".to_owned());
            }
            let Some(queued) = self.run(*queued_id) else {
                return Err("queued run missing from runs".to_owned());
            };
            if queued.status != RunStatus::Queued {
                return Err("queued run must have status Queued".to_owned());
            }
        }
        for run in &self.runs {
            if !run.status.is_terminal()
                && self.active_run != Some(run.id)
                && !seen_queue.contains(&run.id)
            {
                return Err("non-terminal run must be active or queued".to_owned());
            }
        }

        for permission in &self.pending_permissions {
            if self.active_run != Some(permission.run_id) {
                return Err("pending permission must belong to the active run".to_owned());
            }
        }
        if let Some(active) = self.active_run()
            && active.status == RunStatus::WaitingPermission
            && self.pending_permissions.is_empty()
        {
            return Err("waiting run must have a pending permission".to_owned());
        }
        if self.lifecycle == ThreadLifecycle::Archived && !self.pending_permissions.is_empty() {
            return Err("archived thread must not have pending permissions".to_owned());
        }

        let mut seen_checkpoint_runs = HashSet::new();
        for checkpoint in &self.checkpoints {
            if !seen_checkpoint_runs.insert(checkpoint.run_id) {
                return Err("duplicate checkpoint for run".to_owned());
            }
            let Some(run) = self.run(checkpoint.run_id) else {
                return Err("checkpoint references unknown run".to_owned());
            };
            if !run.status.is_terminal() {
                return Err("checkpoint must reference a terminal run".to_owned());
            }
        }

        Ok(())
    }
}
