use std::collections::HashMap;
use std::sync::Mutex;

use rucher_store::Store;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Clé `meta` SQLite contenant les jetons appairés hachés.
const TOKENS_META_KEY: &str = "auth:tokens";

/// Scopes simples portés par un jeton.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Scopes {
    pub read: bool,
    pub operate: bool,
    pub admin: bool,
}

impl Scopes {
    pub const READ: Self = Self {
        read: true,
        operate: false,
        admin: false,
    };
    pub const OPERATE: Self = Self {
        read: true,
        operate: true,
        admin: false,
    };
    pub const PAIRING: Self = Self::OPERATE;
    pub const ADMIN: Self = Self {
        read: true,
        operate: true,
        admin: true,
    };

    pub fn can(&self, needed: Self) -> bool {
        (!needed.read || self.read)
            && (!needed.operate || self.operate)
            && (!needed.admin || self.admin)
    }
}

/// Erreurs d'authentification / pairing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    #[error("invalid or expired pairing code")]
    InvalidPairingCode,
    #[error("too many pairing attempts, retry later")]
    RateLimited,
    #[error("unauthorized")]
    Unauthorized,
    #[error("OS randomness unavailable")]
    RandomUnavailable,
}

impl From<AuthError> for rucher_protocol::RucherError {
    fn from(err: AuthError) -> Self {
        Self::Message(err.to_string())
    }
}

/// Durée de vie d'un code de pairing : 5 minutes.
pub const PAIRING_TTL_MS: i64 = 5 * 60 * 1_000;
const REDEEM_WINDOW_MS: i64 = 60_000;
const REDEEM_MAX_ATTEMPTS: usize = 10;
const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

struct TokenInfo {
    scopes: Scopes,
}

struct PairingEntry {
    hash: String,
    expires_at: i64,
    used: bool,
}

/// État d'authentification : jetons hachés, codes de pairing hachés.
///
/// Les jetons appairés (hors jeton admin local, régénéré à chaque démarrage)
/// sont persistés hachés dans `meta` SQLite lorsque l'état est construit avec
/// un store, afin que les clients `rucher attach` survivent à un redémarrage.
pub struct AuthState {
    secret: [u8; 32],
    tokens: Mutex<HashMap<String, TokenInfo>>,
    pairing: Mutex<Vec<PairingEntry>>,
    redeem_attempts: Mutex<std::collections::VecDeque<i64>>,
    store: Option<Store>,
    persist_lock: tokio::sync::Mutex<()>,
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedToken {
    hash: String,
    scopes: Scopes,
}

impl AuthState {
    /// Crée l'état en mémoire et retourne `(état, jeton admin local en clair)`.
    pub fn new() -> Result<(Self, String), AuthError> {
        let mut secret = [0u8; 32];
        fill_random(&mut secret)?;
        let state = Self {
            secret,
            tokens: Mutex::new(HashMap::new()),
            pairing: Mutex::new(Vec::new()),
            redeem_attempts: Mutex::new(std::collections::VecDeque::new()),
            store: None,
            persist_lock: tokio::sync::Mutex::new(()),
        };
        let admin_token = state.issue_token(Scopes::ADMIN)?;
        Ok((state, admin_token))
    }

    /// Crée l'état adossé au store : recharge les jetons appairés persistés
    /// (hachés) puis émet un nouveau jeton admin local.
    pub async fn new_persistent(store: Store) -> Result<(Self, String), AuthError> {
        let mut tokens: HashMap<String, TokenInfo> = HashMap::new();
        if let Ok(Some(raw)) = store.get_meta(TOKENS_META_KEY.to_owned()).await
            && let Ok(persisted) = serde_json::from_str::<Vec<PersistedToken>>(&raw)
        {
            for token in persisted {
                tokens.insert(
                    token.hash,
                    TokenInfo {
                        scopes: token.scopes,
                    },
                );
            }
        }
        let mut secret = [0u8; 32];
        fill_random(&mut secret)?;
        let state = Self {
            secret,
            tokens: Mutex::new(tokens),
            pairing: Mutex::new(Vec::new()),
            redeem_attempts: Mutex::new(std::collections::VecDeque::new()),
            store: Some(store),
            persist_lock: tokio::sync::Mutex::new(()),
        };
        let admin_token = state.issue_token(Scopes::ADMIN)?;
        Ok((state, admin_token))
    }

    fn hash_pairing(&self, value: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(self.secret);
        hasher.update(b"pair");
        hasher.update(value.as_bytes());
        hex::encode(hasher.finalize())
    }

    fn hash_token(value: &str) -> String {
        // Hash stable entre redémarrages : le jeton lui-même porte 256 bits
        // d'entropie, le sel par-processus n'apporterait rien au stockage.
        let mut hasher = Sha256::new();
        hasher.update(b"rucher-token:");
        hasher.update(value.as_bytes());
        hex::encode(hasher.finalize())
    }

    /// Émet un jeton 256 bits aléatoire et ne stocke que son hash.
    pub fn issue_token(&self, scopes: Scopes) -> Result<String, AuthError> {
        let mut bytes = [0u8; 32];
        fill_random(&mut bytes)?;
        let token = hex::encode(bytes);
        let hash = Self::hash_token(&token);
        crate::lock_mutex(&self.tokens).insert(hash, TokenInfo { scopes });
        Ok(token)
    }

    /// Authentifie un jeton Bearer (comparaison en temps constant des hashes).
    pub fn authenticate(&self, token: &str) -> Option<Scopes> {
        if token.is_empty() {
            return None;
        }
        let candidate = Self::hash_token(token);
        let tokens = crate::lock_mutex(&self.tokens);
        for (stored, info) in tokens.iter() {
            if constant_time_eq(stored.as_bytes(), candidate.as_bytes()) {
                return Some(info.scopes);
            }
        }
        None
    }

    /// Génère un code de pairing 8 caractères Crockford base32 (TTL 5 min, usage unique).
    pub fn create_pairing_code(&self, now: i64) -> Result<String, AuthError> {
        let mut bytes = [0u8; 8];
        fill_random(&mut bytes)?;
        let code: String = bytes
            .iter()
            .map(|byte| CROCKFORD[(byte & 31) as usize] as char)
            .collect();
        let hash = self.hash_pairing(&code);
        let mut pairing = crate::lock_mutex(&self.pairing);
        pairing.retain(|entry| !entry.used && entry.expires_at > now);
        pairing.push(PairingEntry {
            hash,
            expires_at: now + PAIRING_TTL_MS,
            used: false,
        });
        Ok(code)
    }

    /// Échange un code contre un jeton `read+operate` (usage unique, rate-limité).
    pub fn redeem_pairing_code(&self, code: &str, now: i64) -> Result<String, AuthError> {
        {
            let mut attempts = crate::lock_mutex(&self.redeem_attempts);
            while attempts
                .front()
                .is_some_and(|at| now.saturating_sub(*at) > REDEEM_WINDOW_MS)
            {
                attempts.pop_front();
            }
            if attempts.len() >= REDEEM_MAX_ATTEMPTS {
                return Err(AuthError::RateLimited);
            }
            attempts.push_back(now);
        }
        let normalized: String = code
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .map(|c| c.to_ascii_uppercase())
            .collect();
        let candidate = self.hash_pairing(&normalized);
        let mut pairing = crate::lock_mutex(&self.pairing);
        for entry in pairing.iter_mut() {
            if entry.used || entry.expires_at <= now {
                continue;
            }
            if constant_time_eq(entry.hash.as_bytes(), candidate.as_bytes()) {
                entry.used = true;
                drop(pairing);
                return self.issue_token(Scopes::PAIRING);
            }
        }
        Err(AuthError::InvalidPairingCode)
    }

    /// Variante utilisée par le serveur HTTP : échange le code puis persiste
    /// les jetons appairés hachés dans SQLite (sérialisé pour éviter les
    /// écrasements concurrents).
    pub async fn redeem_pairing_code_persisted(
        &self,
        code: &str,
        now: i64,
    ) -> Result<String, AuthError> {
        let _guard = self.persist_lock.lock().await;
        let token = self.redeem_pairing_code(code, now)?;
        self.persist_tokens().await;
        Ok(token)
    }

    async fn persist_tokens(&self) {
        let Some(store) = &self.store else {
            return;
        };
        let entries: Vec<PersistedToken> = {
            let tokens = crate::lock_mutex(&self.tokens);
            tokens
                .iter()
                .filter(|(_, info)| !info.scopes.admin)
                .map(|(hash, info)| PersistedToken {
                    hash: hash.clone(),
                    scopes: info.scopes,
                })
                .collect()
        };
        match serde_json::to_string(&entries) {
            Ok(json) => {
                if let Err(err) = store.set_meta(TOKENS_META_KEY.to_owned(), json).await {
                    tracing::warn!(error = %err, "échec de persistance des jetons appairés");
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "échec de sérialisation des jetons appairés");
            }
        }
    }
}

fn fill_random(bytes: &mut [u8]) -> Result<(), AuthError> {
    getrandom::fill(bytes).map_err(|_| AuthError::RandomUnavailable)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_carry_scopes_and_are_hashed() {
        let (auth, admin) = AuthState::new().unwrap();
        assert_eq!(auth.authenticate(&admin), Some(Scopes::ADMIN));
        let read = auth.issue_token(Scopes::READ).unwrap();
        assert_eq!(auth.authenticate(&read), Some(Scopes::READ));
        assert!(auth.authenticate(&read).unwrap().can(Scopes::READ));
        assert!(!auth.authenticate(&read).unwrap().can(Scopes::OPERATE));
        assert_eq!(auth.authenticate("mauvais"), None);
    }

    #[test]
    fn pairing_code_is_single_use_and_expires() {
        let (auth, _) = AuthState::new().unwrap();
        let code = auth.create_pairing_code(1_000).unwrap();
        assert_eq!(code.len(), 8);
        assert!(code.chars().all(|c| CROCKFORD.contains(&(c as u8))));
        let token = auth.redeem_pairing_code(&code, 1_000).unwrap();
        let scopes = auth.authenticate(&token).unwrap();
        assert!(
            scopes.can(Scopes::READ) && scopes.can(Scopes::OPERATE) && !scopes.can(Scopes::ADMIN)
        );
        assert_eq!(
            auth.redeem_pairing_code(&code, 1_001),
            Err(AuthError::InvalidPairingCode)
        );

        let expired = auth.create_pairing_code(10_000).unwrap();
        assert_eq!(
            auth.redeem_pairing_code(&expired, 10_000 + PAIRING_TTL_MS + 1),
            Err(AuthError::InvalidPairingCode)
        );
        // Normalisation : minuscules et tirets acceptés.
        let code2 = auth.create_pairing_code(20_000).unwrap();
        let formatted = format!("{}-{}", code2[..4].to_ascii_lowercase(), &code2[4..]);
        assert!(auth.redeem_pairing_code(&formatted, 20_000).is_ok());
    }

    #[tokio::test]
    async fn paired_tokens_survive_a_server_restart() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("rucher.db");
        let store = Store::open(&path).unwrap();
        let (auth, admin) = AuthState::new_persistent(store.clone()).await.unwrap();
        let code = auth.create_pairing_code(1_000).unwrap();
        let token = auth
            .redeem_pairing_code_persisted(&code, 1_000)
            .await
            .unwrap();
        assert!(auth.authenticate(&token).unwrap().can(Scopes::OPERATE));
        drop(auth);

        // Redémarrage simulé : nouveau secret, nouvel admin, ancien jeton conservé.
        let reopened = Store::open(&path).unwrap();
        let (restarted, new_admin) = AuthState::new_persistent(reopened).await.unwrap();
        assert_ne!(admin, new_admin);
        assert_eq!(restarted.authenticate(&token), Some(Scopes::PAIRING));
        assert_eq!(restarted.authenticate(&admin), None);
        assert_eq!(restarted.authenticate(&new_admin), Some(Scopes::ADMIN));
    }

    #[test]
    fn pairing_redeem_is_rate_limited() {
        let (auth, _) = AuthState::new().unwrap();
        for _ in 0..REDEEM_MAX_ATTEMPTS {
            assert_eq!(
                auth.redeem_pairing_code("AAAAAAAA", 50_000),
                Err(AuthError::InvalidPairingCode)
            );
        }
        assert_eq!(
            auth.redeem_pairing_code("AAAAAAAA", 50_000),
            Err(AuthError::RateLimited)
        );
        // La fenêtre glisse : après 60 s, une nouvelle tentative est possible.
        assert_eq!(
            auth.redeem_pairing_code("AAAAAAAA", 50_000 + REDEEM_WINDOW_MS + 1),
            Err(AuthError::InvalidPairingCode)
        );
    }
}
