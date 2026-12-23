use rucher_protocol::{
    Checkpoint, Message, MessageRole, PermissionDecision, PermissionRequest, Run, RunId, RunStatus,
    ThreadId,
};

use crate::command::{Command, CommandContext};
use crate::error::DomainError;
use crate::event::Event;
use crate::state::{ThreadConfig, ThreadLifecycle, ThreadState};

/// Fonction de décision pure : aucune I/O, aucune lecture d'horloge.
///
/// Tous les identifiants et horodatages proviennent de `ctx`. Les événements
/// retournés doivent être appliqués avec [`ThreadState::apply_all`] puis commités.
pub fn decide(
    state: &ThreadState,
    command: Command,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    match command {
        Command::CreateThread { config } => create_thread(state, config, ctx),
        Command::ArchiveThread => archive_thread(state, ctx),
        Command::SendMessage { content } => send_message(state, content, ctx),
        Command::Stop => stop(state, ctx),
        Command::RespondPermission {
            permission_id,
            decision,
        } => respond_permission(state, permission_id, decision, ctx),
        Command::Rollback { checkpoint_id } => rollback(state, checkpoint_id, ctx),
        Command::RunStarted { run_id } => run_started(state, run_id, ctx),
        Command::ProviderTurnCompleted {
            run_id,
            content,
            usage,
        } => provider_turn_completed(state, run_id, content, usage, ctx),
        Command::ProviderTurnFailed { run_id, message } => {
            provider_turn_failed(state, run_id, message, ctx)
        }
        Command::ProviderPermissionRequested {
            run_id,
            tool,
            detail,
            risk,
        } => provider_permission_requested(state, run_id, tool, detail, risk, ctx),
        Command::RunCancelled { run_id } => run_cancelled(state, run_id, ctx),
        Command::InterruptRun { run_id } => interrupt_run(state, run_id, ctx),
        Command::CheckpointCaptured {
            run_id,
            commit,
            git_ref,
        } => checkpoint_captured(state, run_id, commit, git_ref, ctx),
    }
}

fn require_active(state: &ThreadState) -> Result<(), DomainError> {
    match state.lifecycle {
        ThreadLifecycle::New => Err(DomainError::ThreadNotCreated),
        ThreadLifecycle::Active => Ok(()),
        ThreadLifecycle::Archived => Err(DomainError::ThreadArchived),
    }
}

fn require_thread_id(state: &ThreadState) -> Result<ThreadId, DomainError> {
    state.id.ok_or(DomainError::ThreadNotCreated)
}

/// Vérifie que `run_id` est le run actif et retourne sa référence.
fn require_current_run(state: &ThreadState, run_id: RunId) -> Result<&Run, DomainError> {
    let run = state.run(run_id).ok_or(DomainError::RunNotFound(run_id))?;
    if state.active_run != Some(run_id) {
        return Err(DomainError::RunNotActive(run_id));
    }
    Ok(run)
}

/// Émet `RunPromoted` pour la tête de file, s'il y en a une.
fn promote_next(state: &ThreadState, thread_id: ThreadId, at: i64) -> Option<Event> {
    state.queue.front().map(|next| Event::RunPromoted {
        thread_id,
        run_id: *next,
        at,
    })
}

fn create_thread(
    state: &ThreadState,
    config: ThreadConfig,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    if state.lifecycle != ThreadLifecycle::New || state.id.is_some() {
        return Err(DomainError::ThreadAlreadyExists);
    }
    if config.title.trim().is_empty() {
        return Err(DomainError::InvalidConfig(
            "title must not be empty".to_owned(),
        ));
    }
    if config.provider_id.trim().is_empty() {
        return Err(DomainError::InvalidConfig(
            "providerId must not be empty".to_owned(),
        ));
    }
    if config.model_id.trim().is_empty() {
        return Err(DomainError::InvalidConfig(
            "modelId must not be empty".to_owned(),
        ));
    }
    if config
        .model_variant
        .as_deref()
        .is_some_and(|variant| variant.trim().is_empty())
    {
        return Err(DomainError::InvalidConfig(
            "modelVariant must not be empty".to_owned(),
        ));
    }
    Ok(vec![Event::ThreadCreated {
        thread_id: ctx.thread_id,
        config,
        created_at: ctx.now,
    }])
}

fn archive_thread(state: &ThreadState, ctx: &CommandContext) -> Result<Vec<Event>, DomainError> {
    require_active(state)?;
    if state.has_active_run() || !state.queue.is_empty() {
        return Err(DomainError::ThreadBusy);
    }
    Ok(vec![Event::ThreadArchived { at: ctx.now }])
}

fn send_message(
    state: &ThreadState,
    content: String,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    require_active(state)?;
    let thread_id = require_thread_id(state)?;
    if content.trim().is_empty() {
        return Err(DomainError::EmptyMessage);
    }

    let user_message = Message {
        id: ctx.user_message_id,
        thread_id,
        run_id: Some(ctx.run_id),
        role: MessageRole::User,
        content,
        usage: None,
        created_at: ctx.now,
    };
    let run = Run {
        id: ctx.run_id,
        thread_id,
        status: RunStatus::Queued,
        error: None,
        usage: None,
        created_at: ctx.now,
        started_at: None,
        finished_at: None,
    };

    let mut events = vec![
        Event::MessageAdded {
            message: user_message,
        },
        Event::TurnQueued { run },
    ];
    // Si aucun run n'est actif, le tour envoyé démarre immédiatement.
    if state.active_run.is_none() {
        events.push(Event::RunPromoted {
            thread_id,
            run_id: ctx.run_id,
            at: ctx.now,
        });
    }
    Ok(events)
}

fn stop(state: &ThreadState, ctx: &CommandContext) -> Result<Vec<Event>, DomainError> {
    require_active(state)?;
    let thread_id = require_thread_id(state)?;
    let active = state.active_run.ok_or(DomainError::NoActiveRun)?;

    let mut events = vec![Event::RunCancelled {
        thread_id,
        run_id: active,
        finished_at: ctx.now,
    }];
    // `Stop` annule aussi tous les tours en file.
    for run_id in &state.queue {
        events.push(Event::RunCancelled {
            thread_id,
            run_id: *run_id,
            finished_at: ctx.now,
        });
    }
    Ok(events)
}

fn respond_permission(
    state: &ThreadState,
    permission_id: rucher_protocol::PermissionId,
    decision: PermissionDecision,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    require_active(state)?;
    let thread_id = require_thread_id(state)?;
    let active = state.active_run.ok_or(DomainError::NoActiveRun)?;
    let permission = state
        .pending_permissions
        .iter()
        .find(|item| item.id == permission_id)
        .ok_or(DomainError::PermissionNotPending(permission_id))?;
    if permission.run_id != active {
        return Err(DomainError::PermissionNotPending(permission_id));
    }
    let run = state.run(active).ok_or(DomainError::RunNotFound(active))?;
    if run.status != RunStatus::WaitingPermission {
        return Err(DomainError::PermissionNotPending(permission_id));
    }

    Ok(vec![Event::PermissionResolved {
        thread_id,
        run_id: active,
        permission_id,
        decision,
        resolved_at: ctx.now,
    }])
}

fn rollback(
    state: &ThreadState,
    checkpoint_id: rucher_protocol::CheckpointId,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    require_active(state)?;
    let thread_id = require_thread_id(state)?;
    if state.has_active_run() || !state.queue.is_empty() {
        return Err(DomainError::ThreadBusy);
    }
    let config = state.config.as_ref().ok_or(DomainError::ThreadNotCreated)?;
    if !config.conversation_rollback {
        return Err(DomainError::RollbackUnsupported);
    }
    let checkpoint = state
        .checkpoints
        .iter()
        .find(|item| item.id == checkpoint_id)
        .ok_or(DomainError::CheckpointNotFound(checkpoint_id))?;

    Ok(vec![Event::RollbackRequested {
        thread_id,
        checkpoint_id,
        run_id: checkpoint.run_id,
        at: ctx.now,
    }])
}

fn run_started(
    state: &ThreadState,
    run_id: RunId,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    require_active(state)?;
    let run = require_current_run(state, run_id)?;
    if run.status != RunStatus::Queued {
        return Err(DomainError::RunNotActive(run_id));
    }
    Ok(vec![Event::RunStarted {
        run_id,
        started_at: ctx.now,
    }])
}

fn provider_turn_completed(
    state: &ThreadState,
    run_id: RunId,
    content: String,
    usage: Option<rucher_protocol::Usage>,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    require_active(state)?;
    let thread_id = require_thread_id(state)?;
    let run = require_current_run(state, run_id)?;
    if !matches!(
        run.status,
        RunStatus::Running | RunStatus::WaitingPermission
    ) {
        return Err(DomainError::RunNotActive(run_id));
    }

    let message = if content.trim().is_empty() {
        None
    } else {
        Some(Message {
            id: ctx.assistant_message_id,
            thread_id,
            run_id: Some(run_id),
            role: MessageRole::Assistant,
            content,
            usage,
            created_at: ctx.now,
        })
    };

    let mut events = vec![Event::RunCompleted {
        thread_id,
        run_id,
        message,
        usage,
        finished_at: ctx.now,
    }];
    if let Some(promoted) = promote_next(state, thread_id, ctx.now) {
        events.push(promoted);
    }
    Ok(events)
}

fn provider_turn_failed(
    state: &ThreadState,
    run_id: RunId,
    message: String,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    require_active(state)?;
    let thread_id = require_thread_id(state)?;
    let run = require_current_run(state, run_id)?;
    if !matches!(
        run.status,
        RunStatus::Running | RunStatus::WaitingPermission
    ) {
        return Err(DomainError::RunNotActive(run_id));
    }

    let mut events = vec![Event::RunFailed {
        run_id,
        error: message,
        finished_at: ctx.now,
    }];
    if let Some(promoted) = promote_next(state, thread_id, ctx.now) {
        events.push(promoted);
    }
    Ok(events)
}

fn provider_permission_requested(
    state: &ThreadState,
    run_id: RunId,
    tool: String,
    detail: String,
    risk: Option<String>,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    require_active(state)?;
    let thread_id = require_thread_id(state)?;
    let run = require_current_run(state, run_id)?;
    if !matches!(
        run.status,
        RunStatus::Running | RunStatus::WaitingPermission
    ) {
        return Err(DomainError::RunNotActive(run_id));
    }

    let permission = PermissionRequest {
        id: ctx.permission_id,
        thread_id,
        run_id,
        tool,
        detail,
        risk,
        created_at: ctx.now,
    };
    Ok(vec![Event::PermissionRequested { permission }])
}

fn run_cancelled(
    state: &ThreadState,
    run_id: RunId,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    require_active(state)?;
    let thread_id = require_thread_id(state)?;
    let run = require_current_run(state, run_id)?;
    if run.status.is_terminal() {
        return Err(DomainError::RunNotActive(run_id));
    }

    let mut events = vec![Event::RunCancelled {
        thread_id,
        run_id,
        finished_at: ctx.now,
    }];
    if let Some(promoted) = promote_next(state, thread_id, ctx.now) {
        events.push(promoted);
    }
    Ok(events)
}

fn interrupt_run(
    state: &ThreadState,
    run_id: RunId,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    require_active(state)?;
    let thread_id = require_thread_id(state)?;
    let run = require_current_run(state, run_id)?;
    if run.status.is_terminal() {
        return Err(DomainError::RunNotActive(run_id));
    }

    let mut events = vec![Event::RunInterrupted {
        thread_id,
        run_id,
        finished_at: ctx.now,
    }];
    if let Some(promoted) = promote_next(state, thread_id, ctx.now) {
        events.push(promoted);
    }
    Ok(events)
}

fn checkpoint_captured(
    state: &ThreadState,
    run_id: RunId,
    commit: String,
    git_ref: String,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    require_active(state)?;
    let thread_id = require_thread_id(state)?;
    let run = state.run(run_id).ok_or(DomainError::RunNotFound(run_id))?;
    if run.status != RunStatus::Completed {
        return Err(DomainError::RunNotCompleted(run_id));
    }
    // Idempotent : une capture déjà enregistrée pour ce run n'émet rien.
    if state.checkpoints.iter().any(|item| item.run_id == run_id) {
        return Ok(Vec::new());
    }

    let checkpoint = Checkpoint {
        id: ctx.checkpoint_id,
        thread_id,
        run_id,
        git_ref,
        commit,
        created_at: ctx.now,
    };
    Ok(vec![Event::CheckpointRecorded { checkpoint }])
}
