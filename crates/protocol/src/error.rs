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

/// Erreur commune aux frontières (client, serveur, TUI, CLI) : chaque
/// variante affiche exactement le message de l'erreur d'origine (`{0}`),
/// afin que les chaînes affichées restent identiques aux anciennes erreurs
/// `String`/`Box<dyn Error>` qu'elle remplace.
#[derive(Debug, thiserror::Error)]
pub enum RucherError {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Rpc(#[from] RpcError),
    #[error("{0}")]
    TomlDe(#[from] toml::de::Error),
    #[error("{0}")]
    Message(String),
}

impl RucherError {
    /// Construit une erreur à partir d'un message libre (texte déjà formaté
    /// par l'appelant, identique à l'ancien `String` d'erreur).
    pub fn msg(message: impl Into<String>) -> Self {
        Self::Message(message.into())
    }
}

impl From<crate::config::ConfigPathError> for RucherError {
    fn from(err: crate::config::ConfigPathError) -> Self {
        Self::Message(err.to_string())
    }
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
    fn rucher_error_display_preserves_original_messages() {
        // Message libre : identique à l'ancienne chaîne `String`.
        assert_eq!(RucherError::msg("boom").to_string(), "boom");
        assert_eq!(
            RucherError::msg(format!("préfixe: {0}", "détail")).to_string(),
            "préfixe: détail"
        );
        // Conversions `#[from]` : le texte affiché est celui de l'erreur source.
        let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "fichier absent");
        let io_expected = io_err.to_string();
        let rucher_io: RucherError = io_err.into();
        assert_eq!(rucher_io.to_string(), io_expected);
        assert!(matches!(rucher_io, RucherError::Io(_)));

        let json_err = serde_json::from_str::<serde_json::Value>("{oups").unwrap_err();
        let json_expected = json_err.to_string();
        let rucher_json: RucherError = json_err.into();
        assert_eq!(rucher_json.to_string(), json_expected);
        assert!(matches!(rucher_json, RucherError::Json(_)));

        let rpc_err = RpcError::new(ErrorCode::NotFound, "introuvable");
        let rucher_rpc: RucherError = rpc_err.into();
        assert_eq!(rucher_rpc.to_string(), "introuvable");
        assert!(matches!(rucher_rpc, RucherError::Rpc(_)));

        let toml_err = toml::from_str::<toml::Value>("cles = [").unwrap_err();
        let toml_expected = toml_err.to_string();
        let rucher_toml: RucherError = toml_err.into();
        assert_eq!(rucher_toml.to_string(), toml_expected);
        assert!(matches!(rucher_toml, RucherError::TomlDe(_)));

        // `ConfigPathError` : même chaîne que son `Display` d'origine.
        let config_err: RucherError = crate::config::ConfigPathError::HomeDirUnavailable.into();
        assert_eq!(config_err.to_string(), "home directory unavailable");
    }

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
