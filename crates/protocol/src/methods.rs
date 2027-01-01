use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Génère, depuis une seule déclaration `(Variant, CONSTANTE, "wire")` par
/// entrée : le module `*_names` (constantes + `ALL` dans l'ordre), l'enum
/// (avec variante `Unknown(String)` tolérée), `from_name` et `as_str`.
macro_rules! define_method_table {
    ($names_module:ident, $enum_name:ident, $( $variant:ident :: $const_name:ident = $wire:literal ),+ $(,)?) => {
        pub mod $names_module {
            $(
                pub const $const_name: &str = $wire;
            )+

            /// Toutes les entrées connues, dans l'ordre de déclaration.
            pub const ALL: &[&str] = &[$( $const_name ),+];
        }

        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub enum $enum_name {
            $(
                $variant,
            )+
            Unknown(String),
        }

        impl $enum_name {
            /// Résout un nom ; les noms inconnus deviennent `Unknown`.
            pub fn from_name(name: &str) -> Self {
                match name {
                    $(
                        $names_module::$const_name => Self::$variant,
                    )+
                    other => Self::Unknown(other.to_owned()),
                }
            }

            /// Nom wire.
            pub fn as_str(&self) -> &str {
                match self {
                    $(
                        Self::$variant => $names_module::$const_name,
                    )+
                    Self::Unknown(name) => name.as_str(),
                }
            }
        }
    };
}

define_method_table!(
    method_names,
    Method,
    Initialize::INITIALIZE = "initialize",
    ProviderList::PROVIDER_LIST = "provider.list",
    ProviderModels::PROVIDER_MODELS = "provider.models",
    ProjectAdd::PROJECT_ADD = "project.add",
    ProjectList::PROJECT_LIST = "project.list",
    ThreadCreate::THREAD_CREATE = "thread.create",
    ThreadList::THREAD_LIST = "thread.list",
    ThreadGet::THREAD_GET = "thread.get",
    ThreadUpdate::THREAD_UPDATE = "thread.update",
    ThreadSend::THREAD_SEND = "thread.send",
    ThreadStop::THREAD_STOP = "thread.stop",
    ThreadRollback::THREAD_ROLLBACK = "thread.rollback",
    ThreadArchive::THREAD_ARCHIVE = "thread.archive",
    ThreadUnarchive::THREAD_UNARCHIVE = "thread.unarchive",
    ThreadOrganize::THREAD_ORGANIZE = "thread.organize",
    ThreadFork::THREAD_FORK = "thread.fork",
    ThreadRewind::THREAD_REWIND = "thread.rewind",
    ThreadSearch::THREAD_SEARCH = "thread.search",
    ThreadQueueList::THREAD_QUEUE_LIST = "thread.queue.list",
    ThreadQueueEdit::THREAD_QUEUE_EDIT = "thread.queue.edit",
    ThreadQueueRemove::THREAD_QUEUE_REMOVE = "thread.queue.remove",
    ThreadQueuePromote::THREAD_QUEUE_PROMOTE = "thread.queue.promote",
    PermissionRespond::PERMISSION_RESPOND = "permission.respond",
    ThreadDiff::THREAD_DIFF = "thread.diff",
    ThreadCommits::THREAD_COMMITS = "thread.commits",
    ThreadCheckpointDiff::THREAD_CHECKPOINT_DIFF = "thread.checkpointDiff",
    ThreadCommit::THREAD_COMMIT = "thread.commit",
    ThreadPush::THREAD_PUSH = "thread.push",
    ThreadPr::THREAD_PR = "thread.pr",
    ThreadExport::THREAD_EXPORT = "thread.export",
    FsList::FS_LIST = "fs.list",
    FsRead::FS_READ = "fs.read",
    FsWrite::FS_WRITE = "fs.write",
    FsMkdir::FS_MKDIR = "fs.mkdir",
    FsRename::FS_RENAME = "fs.rename",
    FsMove::FS_MOVE = "fs.move",
    FsDelete::FS_DELETE = "fs.delete",
    FsSearch::FS_SEARCH = "fs.search",
    TerminalList::TERMINAL_LIST = "terminal.list",
    TerminalCreate::TERMINAL_CREATE = "terminal.create",
    TerminalInput::TERMINAL_INPUT = "terminal.input",
    TerminalResize::TERMINAL_RESIZE = "terminal.resize",
    TerminalClose::TERMINAL_CLOSE = "terminal.close",
    SettingsGet::SETTINGS_GET = "settings.get",
    SettingsUpdate::SETTINGS_UPDATE = "settings.update",
    ConfigGet::CONFIG_GET = "config.get",
    ConfigUpdate::CONFIG_UPDATE = "config.update",
    AgentRestartSession::AGENT_RESTART_SESSION = "agent.restartSession",
    AgentList::AGENT_LIST = "agent.list",
    ActivityList::ACTIVITY_LIST = "activity.list",
    AttachmentUpload::ATTACHMENT_UPLOAD = "attachment.upload",
);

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

define_method_table!(
    notification_names,
    NotificationMethod,
    ThreadUpdated::THREAD_UPDATED = "thread.updated",
    RunStarted::RUN_STARTED = "run.started",
    RunDelta::RUN_DELTA = "run.delta",
    RunCompleted::RUN_COMPLETED = "run.completed",
    PermissionRequested::PERMISSION_REQUESTED = "permission.requested",
    PermissionResolved::PERMISSION_RESOLVED = "permission.resolved",
    ActivityAppended::ACTIVITY_APPENDED = "activity.appended",
    QueueUpdated::QUEUE_UPDATED = "queue.updated",
    TerminalOutput::TERMINAL_OUTPUT = "terminal.output",
    TerminalExited::TERMINAL_EXITED = "terminal.exited",
    SubagentUpdated::SUBAGENT_UPDATED = "subagent.updated",
    ServerStopping::SERVER_STOPPING = "server.stopping",
    PlanUpdated::PLAN_UPDATED = "plan.updated",
    AvailableCommandsUpdated::AVAILABLE_COMMANDS_UPDATED = "available_commands.updated",
);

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
