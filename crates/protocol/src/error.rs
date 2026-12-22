use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

/// Codes d'erreur JSON-RPC standard et codes de domaine Rucher.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    ParseError,
    InvalidRequest,
    MethodNotFound,
    InvalidParams,
    InternalError,
    Unauthorized,
    Forbidden,
    NotFound,
    Conflict,
    InvalidState,
    UnsupportedProtocolVersion,
    ProviderUnavailable,
    ProviderError,
    VcsError,
    StorageError,
    /// Code inconnu reçu d'un pair plus récent (tolérance ascendante).
    Other(i32),
}

impl ErrorCode {
    /// Code numérique JSON-RPC.
    pub const fn as_i32(self) -> i32 {
        match self {
            Self::ParseError => -32700,
            Self::InvalidRequest => -32600,
            Self::MethodNotFound => -32601,
            Self::InvalidParams => -32602,
            Self::InternalError => -32603,
            Self::Unauthorized => -32000,
            Self::Forbidden => -32001,
            Self::NotFound => -32002,
            Self::Conflict => -32003,
            Self::InvalidState => -32004,
            Self::UnsupportedProtocolVersion => -32005,
            Self::ProviderUnavailable => -32006,
            Self::ProviderError => -32007,
            Self::VcsError => -32008,
            Self::StorageError => -32009,
            Self::Other(code) => code,
        }
    }

    /// Convertit un code numérique en code connu ou `Other`.
    pub const fn from_i32(code: i32) -> Self {
        match code {
            -32700 => Self::ParseError,
            -32600 => Self::InvalidRequest,
            -32601 => Self::MethodNotFound,
            -32602 => Self::InvalidParams,
            -32603 => Self::InternalError,
            -32000 => Self::Unauthorized,
            -32001 => Self::Forbidden,
            -32002 => Self::NotFound,
            -32003 => Self::Conflict,
            -32004 => Self::InvalidState,
            -32005 => Self::UnsupportedProtocolVersion,
            -32006 => Self::ProviderUnavailable,
            -32007 => Self::ProviderError,
            -32008 => Self::VcsError,
            -32009 => Self::StorageError,
            other => Self::Other(other),
        }
    }

    /// Nom lisible du code.
    pub const fn name(self) -> &'static str {
        match self {
            Self::ParseError => "parseError",
            Self::InvalidRequest => "invalidRequest",
            Self::MethodNotFound => "methodNotFound",
            Self::InvalidParams => "invalidParams",
            Self::InternalError => "internalError",
            Self::Unauthorized => "unauthorized",
            Self::Forbidden => "forbidden",
            Self::NotFound => "notFound",
            Self::Conflict => "conflict",
            Self::InvalidState => "invalidState",
            Self::UnsupportedProtocolVersion => "unsupportedProtocolVersion",
            Self::ProviderUnavailable => "providerUnavailable",
            Self::ProviderError => "providerError",
            Self::VcsError => "vcsError",
            Self::StorageError => "storageError",
            Self::Other(_) => "other",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.name(), self.as_i32())
    }
}

impl Serialize for ErrorCode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_i32(self.as_i32())
    }
}

impl<'de> Deserialize<'de> for ErrorCode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        i32::deserialize(deserializer).map(Self::from_i32)
    }
}

/// Erreur JSON-RPC sérialisable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("{message}")]
pub struct RpcError {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcError {
    /// Construit une erreur sans données additionnelles.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// Construit une erreur avec des données additionnelles.
    pub fn with_data(code: ErrorCode, message: impl Into<String>, data: Value) -> Self {
        Self {
            code,
            message: message.into(),
            data: Some(data),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_code_round_trips_unknown_values() {
        let code = ErrorCode::from_i32(-32999);
        assert_eq!(code, ErrorCode::Other(-32999));
        let json = serde_json::to_string(&code).unwrap();
        assert_eq!(json, "-32999");
        let back: ErrorCode = serde_json::from_str(&json).unwrap();
        assert_eq!(back, code);
    }
}
