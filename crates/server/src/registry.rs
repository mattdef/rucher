//! Registre de providers partageable et remplaçable à chaud.
//!
//! Le serveur conserve un instantané (`Arc<ProviderRegistry>`) remplaçable
//! atomiquement : `config.update` publie un nouveau registre construit
//! depuis le fichier réécrit, sans redémarrer le processus. Les lecteurs
//! clonent l'`Arc` courant sous verrou (jamais tenu à travers un `await`).

use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

use rucher_protocol::ProviderInfo;
use rucher_providers::{AgentCatalog, Provider, ProviderRegistry};

/// Registre partageable entre l'état HTTP, le superviseur provider et
/// l'exécuteur VCS, remplaçable à chaud via [`SharedRegistry::replace`].
#[derive(Clone)]
pub struct SharedRegistry(Arc<RwLock<Arc<ProviderRegistry>>>);

impl SharedRegistry {
    /// Crée un registre partageable autour du registre initial.
    pub fn new(registry: Arc<ProviderRegistry>) -> Self {
        Self(Arc::new(RwLock::new(registry)))
    }

    /// Publie un nouveau registre (rechargement à chaud) pour les requêtes
    /// et les runs suivants ; les instantanés déjà clonés restent valides.
    pub fn replace(&self, registry: Arc<ProviderRegistry>) {
        *self.write_lock() = registry;
    }

    /// Instantané du registre courant (le verrou est relâché dès le clonage).
    pub fn current(&self) -> Arc<ProviderRegistry> {
        Arc::clone(&self.read_lock())
    }

    /// Provider par identifiant dans le registre courant.
    pub fn get(&self, id: &str) -> Option<Arc<dyn Provider>> {
        self.current().get(id)
    }

    /// Providers du registre courant, pour `provider.list`/`settings.get`.
    pub fn list(&self) -> Vec<ProviderInfo> {
        self.current().list()
    }

    /// Catalogue d'agents courant (clone, sûr à tenir à travers un `await`).
    pub fn agents(&self) -> AgentCatalog {
        self.current().agents().clone()
    }

    /// Vrai si aucun provider n'est enregistré dans le registre courant.
    pub fn is_empty(&self) -> bool {
        self.current().is_empty()
    }

    fn read_lock(&self) -> RwLockReadGuard<'_, Arc<ProviderRegistry>> {
        match self.0.read() {
            Ok(guard) => guard,
            Err(poisoned) => {
                tracing::error!("registre empoisonné : récupération de l'état interne");
                poisoned.into_inner()
            }
        }
    }

    fn write_lock(&self) -> RwLockWriteGuard<'_, Arc<ProviderRegistry>> {
        match self.0.write() {
            Ok(guard) => guard,
            Err(poisoned) => {
                tracing::error!("registre empoisonné : récupération de l'état interne");
                poisoned.into_inner()
            }
        }
    }
}

impl From<Arc<ProviderRegistry>> for SharedRegistry {
    fn from(registry: Arc<ProviderRegistry>) -> Self {
        Self::new(registry)
    }
}
