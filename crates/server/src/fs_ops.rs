use std::path::{Component, Path, PathBuf};

use rucher_protocol::{FileContent, FileEntry};
use sha2::{Digest, Sha256};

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
    let bytes = std::fs::read(&path).map_err(|err| err.to_string())?;
    let binary = bytes.iter().take(8192).any(|byte| *byte == 0);
    if binary {
        return Ok(FileContent {
            path: relative.replace('\\', "/"),
            content: String::new(),
            truncated: false,
            binary: true,
            hash: Some(hash_bytes(&bytes)),
        });
    }
    let truncated = bytes.len() > max_bytes;
    let slice = if truncated {
        &bytes[..max_bytes]
    } else {
        &bytes[..]
    };
    let content = String::from_utf8_lossy(slice).into_owned();
    Ok(FileContent {
        path: relative.replace('\\', "/"),
        content,
        truncated,
        binary: false,
        hash: Some(hash_bytes(&bytes)),
    })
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
        let current = std::fs::read(&path).map_err(|err| err.to_string())?;
        let actual = hash_bytes(&current);
        if actual != expected {
            return Err("le fichier a changé depuis sa lecture".to_owned());
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    std::fs::write(&path, content.as_bytes()).map_err(|err| err.to_string())?;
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
