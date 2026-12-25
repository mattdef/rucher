use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use rucher_protocol::{FileContent, FileEntry};
use sha2::{Digest, Sha256};

/// Taille maximale scannée pour détecter un contenu binaire.
const BINARY_SCAN_BYTES: usize = 8192;
/// Taille des blocs lus/écrits en streaming.
const IO_BUFFER_BYTES: usize = 64 * 1024;

/// Résout un chemin relatif dans le workspace en refusant toute évasion.
pub fn resolve_workspace_path(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let root_canonical = root
        .canonicalize()
        .map_err(|err| format!("workspace introuvable: {err}"))?;
    let clean = relative.trim().replace('\\', "/");
    let candidate = if clean.is_empty() || clean == "." {
        root_canonical.clone()
    } else {
        let path = Path::new(&clean);
        if path.is_absolute() {
            return Err("chemin absolu refusé".to_owned());
        }
        if path
            .components()
            .any(|component| matches!(component, Component::ParentDir | Component::Prefix(_)))
        {
            return Err("chemin hors workspace refusé".to_owned());
        }
        root_canonical.join(path)
    };
    // Vérifie l'ancêtre existant le plus proche (pour autoriser les fichiers à créer).
    let mut existing = candidate.clone();
    while !existing.exists() {
        let Some(parent) = existing.parent() else {
            return Err("chemin invalide".to_owned());
        };
        existing = parent.to_path_buf();
    }
    let existing_canonical = existing
        .canonicalize()
        .map_err(|err| format!("chemin invalide: {err}"))?;
    if !existing_canonical.starts_with(&root_canonical) {
        return Err("chemin hors workspace refusé".to_owned());
    }
    Ok(candidate)
}

pub fn list_entries(
    root: &Path,
    relative: Option<&str>,
    max_entries: usize,
) -> Result<Vec<FileEntry>, String> {
    let dir = resolve_workspace_path(root, relative.unwrap_or(""))?;
    if !dir.is_dir() {
        return Err("répertoire introuvable".to_owned());
    }
    let base = root.canonicalize().map_err(|err| err.to_string())?;
    let mut entries = Vec::new();
    let mut stack = vec![dir];
    while let Some(current) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&current) else {
            continue;
        };
        let mut children: Vec<_> = read.flatten().collect();
        children.sort_by_key(|entry| entry.file_name());
        for child in children {
            if entries.len() >= max_entries {
                return Ok(entries);
            }
            let path = child.path();
            let name = child.file_name().to_string_lossy().into_owned();
            if name == ".git" || name == "node_modules" || name == "target" {
                continue;
            }
            let metadata = match child.metadata() {
                Ok(metadata) => metadata,
                Err(_) => continue,
            };
            if metadata.is_dir() {
                stack.push(path.clone());
            }
            let relative = path
                .strip_prefix(&base)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            entries.push(FileEntry {
                name,
                path: relative,
                is_dir: metadata.is_dir(),
                size: if metadata.is_dir() { 0 } else { metadata.len() },
                ignored: false,
            });
        }
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.path.cmp(&b.path)));
    Ok(entries)
}

pub fn read_file(root: &Path, relative: &str, max_bytes: usize) -> Result<FileContent, String> {
    let path = resolve_workspace_path(root, relative)?;
    let metadata = std::fs::metadata(&path).map_err(|err| format!("fichier introuvable: {err}"))?;
    if metadata.is_dir() {
        return Err("le chemin est un répertoire".to_owned());
    }
    // Lecture bornée : on ne garde que `max_bytes` en mémoire, mais le hash
    // couvre l'intégralité du fichier (contrôle de conflit à l'écriture).
    let mut file = std::fs::File::open(&path).map_err(|err| err.to_string())?;
    let mut hasher = Sha256::new();
    let mut content_bytes: Vec<u8> = Vec::new();
    let mut binary = false;
    let mut scanned_for_binary = 0usize;
    let mut total = 0u64;
    let mut buffer = [0u8; IO_BUFFER_BYTES];

    loop {
        let read = file.read(&mut buffer).map_err(|err| err.to_string())?;
        if read == 0 {
            break;
        }
        let chunk = &buffer[..read];
        hasher.update(chunk);
        if !binary && scanned_for_binary < BINARY_SCAN_BYTES {
            let scan_len = read.min(BINARY_SCAN_BYTES - scanned_for_binary);
            if chunk[..scan_len].contains(&0) {
                binary = true;
            }
        }
        scanned_for_binary = scanned_for_binary
            .saturating_add(read)
            .min(BINARY_SCAN_BYTES);
        total += read as u64;
        if !binary {
            let room = max_bytes.saturating_sub(content_bytes.len());
            if room > 0 {
                content_bytes.extend_from_slice(&chunk[..read.min(room)]);
            }
        }
    }

    let hash = hex::encode(hasher.finalize());
    if binary {
        return Ok(FileContent {
            path: relative.replace('\\', "/"),
            content: String::new(),
            truncated: false,
            binary: true,
            hash: Some(hash),
        });
    }
    let truncated = total > max_bytes as u64;
    let content = String::from_utf8_lossy(&content_bytes).into_owned();
    Ok(FileContent {
        path: relative.replace('\\', "/"),
        content,
        truncated,
        binary: false,
        hash: Some(hash),
    })
}

/// Hash SHA-256 d'un fichier, lu en streaming (mémoire bornée).
fn hash_file(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; IO_BUFFER_BYTES];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

pub fn write_file(
    root: &Path,
    relative: &str,
    content: &str,
    expected_hash: Option<&str>,
    max_bytes: usize,
) -> Result<String, String> {
    if content.len() > max_bytes {
        return Err("contenu trop volumineux".to_owned());
    }
    let path = resolve_workspace_path(root, relative)?;
    if path.is_dir() {
        return Err("le chemin est un répertoire".to_owned());
    }
    if let Some(expected) = expected_hash {
        let actual = hash_file(&path).map_err(|err| err.to_string())?;
        if actual != expected {
            return Err("le fichier a changé depuis sa lecture".to_owned());
        }
    }
    let parent = path.parent().ok_or_else(|| "chemin invalide".to_owned())?;
    std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    // Écriture atomique : fichier temporaire dans le même répertoire puis rename.
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("fichier");
    let temp = parent.join(format!(".{file_name}.rucher-tmp-{}", uuid::Uuid::now_v7()));
    let write_result = (|| -> std::io::Result<()> {
        let mut file = std::fs::File::create(&temp)?;
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        if let Ok(metadata) = std::fs::metadata(&path) {
            let _ = std::fs::set_permissions(&temp, metadata.permissions());
        }
        std::fs::rename(&temp, &path)
    })();
    if let Err(err) = write_result {
        let _ = std::fs::remove_file(&temp);
        return Err(err.to_string());
    }
    Ok(hash_bytes(content.as_bytes()))
}

pub fn hash_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn rejects_traversal_and_absolute_paths() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("ok.txt"), "ok").unwrap();
        assert!(resolve_workspace_path(dir.path(), "ok.txt").is_ok());
        assert!(resolve_workspace_path(dir.path(), "../escape.txt").is_err());
        assert!(resolve_workspace_path(dir.path(), "a/../../escape.txt").is_err());
        assert!(resolve_workspace_path(dir.path(), "C:\\Windows\\win.ini").is_err());
    }

    #[test]
    fn read_write_detects_conflicts_and_binary() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("a.txt"), "hello").unwrap();
        let read = read_file(dir.path(), "a.txt", 1024).unwrap();
        assert_eq!(read.content, "hello");
        let hash = read.hash.unwrap();
        let new_hash = write_file(dir.path(), "a.txt", "world", Some(&hash), 1024).unwrap();
        assert_ne!(new_hash, hash);
        let conflict = write_file(dir.path(), "a.txt", "again", Some(&hash), 1024);
        assert!(conflict.is_err());
        std::fs::write(dir.path().join("bin.dat"), [0u8, 1, 2, 3]).unwrap();
        let binary = read_file(dir.path(), "bin.dat", 1024).unwrap();
        assert!(binary.binary);
    }

    #[test]
    fn read_file_truncates_content_but_hashes_whole_file() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("big.txt"), "hello world").unwrap();
        let read = read_file(dir.path(), "big.txt", 5).unwrap();
        assert_eq!(read.content, "hello");
        assert!(read.truncated);
        assert!(!read.binary);
        assert_eq!(
            read.hash.as_deref(),
            Some(hash_bytes(b"hello world").as_str())
        );
    }

    #[test]
    fn write_file_is_atomic_and_leaves_no_temp_file() {
        let dir = TempDir::new().unwrap();
        let hash = write_file(dir.path(), "notes.txt", "contenu", None, 1024).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("notes.txt")).unwrap(),
            "contenu"
        );
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["notes.txt".to_owned()]);
        assert_eq!(hash, hash_bytes(b"contenu"));
    }

    #[test]
    fn list_entries_is_recursive_and_bounded() {
        let dir = TempDir::new().unwrap();
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub/deep.txt"), "x").unwrap();
        std::fs::write(dir.path().join("root.txt"), "y").unwrap();
        let entries = list_entries(dir.path(), None, 100).unwrap();
        assert!(entries.iter().any(|entry| entry.path == "root.txt"));
        assert!(entries.iter().any(|entry| entry.path == "sub/deep.txt"));
        let limited = list_entries(dir.path(), None, 1).unwrap();
        assert_eq!(limited.len(), 1);
    }
}
