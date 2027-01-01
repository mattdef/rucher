use std::collections::{HashMap, HashSet};

use rucher_protocol::{
    Checkpoint, CheckpointId, Message, MessageId, MessageRole, PermissionDecision,
    PermissionRequest, RestoreId, Run, RunId, RunStatus, ThreadId,
};

use crate::command::{Command, CommandContext};
use crate::error::DomainError;
use crate::event::{Event, RestoreStrategy};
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
            UpdateThreadParams {
                title,
                provider_id,
                model_id,
                model_variant,
                runtime_mode,
                agent_id,
            },
            ctx,
        ),
        Command::OrganizeThread {
            title,
            pinned,
            settled,
            snoozed_until,
            mark_read,
        } => organize_thread(
            state,
            OrganizeThreadParams {
                title,
                pinned,
                settled,
                snoozed_until,
                mark_read,
            },
            ctx,
        ),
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
        Command::RestoreCheckpoint {
            restore_id,
            checkpoint_id,
            conversation_rollback,
            agent_delegates,
        } => restore_checkpoint(
            state,
            RestoreCheckpointParams {
                restore_id,
                checkpoint_id,
                conversation_rollback,
                agent_delegates,
            },
            ctx,
        ),
        Command::RestoreToMessage {
            restore_id,
            from_message_id,
            conversation_rollback,
            agent_delegates,
            restore_files,
        } => restore_to_message(
            state,
            RestoreToMessageParams {
                restore_id,
                from_message_id,
                conversation_rollback,
                agent_delegates,
                restore_files,
            },
            ctx,
        ),
        Command::RestoreCompleted { restore_id } => restore_completed(state, restore_id, ctx),
        Command::RestoreFailed { restore_id, error } => {
            restore_failed(state, restore_id, error, ctx)
        }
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
    if state.has_active_run() || !state.queue.is_empty() || state.pending_restore.is_some() {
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
    if state.pending_restore.is_some() {
        return Err(DomainError::ThreadBusy);
    }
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

struct UpdateThreadParams {
    title: Option<String>,
    provider_id: Option<String>,
    model_id: Option<String>,
    model_variant: Option<Option<String>>,
    runtime_mode: Option<rucher_protocol::RuntimeMode>,
    agent_id: Option<String>,
}

fn update_thread(
    state: &ThreadState,
    params: UpdateThreadParams,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    let UpdateThreadParams {
        title,
        provider_id,
        model_id,
        model_variant,
        runtime_mode,
        agent_id,
    } = params;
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

struct OrganizeThreadParams {
    title: Option<String>,
    pinned: Option<bool>,
    settled: Option<bool>,
    snoozed_until: Option<Option<i64>>,
    mark_read: bool,
}

fn organize_thread(
    state: &ThreadState,
    params: OrganizeThreadParams,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    let OrganizeThreadParams {
        title,
        pinned,
        settled,
        snoozed_until,
        mark_read,
    } = params;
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
    if state.pending_restore.is_some() {
        return Err(DomainError::ThreadBusy);
    }
    Ok(messages
        .into_iter()
        .map(|message| Event::MessageAdded { message })
        .collect())
}

/// Garde commune aux restaurations : thread actif, au repos, sans
/// restauration déjà en cours.
fn require_restore_idle(state: &ThreadState) -> Result<ThreadId, DomainError> {
    require_active(state)?;
    let thread_id = require_thread_id(state)?;
    if state.has_active_run() || !state.queue.is_empty() || state.pending_restore.is_some() {
        return Err(DomainError::ThreadBusy);
    }
    if state.config.is_none() {
        return Err(DomainError::ThreadNotCreated);
    }
    Ok(thread_id)
}

fn restore_strategy(conversation_rollback: bool, agent_delegates: bool) -> RestoreStrategy {
    if conversation_rollback && !agent_delegates {
        RestoreStrategy::Native
    } else {
        RestoreStrategy::Handoff
    }
}

/// Ordre d'exécution des runs.
///
/// Choix de design : l'ordre de *création* (`state.runs`) ne reflète ni
/// l'exécution (un `Steer` promeut un run créé plus tard devant la file) ni
/// l'ordre des messages (le message utilisateur d'un run en file est
/// inséré avant le message assistant du run actif). L'ordre d'exécution
/// est donc reconstruit par `started_at` (repli `finished_at`, puis
/// `created_at` pour un run annulé sans avoir démarré), départagé par
/// `finished_at`, puis par l'ordre des checkpoints (capture après le run
/// terminal, donc ordre de complétion) et enfin par la création. Les runs
/// s'exécutent séquentiellement, donc `started_at` est monotone en
/// exécution réelle ; le repli checkpoint départage les égalités à la
/// milliseconde près.
fn execution_positions(state: &ThreadState) -> HashMap<RunId, usize> {
    let mut checkpoint_index: HashMap<RunId, usize> = HashMap::new();
    for (index, checkpoint) in state.checkpoints.iter().enumerate() {
        checkpoint_index.entry(checkpoint.run_id).or_insert(index);
    }
    let mut order: Vec<(usize, &Run)> = state.runs.iter().enumerate().collect();
    order.sort_by_key(|(creation_index, run)| {
        let started = run
            .started_at
            .unwrap_or_else(|| run.finished_at.unwrap_or(run.created_at));
        let finished = run.finished_at.unwrap_or(i64::MAX);
        let checkpoint = checkpoint_index.get(&run.id).copied().unwrap_or(usize::MAX);
        (
            started,
            finished,
            checkpoint,
            run.created_at,
            *creation_index,
        )
    });
    order
        .into_iter()
        .enumerate()
        .map(|(position, (_, run))| (run.id, position))
        .collect()
}

/// Runs retirés (`>= first_removed` dans l'ordre d'exécution), triés par
/// exécution.
fn removed_runs(
    state: &ThreadState,
    positions: &HashMap<RunId, usize>,
    first_removed: usize,
) -> Vec<RunId> {
    let mut removed: Vec<RunId> = state
        .runs
        .iter()
        .filter(|run| positions.get(&run.id).copied().unwrap_or(usize::MAX) >= first_removed)
        .map(|run| run.id)
        .collect();
    removed.sort_by_key(|run_id| positions.get(run_id).copied().unwrap_or(usize::MAX));
    removed
}

/// Message non rattaché à un run connu (seedé `run_id: None` d'un fork, ou
/// orphelin legacy) : sélectionné par index dans `state.messages`.
fn is_unassigned(message: &Message, positions: &HashMap<RunId, usize>) -> bool {
    message
        .run_id
        .is_none_or(|run_id| !positions.contains_key(&run_id))
}

/// Messages à retirer : tous ceux des runs retirés (où qu'ils soient dans
/// `state.messages` — un message utilisateur en file précède l'assistant du
/// run actif) plus les messages non rattachés satisfaisant `include_none`.
/// Aucun message conservé ne peut donc pointer vers un run supprimé.
fn select_message_ids(
    state: &ThreadState,
    positions: &HashMap<RunId, usize>,
    removed: &HashSet<RunId>,
    include_none: impl Fn(usize) -> bool,
) -> Vec<MessageId> {
    state
        .messages
        .iter()
        .enumerate()
        .filter(|(index, message)| {
            message
                .run_id
                .is_some_and(|run_id| removed.contains(&run_id))
                || (is_unassigned(message, positions) && include_none(*index))
        })
        .map(|(_, message)| message.id)
        .collect()
}

/// Checkpoint précédant la frontière d'exécution : dernier checkpoint dont
/// le run est en position `< first_removed` dans l'ordre d'exécution.
fn preceding_checkpoint(
    state: &ThreadState,
    positions: &HashMap<RunId, usize>,
    first_removed: Option<usize>,
) -> Option<CheckpointId> {
    let first_removed = first_removed?;
    state
        .checkpoints
        .iter()
        .filter_map(|checkpoint| {
            positions
                .get(&checkpoint.run_id)
                .copied()
                .filter(|position| *position < first_removed)
                .map(|position| (position, checkpoint.id))
        })
        .max_by_key(|(position, _)| *position)
        .map(|(_, id)| id)
}

struct RestoreRequestedParams {
    restore_id: RestoreId,
    checkpoint_id: Option<CheckpointId>,
    run_ids: Vec<RunId>,
    message_ids: Vec<MessageId>,
    strategy: RestoreStrategy,
    restore_files: bool,
}

fn restore_requested_event(
    state: &ThreadState,
    params: RestoreRequestedParams,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    let RestoreRequestedParams {
        restore_id,
        checkpoint_id,
        run_ids,
        message_ids,
        strategy,
        restore_files,
    } = params;
    let thread_id = require_thread_id(state)?;
    Ok(vec![Event::RestoreRequested {
        thread_id,
        restore_id,
        checkpoint_id,
        run_ids,
        message_ids,
        strategy,
        restore_files,
        at: ctx.now,
    }])
}

struct RestoreToMessageParams {
    restore_id: RestoreId,
    from_message_id: MessageId,
    conversation_rollback: bool,
    agent_delegates: bool,
    restore_files: bool,
}

fn restore_to_message(
    state: &ThreadState,
    params: RestoreToMessageParams,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    let RestoreToMessageParams {
        restore_id,
        from_message_id,
        conversation_rollback,
        agent_delegates,
        restore_files,
    } = params;
    require_restore_idle(state)?;
    let message_index = state
        .messages
        .iter()
        .position(|message| message.id == from_message_id)
        .ok_or(DomainError::MessageNotFound(from_message_id))?;
    let positions = execution_positions(state);
    // Frontière par run (granularité « tour ») : cibler un message retire
    // tout son run — y compris le message utilisateur d'un assistant ciblé,
    // sinon il resterait orphelin d'un run supprimé — et tous les runs
    // exécutés ensuite. Pour une cible non rattachée (seed), la frontière
    // est le premier run présent à partir de la cible dans l'ordre des
    // messages.
    let first_removed = match state.messages[message_index]
        .run_id
        .and_then(|run_id| positions.get(&run_id).copied())
    {
        Some(position) => Some(position),
        None => state.messages[message_index..].iter().find_map(|message| {
            message
                .run_id
                .and_then(|run_id| positions.get(&run_id).copied())
        }),
    };
    let run_ids: Vec<RunId> = match first_removed {
        Some(position) => removed_runs(state, &positions, position),
        None => Vec::new(),
    };
    let removed: HashSet<RunId> = run_ids.iter().copied().collect();
    let message_ids =
        select_message_ids(state, &positions, &removed, |index| index >= message_index);
    let checkpoint_id = if restore_files {
        preceding_checkpoint(state, &positions, first_removed)
    } else {
        None
    };
    restore_requested_event(
        state,
        RestoreRequestedParams {
            restore_id,
            checkpoint_id,
            run_ids,
            message_ids,
            strategy: restore_strategy(conversation_rollback, agent_delegates),
            restore_files,
        },
        ctx,
    )
}

struct RestoreCheckpointParams {
    restore_id: RestoreId,
    checkpoint_id: CheckpointId,
    conversation_rollback: bool,
    agent_delegates: bool,
}

fn restore_checkpoint(
    state: &ThreadState,
    params: RestoreCheckpointParams,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    let RestoreCheckpointParams {
        restore_id,
        checkpoint_id,
        conversation_rollback,
        agent_delegates,
    } = params;
    require_restore_idle(state)?;
    let checkpoint = state
        .checkpoints
        .iter()
        .find(|item| item.id == checkpoint_id)
        .ok_or(DomainError::CheckpointNotFound(checkpoint_id))?;
    let positions = execution_positions(state);
    let frontier = positions
        .get(&checkpoint.run_id)
        .copied()
        .ok_or(DomainError::CheckpointNotFound(checkpoint_id))?;
    // Runs strictement après le run du checkpoint dans l'ordre d'exécution
    // (pas de création : un `Steer` peut avoir exécuté un run créé plus
    // tard avant un run créé plus tôt). Messages : tous ceux des runs
    // retirés — y compris un message utilisateur en file, inséré avant
    // l'assistant conservé du run frontière — plus les messages non
    // rattachés situés après le dernier message conservé.
    let run_ids = removed_runs(state, &positions, frontier + 1);
    let removed: HashSet<RunId> = run_ids.iter().copied().collect();
    let last_retained = state.messages.iter().rposition(|message| {
        message
            .run_id
            .and_then(|run_id| positions.get(&run_id).copied())
            .is_some_and(|position| position <= frontier)
    });
    let message_ids = select_message_ids(state, &positions, &removed, |index| {
        last_retained.is_none_or(|last| index > last)
    });
    restore_requested_event(
        state,
        RestoreRequestedParams {
            restore_id,
            checkpoint_id: Some(checkpoint_id),
            run_ids,
            message_ids,
            strategy: restore_strategy(conversation_rollback, agent_delegates),
            restore_files: true,
        },
        ctx,
    )
}

fn restore_completed(
    state: &ThreadState,
    restore_id: RestoreId,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    require_active(state)?;
    let thread_id = require_thread_id(state)?;
    let pending = state
        .pending_restore
        .as_ref()
        .filter(|pending| pending.restore_id == restore_id)
        .ok_or(DomainError::RestoreNotPending(restore_id))?;
    Ok(vec![Event::RestoreCompleted {
        thread_id,
        restore_id,
        run_ids: pending.run_ids.clone(),
        message_ids: pending.message_ids.clone(),
        strategy: pending.strategy,
        at: ctx.now,
    }])
}

fn restore_failed(
    state: &ThreadState,
    restore_id: RestoreId,
    error: String,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    require_active(state)?;
    let thread_id = require_thread_id(state)?;
    if !state
        .pending_restore
        .as_ref()
        .is_some_and(|pending| pending.restore_id == restore_id)
    {
        return Err(DomainError::RestoreNotPending(restore_id));
    }
    Ok(vec![Event::RestoreFailed {
        thread_id,
        restore_id,
        error,
        at: ctx.now,
    }])
}

fn rewind_thread(
    state: &ThreadState,
    from_message_id: MessageId,
    restore_files: bool,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    // Alias historique : même machine à états que `RestoreToMessage`, en
    // stratégie Handoff (la capacité native est résolue par les appelants
    // via `RestoreToMessage`).
    restore_to_message(
        state,
        RestoreToMessageParams {
            restore_id: ctx.restore_id,
            from_message_id,
            conversation_rollback: false,
            agent_delegates: false,
            restore_files,
        },
        ctx,
    )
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
    checkpoint_id: CheckpointId,
    conversation_rollback: bool,
    ctx: &CommandContext,
) -> Result<Vec<Event>, DomainError> {
    // Alias historique de `RestoreCheckpoint` (agent non délégant) : sans
    // capacité native, la restauration passe en Handoff au lieu d'être
    // refusée. Les anciens événements `RollbackRequested` persistés restent
    // rejouables (voir `ThreadState::apply`).
    restore_checkpoint(
        state,
        RestoreCheckpointParams {
            restore_id: ctx.restore_id,
            checkpoint_id,
            conversation_rollback,
            agent_delegates: false,
        },
        ctx,
    )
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
        thread_id,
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
    if !run.status.is_terminal() {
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
