use std::collections::{HashMap, HashSet, VecDeque};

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

/// Copie allégée d'un message gardée dans l'état RAM : seuls les
/// métadonnées utiles à `decide` (`id`, `thread_id`, `run_id`, `role`,
/// `created_at`) sont conservées. Le contenu, les pièces jointes et l'usage
/// restent dans les événements persistés et les projections SQLite
/// (`load_thread_detail` les relit).
fn lightweight_message(message: &Message) -> Message {
    Message {
        id: message.id,
        thread_id: message.thread_id,
        run_id: message.run_id,
        role: message.role,
        content: String::new(),
        usage: None,
        attachments: Vec::new(),
        created_at: message.created_at,
    }
}

/// État pur d'un thread : messages, runs, permissions en attente et file de tours.
///
/// Les `messages` sont des copies allégées (voir [`lightweight_message`]) :
/// ni contenu, ni pièces jointes, ni usage ne sont gardés en RAM.
#[derive(Debug, Clone, Default)]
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
    /// Cache `RunId -> position dans runs` pour `run`/`run_mut` en O(1).
    /// Dérivé de `runs` : reconstruit par `apply` à chaque mutation de
    /// `runs` et par `reindex_runs`. Ignoré par `PartialEq`.
    run_index: HashMap<RunId, usize>,
}

impl PartialEq for ThreadState {
    fn eq(&self, other: &Self) -> bool {
        self.lifecycle == other.lifecycle
            && self.id == other.id
            && self.config == other.config
            && self.messages == other.messages
            && self.runs == other.runs
            && self.active_run == other.active_run
            && self.queue == other.queue
            && self.pending_permissions == other.pending_permissions
            && self.checkpoints == other.checkpoints
            && self.pending_restore == other.pending_restore
    }
}

impl Eq for ThreadState {}

impl ThreadState {
    /// État initial d'un thread pas encore créé.
    pub fn new() -> Self {
        Self::default()
    }

    pub fn run(&self, run_id: RunId) -> Option<&Run> {
        // Chemin rapide via l'index, validé contre `runs` ; repli scan
        // linéaire si l'index est absent ou incohérent (ex. `runs` muté
        // directement via le champ public). `run` ne peut pas réparer
        // l'index (`&self`) : `run_mut`/`reindex_runs` le font.
        if let Some(&index) = self.run_index.get(&run_id)
            && let Some(run) = self.runs.get(index)
            && run.id == run_id
        {
            return Some(run);
        }
        self.runs.iter().find(|run| run.id == run_id)
    }

    fn run_mut(&mut self, run_id: RunId) -> Option<&mut Run> {
        if let Some(&index) = self.run_index.get(&run_id)
            && let Some(run) = self.runs.get(index)
            && run.id == run_id
        {
            return self.runs.get_mut(index);
        }
        // Repli : scan linéaire puis réparation de l'index.
        let position = self.runs.iter().position(|run| run.id == run_id)?;
        self.run_index.insert(run_id, position);
        self.runs.get_mut(position)
    }

    /// Reconstruit l'index `RunId -> position` depuis `runs`.
    ///
    /// À utiliser après avoir rempli `runs` directement (le champ privé
    /// `run_index` empêche la construction littérale externe d'un
    /// `ThreadState` cohérent) — ex. `load_thread_states` côté store.
    /// En présence d'identifiants dupliqués, la première position gagne
    /// (sémantique du scan linéaire historique).
    pub fn reindex_runs(&mut self) {
        self.run_index.clear();
        for (index, run) in self.runs.iter().enumerate() {
            self.run_index.entry(run.id).or_insert(index);
        }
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
                self.messages.push(lightweight_message(message));
            }
            Event::TurnQueued { run } => {
                self.runs.push(run.clone());
                let index = self.runs.len() - 1;
                self.run_index.entry(run.id).or_insert(index);
                self.queue.push_back(run.id);
            }
            // Le contenu édité ne vit que dans l'événement et la projection
            // SQLite ; l'état RAM ne garde que les métadonnées du message.
            Event::QueuedTurnEdited { .. } => {}
            Event::QueuedTurnRemoved { run_id, .. } => {
                self.queue.retain(|id| id != run_id);
                self.runs.retain(|run| run.id != *run_id);
                self.reindex_runs();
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
                    self.reindex_runs();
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
                    self.messages.push(lightweight_message(message));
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
                    self.reindex_runs();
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

#[cfg(test)]
mod tests {
    use super::*;
    use rucher_protocol::{
        MessageAttachment, MessageId, MessageRole, ProjectId, RuntimeMode, Usage,
    };

    fn full_message(id: MessageId, run_id: Option<RunId>, role: MessageRole) -> Message {
        Message {
            id,
            thread_id: ThreadId::nil(),
            run_id,
            role,
            content: "contenu complet".to_owned(),
            usage: Some(Usage {
                input_tokens: 12,
                output_tokens: 34,
            }),
            attachments: vec![MessageAttachment::File {
                path: "/tmp/fichier.txt".to_owned(),
                label: Some("fichier.txt".to_owned()),
            }],
            created_at: 42,
        }
    }

    fn full_run(id: RunId) -> Run {
        Run {
            id,
            thread_id: ThreadId::nil(),
            status: RunStatus::Queued,
            error: None,
            usage: None,
            diff_stats: None,
            created_at: 42,
            started_at: None,
            finished_at: None,
        }
    }

    fn assert_lightweight(message: &Message, original: &Message) {
        assert!(message.content.is_empty(), "contenu conservé dans l'état");
        assert!(message.attachments.is_empty(), "pièces jointes conservées");
        assert!(message.usage.is_none(), "usage conservé dans l'état");
        assert_eq!(message.id, original.id);
        assert_eq!(message.thread_id, original.thread_id);
        assert_eq!(message.run_id, original.run_id);
        assert_eq!(message.role, original.role);
        assert_eq!(message.created_at, original.created_at);
    }

    #[test]
    fn message_added_and_seed_drop_heavy_fields_but_events_keep_them() {
        // `SeedMessages` (décidé dans `decide`) émet des `MessageAdded` :
        // rejouer ces événements via `apply` doit produire le même état
        // allégé, sans altérer les événements d'origine.
        let mut state = ThreadState::new();
        let config = ThreadConfig {
            project_id: ProjectId::new(),
            title: "test".to_owned(),
            provider_id: "fake".to_owned(),
            model_id: "fake-fast".to_owned(),
            model_variant: None,
            agent_id: None,
            runtime_mode: RuntimeMode::Auto,
            worktree: None,
            conversation_rollback: true,
        };
        state.apply(&Event::ThreadCreated {
            thread_id: ThreadId::nil(),
            config,
            created_at: 1,
        });

        let seeded = full_message(MessageId::new(), None, MessageRole::User);
        let ctx = crate::CommandContext::new(2);
        let events = crate::decide(
            &state,
            crate::Command::SeedMessages {
                messages: vec![seeded.clone()],
            },
            &ctx,
        )
        .unwrap();
        let Event::MessageAdded { message } = &events[0] else {
            panic!("MessageAdded attendu: {events:?}");
        };
        assert_eq!(message.content, "contenu complet");
        assert!(!message.attachments.is_empty());
        assert!(message.usage.is_some());

        state.apply_all(&events);
        assert_eq!(state.messages.len(), 1);
        assert_lightweight(&state.messages[0], &seeded);
        // L'événement d'origine est inchangé (l'état ne référence pas son contenu).
        assert_eq!(message.content, "contenu complet");
    }

    #[test]
    fn run_completed_drops_heavy_fields_but_event_keeps_them() {
        let mut state = ThreadState::new();
        let run_id = RunId::new();
        let user = full_message(MessageId::new(), Some(run_id), MessageRole::User);
        let assistant = full_message(MessageId::new(), Some(run_id), MessageRole::Assistant);
        state.apply(&Event::MessageAdded {
            message: user.clone(),
        });
        state.apply(&Event::TurnQueued {
            run: full_run(run_id),
        });
        let completed = Event::RunCompleted {
            thread_id: ThreadId::nil(),
            run_id,
            message: Some(assistant.clone()),
            usage: Some(Usage {
                input_tokens: 12,
                output_tokens: 34,
            }),
            finished_at: 100,
        };
        state.apply(&completed);

        match &completed {
            Event::RunCompleted {
                message: Some(message),
                ..
            } => {
                assert_eq!(message.content, "contenu complet");
                assert!(!message.attachments.is_empty());
                assert!(message.usage.is_some());
            }
            other => panic!("RunCompleted attendu: {other:?}"),
        }
        assert_eq!(state.messages.len(), 2);
        assert_lightweight(&state.messages[0], &user);
        assert_lightweight(&state.messages[1], &assistant);
    }

    #[test]
    fn queued_turn_edited_does_not_store_content_in_state() {
        let mut state = ThreadState::new();
        let run_id = RunId::new();
        let user = full_message(MessageId::new(), Some(run_id), MessageRole::User);
        state.apply(&Event::MessageAdded {
            message: user.clone(),
        });
        state.apply(&Event::TurnQueued {
            run: full_run(run_id),
        });
        state.apply(&Event::QueuedTurnEdited {
            run_id,
            content: "contenu édité".to_owned(),
            at: 10,
        });
        assert_eq!(state.messages.len(), 1);
        assert_lightweight(&state.messages[0], &user);
    }

    fn state_with_two_runs() -> (ThreadState, RunId, RunId) {
        let mut state = ThreadState::new();
        let run1 = RunId::new();
        let run2 = RunId::new();
        for (run_id, at) in [(run1, 1), (run2, 2)] {
            state.apply(&Event::MessageAdded {
                message: Message {
                    id: MessageId::new(),
                    thread_id: ThreadId::nil(),
                    run_id: Some(run_id),
                    role: MessageRole::User,
                    content: "question".to_owned(),
                    usage: None,
                    attachments: Vec::new(),
                    created_at: at,
                },
            });
            state.apply(&Event::TurnQueued {
                run: Run {
                    created_at: at,
                    ..full_run(run_id)
                },
            });
        }
        (state, run1, run2)
    }

    #[test]
    fn run_mut_works_after_push_retain_rewind_and_restore() {
        // Après push (TurnQueued) : index à jour.
        let (mut state, run1, run2) = state_with_two_runs();
        assert_eq!(state.run(run2).unwrap().status, RunStatus::Queued);
        state.apply(&Event::RunStarted {
            run_id: run2,
            started_at: 50,
        });
        assert_eq!(state.run(run2).unwrap().status, RunStatus::Running);
        assert_eq!(state.run(run2).unwrap().started_at, Some(50));

        // Après QueuedTurnRemoved (retain) : l'autre run reste trouvable.
        state.apply(&Event::QueuedTurnRemoved {
            thread_id: ThreadId::nil(),
            run_id: run2,
            at: 60,
        });
        assert!(state.run(run2).is_none());
        assert!(state.run(run1).is_some());
        state.apply(&Event::RunStarted {
            run_id: run1,
            started_at: 70,
        });
        assert_eq!(state.run(run1).unwrap().started_at, Some(70));

        // Après ThreadRewound (retain depuis le 2e message) : seul run1 reste.
        let (mut state, run1, run2) = state_with_two_runs();
        let second_user = state.messages[1].id;
        state.apply(&Event::ThreadRewound {
            thread_id: ThreadId::nil(),
            from_message_id: second_user,
            at: 60,
        });
        assert!(state.run(run2).is_none());
        state.apply(&Event::RunStarted {
            run_id: run1,
            started_at: 70,
        });
        assert_eq!(state.run(run1).unwrap().started_at, Some(70));

        // Après RestoreCompleted (retain) : seul run1 reste.
        let (mut state, run1, run2) = state_with_two_runs();
        let restore_id = RestoreId::new();
        let removed_messages: Vec<MessageId> = state
            .messages
            .iter()
            .filter(|message| message.run_id == Some(run2))
            .map(|message| message.id)
            .collect();
        state.apply(&Event::RestoreRequested {
            thread_id: ThreadId::nil(),
            restore_id,
            checkpoint_id: None,
            run_ids: vec![run2],
            message_ids: removed_messages,
            strategy: RestoreStrategy::Handoff,
            restore_files: false,
            at: 55,
        });
        state.apply(&Event::RestoreCompleted {
            thread_id: ThreadId::nil(),
            restore_id,
            run_ids: vec![run2],
            message_ids: state
                .messages
                .iter()
                .filter(|message| message.run_id == Some(run2))
                .map(|message| message.id)
                .collect(),
            strategy: RestoreStrategy::Handoff,
            at: 60,
        });
        assert!(state.run(run2).is_none());
        state.apply(&Event::RunStarted {
            run_id: run1,
            started_at: 70,
        });
        assert_eq!(state.run(run1).unwrap().started_at, Some(70));
    }

    #[test]
    fn stale_run_index_falls_back_to_linear_scan_and_repairs() {
        let (mut state, run1, run2) = state_with_two_runs();

        // Index absent : `run` retrouve par scan, `run_mut` répare.
        state.run_index.remove(&run2);
        assert!(state.run(run2).is_some());
        assert!(
            !state.run_index.contains_key(&run2),
            "run(&self) ne répare pas"
        );
        state.run_mut(run2).unwrap().status = RunStatus::Running;
        assert_eq!(state.run_index.get(&run2), Some(&1));

        // Index pointant sur le mauvais run : validation puis scan.
        state.run_index.insert(run1, 1);
        assert_eq!(state.run(run1).unwrap().id, run1);
        state.run_mut(run1).unwrap().status = RunStatus::Running;
        assert_eq!(state.run_index.get(&run1), Some(&0));

        // Index hors limites.
        state.run_index.insert(run1, usize::MAX);
        assert_eq!(state.run(run1).unwrap().id, run1);

        // Run poussé directement dans le champ public (index muet) :
        // repli puis réparation au premier `run_mut`.
        let run3 = RunId::new();
        state.runs.push(full_run(run3));
        assert!(state.run(run3).is_some());
        state.run_mut(run3).unwrap().status = RunStatus::Running;
        assert_eq!(state.run_index.get(&run3), Some(&2));

        // `reindex_runs` reconstruit tout l'index d'un coup.
        state.run_index.clear();
        state.reindex_runs();
        assert_eq!(state.run_index.get(&run1), Some(&0));
        assert_eq!(state.run_index.get(&run2), Some(&1));
        assert_eq!(state.run_index.get(&run3), Some(&2));
    }

    #[test]
    fn partial_eq_ignores_run_index() {
        let (state, run1, _) = state_with_two_runs();
        let mut tampered = state.clone();
        tampered.run_index.clear();
        tampered.run_index.insert(run1, usize::MAX);
        assert_eq!(tampered, state);
        assert_eq!(state, tampered);
    }
}
