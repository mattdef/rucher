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

    /// Décode les paramètres dans un type connu, sans cloner le `Value`.
    ///
    /// `&serde_json::Value` implémente `serde::Deserializer`, on désérialise
    /// donc directement depuis l'emprunt. `None` est traité comme `Value::Null`
    /// (même sémantique qu'avant).
    pub fn params_as<T: DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        match &self.params {
            Some(value) => T::deserialize(value),
            None => T::deserialize(&Value::Null),
        }
    }

    /// Variante possédée de [`Request::params_as`] : consomme la requête et
    /// déplace le `Value` dans le désérialiseur (aucun clone).
    pub fn into_params_as<T: DeserializeOwned>(self) -> Result<T, serde_json::Error> {
        serde_json::from_value(self.params.unwrap_or(Value::Null))
    }

    /// Décode des paramètres optionnels (`null` et absence donnent `None`),
    /// sans cloner le `Value`.
    pub fn params_as_optional<T: DeserializeOwned>(&self) -> Result<Option<T>, serde_json::Error> {
        match &self.params {
            None | Some(Value::Null) => Ok(None),
            Some(value) => T::deserialize(value).map(Some),
        }
    }

    /// Variante possédée de [`Request::params_as_optional`].
    pub fn into_params_as_optional<T: DeserializeOwned>(
        self,
    ) -> Result<Option<T>, serde_json::Error> {
        match self.params {
            None | Some(Value::Null) => Ok(None),
            Some(value) => serde_json::from_value(value).map(Some),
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

    /// Extrait le résultat typé ou retourne l'erreur JSON-RPC, sans cloner
    /// le `Value` résultat (désérialisation depuis `&Value`). L'erreur
    /// JSON-RPC est elle-même clonée (petite) pour garder la signature `&self`.
    pub fn result_as<T: DeserializeOwned>(&self) -> Result<T, RpcError> {
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        let value = self.result.as_ref().ok_or_else(|| {
            RpcError::new(
                ErrorCode::InvalidRequest,
                "response has neither result nor error",
            )
        })?;
        T::deserialize(value).map_err(|err| {
            RpcError::new(
                ErrorCode::InternalError,
                format!("invalid result payload: {err}"),
            )
        })
    }

    /// Variante possédée de [`Response::result_as`] : déplace l'erreur ou le
    /// `Value` résultat sans aucun clone.
    pub fn into_result_as<T: DeserializeOwned>(self) -> Result<T, RpcError> {
        if let Some(error) = self.error {
            return Err(error);
        }
        let value = self.result.ok_or_else(|| {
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

    /// Décode les paramètres dans un type connu, sans cloner le `Value`
    /// (`None` traité comme `Value::Null`, comme avant).
    pub fn params_as<T: DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        match &self.params {
            Some(value) => T::deserialize(value),
            None => T::deserialize(&Value::Null),
        }
    }

    /// Variante possédée de [`Notification::params_as`].
    pub fn into_params_as<T: DeserializeOwned>(self) -> Result<T, serde_json::Error> {
        serde_json::from_value(self.params.unwrap_or(Value::Null))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, Clone, PartialEq, Deserialize)]
    struct Nested {
        blob: String,
        values: Vec<u64>,
        child: Child,
    }

    #[derive(Debug, Clone, PartialEq, Deserialize)]
    struct Child {
        name: String,
        flags: Vec<bool>,
    }

    fn big_value() -> Value {
        serde_json::json!({
            "blob": "A".repeat(200_000),
            "values": (0..1000).collect::<Vec<u64>>(),
            "child": {"name": "x".repeat(10_000), "flags": vec![true, false, true]},
        })
    }

    #[test]
    fn params_as_borrowed_large_nested_preserves_params() {
        let mut request = Request::empty(RequestId::new(7), Method::Initialize);
        request.params = Some(big_value());
        let snapshot = request.params.clone();
        let decoded: Nested = request.params_as().unwrap();
        assert_eq!(decoded.blob.len(), 200_000);
        assert_eq!(decoded.values.len(), 1000);
        assert_eq!(decoded.child.name.len(), 10_000);
        assert_eq!(decoded.child.flags, vec![true, false, true]);
        // L'emprunt ne consomme ni ne mute les paramètres.
        assert_eq!(request.params, snapshot);
        let optional: Option<Nested> = request.params_as_optional().unwrap();
        assert_eq!(optional, Some(decoded));
        assert_eq!(request.params, snapshot);
    }

    #[test]
    fn params_as_none_and_null_semantics() {
        let empty = Request::empty(RequestId::new(1), Method::Initialize);
        assert_eq!(empty.params_as::<Option<Nested>>().unwrap(), None);
        assert!(empty.params_as::<Nested>().is_err());
        assert_eq!(empty.params_as_optional::<Nested>().unwrap(), None);

        let mut null_req = empty.clone();
        null_req.params = Some(Value::Null);
        assert_eq!(null_req.params_as::<Option<Nested>>().unwrap(), None);
        assert!(null_req.params_as::<Nested>().is_err());
        assert_eq!(null_req.params_as_optional::<Nested>().unwrap(), None);
    }

    #[test]
    fn notification_params_as_borrowed_and_owned() {
        let mut notification = Notification::empty(NotificationMethod::ThreadUpdated);
        notification.params = Some(big_value());
        let decoded: Nested = notification.params_as().unwrap();
        assert_eq!(decoded.values[999], 999);
        let owned: Nested = notification.into_params_as().unwrap();
        assert_eq!(owned, decoded);
    }

    #[test]
    fn response_result_as_borrowed_and_owned_preserve_error_data() {
        let response = Response::ok_value(RequestId::new(3), big_value());
        let decoded: Nested = response.result_as().unwrap();
        assert_eq!(decoded.blob.len(), 200_000);
        assert!(
            response.result.is_some(),
            "result_as emprunté ne consomme pas"
        );
        let owned: Nested = response.into_result_as().unwrap();
        assert_eq!(owned, decoded);

        let err_response = Response::err(
            RequestId::new(4),
            RpcError::with_data(
                ErrorCode::InvalidParams,
                "boom",
                serde_json::json!({"detail": "x".repeat(5_000)}),
            ),
        );
        let err = err_response.clone().into_result_as::<Nested>().unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidParams);
        assert_eq!(
            err.data.as_ref().unwrap()["detail"].as_str().unwrap().len(),
            5_000
        );
        let err2 = err_response.result_as::<Nested>().unwrap_err();
        assert_eq!(err2, err);
    }

    #[test]
    fn into_params_variants_owned() {
        let mut request = Request::empty(RequestId::new(9), Method::Initialize);
        request.params = Some(big_value());
        let decoded: Nested = request.into_params_as().unwrap();
        assert_eq!(decoded.child.flags.len(), 3);

        let mut request2 = Request::empty(RequestId::new(10), Method::Initialize);
        request2.params = Some(big_value());
        let optional: Option<Nested> = request2.into_params_as_optional().unwrap();
        assert_eq!(optional, Some(decoded));
    }

    #[test]
    fn invalid_payload_still_errors() {
        let mut request = Request::empty(RequestId::new(11), Method::Initialize);
        request.params = Some(serde_json::json!({"blob": 42}));
        assert!(request.params_as::<Nested>().is_err());
    }
}
