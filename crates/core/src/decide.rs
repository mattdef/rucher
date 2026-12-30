use rucher_protocol::{
    Checkpoint, Message, MessageRole, PermissionDecision, PermissionRequest, Run, RunId, RunStatus,
    ThreadId,
};

use crate::command::{Command, CommandContext};
use crate::error::DomainError;
use crate::event::Event;
use crate::state::{ThreadConfig, ThreadLifecycle, ThreadState};

/// Fonction de décision pure : aucune I/O, aucune lecture d'horloge.
pub fn decide(
    state: &ThreadState,
    command: Command,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    match command {
        Command::CreateThread { config } => create_thread(state, config, ctx),
        Command::ArchiveThread => archive_thread(state, ctx),
        Command::UnarchiveThread => unarchive_thread(state, ctx),
        Command::SendMessage {
            content,
            attachments,
            mode,
        } => send_message(state, content, attachments, mode, ctx),
        Command::EditQueuedTurn { run_id, content } => {
            edit_queued_turn(state, run_id, content, ctx)
        }
        Command::RemoveQueuedTurn { run_id } => remove_queued_turn(state, run_id, ctx),
        Command::PromoteQueuedTurn { run_id } => promote_queued_turn(state, run_id, ctx),
        Command::UpdateThread {
            title,
            provider_id,
            model_id,
            model_variant,
            runtime_mode,
            agent_id,
        } => update_thread(
            state,
            title,
            provider_id,
            model_id,
            model_variant,
            runtime_mode,
            agent_id,
            ctx,
        ),
        Command::OrganizeThread {
            title,
            pinned,
            settled,
            snoozed_until,
            mark_read,
        } => organize_thread(state, title, pinned, settled, snoozed_until, mark_read, ctx),
        Command::SeedMessages { messages } => seed_messages(state, messages),
        Command::RewindThread {
            from_message_id,
            restore_files,
        } => rewind_thread(state, from_message_id, restore_files, ctx),
        Command::Stop => stop(state, ctx),
        Command::RespondPermission {
            permission_id,
            decision,
        } => respond_permission(state, permission_id, decision, ctx),
        Command::Rollback {
            checkpoint_id,
            conversation_rollback,
        } => rollback(state, checkpoint_id, conversation_rollback, ctx),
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

fn require_created(state: &ThreadState) -> Result<(), DomainError> {
    match state.lifecycle {
        ThreadLifecycle::New => Err(DomainError::ThreadNotCreated),
        ThreadLifecycle::Active | ThreadLifecycle::Archived => Ok(()),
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
    mut config: ThreadConfig,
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
    if config
        .agent_id
        .as_deref()
        .is_some_and(|agent_id| agent_id.trim().is_empty())
    {
        return Err(DomainError::InvalidConfig(
            "agentId must not be empty".to_owned(),
        ));
    }
    if let Some(agent_id) = config.agent_id.as_deref() {
        config.agent_id = Some(agent_id.trim().to_owned());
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

fn unarchive_thread(state: &ThreadState, ctx: &CommandContext) -> Result<Vec<Event>, DomainError> {
    if state.lifecycle != ThreadLifecycle::Archived {
        return Err(DomainError::ThreadNotArchived);
    }
    Ok(vec![Event::ThreadUnarchived { at: ctx.now }])
}

fn send_message(
    state: &ThreadState,
    content: String,
    attachments: Vec<rucher_protocol::MessageAttachment>,
    mode: rucher_protocol::SendMode,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    require_active(state)?;
    let thread_id = require_thread_id(state)?;
    let has_image = attachments
        .iter()
        .any(|a| matches!(a, rucher_protocol::MessageAttachment::Image { .. }));
    if content.trim().is_empty() && !has_image {
        return Err(DomainError::EmptyMessage);
    }

    let user_message = Message {
        id: ctx.user_message_id,
        thread_id,
        run_id: Some(ctx.run_id),
        role: MessageRole::User,
        content,
        usage: None,
        attachments,
        created_at: ctx.now,
    };
    let run = Run {
        id: ctx.run_id,
        thread_id,
        status: RunStatus::Queued,
        error: None,
        usage: None,
        diff_stats: None,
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
    if state.active_run.is_none() {
        events.push(Event::RunPromoted {
            thread_id,
            run_id: ctx.run_id,
            at: ctx.now,
        });
    } else if mode == rucher_protocol::SendMode::Steer {
        events.push(Event::QueuedTurnPromoted {
            thread_id,
            run_id: ctx.run_id,
            at: ctx.now,
        });
    }
    Ok(events)
}

fn edit_queued_turn(
    state: &ThreadState,
    run_id: RunId,
    content: String,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    require_active(state)?;
    if content.trim().is_empty() {
        return Err(DomainError::EmptyMessage);
    }
    if !state.queue.contains(&run_id) {
        return Err(DomainError::RunNotQueued(run_id));
    }
    Ok(vec![Event::QueuedTurnEdited {
        run_id,
        content,
        at: ctx.now,
    }])
}

fn remove_queued_turn(
    state: &ThreadState,
    run_id: RunId,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    require_active(state)?;
    let thread_id = require_thread_id(state)?;
    if !state.queue.contains(&run_id) {
        return Err(DomainError::RunNotQueued(run_id));
    }
    Ok(vec![Event::QueuedTurnRemoved {
        thread_id,
        run_id,
        at: ctx.now,
    }])
}

fn promote_queued_turn(
    state: &ThreadState,
    run_id: RunId,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    require_active(state)?;
    let thread_id = require_thread_id(state)?;
    if !state.queue.contains(&run_id) {
        return Err(DomainError::RunNotQueued(run_id));
    }
    if state.active_run.is_none() {
        return Ok(vec![Event::RunPromoted {
            thread_id,
            run_id,
            at: ctx.now,
        }]);
    }
    Ok(vec![Event::QueuedTurnPromoted {
        thread_id,
        run_id,
        at: ctx.now,
    }])
}

#[allow(clippy::too_many_arguments)]
fn update_thread(
    state: &ThreadState,
    title: Option<String>,
    provider_id: Option<String>,
    model_id: Option<String>,
    model_variant: Option<Option<String>>,
    runtime_mode: Option<rucher_protocol::RuntimeMode>,
    agent_id: Option<String>,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    require_active(state)?;
    let config = state.config.as_ref().ok_or(DomainError::ThreadNotCreated)?;
    let title = match title {
        Some(title) if title.trim().is_empty() => {
            return Err(DomainError::InvalidConfig(
                "title must not be empty".to_owned(),
            ));
        }
        Some(title) => title.trim().to_owned(),
        None => config.title.clone(),
    };
    let provider_id = match provider_id {
        Some(provider_id) if provider_id.trim().is_empty() => {
            return Err(DomainError::InvalidConfig(
                "providerId must not be empty".to_owned(),
            ));
        }
        Some(provider_id) => provider_id.trim().to_owned(),
        None => config.provider_id.clone(),
    };
    let model_id = match model_id {
        Some(model_id) if model_id.trim().is_empty() => {
            return Err(DomainError::InvalidConfig(
                "modelId must not be empty".to_owned(),
            ));
        }
        Some(model_id) => model_id.trim().to_owned(),
        None => config.model_id.clone(),
    };
    let model_variant = match model_variant {
        Some(Some(variant)) if variant.trim().is_empty() => None,
        Some(Some(variant)) if variant.trim().eq_ignore_ascii_case("default") => None,
        Some(Some(variant)) => Some(variant.trim().to_owned()),
        Some(None) => None,
        None => config.model_variant.clone(),
    };
    let runtime_mode = runtime_mode.unwrap_or(config.runtime_mode);
    let agent_id = match agent_id {
        Some(agent_id) if agent_id.trim().is_empty() => {
            return Err(DomainError::InvalidConfig(
                "agentId must not be empty".to_owned(),
            ));
        }
        Some(agent_id) => Some(agent_id.trim().to_owned()),
        None => config.agent_id.clone(),
    };
    if title == config.title
        && provider_id == config.provider_id
        && model_id == config.model_id
        && model_variant == config.model_variant
        && runtime_mode == config.runtime_mode
        && agent_id == config.agent_id
    {
        return Ok(Vec::new());
    }
    Ok(vec![Event::ThreadUpdated {
        title,
        provider_id,
        model_id,
        model_variant,
        agent_id,
        runtime_mode,
        at: ctx.now,
    }])
}

#[allow(clippy::too_many_arguments)]
fn organize_thread(
    state: &ThreadState,
    title: Option<String>,
    pinned: Option<bool>,
    settled: Option<bool>,
    snoozed_until: Option<Option<i64>>,
    mark_read: bool,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    require_created(state)?;
    if let Some(title) = &title
        && title.trim().is_empty()
    {
        return Err(DomainError::InvalidConfig(
            "title must not be empty".to_owned(),
        ));
    }
    let (snoozed_until, clear_snooze) = match snoozed_until {
        Some(Some(value)) => (Some(value), false),
        Some(None) => (None, true),
        None => (None, false),
    };
    Ok(vec![Event::ThreadOrganized {
        title: title.map(|title| title.trim().to_owned()),
        pinned,
        settled,
        snoozed_until,
        clear_snooze,
        last_read_at: mark_read.then_some(ctx.now),
        at: ctx.now,
    }])
}

fn seed_messages(state: &ThreadState, messages: Vec<Message>) -> Result<Vec<Event>, DomainError> {
    require_active(state)?;
    Ok(messages
        .into_iter()
        .map(|message| Event::MessageAdded { message })
        .collect())
}

fn rewind_thread(
    state: &ThreadState,
    from_message_id: rucher_protocol::MessageId,
    restore_files: bool,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    require_active(state)?;
    let thread_id = require_thread_id(state)?;
    if state.has_active_run() || !state.queue.is_empty() {
        return Err(DomainError::ThreadBusy);
    }
    if state.config.is_none() {
        return Err(DomainError::ThreadNotCreated);
    }
    // Le rewind est autorisé même sans rollback conversationnel natif du provider :
    // le runtime reconstruit alors le contexte des messages restants à la session
    // suivante (session provider invalidée côté serveur).
    if !state
        .messages
        .iter()
        .any(|message| message.id == from_message_id)
    {
        return Err(DomainError::MessageNotFound(from_message_id));
    }
    if restore_files
        && !state
            .checkpoints
            .iter()
            .any(|checkpoint| checkpoint.commit.len() >= 7)
    {
        return Err(DomainError::InvalidConfig(
            "aucun checkpoint disponible pour restaurer les fichiers".to_owned(),
        ));
    }
    Ok(vec![Event::ThreadRewound {
        thread_id,
        from_message_id,
        at: ctx.now,
    }])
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
    conversation_rollback: bool,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    require_active(state)?;
    let thread_id = require_thread_id(state)?;
    if state.has_active_run() || !state.queue.is_empty() {
        return Err(DomainError::ThreadBusy);
    }
    if state.config.is_none() {
        return Err(DomainError::ThreadNotCreated);
    }
    if !conversation_rollback {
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
            attachments: Vec::new(),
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
