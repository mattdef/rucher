use rucher_protocol::RucherError;

/// Erreurs de la couche providers.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    #[error("invalid scenario: {0}")]
    InvalidScenario(String),
    #[error("scenario file error: {0}")]
    ScenarioIo(String),
    #[error("unknown provider: {0}")]
    UnknownProvider(String),
    #[error("provider unavailable: {0}")]
    Unavailable(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("session closed")]
    SessionClosed,
    #[error("unknown permission request: {0}")]
    UnknownPermission(String),
    #[error("config error: {0}")]
    Config(String),
}

impl From<ProviderError> for RucherError {
    fn from(err: ProviderError) -> Self {
        Self::Message(err.to_string())
    }
}
