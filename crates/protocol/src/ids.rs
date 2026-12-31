use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

macro_rules! define_id {
    ($name:ident) => {
        /// Identifiant typé basé sur un UUID v7.
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(pub Uuid);

        impl $name {
            /// Génère un nouvel identifiant UUID v7.
            pub fn new() -> Self {
                Self(Uuid::now_v7())
            }

            /// Enveloppe un UUID existant.
            pub const fn from_uuid(uuid: Uuid) -> Self {
                Self(uuid)
            }

            /// Identifiant nul déterministe (UUID nil), pour les défauts de
            /// désérialisation d'anciens payloads legacy.
            pub const fn nil() -> Self {
                Self(Uuid::nil())
            }

            /// Retourne l'UUID sous-jacent.
            pub const fn as_uuid(self) -> Uuid {
                self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }

        impl FromStr for $name {
            type Err = uuid::Error;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Uuid::parse_str(s).map(Self)
            }
        }

        impl From<$name> for Uuid {
            fn from(id: $name) -> Self {
                id.0
            }
        }
    };
}

define_id!(ProjectId);
define_id!(ThreadId);
define_id!(RunId);
define_id!(MessageId);
define_id!(PermissionId);
define_id!(CheckpointId);
define_id!(RestoreId);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip_as_strings() {
        let id = ThreadId::new();
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, format!("\"{id}\""));
        let parsed: ThreadId = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, id);
    }
}
