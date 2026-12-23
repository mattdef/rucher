use serde::{Deserialize, Serialize};

use crate::PROTOCOL_VERSION;
use crate::error::{ErrorCode, RpcError};
use crate::ids::{CheckpointId, MessageId, PermissionId, ProjectId, RunId, ThreadId};
use crate::types::{
    ActivityEntry, DiffSummary, Message, ModelInfo, PermissionDecision, PermissionRequest, Project,
    ProviderInfo, Run, RuntimeMode, ThreadSummary,
};

// --- initialize -----------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeParams {
    pub protocol_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_version: Option<String>,
}

impl InitializeParams {
    pub fn new(protocol_version: u32) -> Self {
        Self {
            protocol_version,
            client_name: None,
            client_version: None,
        }
    }

    /// Rejette toute version de protocole non supportée.
    pub fn validate(&self) -> Result<(), RpcError> {
        if self.protocol_version == PROTOCOL_VERSION {
            Ok(())
        } else {
            Err(RpcError::new(
                ErrorCode::UnsupportedProtocolVersion,
                format!(
                    "unsupported protocol version {}; supported: {}",
                    self.protocol_version, PROTOCOL_VERSION
                ),
            ))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResult {
    pub protocol_version: u32,
    pub server_name: String,
    pub server_version: String,
}

impl InitializeResult {
    /// Vérifie que le serveur parle la même version du protocole.
    pub fn validate(&self) -> Result<(), RpcError> {
        if self.protocol_version == PROTOCOL_VERSION {
            Ok(())
        } else {
            Err(RpcError::new(
                ErrorCode::UnsupportedProtocolVersion,
                format!(
                    "server speaks protocol version {}; client supports: {}",
                    self.protocol_version, PROTOCOL_VERSION
                ),
            ))
        }
    }
}

// --- provider.list / provider.models -------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderListResult {
    pub providers: Vec<ProviderInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderModelsParams {
    pub provider_id: String,
    pub project_id: ProjectId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderModelsResult {
    pub models: Vec<ModelInfo>,
}

// --- project.add / project.list -------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectAddParams {
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectListResult {
    pub projects: Vec<Project>,
}

// --- thread.create / thread.list / thread.get -----------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadCreateParams {
    pub project_id: ProjectId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub provider_id: String,
    pub model_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_variant: Option<String>,
    #[serde(default)]
    pub runtime_mode: RuntimeMode,
    #[serde(default)]
    pub use_worktree: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<ProjectId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadListResult {
    pub threads: Vec<ThreadSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadGetParams {
    pub thread_id: ThreadId,
}

// --- thread.send / thread.stop / thread.rollback ---------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSendParams {
    pub thread_id: ThreadId,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSendResult {
    pub thread_id: ThreadId,
    /// Vrai si le tour a été mis en file derrière un run actif.
    pub queued: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadStopParams {
    pub thread_id: ThreadId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadRollbackParams {
    pub thread_id: ThreadId,
    pub checkpoint_id: CheckpointId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ThreadArchiveParams {
    pub thread_id: ThreadId,
    /// Force la suppression du worktree même s'il est sale.
    #[serde(default)]
    pub force: bool,
}

// --- permission.respond ---------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRespondParams {
    pub thread_id: ThreadId,
    pub permission_id: PermissionId,
    pub decision: PermissionDecision,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRespondResult {
    pub permission_id: PermissionId,
    pub decision: PermissionDecision,
}

// --- thread.diff / thread.commit / thread.push / thread.pr ---------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadDiffParams {
    pub thread_id: ThreadId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadCommitParams {
    pub thread_id: ThreadId,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadCommitResult {
    pub commit: String,
    pub branch: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPushParams {
    pub thread_id: ThreadId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPushResult {
    pub branch: String,
    pub remote: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPrParams {
    pub thread_id: ThreadId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default)]
    pub draft: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPrResult {
    pub url: String,
}

// --- activity.list --------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ActivityListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<ThreadId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityListResult {
    pub entries: Vec<ActivityEntry>,
}

// --- Payloads de notifications --------------------------------------------

/// Payload de `run.started` : résumé du thread et run démarré.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunStarted {
    pub thread: ThreadSummary,
    pub run: Run,
}

/// Payload de `run.delta` (non persisté).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunDelta {
    pub thread_id: ThreadId,
    pub run_id: RunId,
    pub message_id: MessageId,
    pub kind: DeltaKind,
    pub delta: String,
}

/// Nature d'un delta de streaming.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeltaKind {
    Text,
    Thinking,
}

/// Payload de `run.completed` : état final du run et message assistant éventuel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunCompleted {
    pub thread: ThreadSummary,
    pub run: Run,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<Message>,
}

/// Payload de `permission.resolved`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionResolved {
    pub thread_id: ThreadId,
    pub permission_id: PermissionId,
    pub decision: PermissionDecision,
}

/// Payload de `server.stopping`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerStopping {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Payload de `thread.updated` : résumé complet du thread.
pub type ThreadUpdated = ThreadSummary;

/// Payload de `permission.requested` : demande complète.
pub type PermissionRequested = PermissionRequest;

/// Payload de `activity.appended` : entrée complète.
pub type ActivityAppended = ActivityEntry;

/// Payload détaillé de `thread.diff`.
pub type ThreadDiffResult = DiffSummary;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_protocol_version_is_rejected() {
        let params = InitializeParams::new(PROTOCOL_VERSION + 1);
        let err = params.validate().unwrap_err();
        assert_eq!(err.code, ErrorCode::UnsupportedProtocolVersion);
    }

    #[test]
    fn current_protocol_version_is_accepted() {
        assert!(InitializeParams::new(PROTOCOL_VERSION).validate().is_ok());
        assert!(
            InitializeResult {
                protocol_version: PROTOCOL_VERSION,
                server_name: "rucher".to_owned(),
                server_version: "0.1.0".to_owned(),
            }
            .validate()
            .is_ok()
        );
    }
}
