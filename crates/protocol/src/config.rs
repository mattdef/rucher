//! Résolution unifiée du chemin de `config.toml` et schéma `[notifications]`.
//!
//! Source unique partagée par le serveur, le store, le CLI et la TUI.
//! Précédence (valeurs d'environnement non vides uniquement) :
//!
//! - fichier : `RUCHER_CONFIG`, sinon `RUCHER_CONFIG_DIR/config.toml`,
//!   sinon `~/.config/rucher/config.toml` ;
//! - répertoire : `RUCHER_CONFIG_DIR`, sinon `~/.config/rucher`.
//!
//! Compatibilité Windows (et XDG) : le canonique reste `~/.config/rucher…`
//! pour ne pas déplacer les installations existantes. Si le fichier (ou le
//! répertoire) canonique est absent alors que le fichier (ou le répertoire)
//! de la plateforme — `BaseDirs::config_dir()/rucher`, soit
//! `%APPDATA%\rucher` sous Windows — existe, ce dernier est résolu pour les
//! lectures **et** les écritures. Aucun déplacement automatique de fichier :
//! une installation neuve écrit dans le canonique, une ancienne continue
//! d'utiliser son emplacement légué tant que le canonique n'existe pas.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Nom du fichier de configuration dans le répertoire de configuration.
pub const CONFIG_FILE_NAME: &str = "config.toml";

/// Échec de résolution du chemin de configuration (accueil introuvable,
/// déjà signalé par `rucher-store` comme `StoreError::HomeDirUnavailable`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ConfigPathError {
    #[error("home directory unavailable")]
    HomeDirUnavailable,
}

/// Configuration de la section `[notifications]` de `config.toml`.
///
/// En TOML (et en JSON historique `snake_case`, accepté en alias), les clés
/// sont `desktop`, `long_run_seconds`, … ; en JSON (`ConfigSnapshot`) les
/// noms camelCase habituels du protocole sont émis.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NotificationsConfig {
    /// Notifications bureau (utilisées côté TUI, parsées ici aussi).
    pub desktop: bool,
    /// Seuil (secondes) au-delà duquel la fin d'un run est notifiée ; `0` = tous les runs.
    #[serde(alias = "long_run_seconds")]
    pub long_run_seconds: u64,
    /// Notifier les demandes de permission.
    #[serde(alias = "notify_permission")]
    pub notify_permission: bool,
    #[serde(alias = "slack_url")]
    pub slack_url: Option<String>,
    #[serde(alias = "discord_url")]
    pub discord_url: Option<String>,
    #[serde(alias = "telegram_bot_token")]
    pub telegram_bot_token: Option<String>,
    #[serde(alias = "telegram_chat_id")]
    pub telegram_chat_id: Option<String>,
    /// Base ntfy ; défaut `https://ntfy.sh` si un topic est présent.
    #[serde(alias = "ntfy_url")]
    pub ntfy_url: Option<String>,
    #[serde(alias = "ntfy_topic")]
    pub ntfy_topic: Option<String>,
    /// Jeton ntfy optionnel (`Authorization: Bearer …`).
    #[serde(alias = "ntfy_token")]
    pub ntfy_token: Option<String>,
}

impl Default for NotificationsConfig {
    fn default() -> Self {
        Self {
            desktop: true,
            long_run_seconds: 30,
            notify_permission: true,
            slack_url: None,
            discord_url: None,
            telegram_bot_token: None,
            telegram_chat_id: None,
            ntfy_url: None,
            ntfy_topic: None,
            ntfy_token: None,
        }
    }
}

/// Wrapper de désérialisation : seule la section `[notifications]` est lue,
/// les autres sections du fichier sont ignorées par serde.
#[derive(Debug, Default, Deserialize)]
struct FileConfig {
    #[serde(default)]
    notifications: NotificationsConfig,
}

impl NotificationsConfig {
    /// Parse la section `[notifications]` d'un `config.toml` complet.
    /// Les clés inconnues sont ignorées ; un TOML invalide ou mal typé
    /// produit une erreur (l'appelant décide du repli par défaut).
    pub fn from_toml_str(source: &str) -> Result<Self, String> {
        let parsed: FileConfig = toml::from_str(source).map_err(|err| err.to_string())?;
        Ok(parsed.notifications)
    }

    /// Vrai si au moins un webhook est configuré.
    pub fn has_webhooks(&self) -> bool {
        non_empty(&self.slack_url)
            || non_empty(&self.discord_url)
            || (non_empty(&self.telegram_bot_token) && non_empty(&self.telegram_chat_id))
            || non_empty(&self.ntfy_topic)
    }
}

fn non_empty(value: &Option<String>) -> bool {
    value
        .as_deref()
        .is_some_and(|value| !value.trim().is_empty())
}

/// Répertoire canonique `~/.config/rucher`.
fn canonical_config_dir(home: &Path) -> PathBuf {
    home.join(".config").join("rucher")
}

/// Fichier canonique `~/.config/rucher/config.toml`.
fn canonical_config_path(home: &Path) -> PathBuf {
    canonical_config_dir(home).join(CONFIG_FILE_NAME)
}

/// Résolution pure du fichier de configuration, testable sans environnement
/// ni système de fichiers : `config_env`/`config_dir_env` sont les valeurs
/// brutes de `RUCHER_CONFIG`/`RUCHER_CONFIG_DIR`, `legacy_config_dir` le
/// répertoire plateforme (`BaseDirs::config_dir()/rucher`), et les deux
/// booléens l'existence du fichier canonique et du fichier légué.
pub fn resolve_config_path_from(
    config_env: Option<OsString>,
    config_dir_env: Option<OsString>,
    home: Option<&Path>,
    legacy_config_dir: Option<&Path>,
    canonical_file_exists: bool,
    legacy_file_exists: bool,
) -> Result<PathBuf, ConfigPathError> {
    if let Some(value) = config_env.filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(value));
    }
    if let Some(dir) = config_dir_env.filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(dir).join(CONFIG_FILE_NAME));
    }
    match home {
        Some(home) => {
            let canonical = canonical_config_path(home);
            if canonical_file_exists {
                return Ok(canonical);
            }
            if legacy_file_exists && let Some(legacy) = legacy_config_dir {
                return Ok(legacy.join(CONFIG_FILE_NAME));
            }
            Ok(canonical)
        }
        None => {
            if legacy_file_exists && let Some(legacy) = legacy_config_dir {
                Ok(legacy.join(CONFIG_FILE_NAME))
            } else {
                Err(ConfigPathError::HomeDirUnavailable)
            }
        }
    }
}

/// Résolution pure du répertoire de configuration, testable sans
/// environnement ni système de fichiers (mêmes conventions que
/// [`resolve_config_path_from`], avec l'existence des répertoires).
pub fn resolve_config_dir_from(
    config_dir_env: Option<OsString>,
    home: Option<&Path>,
    legacy_config_dir: Option<&Path>,
    canonical_dir_exists: bool,
    legacy_dir_exists: bool,
) -> Result<PathBuf, ConfigPathError> {
    if let Some(dir) = config_dir_env.filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    match home {
        Some(home) => {
            let canonical = canonical_config_dir(home);
            if canonical_dir_exists {
                return Ok(canonical);
            }
            if legacy_dir_exists && let Some(legacy) = legacy_config_dir {
                return Ok(legacy.to_path_buf());
            }
            Ok(canonical)
        }
        None => {
            if legacy_dir_exists && let Some(legacy) = legacy_config_dir {
                Ok(legacy.to_path_buf())
            } else {
                Err(ConfigPathError::HomeDirUnavailable)
            }
        }
    }
}

fn platform_legacy_config_dir(dirs: &directories::BaseDirs) -> PathBuf {
    dirs.config_dir().join("rucher")
}

/// Résout le chemin de configuration courant : `RUCHER_CONFIG`, sinon
/// `RUCHER_CONFIG_DIR/config.toml`, sinon le canonique
/// `~/.config/rucher/config.toml` — sauf repli légitime sur le fichier
/// plateforme existant (voir la documentation du module).
pub fn resolve_config_path() -> Result<PathBuf, ConfigPathError> {
    let dirs = directories::BaseDirs::new();
    let home = dirs.as_ref().map(|d| d.home_dir().to_path_buf());
    let legacy_dir = dirs.as_ref().map(platform_legacy_config_dir);
    // Valeurs d'environnement non vides seulement : vide = absent.
    let config_env = std::env::var_os("RUCHER_CONFIG").filter(|v| !v.is_empty());
    let config_dir_env = std::env::var_os("RUCHER_CONFIG_DIR").filter(|v| !v.is_empty());
    let canonical_exists = home
        .as_ref()
        .is_some_and(|h| canonical_config_path(h).exists());
    let legacy_exists = legacy_dir
        .as_ref()
        .is_some_and(|d| d.join(CONFIG_FILE_NAME).exists());
    resolve_config_path_from(
        config_env,
        config_dir_env,
        home.as_deref(),
        legacy_dir.as_deref(),
        canonical_exists,
        legacy_exists,
    )
}

/// Résout le répertoire de configuration courant : `RUCHER_CONFIG_DIR`,
/// sinon le canonique `~/.config/rucher` — sauf repli légitime sur le
/// répertoire plateforme existant (voir la documentation du module).
pub fn resolve_config_dir() -> Result<PathBuf, ConfigPathError> {
    let dirs = directories::BaseDirs::new();
    let home = dirs.as_ref().map(|d| d.home_dir().to_path_buf());
    let legacy_dir = dirs.as_ref().map(platform_legacy_config_dir);
    let config_dir_env = std::env::var_os("RUCHER_CONFIG_DIR").filter(|v| !v.is_empty());
    let canonical_exists = home
        .as_ref()
        .is_some_and(|h| canonical_config_dir(h).exists());
    let legacy_exists = legacy_dir.as_ref().is_some_and(|d| d.exists());
    resolve_config_dir_from(
        config_dir_env,
        home.as_deref(),
        legacy_dir.as_deref(),
        canonical_exists,
        legacy_exists,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- Schéma [notifications] -------------------------------------------

    #[test]
    fn default_config_values() {
        let config = NotificationsConfig::default();
        assert!(config.desktop);
        assert_eq!(config.long_run_seconds, 30);
        assert!(config.notify_permission);
        assert_eq!(config.slack_url, None);
        assert_eq!(config.discord_url, None);
        assert_eq!(config.telegram_bot_token, None);
        assert_eq!(config.telegram_chat_id, None);
        assert_eq!(config.ntfy_url, None);
        assert_eq!(config.ntfy_topic, None);
        assert_eq!(config.ntfy_token, None);
        assert!(!config.has_webhooks());
    }

    #[test]
    fn parse_partial_notifications_ignores_other_sections() {
        let source = "\
[server]\nhost = \"127.0.0.1\"\nport = 7878\n\n\
[providers.fake]\nenabled = true\n\n\
[notifications]\nslack_url = \"https://hooks.slack.com/services/xxx\"\nunknown_key = 42\n";
        let config = NotificationsConfig::from_toml_str(source).unwrap();
        assert!(config.desktop);
        assert_eq!(config.long_run_seconds, 30);
        assert!(config.notify_permission);
        assert_eq!(
            config.slack_url.as_deref(),
            Some("https://hooks.slack.com/services/xxx")
        );
        assert_eq!(config.discord_url, None);
        assert!(config.has_webhooks());
    }

    #[test]
    fn parse_complete_notifications() {
        let source = "\
[notifications]\ndesktop = false\nlong_run_seconds = 0\nnotify_permission = false\n\
slack_url = \"https://slack.example/hook\"\ndiscord_url = \"https://discord.example/hook\"\n\
telegram_bot_token = \"123:abc\"\ntelegram_chat_id = \"42\"\n\
ntfy_url = \"https://ntfy.example/\"\nntfy_topic = \"rucher-alerts\"\nntfy_token = \"tk_secret\"\n";
        let config = NotificationsConfig::from_toml_str(source).unwrap();
        assert!(!config.desktop);
        assert_eq!(config.long_run_seconds, 0);
        assert!(!config.notify_permission);
        assert_eq!(
            config.slack_url.as_deref(),
            Some("https://slack.example/hook")
        );
        assert_eq!(
            config.discord_url.as_deref(),
            Some("https://discord.example/hook")
        );
        assert_eq!(config.telegram_bot_token.as_deref(), Some("123:abc"));
        assert_eq!(config.telegram_chat_id.as_deref(), Some("42"));
        assert_eq!(config.ntfy_url.as_deref(), Some("https://ntfy.example/"));
        assert_eq!(config.ntfy_topic.as_deref(), Some("rucher-alerts"));
        assert_eq!(config.ntfy_token.as_deref(), Some("tk_secret"));
        assert!(config.has_webhooks());
    }

    #[test]
    fn parse_without_notifications_section_uses_defaults() {
        let config = NotificationsConfig::from_toml_str("[server]\nport = 7878\n").unwrap();
        assert_eq!(config, NotificationsConfig::default());
        let empty = NotificationsConfig::from_toml_str("").unwrap();
        assert_eq!(empty, NotificationsConfig::default());
    }

    #[test]
    fn parse_invalid_toml_or_type_is_an_error() {
        assert!(NotificationsConfig::from_toml_str("[notifications\n").is_err());
        assert!(
            NotificationsConfig::from_toml_str("[notifications]\ndesktop = \"oui\"\n").is_err()
        );
    }

    #[test]
    fn has_webhooks_cases() {
        let mut config = NotificationsConfig::default();
        assert!(!config.has_webhooks());

        config.slack_url = Some(String::new());
        assert!(!config.has_webhooks());
        config.slack_url = Some("  ".to_owned());
        assert!(!config.has_webhooks());
        config.slack_url = Some("https://slack.example/hook".to_owned());
        assert!(config.has_webhooks());
        config.slack_url = None;

        config.discord_url = Some("https://discord.example/hook".to_owned());
        assert!(config.has_webhooks());
        config.discord_url = None;

        // Telegram exige le jeton ET le chat_id.
        config.telegram_bot_token = Some("123:abc".to_owned());
        assert!(!config.has_webhooks());
        config.telegram_chat_id = Some("42".to_owned());
        assert!(config.has_webhooks());
        config.telegram_bot_token = None;
        assert!(!config.has_webhooks());
        config.telegram_chat_id = None;

        // ntfy exige un topic (l'URL seule ne suffit pas).
        config.ntfy_url = Some("https://ntfy.example".to_owned());
        assert!(!config.has_webhooks());
        config.ntfy_topic = Some("rucher-alerts".to_owned());
        assert!(config.has_webhooks());
    }

    #[test]
    fn json_round_trip_camel_case_and_snake_alias() {
        let config = NotificationsConfig {
            desktop: false,
            long_run_seconds: 7,
            slack_url: Some("https://slack.example/hook".to_owned()),
            ..NotificationsConfig::default()
        };
        let value = serde_json::to_value(&config).unwrap();
        assert_eq!(value["desktop"], false);
        assert_eq!(value["longRunSeconds"], 7);
        let back: NotificationsConfig = serde_json::from_value(value).unwrap();
        assert_eq!(back, config);

        // Alias snake_case acceptés (compatibilité schéma TOML/JSON historique).
        let parsed: NotificationsConfig = serde_json::from_value(serde_json::json!({
            "long_run_seconds": 9,
            "slack_url": "https://slack.example/hook"
        }))
        .unwrap();
        assert_eq!(parsed.long_run_seconds, 9);
        assert_eq!(
            parsed.slack_url.as_deref(),
            Some("https://slack.example/hook")
        );
    }

    // --- Résolution de chemins --------------------------------------------

    fn home() -> PathBuf {
        PathBuf::from("/home/u")
    }

    fn canonical_file() -> PathBuf {
        home().join(".config").join("rucher").join("config.toml")
    }

    fn canonical_dir() -> PathBuf {
        home().join(".config").join("rucher")
    }

    fn legacy_dir() -> PathBuf {
        PathBuf::from("/platform/rucher")
    }

    #[test]
    fn env_file_wins_over_everything() {
        let path = resolve_config_path_from(
            Some(OsString::from("/custom/config.toml")),
            Some(OsString::from("/custom/dir")),
            Some(&home()),
            Some(&legacy_dir()),
            true,
            true,
        )
        .unwrap();
        assert_eq!(path, PathBuf::from("/custom/config.toml"));
    }

    #[test]
    fn env_dir_wins_for_dir_and_file() {
        let dir = resolve_config_dir_from(
            Some(OsString::from("/custom/dir")),
            Some(&home()),
            Some(&legacy_dir()),
            true,
            true,
        )
        .unwrap();
        assert_eq!(dir, PathBuf::from("/custom/dir"));

        let path = resolve_config_path_from(
            None,
            Some(OsString::from("/custom/dir")),
            Some(&home()),
            Some(&legacy_dir()),
            true,
            true,
        )
        .unwrap();
        assert_eq!(path, PathBuf::from("/custom/dir").join("config.toml"));
    }

    #[test]
    fn empty_env_falls_back_to_canonical() {
        let path = resolve_config_path_from(
            Some(OsString::new()),
            Some(OsString::new()),
            Some(&home()),
            Some(&legacy_dir()),
            false,
            false,
        )
        .unwrap();
        assert_eq!(path, canonical_file());

        let dir = resolve_config_dir_from(
            Some(OsString::new()),
            Some(&home()),
            Some(&legacy_dir()),
            false,
            false,
        )
        .unwrap();
        assert_eq!(dir, canonical_dir());

        let path = resolve_config_path_from(None, None, Some(&home()), None, false, false).unwrap();
        assert_eq!(path, canonical_file());
    }

    #[test]
    fn legacy_fallback_when_canonical_missing() {
        let path =
            resolve_config_path_from(None, None, Some(&home()), Some(&legacy_dir()), false, true)
                .unwrap();
        assert_eq!(path, legacy_dir().join("config.toml"));

        let dir =
            resolve_config_dir_from(None, Some(&home()), Some(&legacy_dir()), false, true).unwrap();
        assert_eq!(dir, legacy_dir());
    }

    #[test]
    fn canonical_wins_when_it_exists() {
        let path =
            resolve_config_path_from(None, None, Some(&home()), Some(&legacy_dir()), true, true)
                .unwrap();
        assert_eq!(path, canonical_file());

        let dir =
            resolve_config_dir_from(None, Some(&home()), Some(&legacy_dir()), true, true).unwrap();
        assert_eq!(dir, canonical_dir());
    }

    #[test]
    fn missing_home_is_an_error_unless_legacy_exists() {
        assert_eq!(
            resolve_config_path_from(None, None, None, Some(&legacy_dir()), false, false),
            Err(ConfigPathError::HomeDirUnavailable)
        );
        assert_eq!(
            resolve_config_dir_from(None, None, Some(&legacy_dir()), false, false),
            Err(ConfigPathError::HomeDirUnavailable)
        );
        assert_eq!(
            resolve_config_path_from(None, None, None, None, false, false),
            Err(ConfigPathError::HomeDirUnavailable)
        );
        // Repli légitime : le fichier plateforme existe malgré l'absence d'accueil.
        assert_eq!(
            resolve_config_path_from(None, None, None, Some(&legacy_dir()), false, true),
            Ok(legacy_dir().join("config.toml"))
        );
        assert_eq!(
            resolve_config_dir_from(None, None, Some(&legacy_dir()), false, true),
            Ok(legacy_dir())
        );
    }
}
