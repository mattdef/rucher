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
    pub const THREAD_SEND: &str = "thread.send";
    pub const THREAD_STOP: &str = "thread.stop";
    pub const THREAD_ROLLBACK: &str = "thread.rollback";
    pub const THREAD_ARCHIVE: &str = "thread.archive";
    pub const PERMISSION_RESPOND: &str = "permission.respond";
    pub const THREAD_DIFF: &str = "thread.diff";
    pub const THREAD_COMMIT: &str = "thread.commit";
    pub const THREAD_PUSH: &str = "thread.push";
    pub const THREAD_PR: &str = "thread.pr";
    pub const ACTIVITY_LIST: &str = "activity.list";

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
        THREAD_SEND,
        THREAD_STOP,
        THREAD_ROLLBACK,
        THREAD_ARCHIVE,
        PERMISSION_RESPOND,
        THREAD_DIFF,
        THREAD_COMMIT,
        THREAD_PUSH,
        THREAD_PR,
        ACTIVITY_LIST,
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
    pub const SERVER_STOPPING: &str = "server.stopping";

    /// Toutes les notifications connues, dans l'ordre de déclaration.
    pub const ALL: &[&str] = &[
        THREAD_UPDATED,
        RUN_STARTED,
        RUN_DELTA,
        RUN_COMPLETED,
        PERMISSION_REQUESTED,
        PERMISSION_RESOLVED,
        ACTIVITY_APPENDED,
        SERVER_STOPPING,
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
    ThreadSend,
    ThreadStop,
    ThreadRollback,
    ThreadArchive,
    PermissionRespond,
    ThreadDiff,
    ThreadCommit,
    ThreadPush,
    ThreadPr,
    ActivityList,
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
            method_names::THREAD_SEND => Self::ThreadSend,
            method_names::THREAD_STOP => Self::ThreadStop,
            method_names::THREAD_ROLLBACK => Self::ThreadRollback,
            method_names::THREAD_ARCHIVE => Self::ThreadArchive,
            method_names::PERMISSION_RESPOND => Self::PermissionRespond,
            method_names::THREAD_DIFF => Self::ThreadDiff,
            method_names::THREAD_COMMIT => Self::ThreadCommit,
            method_names::THREAD_PUSH => Self::ThreadPush,
            method_names::THREAD_PR => Self::ThreadPr,
            method_names::ACTIVITY_LIST => Self::ActivityList,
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
            Self::ThreadSend => method_names::THREAD_SEND,
            Self::ThreadStop => method_names::THREAD_STOP,
            Self::ThreadRollback => method_names::THREAD_ROLLBACK,
            Self::ThreadArchive => method_names::THREAD_ARCHIVE,
            Self::PermissionRespond => method_names::PERMISSION_RESPOND,
            Self::ThreadDiff => method_names::THREAD_DIFF,
            Self::ThreadCommit => method_names::THREAD_COMMIT,
            Self::ThreadPush => method_names::THREAD_PUSH,
            Self::ThreadPr => method_names::THREAD_PR,
            Self::ActivityList => method_names::ACTIVITY_LIST,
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
    ServerStopping,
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
            notification_names::SERVER_STOPPING => Self::ServerStopping,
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
            Self::ServerStopping => notification_names::SERVER_STOPPING,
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
