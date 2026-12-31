use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Noms canoniques des méthodes RPC (source de vérité unique).
pub mod method_names {
    pub const INITIALIZE: &str = "initialize";
    pub const PROVIDER_LIST: &str = "provider.list";
    pub const PROVIDER_MODELS: &str = "provider.models";
    pub const PROJECT_ADD: &str = "project.add";
    pub const PROJECT_LIST: &str = "project.list";
    pub const THREAD_CREATE: &str = "thread.create";
    pub const THREAD_LIST: &str = "thread.list";
    pub const THREAD_GET: &str = "thread.get";
    pub const THREAD_UPDATE: &str = "thread.update";
    pub const THREAD_SEND: &str = "thread.send";
    pub const THREAD_STOP: &str = "thread.stop";
    pub const THREAD_ROLLBACK: &str = "thread.rollback";
    pub const THREAD_ARCHIVE: &str = "thread.archive";
    pub const THREAD_UNARCHIVE: &str = "thread.unarchive";
    pub const THREAD_ORGANIZE: &str = "thread.organize";
    pub const THREAD_FORK: &str = "thread.fork";
    pub const THREAD_REWIND: &str = "thread.rewind";
    pub const THREAD_SEARCH: &str = "thread.search";
    pub const THREAD_QUEUE_LIST: &str = "thread.queue.list";
    pub const THREAD_QUEUE_EDIT: &str = "thread.queue.edit";
    pub const THREAD_QUEUE_REMOVE: &str = "thread.queue.remove";
    pub const THREAD_QUEUE_PROMOTE: &str = "thread.queue.promote";
    pub const PERMISSION_RESPOND: &str = "permission.respond";
    pub const THREAD_DIFF: &str = "thread.diff";
    pub const THREAD_COMMITS: &str = "thread.commits";
    pub const THREAD_CHECKPOINT_DIFF: &str = "thread.checkpointDiff";
    pub const THREAD_COMMIT: &str = "thread.commit";
    pub const THREAD_PUSH: &str = "thread.push";
    pub const THREAD_PR: &str = "thread.pr";
    pub const THREAD_EXPORT: &str = "thread.export";
    pub const FS_LIST: &str = "fs.list";
    pub const FS_READ: &str = "fs.read";
    pub const FS_WRITE: &str = "fs.write";
    pub const FS_MKDIR: &str = "fs.mkdir";
    pub const FS_RENAME: &str = "fs.rename";
    pub const FS_MOVE: &str = "fs.move";
    pub const FS_DELETE: &str = "fs.delete";
    pub const FS_SEARCH: &str = "fs.search";
    pub const TERMINAL_LIST: &str = "terminal.list";
    pub const TERMINAL_CREATE: &str = "terminal.create";
    pub const TERMINAL_INPUT: &str = "terminal.input";
    pub const TERMINAL_RESIZE: &str = "terminal.resize";
    pub const TERMINAL_CLOSE: &str = "terminal.close";
    pub const SETTINGS_GET: &str = "settings.get";
    pub const SETTINGS_UPDATE: &str = "settings.update";
    pub const CONFIG_GET: &str = "config.get";
    pub const CONFIG_UPDATE: &str = "config.update";
    pub const AGENT_RESTART_SESSION: &str = "agent.restartSession";
    pub const AGENT_LIST: &str = "agent.list";
    pub const ACTIVITY_LIST: &str = "activity.list";
    pub const ATTACHMENT_UPLOAD: &str = "attachment.upload";

    /// Toutes les méthodes connues, dans l'ordre de déclaration.
    pub const ALL: &[&str] = &[
        INITIALIZE,
        PROVIDER_LIST,
        PROVIDER_MODELS,
        PROJECT_ADD,
        PROJECT_LIST,
        THREAD_CREATE,
        THREAD_LIST,
        THREAD_GET,
        THREAD_UPDATE,
        THREAD_SEND,
        THREAD_STOP,
        THREAD_ROLLBACK,
        THREAD_ARCHIVE,
        THREAD_UNARCHIVE,
        THREAD_ORGANIZE,
        THREAD_FORK,
        THREAD_REWIND,
        THREAD_SEARCH,
        THREAD_QUEUE_LIST,
        THREAD_QUEUE_EDIT,
        THREAD_QUEUE_REMOVE,
        THREAD_QUEUE_PROMOTE,
        PERMISSION_RESPOND,
        THREAD_DIFF,
        THREAD_COMMITS,
        THREAD_CHECKPOINT_DIFF,
        THREAD_COMMIT,
        THREAD_PUSH,
        THREAD_PR,
        THREAD_EXPORT,
        FS_LIST,
        FS_READ,
        FS_WRITE,
        FS_MKDIR,
        FS_RENAME,
        FS_MOVE,
        FS_DELETE,
        FS_SEARCH,
        TERMINAL_LIST,
        TERMINAL_CREATE,
        TERMINAL_INPUT,
        TERMINAL_RESIZE,
        TERMINAL_CLOSE,
        SETTINGS_GET,
        SETTINGS_UPDATE,
        CONFIG_GET,
        CONFIG_UPDATE,
        AGENT_RESTART_SESSION,
        AGENT_LIST,
        ACTIVITY_LIST,
        ATTACHMENT_UPLOAD,
    ];
}

/// Noms canoniques des notifications serveur (source de vérité unique).
pub mod notification_names {
    pub const THREAD_UPDATED: &str = "thread.updated";
    pub const RUN_STARTED: &str = "run.started";
    pub const RUN_DELTA: &str = "run.delta";
    pub const RUN_COMPLETED: &str = "run.completed";
    pub const PERMISSION_REQUESTED: &str = "permission.requested";
    pub const PERMISSION_RESOLVED: &str = "permission.resolved";
    pub const ACTIVITY_APPENDED: &str = "activity.appended";
    pub const QUEUE_UPDATED: &str = "queue.updated";
    pub const TERMINAL_OUTPUT: &str = "terminal.output";
    pub const TERMINAL_EXITED: &str = "terminal.exited";
    pub const SUBAGENT_UPDATED: &str = "subagent.updated";
    pub const SERVER_STOPPING: &str = "server.stopping";
    pub const PLAN_UPDATED: &str = "plan.updated";
    pub const AVAILABLE_COMMANDS_UPDATED: &str = "available_commands.updated";

    /// Toutes les notifications connues, dans l'ordre de déclaration.
    pub const ALL: &[&str] = &[
        THREAD_UPDATED,
        RUN_STARTED,
        RUN_DELTA,
        RUN_COMPLETED,
        PERMISSION_REQUESTED,
        PERMISSION_RESOLVED,
        ACTIVITY_APPENDED,
        QUEUE_UPDATED,
        TERMINAL_OUTPUT,
        TERMINAL_EXITED,
        SUBAGENT_UPDATED,
        SERVER_STOPPING,
        PLAN_UPDATED,
        AVAILABLE_COMMANDS_UPDATED,
    ];
}

/// Méthode RPC connue ou méthode inconnue tolérée.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Method {
    Initialize,
    ProviderList,
    ProviderModels,
    ProjectAdd,
    ProjectList,
    ThreadCreate,
    ThreadList,
    ThreadGet,
    ThreadUpdate,
    ThreadSend,
    ThreadStop,
    ThreadRollback,
    ThreadArchive,
    ThreadUnarchive,
    ThreadOrganize,
    ThreadFork,
    ThreadRewind,
    ThreadSearch,
    ThreadQueueList,
    ThreadQueueEdit,
    ThreadQueueRemove,
    ThreadQueuePromote,
    PermissionRespond,
    ThreadDiff,
    ThreadCommits,
    ThreadCheckpointDiff,
    ThreadCommit,
    ThreadPush,
    ThreadPr,
    ThreadExport,
    FsList,
    FsRead,
    FsWrite,
    FsMkdir,
    FsRename,
    FsMove,
    FsDelete,
    FsSearch,
    TerminalList,
    TerminalCreate,
    TerminalInput,
    TerminalResize,
    TerminalClose,
    SettingsGet,
    SettingsUpdate,
    ConfigGet,
    ConfigUpdate,
    AgentRestartSession,
    AgentList,
    ActivityList,
    AttachmentUpload,
    Unknown(String),
}

impl Method {
    /// Résout un nom de méthode ; les noms inconnus deviennent `Unknown`.
    pub fn from_name(name: &str) -> Self {
        match name {
            method_names::INITIALIZE => Self::Initialize,
            method_names::PROVIDER_LIST => Self::ProviderList,
            method_names::PROVIDER_MODELS => Self::ProviderModels,
            method_names::PROJECT_ADD => Self::ProjectAdd,
            method_names::PROJECT_LIST => Self::ProjectList,
            method_names::THREAD_CREATE => Self::ThreadCreate,
            method_names::THREAD_LIST => Self::ThreadList,
            method_names::THREAD_GET => Self::ThreadGet,
            method_names::THREAD_UPDATE => Self::ThreadUpdate,
            method_names::THREAD_SEND => Self::ThreadSend,
            method_names::THREAD_STOP => Self::ThreadStop,
            method_names::THREAD_ROLLBACK => Self::ThreadRollback,
            method_names::THREAD_ARCHIVE => Self::ThreadArchive,
            method_names::THREAD_UNARCHIVE => Self::ThreadUnarchive,
            method_names::THREAD_ORGANIZE => Self::ThreadOrganize,
            method_names::THREAD_FORK => Self::ThreadFork,
            method_names::THREAD_REWIND => Self::ThreadRewind,
            method_names::THREAD_SEARCH => Self::ThreadSearch,
            method_names::THREAD_QUEUE_LIST => Self::ThreadQueueList,
            method_names::THREAD_QUEUE_EDIT => Self::ThreadQueueEdit,
            method_names::THREAD_QUEUE_REMOVE => Self::ThreadQueueRemove,
            method_names::THREAD_QUEUE_PROMOTE => Self::ThreadQueuePromote,
            method_names::PERMISSION_RESPOND => Self::PermissionRespond,
            method_names::THREAD_DIFF => Self::ThreadDiff,
            method_names::THREAD_COMMITS => Self::ThreadCommits,
            method_names::THREAD_CHECKPOINT_DIFF => Self::ThreadCheckpointDiff,
            method_names::THREAD_COMMIT => Self::ThreadCommit,
            method_names::THREAD_PUSH => Self::ThreadPush,
            method_names::THREAD_PR => Self::ThreadPr,
            method_names::THREAD_EXPORT => Self::ThreadExport,
            method_names::FS_LIST => Self::FsList,
            method_names::FS_READ => Self::FsRead,
            method_names::FS_WRITE => Self::FsWrite,
            method_names::FS_MKDIR => Self::FsMkdir,
            method_names::FS_RENAME => Self::FsRename,
            method_names::FS_MOVE => Self::FsMove,
            method_names::FS_DELETE => Self::FsDelete,
            method_names::FS_SEARCH => Self::FsSearch,
            method_names::TERMINAL_LIST => Self::TerminalList,
            method_names::TERMINAL_CREATE => Self::TerminalCreate,
            method_names::TERMINAL_INPUT => Self::TerminalInput,
            method_names::TERMINAL_RESIZE => Self::TerminalResize,
            method_names::TERMINAL_CLOSE => Self::TerminalClose,
            method_names::SETTINGS_GET => Self::SettingsGet,
            method_names::SETTINGS_UPDATE => Self::SettingsUpdate,
            method_names::CONFIG_GET => Self::ConfigGet,
            method_names::CONFIG_UPDATE => Self::ConfigUpdate,
            method_names::AGENT_RESTART_SESSION => Self::AgentRestartSession,
            method_names::AGENT_LIST => Self::AgentList,
            method_names::ACTIVITY_LIST => Self::ActivityList,
            method_names::ATTACHMENT_UPLOAD => Self::AttachmentUpload,
            other => Self::Unknown(other.to_owned()),
        }
    }

    /// Nom wire de la méthode.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Initialize => method_names::INITIALIZE,
            Self::ProviderList => method_names::PROVIDER_LIST,
            Self::ProviderModels => method_names::PROVIDER_MODELS,
            Self::ProjectAdd => method_names::PROJECT_ADD,
            Self::ProjectList => method_names::PROJECT_LIST,
            Self::ThreadCreate => method_names::THREAD_CREATE,
            Self::ThreadList => method_names::THREAD_LIST,
            Self::ThreadGet => method_names::THREAD_GET,
            Self::ThreadUpdate => method_names::THREAD_UPDATE,
            Self::ThreadSend => method_names::THREAD_SEND,
            Self::ThreadStop => method_names::THREAD_STOP,
            Self::ThreadRollback => method_names::THREAD_ROLLBACK,
            Self::ThreadArchive => method_names::THREAD_ARCHIVE,
            Self::ThreadUnarchive => method_names::THREAD_UNARCHIVE,
            Self::ThreadOrganize => method_names::THREAD_ORGANIZE,
            Self::ThreadFork => method_names::THREAD_FORK,
            Self::ThreadRewind => method_names::THREAD_REWIND,
            Self::ThreadSearch => method_names::THREAD_SEARCH,
            Self::ThreadQueueList => method_names::THREAD_QUEUE_LIST,
            Self::ThreadQueueEdit => method_names::THREAD_QUEUE_EDIT,
            Self::ThreadQueueRemove => method_names::THREAD_QUEUE_REMOVE,
            Self::ThreadQueuePromote => method_names::THREAD_QUEUE_PROMOTE,
            Self::PermissionRespond => method_names::PERMISSION_RESPOND,
            Self::ThreadDiff => method_names::THREAD_DIFF,
            Self::ThreadCommits => method_names::THREAD_COMMITS,
            Self::ThreadCheckpointDiff => method_names::THREAD_CHECKPOINT_DIFF,
            Self::ThreadCommit => method_names::THREAD_COMMIT,
            Self::ThreadPush => method_names::THREAD_PUSH,
            Self::ThreadPr => method_names::THREAD_PR,
            Self::ThreadExport => method_names::THREAD_EXPORT,
            Self::FsList => method_names::FS_LIST,
            Self::FsRead => method_names::FS_READ,
            Self::FsWrite => method_names::FS_WRITE,
            Self::FsMkdir => method_names::FS_MKDIR,
            Self::FsRename => method_names::FS_RENAME,
            Self::FsMove => method_names::FS_MOVE,
            Self::FsDelete => method_names::FS_DELETE,
            Self::FsSearch => method_names::FS_SEARCH,
            Self::TerminalList => method_names::TERMINAL_LIST,
            Self::TerminalCreate => method_names::TERMINAL_CREATE,
            Self::TerminalInput => method_names::TERMINAL_INPUT,
            Self::TerminalResize => method_names::TERMINAL_RESIZE,
            Self::TerminalClose => method_names::TERMINAL_CLOSE,
            Self::SettingsGet => method_names::SETTINGS_GET,
            Self::SettingsUpdate => method_names::SETTINGS_UPDATE,
            Self::ConfigGet => method_names::CONFIG_GET,
            Self::ConfigUpdate => method_names::CONFIG_UPDATE,
            Self::AgentRestartSession => method_names::AGENT_RESTART_SESSION,
            Self::AgentList => method_names::AGENT_LIST,
            Self::ActivityList => method_names::ACTIVITY_LIST,
            Self::AttachmentUpload => method_names::ATTACHMENT_UPLOAD,
            Self::Unknown(name) => name.as_str(),
        }
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for Method {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Method {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Ok(Self::from_name(&name))
    }
}

/// Notification serveur connue ou inconnue tolérée.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum NotificationMethod {
    ThreadUpdated,
    RunStarted,
    RunDelta,
    RunCompleted,
    PermissionRequested,
    PermissionResolved,
    ActivityAppended,
    QueueUpdated,
    TerminalOutput,
    TerminalExited,
    SubagentUpdated,
    ServerStopping,
    PlanUpdated,
    AvailableCommandsUpdated,
    Unknown(String),
}

impl NotificationMethod {
    /// Résout un nom de notification ; les noms inconnus deviennent `Unknown`.
    pub fn from_name(name: &str) -> Self {
        match name {
            notification_names::THREAD_UPDATED => Self::ThreadUpdated,
            notification_names::RUN_STARTED => Self::RunStarted,
            notification_names::RUN_DELTA => Self::RunDelta,
            notification_names::RUN_COMPLETED => Self::RunCompleted,
            notification_names::PERMISSION_REQUESTED => Self::PermissionRequested,
            notification_names::PERMISSION_RESOLVED => Self::PermissionResolved,
            notification_names::ACTIVITY_APPENDED => Self::ActivityAppended,
            notification_names::QUEUE_UPDATED => Self::QueueUpdated,
            notification_names::TERMINAL_OUTPUT => Self::TerminalOutput,
            notification_names::TERMINAL_EXITED => Self::TerminalExited,
            notification_names::SUBAGENT_UPDATED => Self::SubagentUpdated,
            notification_names::SERVER_STOPPING => Self::ServerStopping,
            notification_names::PLAN_UPDATED => Self::PlanUpdated,
            notification_names::AVAILABLE_COMMANDS_UPDATED => Self::AvailableCommandsUpdated,
            other => Self::Unknown(other.to_owned()),
        }
    }

    /// Nom wire de la notification.
    pub fn as_str(&self) -> &str {
        match self {
            Self::ThreadUpdated => notification_names::THREAD_UPDATED,
            Self::RunStarted => notification_names::RUN_STARTED,
            Self::RunDelta => notification_names::RUN_DELTA,
            Self::RunCompleted => notification_names::RUN_COMPLETED,
            Self::PermissionRequested => notification_names::PERMISSION_REQUESTED,
            Self::PermissionResolved => notification_names::PERMISSION_RESOLVED,
            Self::ActivityAppended => notification_names::ACTIVITY_APPENDED,
            Self::QueueUpdated => notification_names::QUEUE_UPDATED,
            Self::TerminalOutput => notification_names::TERMINAL_OUTPUT,
            Self::TerminalExited => notification_names::TERMINAL_EXITED,
            Self::SubagentUpdated => notification_names::SUBAGENT_UPDATED,
            Self::ServerStopping => notification_names::SERVER_STOPPING,
            Self::PlanUpdated => notification_names::PLAN_UPDATED,
            Self::AvailableCommandsUpdated => notification_names::AVAILABLE_COMMANDS_UPDATED,
            Self::Unknown(name) => name.as_str(),
        }
    }
}

impl fmt::Display for NotificationMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for NotificationMethod {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for NotificationMethod {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Ok(Self::from_name(&name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_known_name_maps_back_to_itself() {
        for name in method_names::ALL {
            let method = Method::from_name(name);
            assert_eq!(method.as_str(), *name);
            assert!(!matches!(method, Method::Unknown(_)));
        }
        for name in notification_names::ALL {
            let method = NotificationMethod::from_name(name);
            assert_eq!(method.as_str(), *name);
            assert!(!matches!(method, NotificationMethod::Unknown(_)));
        }
    }

    #[test]
    fn unknown_names_are_preserved() {
        let method = Method::from_name("future.method");
        assert_eq!(method, Method::Unknown("future.method".to_owned()));
        let json = serde_json::to_string(&method).unwrap();
        assert_eq!(json, "\"future.method\"");

        let note = NotificationMethod::from_name("future.event");
        assert_eq!(note, NotificationMethod::Unknown("future.event".to_owned()));
    }
}
