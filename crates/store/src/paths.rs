use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::error::StoreError;

/// Nom du fichier SQLite dans le répertoire de données.
pub const DATABASE_FILE_NAME: &str = "rucher.db";

/// Résout le répertoire de données : `RUCHER_HOME`, sinon `~/.rucher`.
pub fn resolve_data_dir() -> Result<PathBuf, StoreError> {
    let env_value = std::env::var_os("RUCHER_HOME");
    let home = directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_path_buf());
    resolve_data_dir_from(env_value, home.as_deref())
}

/// Résout le chemin de configuration : `RUCHER_CONFIG`, sinon
/// `~/.config/rucher/config.toml`.
pub fn resolve_config_path() -> Result<PathBuf, StoreError> {
    let env_value = std::env::var_os("RUCHER_CONFIG");
    let home = directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_path_buf());
    resolve_config_path_from(env_value, home.as_deref())
}

/// Chemin de la base SQLite dans un répertoire de données.
pub fn database_path(data_dir: &Path) -> PathBuf {
    data_dir.join(DATABASE_FILE_NAME)
}

fn resolve_data_dir_from(
    env_value: Option<OsString>,
    home: Option<&Path>,
) -> Result<PathBuf, StoreError> {
    if let Some(value) = env_value
        && !value.is_empty()
    {
        return Ok(PathBuf::from(value));
    }
    home.map(|home_dir| home_dir.join(".rucher"))
        .ok_or(StoreError::HomeDirUnavailable)
}

fn resolve_config_path_from(
    env_value: Option<OsString>,
    home: Option<&Path>,
) -> Result<PathBuf, StoreError> {
    if let Some(value) = env_value
        && !value.is_empty()
    {
        return Ok(PathBuf::from(value));
    }
    home.map(|home_dir| home_dir.join(".config").join("rucher").join("config.toml"))
        .ok_or(StoreError::HomeDirUnavailable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_override_wins() {
        let dir = resolve_data_dir_from(
            Some(OsString::from("/custom/rucher")),
            Some(Path::new("/home/u")),
        )
        .unwrap();
        assert_eq!(dir, PathBuf::from("/custom/rucher"));

        let cfg = resolve_config_path_from(
            Some(OsString::from("/custom/config.toml")),
            Some(Path::new("/home/u")),
        )
        .unwrap();
        assert_eq!(cfg, PathBuf::from("/custom/config.toml"));
    }

    #[test]
    fn empty_env_falls_back_to_home() {
        let dir = resolve_data_dir_from(Some(OsString::new()), Some(Path::new("/home/u"))).unwrap();
        assert_eq!(dir, PathBuf::from("/home/u").join(".rucher"));

        let cfg = resolve_config_path_from(None, Some(Path::new("/home/u"))).unwrap();
        assert_eq!(
            cfg,
            PathBuf::from("/home/u")
                .join(".config")
                .join("rucher")
                .join("config.toml")
        );
    }

    #[test]
    fn missing_home_is_an_error() {
        assert!(matches!(
            resolve_data_dir_from(None, None),
            Err(StoreError::HomeDirUnavailable)
        ));
        assert!(matches!(
            resolve_config_path_from(None, None),
            Err(StoreError::HomeDirUnavailable)
        ));
    }

    #[test]
    fn database_path_joins_file_name() {
        assert_eq!(
            database_path(Path::new("/home/u/.rucher")),
            Path::new("/home/u/.rucher").join("rucher.db")
        );
    }
}
