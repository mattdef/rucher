use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Contenu de `~/.rucher/server.json` (accès local uniquement).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerInfo {
    pub port: u16,
    pub pid: u32,
    /// Jeton admin local en clair (fichier à droits restreints).
    pub admin_token: String,
}

pub fn server_json_path(data_dir: &Path) -> PathBuf {
    data_dir.join("server.json")
}

/// Écrit `server.json` en restreignant les permissions (0600 sur Unix).
pub fn write_server_info(path: &Path, info: &ServerInfo) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(info).map_err(io::Error::other)?;
    fs::write(path, text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

pub fn read_server_info(path: &Path) -> io::Result<ServerInfo> {
    let text = fs::read_to_string(path)?;
    serde_json::from_str(&text).map_err(io::Error::other)
}

/// Verrou mono-instance sur un répertoire de données (fichier `server.lock`).
///
/// Le verrou est porté par le handle de fichier (verrou consultatif OS) : un
/// fichier `server.lock` laissé par un process interrompu ne bloque pas un
/// nouveau démarrage.
pub struct InstanceLock {
    _file: File,
}

impl InstanceLock {
    pub fn acquire(data_dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(data_dir)?;
        let path = data_dir.join("server.lock");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(TryLockError::WouldBlock) => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "another server instance is already running for this data directory",
            )),
            Err(TryLockError::Error(err)) => Err(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_info_round_trips_and_lock_is_exclusive() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = server_json_path(dir.path());
        let info = ServerInfo {
            port: 7878,
            pid: 4242,
            admin_token: "secret-admin".to_owned(),
        };
        write_server_info(&path, &info).unwrap();
        assert_eq!(read_server_info(&path).unwrap(), info);

        let lock = InstanceLock::acquire(dir.path()).unwrap();
        assert!(InstanceLock::acquire(dir.path()).is_err());
        drop(lock);
        assert!(InstanceLock::acquire(dir.path()).is_ok());
    }

    #[test]
    fn stale_lock_file_does_not_block_new_instance() {
        let dir = tempfile::TempDir::new().unwrap();
        fs::write(dir.path().join("server.lock"), b"").unwrap();
        let lock = InstanceLock::acquire(dir.path()).unwrap();
        assert!(InstanceLock::acquire(dir.path()).is_err());
        drop(lock);
        assert!(InstanceLock::acquire(dir.path()).is_ok());
    }
}
