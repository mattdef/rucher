use std::collections::HashMap;
use std::hash::Hash;

use ratatui::text::Line;
use rucher_protocol::{ActivityEntry, ModelInfo, RucherError, ThreadDetail, ThreadId};

use crate::markdown::FileLinkSpan;
use crate::theme::Theme;

/// Empreinte rapide (FNV-1a continué par `seed`) d'un contenu textuel :
/// détecte toute modification, y compris à longueur égale.
pub fn fingerprint_bytes(mut seed: u64, bytes: &[u8]) -> u64 {
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    for &byte in bytes {
        seed ^= u64::from(byte);
        seed = seed.wrapping_mul(PRIME);
    }
    seed
}

/// Empreinte d'un contenu textuel complet (avec sa longueur).
pub fn content_fingerprint(text: &str) -> u64 {
    fingerprint_bytes(0xcbf2_9ce4_8422_2325, text.as_bytes()).wrapping_add(text.len() as u64)
}

/// Combine une valeur dans une empreinte (multiplication de Fibonacci).
pub fn fingerprint_u64(seed: u64, value: u64) -> u64 {
    (seed ^ value.wrapping_add(0x9e37_79b9_7f4a_7c15)).wrapping_mul(0x0000_0100_0000_01b3)
}

fn color_fingerprint(color: ratatui::style::Color) -> u64 {
    use ratatui::style::Color;
    let packed: u32 = match color {
        Color::Reset => 0,
        Color::Black => 1,
        Color::Red => 2,
        Color::Green => 3,
        Color::Yellow => 4,
        Color::Blue => 5,
        Color::Magenta => 6,
        Color::Cyan => 7,
        Color::Gray => 8,
        Color::DarkGray => 9,
        Color::LightRed => 10,
        Color::LightGreen => 11,
        Color::LightYellow => 12,
        Color::LightBlue => 13,
        Color::LightMagenta => 14,
        Color::LightCyan => 15,
        Color::White => 16,
        Color::Rgb(r, g, b) => {
            0x1000_0000 | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)
        }
        Color::Indexed(index) => 0x2000_0000 | u32::from(index),
    };
    u64::from(packed)
}

/// Empreinte du thème complet : incluse dans les clés des caches de rendu
/// pour qu'un rechargement à chaud ne puisse jamais servir une entrée périmée.
pub fn theme_fingerprint(theme: &Theme) -> u64 {
    let mut seed = 0xcbf2_9ce4_8422_2325u64;
    seed = fingerprint_u64(seed, u64::from(theme.no_color));
    for color in [
        theme.accent,
        theme.purple,
        theme.success,
        theme.warning,
        theme.error,
        theme.muted,
        theme.border,
        theme.user,
        theme.assistant,
        theme.text,
        theme.surface,
        theme.selected_bg,
        theme.inline_code_bg,
    ] {
        seed = fingerprint_u64(seed, color_fingerprint(color));
    }
    seed
}

/// Petit cache LRU borné : les entrées les moins récemment utilisées sont
/// évincées une à une (jamais de vidage complet du cache).
#[derive(Debug, Clone)]
pub struct LruCache<K, V> {
    capacity: usize,
    map: HashMap<K, V>,
    stamps: HashMap<K, u64>,
    clock: u64,
}

impl<K, V> Default for LruCache<K, V> {
    fn default() -> Self {
        Self {
            capacity: 0,
            map: HashMap::new(),
            stamps: HashMap::new(),
            clock: 0,
        }
    }
}

impl<K, V> LruCache<K, V>
where
    K: Eq + Hash + Clone,
{
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            capacity,
            map: HashMap::new(),
            stamps: HashMap::new(),
            clock: 0,
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn contains_key(&self, key: &K) -> bool {
        self.map.contains_key(key)
    }

    #[cfg(test)]
    pub fn get(&self, key: &K) -> Option<&V> {
        self.map.get(key)
    }

    pub fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        if !self.map.contains_key(key) {
            return None;
        }
        self.clock = self.clock.wrapping_add(1);
        let stamp = self.clock;
        self.stamps.insert(key.clone(), stamp);
        self.map.get_mut(key)
    }

    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        if self.capacity == 0 {
            return Some(value);
        }
        while self.map.len() >= self.capacity && !self.map.contains_key(&key) {
            let oldest = self
                .stamps
                .iter()
                .min_by_key(|(_, stamp)| *stamp)
                .map(|(oldest, _)| oldest.clone())?;
            self.map.remove(&oldest);
            self.stamps.remove(&oldest);
        }
        self.clock = self.clock.wrapping_add(1);
        let stamp = self.clock;
        self.stamps.insert(key.clone(), stamp);
        self.map.insert(key, value)
    }

    pub fn remove(&mut self, key: &K) -> Option<V> {
        self.stamps.remove(key);
        self.map.remove(key)
    }

    pub fn clear(&mut self) {
        self.map.clear();
        self.stamps.clear();
    }
}

/// Capacité (en messages) du cache de rendu Markdown du transcript.
pub const MAX_RENDER_CACHE_ENTRIES: usize = 2048;
/// Capacité (en runs) du cache de streaming.
pub const MAX_STREAM_CACHE_ENTRIES: usize = 64;
/// Capacité du cache de hauteurs visuelles du transcript fenêtré.
pub const MAX_TRANSCRIPT_HEIGHT_CACHE_ENTRIES: usize = 8192;

/// Entrée du cache Markdown d'un message : clé par empreinte du contenu et
/// du thème (une édition à longueur égale invalide donc l'entrée).
#[derive(Debug, Clone)]
pub struct CachedMarkdown {
    pub(crate) fingerprint: u64,
    pub(crate) theme_key: u64,
    pub(crate) lines: Vec<Line<'static>>,
    pub(crate) file_links: Vec<FileLinkSpan>,
}

/// Entrée du cache de streaming d'un run : rendu incrémental gardant le
/// texte source précédent pour réutiliser le préfixe stable.
#[derive(Debug, Clone)]
pub struct CachedStreamMarkdown {
    pub(crate) fingerprint: u64,
    pub(crate) theme_key: u64,
    pub(crate) state: crate::markdown::IncrementalMarkdown,
}

/// Résultat d'un chargement asynchrone (thread/activité) lancé hors de la
/// boucle d'UI, appliqué au retour dans la boucle principale.
#[derive(Debug)]
pub enum BackgroundFetch {
    Thread {
        seq: u64,
        activity_seq: u64,
        thread_id: ThreadId,
        detail: Box<Result<ThreadDetail, RucherError>>,
        activity: Option<Result<Vec<ActivityEntry>, RucherError>>,
    },
    Activity {
        seq: u64,
        thread_id: ThreadId,
        entries: Result<Vec<ActivityEntry>, RucherError>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogTarget {
    NewThread,
    ThreadSettings,
    Setup { provider_id: String },
}

#[derive(Debug)]
pub struct CatalogFetch {
    pub(crate) target: CatalogTarget,
    pub(crate) request_id: u64,
    pub(crate) result: Result<Vec<ModelInfo>, RucherError>,
}
