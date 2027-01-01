//! Collecte d'un tour provider : accumulation du texte, coalescence et
//! publication des deltas, plafonds d'activité (outils/stderr).

use std::sync::Arc;
use std::time::Duration;

use rucher_core::{Command, Event};
use rucher_protocol::{
    ActivityEntry, ActivityKind, AvailableCommandsUpdated, DeltaKind, MessageId, Notification,
    NotificationMethod, PermissionId, PlanUpdated, RunDelta, RunId, SubagentInfo, SubagentUpdated,
    ThreadId, Usage,
};
use rucher_providers::{ProviderEvent, ProviderSession};
use rucher_store::{NewActivity, Store};
use tokio::sync::mpsc;
use tracing::{debug, warn};

use super::helpers::persist_thread_meta;
use super::{ActiveRun, PermissionRoute};
use crate::{Orchestrator, now_ms};

/// Délai d'inactivité maximal entre deux événements provider d'un même tour.
const TURN_INACTIVITY_TIMEOUT: Duration = Duration::from_secs(300);
/// Plafond d'entrées d'activité `providerStderr` enregistrées par run (racine).
const MAX_STDERR_ACTIVITIES_PER_RUN: usize = 100;
/// Plafond d'activités (outils/stderr) enregistrées par sous-agent.
const MAX_SUBAGENT_ACTIVITIES: usize = 20;
/// Plafond d'activités d'outils racine enregistrées par collecte de tour.
const MAX_ROOT_TOOL_ACTIVITIES: usize = 500;
/// Fenêtre de coalescence des deltas de streaming (`run.delta`).
const DELTA_COALESCE_MS: u64 = 40;

/// Rôle d'un tour collecté par le superviseur.
#[derive(Debug, Clone)]
pub(super) enum TurnRole {
    Root,
    Subagent { label: String },
}

impl TurnRole {
    fn label(&self) -> Option<&str> {
        match self {
            Self::Root => None,
            Self::Subagent { label } => Some(label),
        }
    }

    fn is_root(&self) -> bool {
        matches!(self, Self::Root)
    }
}

pub(super) enum TurnKind {
    Completed { text: String, usage: Option<Usage> },
    Failed { message: String },
    Cancelled,
}

pub(super) struct CollectedTurn {
    pub(super) kind: TurnKind,
    /// Permissions demandées pendant ce tour et encore connues à sa fin
    /// (utilisé pour solder celles d'un sous-agent, voir `run_subagent`).
    pub(super) pending_permissions: Vec<PermissionId>,
}

pub(super) struct CollectTurn<'a> {
    pub(super) orchestrator: &'a Orchestrator,
    pub(super) store: &'a Store,
    pub(super) active: &'a ActiveRun,
    pub(super) thread_id: ThreadId,
    pub(super) run_id: RunId,
    pub(super) session: Arc<dyn ProviderSession>,
    pub(super) role: TurnRole,
    /// Publication des `TextDelta` en `run.delta` (racine non délégante only).
    pub(super) stream_text: bool,
    /// Compteur stderr racine persistant entre les tours du run.
    pub(super) stderr_recorded: &'a mut usize,
}

fn flush_pending_deltas(
    orchestrator: &Orchestrator,
    thread_id: ThreadId,
    run_id: RunId,
    message_id: MessageId,
    text: &mut String,
    thinking: &mut String,
) {
    if !text.is_empty() {
        publish_delta(
            orchestrator,
            thread_id,
            run_id,
            message_id,
            DeltaKind::Text,
            std::mem::take(text),
        );
    }
    if !thinking.is_empty() {
        publish_delta(
            orchestrator,
            thread_id,
            run_id,
            message_id,
            DeltaKind::Thinking,
            std::mem::take(thinking),
        );
    }
}

/// Consomme les événements d'un tour jusqu'à son issue (complétion, échec,
/// sortie provider, fermeture du flux, annulation ou timeout d'inactivité).
pub(super) async fn collect_turn(
    params: CollectTurn<'_>,
    events: &mut mpsc::UnboundedReceiver<ProviderEvent>,
) -> CollectedTurn {
    let CollectTurn {
        orchestrator,
        store,
        active,
        thread_id,
        run_id,
        session,
        role,
        stream_text,
        stderr_recorded,
    } = params;
    let mut accumulated = String::new();
    let mut pending_permissions: Vec<PermissionId> = Vec::new();
    let mut pending_text = String::new();
    let mut pending_thinking = String::new();
    let mut tool_activities = 0usize;
    let mut root_tool_activities = 0usize;
    let mut subagent_stderr = 0usize;
    let delta_flush = tokio::time::sleep(Duration::from_millis(DELTA_COALESCE_MS));
    tokio::pin!(delta_flush);
    let inactivity = tokio::time::sleep(TURN_INACTIVITY_TIMEOUT);
    tokio::pin!(inactivity);

    'events: loop {
        if active.cancel.is_cancelled() {
            return CollectedTurn {
                kind: TurnKind::Cancelled,
                pending_permissions,
            };
        }
        let event = tokio::select! {
            biased;
            _ = active.cancel.cancelled() => {
                return CollectedTurn { kind: TurnKind::Cancelled, pending_permissions };
            }
            event = events.recv() => event,
            _ = &mut inactivity => {
                flush_pending_deltas(orchestrator, thread_id, run_id, active.stream_message_id, &mut pending_text, &mut pending_thinking);
                return CollectedTurn {
                    kind: TurnKind::Failed {
                        message: format!(
                            "timeout d'inactivité du provider ({}s sans événement)",
                            TURN_INACTIVITY_TIMEOUT.as_secs()
                        ),
                    },
                    pending_permissions,
                };
            }
            _ = &mut delta_flush, if !pending_text.is_empty() || !pending_thinking.is_empty() => {
                flush_pending_deltas(orchestrator, thread_id, run_id, active.stream_message_id, &mut pending_text, &mut pending_thinking);
                delta_flush.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(DELTA_COALESCE_MS));
                continue 'events;
            }
        };
        inactivity
            .as_mut()
            .reset(tokio::time::Instant::now() + TURN_INACTIVITY_TIMEOUT);
        let Some(event) = event else {
            flush_pending_deltas(
                orchestrator,
                thread_id,
                run_id,
                active.stream_message_id,
                &mut pending_text,
                &mut pending_thinking,
            );
            return CollectedTurn {
                kind: TurnKind::Failed {
                    message: "provider event stream closed unexpectedly".to_owned(),
                },
                pending_permissions,
            };
        };
        match event {
            ProviderEvent::TurnStarted => {}
            ProviderEvent::TextDelta(delta) => {
                accumulated.push_str(&delta);
                if stream_text {
                    pending_text.push_str(&delta);
                }
            }
            ProviderEvent::ThinkingDelta(delta) => {
                if role.is_root() {
                    pending_thinking.push_str(&delta);
                }
            }
            ProviderEvent::ToolCallStarted { id, name, summary } => {
                let message = format!("outil {name} ({id}) démarré : {summary}");
                if role.is_root() {
                    if root_tool_activities < MAX_ROOT_TOOL_ACTIVITIES {
                        root_tool_activities += 1;
                        record_activity(
                            store,
                            orchestrator,
                            thread_id,
                            run_id,
                            ActivityKind::Tool,
                            message,
                        )
                        .await;
                    }
                } else if tool_activities < MAX_SUBAGENT_ACTIVITIES {
                    tool_activities += 1;
                    let label = role.label().unwrap_or_default();
                    record_activity(
                        store,
                        orchestrator,
                        thread_id,
                        run_id,
                        ActivityKind::Tool,
                        format!("[{label}] {message}"),
                    )
                    .await;
                }
            }
            ProviderEvent::ToolCallFinished { id, ok, summary } => {
                let status = if ok { "terminé" } else { "échoué" };
                let message = format!("outil {id} {status} : {summary}");
                if role.is_root() {
                    if root_tool_activities < MAX_ROOT_TOOL_ACTIVITIES {
                        root_tool_activities += 1;
                        record_activity(
                            store,
                            orchestrator,
                            thread_id,
                            run_id,
                            ActivityKind::Tool,
                            message,
                        )
                        .await;
                    }
                } else if tool_activities < MAX_SUBAGENT_ACTIVITIES {
                    tool_activities += 1;
                    let label = role.label().unwrap_or_default();
                    record_activity(
                        store,
                        orchestrator,
                        thread_id,
                        run_id,
                        ActivityKind::Tool,
                        format!("[{label}] {message}"),
                    )
                    .await;
                }
            }
            ProviderEvent::PermissionRequested { id, tool, detail } => {
                flush_pending_deltas(
                    orchestrator,
                    thread_id,
                    run_id,
                    active.stream_message_id,
                    &mut pending_text,
                    &mut pending_thinking,
                );
                let detail = match role.label() {
                    Some(label) => format!("[{label}] {detail}"),
                    None => detail,
                };
                match orchestrator
                    .submit_internal(
                        thread_id,
                        Command::ProviderPermissionRequested {
                            run_id,
                            tool,
                            detail,
                            risk: None,
                        },
                    )
                    .await
                {
                    Ok(outcome) => {
                        if let Some(permission) =
                            outcome.events.iter().find_map(|event| match event {
                                Event::PermissionRequested { permission } => Some(permission),
                                _ => None,
                            })
                        {
                            crate::lock_mutex(&active.permissions).insert(
                                permission.id,
                                PermissionRoute {
                                    session: Arc::clone(&session),
                                    request_id: id,
                                },
                            );
                            if !role.is_root() {
                                pending_permissions.push(permission.id);
                            }
                        }
                    }
                    Err(err) => {
                        debug!(%thread_id, %run_id, error = %err, "permission provider ignorée (run obsolète)");
                    }
                }
            }
            ProviderEvent::Stderr(line) => {
                if role.is_root() {
                    if *stderr_recorded < MAX_STDERR_ACTIVITIES_PER_RUN {
                        *stderr_recorded += 1;
                        record_activity(
                            store,
                            orchestrator,
                            thread_id,
                            run_id,
                            ActivityKind::ProviderStderr,
                            line,
                        )
                        .await;
                        if *stderr_recorded == MAX_STDERR_ACTIVITIES_PER_RUN {
                            record_activity(
                                store,
                                orchestrator,
                                thread_id,
                                run_id,
                                ActivityKind::ProviderStderr,
                                format!(
                                    "stderr provider tronqué après {MAX_STDERR_ACTIVITIES_PER_RUN} lignes"
                                ),
                            )
                            .await;
                        }
                    }
                } else if subagent_stderr < MAX_SUBAGENT_ACTIVITIES {
                    subagent_stderr += 1;
                    let label = role.label().unwrap_or_default();
                    record_activity(
                        store,
                        orchestrator,
                        thread_id,
                        run_id,
                        ActivityKind::ProviderStderr,
                        format!("[{label}] {line}"),
                    )
                    .await;
                }
            }
            ProviderEvent::TurnCompleted { usage } => {
                flush_pending_deltas(
                    orchestrator,
                    thread_id,
                    run_id,
                    active.stream_message_id,
                    &mut pending_text,
                    &mut pending_thinking,
                );
                return CollectedTurn {
                    kind: TurnKind::Completed {
                        text: accumulated,
                        usage,
                    },
                    pending_permissions,
                };
            }
            ProviderEvent::TurnFailed { message } => {
                flush_pending_deltas(
                    orchestrator,
                    thread_id,
                    run_id,
                    active.stream_message_id,
                    &mut pending_text,
                    &mut pending_thinking,
                );
                return CollectedTurn {
                    kind: TurnKind::Failed { message },
                    pending_permissions,
                };
            }
            ProviderEvent::PlanUpdated { entries } => {
                // Plan provider : racine uniquement, persisté en meta.
                if role.is_root() {
                    persist_thread_meta(store, &format!("thread_plan:{thread_id}"), &entries).await;
                    let payload = PlanUpdated { thread_id, entries };
                    if let Ok(notification) =
                        Notification::new(NotificationMethod::PlanUpdated, &payload)
                    {
                        orchestrator.publish(notification);
                    }
                }
            }
            ProviderEvent::AvailableCommandsUpdated { commands } => {
                // Commandes provider : racine uniquement, persistées en meta.
                if role.is_root() {
                    persist_thread_meta(store, &format!("thread_commands:{thread_id}"), &commands)
                        .await;
                    let payload = AvailableCommandsUpdated {
                        thread_id,
                        commands,
                    };
                    if let Ok(notification) =
                        Notification::new(NotificationMethod::AvailableCommandsUpdated, &payload)
                    {
                        orchestrator.publish(notification);
                    }
                }
            }
            ProviderEvent::SubagentUpdated {
                id,
                name,
                status,
                summary,
            } => {
                // Sous-agents natifs du provider : racine uniquement.
                if role.is_root() {
                    let subagent = SubagentInfo {
                        id,
                        parent_run_id: Some(run_id),
                        name,
                        status,
                        summary,
                    };
                    if let Err(err) = store
                        .upsert_subagent(thread_id, subagent.clone(), now_ms())
                        .await
                    {
                        warn!(error = %err, "failed to persist subagent");
                    }
                    let payload = SubagentUpdated {
                        thread_id,
                        subagent,
                    };
                    if let Ok(notification) =
                        Notification::new(NotificationMethod::SubagentUpdated, &payload)
                    {
                        orchestrator.publish(notification);
                    }
                }
            }
            ProviderEvent::Exited { code } => {
                flush_pending_deltas(
                    orchestrator,
                    thread_id,
                    run_id,
                    active.stream_message_id,
                    &mut pending_text,
                    &mut pending_thinking,
                );
                return CollectedTurn {
                    kind: TurnKind::Failed {
                        message: format!("provider exited ({code:?})"),
                    },
                    pending_permissions,
                };
            }
        }
    }
}

fn publish_delta(
    orchestrator: &Orchestrator,
    thread_id: ThreadId,
    run_id: RunId,
    message_id: MessageId,
    kind: DeltaKind,
    delta: String,
) {
    let params = RunDelta {
        thread_id,
        run_id,
        message_id,
        kind,
        delta,
    };
    match Notification::new(NotificationMethod::RunDelta, &params) {
        Ok(notification) => orchestrator.publish(notification),
        Err(err) => warn!(error = %err, "failed to serialize run.delta"),
    }
}

pub(super) async fn record_activity(
    store: &Store,
    orchestrator: &Orchestrator,
    thread_id: ThreadId,
    run_id: RunId,
    kind: ActivityKind,
    message: String,
) {
    let entry = NewActivity {
        thread_id: Some(thread_id),
        run_id: Some(run_id),
        kind,
        message,
        created_at: now_ms(),
    };
    match store.append_activity(entry).await {
        Ok(entry) => publish_activity(orchestrator, &entry),
        Err(err) => warn!(error = %err, "failed to append provider activity"),
    }
}

fn publish_activity(orchestrator: &Orchestrator, entry: &ActivityEntry) {
    match Notification::new(NotificationMethod::ActivityAppended, entry) {
        Ok(notification) => orchestrator.publish(notification),
        Err(err) => warn!(error = %err, "failed to serialize activity.appended"),
    }
}
