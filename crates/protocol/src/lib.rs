//! Protocole wire typé et versionné partagé entre le serveur, les clients et le TUI.
//!
//! Le protocole est un JSON-RPC 2.0 sur WebSocket. Tous les DTOs sont sérialisés en
//! `camelCase` et les identifiants sont des UUID v7 sérialisés en chaînes.

mod envelope;
mod error;
mod ids;
mod messages;
mod methods;
mod types;

pub use envelope::{JSONRPC_VERSION, JsonRpcVersion, Notification, Request, RequestId, Response};
pub use error::{ErrorCode, RpcError};
pub use ids::{CheckpointId, MessageId, PermissionId, ProjectId, RestoreId, RunId, ThreadId};
pub use messages::*;
pub use methods::{Method, NotificationMethod, method_names, notification_names};
pub use types::*;

/// Version courante du protocole RPC.
pub const PROTOCOL_VERSION: u32 = 3;
