use std::fmt;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::error::{ErrorCode, RpcError};
use crate::methods::{Method, NotificationMethod};

/// Chaîne `jsonrpc` imposée par JSON-RPC 2.0.
pub const JSONRPC_VERSION: &str = "2.0";

/// Marqueur sérialisé `"2.0"` ; toute autre valeur est rejetée au parsing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct JsonRpcVersion;

impl Serialize for JsonRpcVersion {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(JSONRPC_VERSION)
    }
}

impl<'de> Deserialize<'de> for JsonRpcVersion {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        if value == JSONRPC_VERSION {
            Ok(Self)
        } else {
            Err(serde::de::Error::custom(format_args!(
                "unsupported jsonrpc version: {value}"
            )))
        }
    }
}

/// Identifiant de requête JSON-RPC (entier monotone côté client).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RequestId(pub u64);

impl RequestId {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }
}

impl From<u64> for RequestId {
    fn from(value: u64) -> Self {
        Self(value)
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Enveloppe de requête JSON-RPC 2.0.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub jsonrpc: JsonRpcVersion,
    pub id: RequestId,
    pub method: Method,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl Request {
    /// Construit une requête à partir de paramètres typés.
    pub fn new<P: Serialize>(
        id: RequestId,
        method: Method,
        params: &P,
    ) -> Result<Self, serde_json::Error> {
        Ok(Self {
            jsonrpc: JsonRpcVersion,
            id,
            method,
            params: Some(serde_json::to_value(params)?),
        })
    }

    /// Construit une requête sans paramètres.
    pub fn empty(id: RequestId, method: Method) -> Self {
        Self {
            jsonrpc: JsonRpcVersion,
            id,
            method,
            params: None,
        }
    }

    /// Décode les paramètres dans un type connu.
    pub fn params_as<T: DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        serde_json::from_value(self.params.clone().unwrap_or(Value::Null))
    }

    /// Décode des paramètres optionnels (`null` et absence donnent `None`).
    pub fn params_as_optional<T: DeserializeOwned>(&self) -> Result<Option<T>, serde_json::Error> {
        match &self.params {
            None | Some(Value::Null) => Ok(None),
            Some(value) => serde_json::from_value(value.clone()).map(Some),
        }
    }
}

/// Enveloppe de réponse JSON-RPC 2.0 (résultat ou erreur, jamais les deux).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub jsonrpc: JsonRpcVersion,
    pub id: RequestId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl Response {
    /// Construit une réponse de succès à partir d'un résultat typé.
    pub fn ok<T: Serialize>(id: RequestId, result: &T) -> Result<Self, serde_json::Error> {
        Ok(Self {
            jsonrpc: JsonRpcVersion,
            id,
            result: Some(serde_json::to_value(result)?),
            error: None,
        })
    }

    /// Construit une réponse de succès à partir d'une valeur JSON brute.
    pub fn ok_value(id: RequestId, result: Value) -> Self {
        Self {
            jsonrpc: JsonRpcVersion,
            id,
            result: Some(result),
            error: None,
        }
    }

    /// Construit une réponse d'erreur.
    pub fn err(id: RequestId, error: RpcError) -> Self {
        Self {
            jsonrpc: JsonRpcVersion,
            id,
            result: None,
            error: Some(error),
        }
    }

    /// Vérifie l'invariant « exactement un résultat ou une erreur ».
    pub fn validate(&self) -> Result<(), RpcError> {
        match (&self.result, &self.error) {
            (Some(_), None) | (None, Some(_)) => Ok(()),
            _ => Err(RpcError::new(
                ErrorCode::InvalidRequest,
                "response must contain exactly one of result or error",
            )),
        }
    }

    /// Extrait le résultat typé ou retourne l'erreur JSON-RPC.
    pub fn result_as<T: DeserializeOwned>(&self) -> Result<T, RpcError> {
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        let value = self.result.clone().ok_or_else(|| {
            RpcError::new(
                ErrorCode::InvalidRequest,
                "response has neither result nor error",
            )
        })?;
        serde_json::from_value(value).map_err(|err| {
            RpcError::new(
                ErrorCode::InternalError,
                format!("invalid result payload: {err}"),
            )
        })
    }
}

/// Enveloppe de notification serveur JSON-RPC 2.0 (sans id).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Notification {
    pub jsonrpc: JsonRpcVersion,
    pub method: NotificationMethod,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl Notification {
    /// Construit une notification à partir de paramètres typés.
    pub fn new<P: Serialize>(
        method: NotificationMethod,
        params: &P,
    ) -> Result<Self, serde_json::Error> {
        Ok(Self {
            jsonrpc: JsonRpcVersion,
            method,
            params: Some(serde_json::to_value(params)?),
        })
    }

    /// Construit une notification sans paramètres.
    pub fn empty(method: NotificationMethod) -> Self {
        Self {
            jsonrpc: JsonRpcVersion,
            method,
            params: None,
        }
    }

    /// Décode les paramètres dans un type connu.
    pub fn params_as<T: DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        serde_json::from_value(self.params.clone().unwrap_or(Value::Null))
    }
}
