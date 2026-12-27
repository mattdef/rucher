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
    if relative.contains('\0') {
        return Err("chemin invalide".to_owned());
    }
    let clean = relative.trim().replace('\\', "/");
    // Refuse aussi les chemins à lecteur Windows (`C:...`) sur toutes les
    // plateformes pour un comportement identique et testable sous Unix.
    if clean.len() >= 2 && clean.as_bytes()[0].is_ascii_alphabetic() && clean.as_bytes()[1] == b':'
    {
        return Err("chemin absolu refusé".to_owned());
    }
    let candidate = if clean.is_empty() || clean == "." {
        root_canonical.clone()
    } else {
        let path = Path::new(&clean);
        if path.is_absolute() {
            return Err("chemin absolu refusé".to_owned());
        }
        if path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::Prefix(_) | Component::RootDir
            )
        }) {
            return Err("chemin hors workspace refusé".to_owned());
        }
        #[cfg(windows)]
        for component in path.components() {
            if let Component::Normal(part) = component {
                let part = part.to_string_lossy();
                if part.contains(':') || is_windows_reserved_name(&part) {
                    return Err("nom de chemin refusé".to_owned());
                }
            }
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

/// Noms de périphériques réservés Windows (`CON`, `NUL`, `COM1`, …) : `foo.txt`
/// et `foo` sont refusés car Windows les résout vers le périphérique.
fn is_windows_reserved_name(component: &str) -> bool {
    let stem = component
        .split('.')
        .next()
        .unwrap_or(component)
        .trim_end_matches([' ', '.'])
        .to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit()
            && stem.as_bytes()[3] != b'0')
}

/// Vrai pour un lien symbolique ou un point de réparation Windows (jonction,
/// montage) : ces entrées ne sont ni suivies ni listées récursivement.
fn is_link_or_reparse(metadata: &std::fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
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

    #[cfg(unix)]
    fn create_dir_link(link: &Path, target: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[cfg(windows)]
    fn create_dir_link(link: &Path, target: &Path) -> bool {
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status()
            .is_ok_and(|status| status.success())
    }

    #[cfg(not(any(unix, windows)))]
    fn create_dir_link(_link: &Path, _target: &Path) -> bool {
        false
    }

    #[test]
    fn rejects_traversal_and_absolute_paths() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("ok.txt"), "ok").unwrap();
        assert!(resolve_workspace_path(dir.path(), "ok.txt").is_ok());
        for bad in [
            "../escape.txt",
            "a/../../escape.txt",
            "a/../b.txt",
            "..\\escape.txt",
            "/etc/passwd",
            "\\\\server\\share\\file.txt",
            "C:\\Windows\\win.ini",
            "C:relative.txt",
            "bad\0name.txt",
        ] {
            assert!(
                resolve_workspace_path(dir.path(), bad).is_err(),
                "chemin accepté à tort: {bad:?}"
            );
        }
    }

    #[test]
    fn symlink_or_junction_cannot_escape_workspace() {
        let dir = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "secret").unwrap();
        let link = dir.path().join("escape");
        if !create_dir_link(&link, outside.path()) {
            eprintln!("création du lien/junction impossible sur cette machine : test ignoré");
            return;
        }
        assert!(resolve_workspace_path(dir.path(), "escape").is_err());
        assert!(resolve_workspace_path(dir.path(), "escape/secret.txt").is_err());
        assert!(read_file(dir.path(), "escape/secret.txt", 1024).is_err());
        assert!(write_file(dir.path(), "escape/new.txt", "x", None, 1024).is_err());
        let entries = list_entries(dir.path(), None, 100).unwrap();
        assert!(
            entries
                .iter()
                .all(|entry| !entry.path.starts_with("escape") && entry.name != "secret.txt"),
            "le lien a fuité hors du workspace: {entries:?}"
        );
        assert!(!outside.path().join("new.txt").exists());
    }

    #[test]
    fn windows_reserved_names_are_detected() {
        for name in ["CON", "nul.txt", "PRN", "AUX.log", "COM1", "lpt9.txt"] {
            assert!(
                is_windows_reserved_name(name),
                "nom réservé non détecté: {name}"
            );
        }
        for name in ["console.txt", "com0", "com10", "lpt", "normal.md"] {
            assert!(!is_windows_reserved_name(name), "faux positif: {name}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_reserved_names_and_alternate_streams_are_rejected() {
        let dir = TempDir::new().unwrap();
        for bad in ["NUL", "con.txt", "COM1", "LPT9.log", "file.txt:stream"] {
            assert!(
                resolve_workspace_path(dir.path(), bad).is_err(),
                "chemin Windows dangereux accepté: {bad}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_mixed_case_paths_stay_inside_workspace() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("MixedCase.TXT"), "ok").unwrap();
        let resolved = resolve_workspace_path(dir.path(), "mixedcase.txt").unwrap();
        assert!(resolved.starts_with(dir.path().canonicalize().unwrap()));
        let read = read_file(dir.path(), "MIXEDCASE.TXT", 1024).unwrap();
        assert_eq!(read.content, "ok");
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

    #[test]
    fn list_entries_sorts_even_when_truncated() {
        let dir = TempDir::new().unwrap();
        std::fs::create_dir_all(dir.path().join("a_dir")).unwrap();
        std::fs::write(dir.path().join("a_dir/a.txt"), "x").unwrap();
        std::fs::write(dir.path().join("a_dir/b.txt"), "x").unwrap();
        std::fs::write(dir.path().join("z.txt"), "x").unwrap();
        let limited = list_entries(dir.path(), None, 3).unwrap();
        assert_eq!(limited.len(), 3);
        let keys: Vec<(bool, &str)> = limited
            .iter()
            .map(|entry| (entry.is_dir, entry.path.as_str()))
            .collect();
        let mut sorted = keys.clone();
        sorted.sort_by(|(a_dir, a_path), (b_dir, b_path)| {
            b_dir.cmp(a_dir).then_with(|| a_path.cmp(b_path))
        });
        assert_eq!(keys, sorted);
    }
}
