use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rucher_protocol::{
    ModelInfo, PermissionDecision, PlanEntry, ProviderCapabilities, ProviderCommand, ProviderInfo,
    RuntimeMode, SubagentStatus, Usage,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;

use crate::error::ProviderError;
use crate::traits::{
    Provider, ProviderEvent, ProviderFuture, ProviderSession, StartSessionParams, TurnPart,
    TurnPrompt,
};

/// Script d'un provider fake : une suite de tours consommés dans l'ordre.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct FakeScenario {
    #[serde(default)]
    pub turns: Vec<FakeTurn>,
}

impl FakeScenario {
    /// Parse un scénario JSON.
    pub fn from_json_str(source: &str) -> Result<Self, ProviderError> {
        serde_json::from_str(source)
            .map_err(|err| ProviderError::InvalidScenario(format!("JSON: {err}")))
    }

    /// Parse un scénario TOML.
    pub fn from_toml_str(source: &str) -> Result<Self, ProviderError> {
        toml::from_str(source).map_err(|err| ProviderError::InvalidScenario(format!("TOML: {err}")))
    }

    /// Charge un scénario depuis un fichier `.toml` ou `.json`.
    pub fn from_file(path: &Path) -> Result<Self, ProviderError> {
        let source = std::fs::read_to_string(path)
            .map_err(|err| ProviderError::ScenarioIo(format!("{}: {err}", path.display())))?;
        let is_toml = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"));
        if is_toml {
            Self::from_toml_str(&source)
        } else {
            Self::from_json_str(&source)
        }
    }
}

/// Un tour scripté du provider fake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct FakeTurn {
    #[serde(default)]
    pub steps: Vec<FakeStep>,
}

/// Étape élémentaire d'un tour fake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum FakeStep {
    TextDelta {
        text: String,
        #[serde(default)]
        delay_ms: u64,
    },
    ThinkingDelta {
        text: String,
        #[serde(default)]
        delay_ms: u64,
    },
    ToolCallStarted {
        id: String,
        name: String,
        summary: String,
        #[serde(default)]
        delay_ms: u64,
    },
    ToolCallFinished {
        id: String,
        ok: bool,
        summary: String,
        #[serde(default)]
        delay_ms: u64,
    },
    /// Demande une permission puis attend la réponse avant de poursuivre.
    PermissionRequest {
        id: String,
        tool: String,
        detail: String,
        #[serde(default)]
        delay_ms: u64,
    },
    /// Émet `TurnFailed` avec ce message puis termine le tour.
    Error {
        message: String,
        #[serde(default)]
        delay_ms: u64,
    },
    /// Émet `Exited` puis termine le tour.
    Exit {
        #[serde(default)]
        code: Option<i32>,
        #[serde(default)]
        delay_ms: u64,
    },
    /// Met à jour un sous-agent délégué.
    Subagent {
        id: String,
        name: String,
        status: SubagentStatus,
        #[serde(default)]
        summary: Option<String>,
        #[serde(default)]
        delay_ms: u64,
    },
    /// Émet une ligne stderr provider.
    Stderr {
        text: String,
        #[serde(default)]
        delay_ms: u64,
    },
    /// Émet un plan provider complet.
    Plan {
        entries: Vec<PlanEntry>,
        #[serde(default)]
        delay_ms: u64,
    },
    /// Émet les commandes disponibles du provider.
    AvailableCommands {
        commands: Vec<ProviderCommand>,
        #[serde(default)]
        delay_ms: u64,
    },
    /// Termine le tour avec succès.
    Complete {
        #[serde(default)]
        usage: Option<Usage>,
        #[serde(default)]
        delay_ms: u64,
    },
}

impl FakeStep {
    fn delay_ms(&self) -> u64 {
        match self {
            Self::TextDelta { delay_ms, .. }
            | Self::ThinkingDelta { delay_ms, .. }
            | Self::ToolCallStarted { delay_ms, .. }
            | Self::ToolCallFinished { delay_ms, .. }
            | Self::PermissionRequest { delay_ms, .. }
            | Self::Error { delay_ms, .. }
            | Self::Exit { delay_ms, .. }
            | Self::Subagent { delay_ms, .. }
            | Self::Stderr { delay_ms, .. }
            | Self::Plan { delay_ms, .. }
            | Self::AvailableCommands { delay_ms, .. }
            | Self::Complete { delay_ms, .. } => *delay_ms,
        }
    }
}

/// Informations exposées par le provider `fake`.
pub fn fake_provider_info() -> ProviderInfo {
    ProviderInfo {
        id: "fake".to_owned(),
        name: "Fake provider".to_owned(),
        available: true,
        detail: None,
        capabilities: ProviderCapabilities {
            models: vec![
                ModelInfo::new("fake-fast", "Fake Fast").with_images(true),
                ModelInfo::new("fake-reasoning", "Fake Reasoning").with_images(true),
            ],
            resume: true,
            permission_modes: vec![
                RuntimeMode::ReadOnly,
                RuntimeMode::Auto,
                RuntimeMode::FullAccess,
            ],
            steering: true,
            conversation_rollback: true,
            subagents: true,
        },
    }
}

struct FakeScript {
    turns: Vec<FakeTurn>,
    next: usize,
}

/// Provider déterministe piloté par un scénario, sans réseau ni process externe.
pub struct FakeProvider {
    info: ProviderInfo,
    script: Arc<Mutex<FakeScript>>,
}

impl FakeProvider {
    /// Provider fake scripté. Une fois le scénario épuisé, le provider répond
    /// `Fake response: <prompt>`.
    pub fn new(scenario: FakeScenario) -> Self {
        Self {
            info: fake_provider_info(),
            script: Arc::new(Mutex::new(FakeScript {
                turns: scenario.turns,
                next: 0,
            })),
        }
    }

    /// Provider fake sans scénario : écho par défaut.
    pub fn echo() -> Self {
        Self::new(FakeScenario::default())
    }

    pub fn from_json_str(source: &str) -> Result<Self, ProviderError> {
        FakeScenario::from_json_str(source).map(Self::new)
    }

    pub fn from_toml_str(source: &str) -> Result<Self, ProviderError> {
        FakeScenario::from_toml_str(source).map(Self::new)
    }

    /// Charge un scénario depuis un fichier JSON ou TOML.
    pub fn from_scenario_file(path: &Path) -> Result<Self, ProviderError> {
        FakeScenario::from_file(path).map(Self::new)
    }

    /// Nombre de tours scriptés restants (le tour par défaut n'est pas compté).
    pub fn remaining_scripted_turns(&self) -> usize {
        let script = crate::lock_mutex(&self.script);
        script.turns.len().saturating_sub(script.next)
    }
}

impl Provider for FakeProvider {
    fn info(&self) -> ProviderInfo {
        self.info.clone()
    }

    fn start_session(
        &self,
        params: StartSessionParams,
        events: mpsc::UnboundedSender<ProviderEvent>,
    ) -> ProviderFuture<'_, Result<Box<dyn ProviderSession>, ProviderError>> {
        let script = Arc::clone(&self.script);
        let resume_id = format!("fake-{}", params.thread_id);
        Box::pin(async move {
            let session = FakeSession {
                script,
                resume_id,
                shared: Arc::new(FakeShared {
                    events,
                    inner: tokio::sync::Mutex::new(FakeInner::default()),
                    signal: Notify::new(),
                }),
                turn_tasks: Mutex::new(Vec::new()),
                closed: AtomicBool::new(false),
            };
            Ok(Box::new(session) as Box<dyn ProviderSession>)
        })
    }
}

#[derive(Default)]
struct FakeInner {
    pending_permission: Option<String>,
    permission_decision: Option<PermissionDecision>,
    stopped: bool,
}

struct FakeShared {
    events: mpsc::UnboundedSender<ProviderEvent>,
    inner: tokio::sync::Mutex<FakeInner>,
    signal: Notify,
}

impl FakeShared {
    async fn is_stopped(&self) -> bool {
        self.inner.lock().await.stopped
    }

    fn send(&self, event: ProviderEvent) {
        let _ = self.events.send(event);
    }
}

struct FakeSession {
    script: Arc<Mutex<FakeScript>>,
    resume_id: String,
    shared: Arc<FakeShared>,
    turn_tasks: Mutex<Vec<JoinHandle<()>>>,
    closed: AtomicBool,
}

impl FakeSession {
    fn next_turn(&self, prompt: &TurnPrompt) -> FakeTurn {
        let mut script = crate::lock_mutex(&self.script);
        if script.next < script.turns.len() {
            let turn = script.turns[script.next].clone();
            script.next += 1;
            turn
        } else {
            let text = prompt.text_only();
            let markers: Vec<String> = prompt
                .parts
                .iter()
                .filter_map(|part| match part {
                    TurnPart::Image {
                        mime_type, label, ..
                    } => Some(match label {
                        Some(label) => format!("[image: {mime_type} ({label})]"),
                        None => format!("[image: {mime_type}]"),
                    }),
                    TurnPart::Text(_) => None,
                })
                .collect();
            let echo = if markers.is_empty() {
                text
            } else if text.is_empty() {
                markers.join(" ")
            } else {
                format!("{text} {}", markers.join(" "))
            };
            FakeTurn {
                steps: vec![
                    FakeStep::TextDelta {
                        text: format!("Fake response: {echo}"),
                        delay_ms: 0,
                    },
                    FakeStep::Complete {
                        usage: None,
                        delay_ms: 0,
                    },
                ],
            }
        }
    }

    fn abort_tasks(&self) {
        let mut tasks = crate::lock_mutex(&self.turn_tasks);
        for handle in tasks.drain(..) {
            handle.abort();
        }
    }
}

impl ProviderSession for FakeSession {
    fn resume_id(&self) -> Option<String> {
        Some(self.resume_id.clone())
    }

    fn send_turn(&self, prompt: TurnPrompt) -> ProviderFuture<'_, Result<(), ProviderError>> {
        Box::pin(async move {
            if self.closed.load(Ordering::SeqCst) {
                return Err(ProviderError::SessionClosed);
            }
            let turn = self.next_turn(&prompt);
            let shared = Arc::clone(&self.shared);
            let handle = tokio::spawn(async move {
                run_fake_turn(shared, turn).await;
            });
            crate::lock_mutex(&self.turn_tasks).push(handle);
            Ok(())
        })
    }

    fn respond_permission(
        &self,
        request_id: &str,
        decision: PermissionDecision,
    ) -> ProviderFuture<'_, Result<(), ProviderError>> {
        let request_id = request_id.to_owned();
        Box::pin(async move {
            let mut inner = self.shared.inner.lock().await;
            if inner.stopped {
                return Err(ProviderError::SessionClosed);
            }
            if inner.pending_permission.as_deref() != Some(request_id.as_str()) {
                return Err(ProviderError::UnknownPermission(request_id));
            }
            inner.permission_decision = Some(decision);
            drop(inner);
            self.shared.signal.notify_one();
            Ok(())
        })
    }

    fn cancel(&self) -> ProviderFuture<'_, Result<(), ProviderError>> {
        Box::pin(async move {
            {
                let mut inner = self.shared.inner.lock().await;
                inner.stopped = true;
                inner.permission_decision = None;
                inner.pending_permission = None;
            }
            self.shared.signal.notify_one();
            self.abort_tasks();
            Ok(())
        })
    }

    fn shutdown(&self) -> ProviderFuture<'_, Result<(), ProviderError>> {
        Box::pin(async move {
            self.closed.store(true, Ordering::SeqCst);
            {
                let mut inner = self.shared.inner.lock().await;
                inner.stopped = true;
                inner.permission_decision = None;
                inner.pending_permission = None;
            }
            self.shared.signal.notify_one();
            self.abort_tasks();
            Ok(())
        })
    }
}

async fn run_fake_turn(shared: Arc<FakeShared>, turn: FakeTurn) {
    for step in turn.steps {
        if shared.is_stopped().await {
            return;
        }
        let delay = step.delay_ms();
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        if shared.is_stopped().await {
            return;
        }
        match step {
            FakeStep::TextDelta { text, .. } => {
                shared.send(ProviderEvent::TextDelta(text));
            }
            FakeStep::ThinkingDelta { text, .. } => {
                shared.send(ProviderEvent::ThinkingDelta(text));
            }
            FakeStep::ToolCallStarted {
                id, name, summary, ..
            } => {
                shared.send(ProviderEvent::ToolCallStarted { id, name, summary });
            }
            FakeStep::ToolCallFinished {
                id, ok, summary, ..
            } => {
                shared.send(ProviderEvent::ToolCallFinished { id, ok, summary });
            }
            FakeStep::PermissionRequest {
                id, tool, detail, ..
            } => {
                {
                    let mut inner = shared.inner.lock().await;
                    inner.pending_permission = Some(id.clone());
                }
                shared.send(ProviderEvent::PermissionRequested {
                    id: id.clone(),
                    tool,
                    detail,
                });
                match wait_for_decision(&shared, &id).await {
                    Some(PermissionDecision::AllowOnce)
                    | Some(PermissionDecision::AllowSession) => {}
                    Some(PermissionDecision::Deny) => {
                        shared.send(ProviderEvent::TurnFailed {
                            message: "permission denied by user".to_owned(),
                        });
                        return;
                    }
                    None => return,
                }
            }
            FakeStep::Error { message, .. } => {
                shared.send(ProviderEvent::TurnFailed { message });
                return;
            }
            FakeStep::Exit { code, .. } => {
                shared.send(ProviderEvent::Exited { code });
                return;
            }
            FakeStep::Subagent {
                id,
                name,
                status,
                summary,
                ..
            } => {
                shared.send(ProviderEvent::SubagentUpdated {
                    id,
                    name,
                    status,
                    summary,
                });
            }
            FakeStep::Stderr { text, .. } => {
                shared.send(ProviderEvent::Stderr(text));
            }
            FakeStep::Plan { entries, .. } => {
                shared.send(ProviderEvent::PlanUpdated { entries });
            }
            FakeStep::AvailableCommands { commands, .. } => {
                shared.send(ProviderEvent::AvailableCommandsUpdated { commands });
            }
            FakeStep::Complete { usage, .. } => {
                shared.send(ProviderEvent::TurnCompleted { usage });
                return;
            }
        }
    }
    shared.send(ProviderEvent::TurnCompleted { usage: None });
}

async fn wait_for_decision(shared: &FakeShared, request_id: &str) -> Option<PermissionDecision> {
    loop {
        {
            let mut inner = shared.inner.lock().await;
            if inner.stopped {
                return None;
            }
            if inner.pending_permission.as_deref() == Some(request_id)
                && let Some(decision) = inner.permission_decision.take()
            {
                inner.pending_permission = None;
                return Some(decision);
            }
        }
        shared.signal.notified().await;
    }
}
