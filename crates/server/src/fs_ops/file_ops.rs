//! Listing, lecture et écriture bornées de fichiers du workspace.

use std::io::{Read, Write};
use std::path::Path;

use rucher_protocol::{FileContent, FileEntry, RucherError};
use sha2::{Digest, Sha256};

use super::path::{is_link_or_reparse, resolve_workspace_path};
use super::{BINARY_SCAN_BYTES, IO_BUFFER_BYTES};

pub fn list_entries(
    root: &Path,
    relative: Option<&str>,
    max_entries: usize,
) -> Result<Vec<FileEntry>, RucherError> {
    let dir = resolve_workspace_path(root, relative.unwrap_or(""))?;
    if !dir.is_dir() {
        return Err(RucherError::msg("répertoire introuvable"));
    }
    let base = root.canonicalize()?;
    let mut entries = Vec::new();
    let mut stack = vec![dir];
    'entries: while let Some(current) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&current) else {
            continue;
        };
        let mut children: Vec<_> = read.flatten().collect();
        children.sort_by_key(|entry| entry.file_name());
        for child in children {
            if entries.len() >= max_entries {
                break 'entries;
            }
            let path = child.path();
            let name = child.file_name().to_string_lossy().into_owned();
            if name.eq_ignore_ascii_case(".git")
                || name.eq_ignore_ascii_case("node_modules")
                || name.eq_ignore_ascii_case("target")
            {
                continue;
            }
            let metadata = match std::fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(_) => continue,
            };
            if is_link_or_reparse(&metadata) {
                continue;
            }
            if metadata.is_dir() {
                // Ceinture et bretelles : même sans attribut de réparation, un
                // répertoire dont la cible canonique sort du workspace est ignoré.
                match std::fs::canonicalize(&path) {
                    Ok(canonical) if canonical.starts_with(&base) => stack.push(path.clone()),
                    _ => continue,
                }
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

pub fn read_file(
    root: &Path,
    relative: &str,
    max_bytes: usize,
) -> Result<FileContent, RucherError> {
    let path = resolve_workspace_path(root, relative)?;
    let metadata = std::fs::metadata(&path)
        .map_err(|err| RucherError::msg(format!("fichier introuvable: {err}")))?;
    if metadata.is_dir() {
        return Err(RucherError::msg("le chemin est un répertoire"));
    }
    // Lecture bornée : on ne garde que `max_bytes` en mémoire, mais le hash
    // couvre l'intégralité du fichier (contrôle de conflit à l'écriture).
    let mut file = std::fs::File::open(&path)?;
    let mut hasher = Sha256::new();
    let mut content_bytes: Vec<u8> = Vec::new();
    let mut binary = false;
    let mut scanned_for_binary = 0usize;
    let mut total = 0u64;
    let mut buffer = [0u8; IO_BUFFER_BYTES];

    loop {
        let read = file.read(&mut buffer)?;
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
) -> Result<String, RucherError> {
    if content.len() > max_bytes {
        return Err(RucherError::msg("contenu trop volumineux"));
    }
    let path = resolve_workspace_path(root, relative)?;
    if path.is_dir() {
        return Err(RucherError::msg("le chemin est un répertoire"));
    }
    if let Some(expected) = expected_hash {
        let actual = hash_file(&path)?;
        if actual != expected {
            return Err(RucherError::msg("le fichier a changé depuis sa lecture"));
        }
    }
    let parent = path
        .parent()
        .ok_or_else(|| RucherError::msg("chemin invalide"))?;
    std::fs::create_dir_all(parent)?;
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
        return Err(err.into());
    }
    Ok(hash_bytes(content.as_bytes()))
}

pub fn hash_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}
