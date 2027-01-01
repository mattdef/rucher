//! Cache de catalogues de modèles multi-`cwd` (ACP et Codex).
//!
//! Entrées par répertoire de travail, bornées ([`MAX_CACHED_CWDS`], éviction
//! de la plus ancienne) et expirées selon le TTL de l'appelant. Une nouvelle
//! instance de provider (ex. après `config.update`, registre reconstruit)
//! repart d'un cache vide : aucun catalogue croisé entre projets ni obsolète
//! après rechargement de configuration.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rucher_protocol::ModelInfo;

/// Nombre maximal de répertoires mis en cache par provider.
pub(crate) const MAX_CACHED_CWDS: usize = 8;

struct CachedCatalog {
    fetched_at: Instant,
    models: Vec<ModelInfo>,
}

/// Cache borné `cwd -> catalogue`, avec TTL vérifié à la lecture.
#[derive(Default)]
pub(crate) struct CatalogCache {
    entries: HashMap<PathBuf, CachedCatalog>,
}

impl CatalogCache {
    /// Catalogue frais pour `cwd` (moins de `ttl` écoulé, non vide), cloné.
    pub fn get(&self, cwd: &Path, ttl: Duration) -> Option<Vec<ModelInfo>> {
        self.get_at(cwd, ttl, Instant::now())
    }

    fn get_at(&self, cwd: &Path, ttl: Duration, now: Instant) -> Option<Vec<ModelInfo>> {
        let entry = self.entries.get(cwd)?;
        if entry.models.is_empty() || now.duration_since(entry.fetched_at) >= ttl {
            return None;
        }
        Some(entry.models.clone())
    }

    /// Insère/remplace le catalogue de `cwd`. À pleine capacité, la plus
    /// ancienne entrée (hors `cwd` lui-même) est évincée.
    pub fn put(&mut self, cwd: PathBuf, models: Vec<ModelInfo>) {
        self.put_at(cwd, models, Instant::now());
    }

    fn put_at(&mut self, cwd: PathBuf, models: Vec<ModelInfo>, now: Instant) {
        if models.is_empty() {
            return;
        }
        if !self.entries.contains_key(&cwd)
            && self.entries.len() >= MAX_CACHED_CWDS
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.fetched_at)
                .map(|(key, _)| key.clone())
        {
            self.entries.remove(&oldest);
        }
        self.entries.insert(
            cwd,
            CachedCatalog {
                fetched_at: now,
                models,
            },
        );
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rucher_protocol::ModelInfo;

    fn model(id: &str) -> ModelInfo {
        ModelInfo::new(id, id)
    }

    #[test]
    fn caches_multiple_cwds_independently() {
        let mut cache = CatalogCache::default();
        let now = Instant::now();
        cache.put_at(PathBuf::from("projet-a"), vec![model("a1")], now);
        cache.put_at(
            PathBuf::from("projet-b"),
            vec![model("b1"), model("b2")],
            now,
        );
        assert_eq!(
            cache.get_at(Path::new("projet-a"), Duration::from_secs(60), now),
            Some(vec![model("a1")])
        );
        assert_eq!(
            cache.get_at(Path::new("projet-b"), Duration::from_secs(60), now),
            Some(vec![model("b1"), model("b2")])
        );
        assert_eq!(
            cache.get_at(Path::new("projet-c"), Duration::from_secs(60), now),
            None
        );
    }

    #[test]
    fn ttl_expiry_is_per_entry() {
        let mut cache = CatalogCache::default();
        let now = Instant::now();
        cache.put_at(PathBuf::from("ancien"), vec![model("vieux")], now);
        cache.put_at(
            PathBuf::from("recent"),
            vec![model("frais")],
            now + Duration::from_secs(50),
        );
        let later = now + Duration::from_secs(61);
        assert_eq!(
            cache.get_at(Path::new("ancien"), Duration::from_secs(60), later),
            None
        );
        assert_eq!(
            cache.get_at(Path::new("recent"), Duration::from_secs(60), later),
            Some(vec![model("frais")])
        );
    }

    #[test]
    fn put_same_cwd_refreshes_entry() {
        let mut cache = CatalogCache::default();
        let now = Instant::now();
        cache.put_at(PathBuf::from("p"), vec![model("v1")], now);
        cache.put_at(
            PathBuf::from("p"),
            vec![model("v2")],
            now + Duration::from_secs(30),
        );
        assert_eq!(cache.len(), 1);
        assert_eq!(
            cache.get_at(
                Path::new("p"),
                Duration::from_secs(60),
                now + Duration::from_secs(80)
            ),
            Some(vec![model("v2")])
        );
    }

    #[test]
    fn bound_evicts_oldest_entry() {
        let mut cache = CatalogCache::default();
        let now = Instant::now();
        for i in 0..MAX_CACHED_CWDS {
            cache.put_at(
                PathBuf::from(format!("p{i}")),
                vec![model("m")],
                now + Duration::from_secs(i as u64),
            );
        }
        assert_eq!(cache.len(), MAX_CACHED_CWDS);
        cache.put_at(
            PathBuf::from("nouveau"),
            vec![model("m")],
            now + Duration::from_secs(100),
        );
        assert_eq!(cache.len(), MAX_CACHED_CWDS);
        assert_eq!(
            cache.get_at(Path::new("p0"), Duration::from_secs(3600), now),
            None,
            "la plus ancienne entrée est évincée"
        );
        assert!(
            cache
                .get_at(
                    Path::new("nouveau"),
                    Duration::from_secs(3600),
                    now + Duration::from_secs(100)
                )
                .is_some()
        );
    }

    #[test]
    fn empty_catalog_is_never_cached() {
        let mut cache = CatalogCache::default();
        cache.put(PathBuf::from("p"), Vec::new());
        assert_eq!(cache.len(), 0);
        assert_eq!(cache.get(Path::new("p"), Duration::from_secs(60)), None);
    }
}
