use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use rucher_protocol::{FileContent, FileEntry, FileSearchMatch, FsSearchResult};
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

/// Taille maximale d'un fichier pris en compte par `search_files`.
const SEARCH_MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// Nombre maximal de résultats retournés par défaut (borne haute).
const SEARCH_MAX_RESULTS_CAP: usize = 1000;
/// Longueur maximale de la ligne retournée par `search_files`.
const SEARCH_LINE_MAX_CHARS: usize = 500;
/// Dossiers ignorés lors d'une recherche récursive.
const SEARCH_IGNORED_DIRS: [&str; 3] = [".git", "node_modules", "target"];

/// Chemin relatif normalisé (séparateurs `/`) de `path` sous `root`.
fn normalized_relative(root: &Path, path: &Path) -> Result<String, String> {
    let base = root
        .canonicalize()
        .map_err(|err| format!("workspace introuvable: {err}"))?;
    let relative = path
        .strip_prefix(&base)
        .map_err(|_| "chemin hors workspace refusé".to_owned())?;
    Ok(relative.to_string_lossy().replace('\\', "/"))
}

/// Refuse si `path` ou l'un de ses ancêtres existants (jusqu'à la racine du
/// workspace incluse) est un lien symbolique ou une jonction.
fn ensure_no_link_components(root_canonical: &Path, path: &Path) -> Result<(), String> {
    let mut current = path.to_path_buf();
    loop {
        if let Ok(metadata) = std::fs::symlink_metadata(&current)
            && is_link_or_reparse(&metadata)
        {
            return Err("lien symbolique ou jonction refusé".to_owned());
        }
        if current == root_canonical {
            break;
        }
        match current.parent() {
            Some(parent) => current = parent.to_path_buf(),
            None => break,
        }
    }
    Ok(())
}

/// Vrai si le chemin relatif désigne la racine du workspace (`""` ou `"."`).
fn is_workspace_root_relative(relative: &str) -> bool {
    let clean = relative.trim().replace('\\', "/");
    clean.is_empty() || clean == "."
}

pub fn create_dir(root: &Path, relative: &str) -> Result<String, String> {
    let path = resolve_workspace_path(root, relative)?;
    let root_canonical = root
        .canonicalize()
        .map_err(|err| format!("workspace introuvable: {err}"))?;
    ensure_no_link_components(&root_canonical, &path)?;
    if std::fs::symlink_metadata(&path).is_ok() {
        return Err("le chemin existe déjà".to_owned());
    }
    std::fs::create_dir_all(&path).map_err(|err| err.to_string())?;
    normalized_relative(root, &path)
}

fn rename_or_move(root: &Path, from: &str, to: &str) -> Result<(String, String), String> {
    if is_workspace_root_relative(from) || is_workspace_root_relative(to) {
        return Err("chemin racine refusé".to_owned());
    }
    let from_path = resolve_workspace_path(root, from)?;
    let to_path = resolve_workspace_path(root, to)?;
    let root_canonical = root
        .canonicalize()
        .map_err(|err| format!("workspace introuvable: {err}"))?;
    ensure_no_link_components(&root_canonical, &from_path)?;
    ensure_no_link_components(&root_canonical, &to_path)?;
    if std::fs::symlink_metadata(&from_path).is_err() {
        return Err("source introuvable".to_owned());
    }
    if std::fs::symlink_metadata(&to_path).is_ok() {
        return Err("la destination existe déjà".to_owned());
    }
    if to_path == from_path || to_path.starts_with(&from_path) {
        return Err("déplacement dans soi-même refusé".to_owned());
    }
    let parent = to_path
        .parent()
        .ok_or_else(|| "chemin invalide".to_owned())?;
    std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    std::fs::rename(&from_path, &to_path).map_err(|err| err.to_string())?;
    Ok((
        normalized_relative(root, &from_path)?,
        normalized_relative(root, &to_path)?,
    ))
}

pub fn rename_entry(root: &Path, from: &str, to: &str) -> Result<(String, String), String> {
    rename_or_move(root, from, to)
}

pub fn move_entry(root: &Path, from: &str, to: &str) -> Result<(String, String), String> {
    rename_or_move(root, from, to)
}

pub fn delete_entry(root: &Path, relative: &str, recursive: bool) -> Result<String, String> {
    if is_workspace_root_relative(relative) {
        return Err("suppression de la racine du workspace refusée".to_owned());
    }
    let path = resolve_workspace_path(root, relative)?;
    let root_canonical = root
        .canonicalize()
        .map_err(|err| format!("workspace introuvable: {err}"))?;
    if path == root_canonical {
        return Err("suppression de la racine du workspace refusée".to_owned());
    }
    ensure_no_link_components(&root_canonical, &path)?;
    let metadata = std::fs::symlink_metadata(&path).map_err(|_| "chemin introuvable".to_owned())?;
    if metadata.is_dir() {
        if !recursive {
            return Err("suppression d'un répertoire : `recursive` requis".to_owned());
        }
        std::fs::remove_dir_all(&path).map_err(|err| err.to_string())?;
    } else {
        std::fs::remove_file(&path).map_err(|err| err.to_string())?;
    }
    normalized_relative(root, &path)
}

#[allow(clippy::too_many_arguments)]
pub fn search_files(
    root: &Path,
    query: &str,
    path: Option<&str>,
    case_sensitive: Option<bool>,
    regex: bool,
    max_results: usize,
) -> Result<FsSearchResult, String> {
    if query.is_empty() {
        return Err("requête de recherche vide".to_owned());
    }
    let max_results = max_results.clamp(1, SEARCH_MAX_RESULTS_CAP);
    // Smart-case : sensible si la requête contient une majuscule.
    let sensitive = match case_sensitive {
        Some(explicit) => explicit,
        None => query.chars().any(char::is_uppercase),
    };
    let pattern = if regex {
        query.to_owned()
    } else {
        ::regex::escape(query)
    };
    let matcher = ::regex::RegexBuilder::new(&pattern)
        .case_insensitive(!sensitive)
        .build()
        .map_err(|err| format!("regex invalide: {err}"))?;

    let base = root
        .canonicalize()
        .map_err(|err| format!("workspace introuvable: {err}"))?;
    let start = resolve_workspace_path(root, path.unwrap_or(""))?;
    if let Ok(metadata) = std::fs::symlink_metadata(&start)
        && is_link_or_reparse(&metadata)
    {
        return Err("lien symbolique ou jonction refusé".to_owned());
    }

    // Collecte les fichiers candidats (ordre trié pour des résultats stables).
    let mut files: Vec<PathBuf> = Vec::new();
    if start.is_file() {
        files.push(start.clone());
    } else if start.is_dir() {
        let mut stack = vec![start];
        while let Some(current) = stack.pop() {
            let Ok(read) = std::fs::read_dir(&current) else {
                continue;
            };
            let mut children: Vec<_> = read.flatten().collect();
            children.sort_by_key(|entry| entry.path());
            // Empile en ordre inverse pour visiter dans l'ordre trié.
            for child in children.into_iter().rev() {
                let child_path = child.path();
                let Ok(metadata) = std::fs::symlink_metadata(&child_path) else {
                    continue;
                };
                if is_link_or_reparse(&metadata) {
                    continue;
                }
                let name = child.file_name().to_string_lossy().into_owned();
                if metadata.is_dir() {
                    if SEARCH_IGNORED_DIRS
                        .iter()
                        .any(|ignored| name.eq_ignore_ascii_case(ignored))
                    {
                        continue;
                    }
                    match std::fs::canonicalize(&child_path) {
                        Ok(canonical) if canonical.starts_with(&base) => {
                            stack.push(child_path);
                        }
                        _ => continue,
                    }
                } else if metadata.is_file() {
                    files.push(child_path);
                }
            }
        }
    } else {
        return Err("chemin de recherche introuvable".to_owned());
    }
    files.sort();
    files.dedup();

    let mut matches = Vec::new();
    let mut truncated = false;
    let mut files_scanned: u32 = 0;
    'scan: for file in &files {
        let Ok(metadata) = std::fs::metadata(file) else {
            continue;
        };
        if metadata.len() > SEARCH_MAX_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(file) else {
            continue;
        };
        files_scanned += 1;
        let scan_len = bytes.len().min(BINARY_SCAN_BYTES);
        if bytes[..scan_len].contains(&0) {
            continue;
        }
        let relative = file
            .strip_prefix(&base)
            .unwrap_or(file.as_path())
            .to_string_lossy()
            .replace('\\', "/");
        let content = String::from_utf8_lossy(&bytes);
        for (index, line) in content.lines().enumerate() {
            let Some(found) = matcher.find(line) else {
                continue;
            };
            if matches.len() >= max_results {
                truncated = true;
                break 'scan;
            }
            let column = line[..found.start()].chars().count() as u32 + 1;
            let trimmed = line.trim_end();
            let line_text: String = trimmed.chars().take(SEARCH_LINE_MAX_CHARS).collect();
            matches.push(FileSearchMatch {
                path: relative.clone(),
                line_number: index as u32 + 1,
                column,
                line: line_text,
            });
        }
    }

    Ok(FsSearchResult {
        matches,
        truncated,
        files_scanned,
    })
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

    #[test]
    fn create_dir_creates_parents_and_refuses_existing() {
        let dir = TempDir::new().unwrap();
        let created = create_dir(dir.path(), "a/b/c").unwrap();
        assert_eq!(created, "a/b/c");
        assert!(dir.path().join("a/b/c").is_dir());
        // Existant (dossier ou fichier) : refusé.
        assert!(create_dir(dir.path(), "a/b/c").is_err());
        std::fs::write(dir.path().join("fichier.txt"), "x").unwrap();
        assert!(create_dir(dir.path(), "fichier.txt").is_err());
        // Traversée refusée.
        assert!(create_dir(dir.path(), "../dehors").is_err());
        assert!(create_dir(dir.path(), "a/../../dehors").is_err());
    }

    #[test]
    fn rename_and_move_files_and_dirs_with_conflicts_refused() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("a.txt"), "contenu").unwrap();
        let (from, to) = rename_entry(dir.path(), "a.txt", "b.txt").unwrap();
        assert_eq!((from.as_str(), to.as_str()), ("a.txt", "b.txt"));
        assert!(!dir.path().join("a.txt").exists());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("b.txt")).unwrap(),
            "contenu"
        );
        // Conflit : destination existante refusée.
        std::fs::write(dir.path().join("c.txt"), "autre").unwrap();
        assert!(rename_entry(dir.path(), "b.txt", "c.txt").is_err());
        // Source absente.
        assert!(rename_entry(dir.path(), "absent.txt", "d.txt").is_err());
        // Move vers un sous-dossier créé automatiquement.
        let (from, to) = move_entry(dir.path(), "b.txt", "sous-d/b.txt").unwrap();
        assert_eq!((from.as_str(), to.as_str()), ("b.txt", "sous-d/b.txt"));
        assert!(dir.path().join("sous-d/b.txt").exists());
        // Dossier : rename complet.
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("src/lib.rs"), "// code").unwrap();
        let (_, to) = rename_entry(dir.path(), "src", "dest/src2").unwrap();
        assert_eq!(to, "dest/src2");
        assert!(dir.path().join("dest/src2/lib.rs").exists());
        // Déplacement dans soi-même refusé.
        assert!(move_entry(dir.path(), "dest", "dest/src2/interne").is_err());
        assert!(rename_entry(dir.path(), "dest", "dest").is_err());
        // Racine refusée des deux côtés.
        assert!(rename_entry(dir.path(), "", "x").is_err());
        assert!(rename_entry(dir.path(), ".", "x").is_err());
        assert!(move_entry(dir.path(), "c.txt", "").is_err());
        assert!(move_entry(dir.path(), "c.txt", ".").is_err());
        // Traversée refusée.
        assert!(rename_entry(dir.path(), "c.txt", "../dehors.txt").is_err());
        assert!(move_entry(dir.path(), "../secret.txt", "x.txt").is_err());
    }

    #[test]
    fn delete_entry_file_dir_recursive_and_root_refused() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("a.txt"), "x").unwrap();
        assert_eq!(delete_entry(dir.path(), "a.txt", false).unwrap(), "a.txt");
        assert!(!dir.path().join("a.txt").exists());
        // Dossier non vide : recursive exigé.
        std::fs::create_dir_all(dir.path().join("dossier")).unwrap();
        std::fs::write(dir.path().join("dossier/f.txt"), "x").unwrap();
        assert!(delete_entry(dir.path(), "dossier", false).is_err());
        assert!(dir.path().join("dossier/f.txt").exists());
        assert_eq!(
            delete_entry(dir.path(), "dossier", true).unwrap(),
            "dossier"
        );
        assert!(!dir.path().join("dossier").exists());
        // Racine toujours refusée, même avec recursive.
        assert!(delete_entry(dir.path(), "", true).is_err());
        assert!(delete_entry(dir.path(), ".", true).is_err());
        // Absent et traversée.
        assert!(delete_entry(dir.path(), "absent.txt", false).is_err());
        assert!(delete_entry(dir.path(), "../secret.txt", true).is_err());
    }

    #[test]
    fn search_literal_regex_case_and_ignored_dirs() {
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("a.txt"),
            "Bonjour le monde\nbonjour aussi\nrien ici\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub/b.txt"), "un BONJOUR crie\n").unwrap();
        for ignored in [".git", "node_modules", "target"] {
            std::fs::create_dir_all(dir.path().join(ignored)).unwrap();
            std::fs::write(dir.path().join(ignored).join("c.txt"), "bonjour ignoré\n").unwrap();
        }
        std::fs::write(dir.path().join("bin.dat"), [0u8, 1]).unwrap();
        std::fs::write(dir.path().join("bin2.dat"), b"bonjour\x00bin").unwrap();

        // Smart-case : requête minuscule → insensible à la casse.
        let result = search_files(dir.path(), "bonjour", None, None, false, 100).unwrap();
        assert!(!result.truncated);
        let paths: Vec<&str> = result.matches.iter().map(|m| m.path.as_str()).collect();
        assert_eq!(paths, vec!["a.txt", "a.txt", "sub/b.txt"]);
        assert_eq!(result.matches[0].line_number, 1);
        assert_eq!(result.matches[0].column, 1);
        assert_eq!(result.matches[1].line_number, 2);
        assert_eq!(result.matches[2].line_number, 1);
        assert_eq!(result.matches[2].column, 4);
        // Fichiers scannés : a.txt, sub/b.txt, bin.dat, bin2.dat (binaires comptés, ignorés).
        assert_eq!(result.files_scanned, 4);

        // Smart-case : majuscule dans la requête → sensible.
        let sensitive = search_files(dir.path(), "Bonjour", None, None, false, 100).unwrap();
        assert_eq!(sensitive.matches.len(), 1);
        assert_eq!(sensitive.matches[0].path, "a.txt");

        // Explicite insensible / sensible.
        let insensitive =
            search_files(dir.path(), "BONJOUR", None, Some(false), false, 100).unwrap();
        assert_eq!(insensitive.matches.len(), 3);
        let explicit = search_files(dir.path(), "bonjour", None, Some(true), false, 100).unwrap();
        assert_eq!(explicit.matches.len(), 1);
        assert_eq!(explicit.matches[0].line_number, 2);

        // Regex insensible : « Bonjour le… » (a.txt:1) et « bonjour aussi » (a.txt:2).
        let regex_result =
            search_files(dir.path(), "^b.njour\\s", None, Some(false), true, 100).unwrap();
        assert_eq!(regex_result.matches.len(), 2);
        // Regex invalide → erreur explicite (mode regex seulement).
        assert!(search_files(dir.path(), "(", None, None, true, 100).is_err());
        // Même requête en littéral : parenthèse échappée, aucun match, pas d'erreur.
        let literal = search_files(dir.path(), "(", None, None, false, 100).unwrap();
        assert!(literal.matches.is_empty());
        // Requête vide → erreur.
        assert!(search_files(dir.path(), "", None, None, false, 100).is_err());
        // Recherche bornée à un sous-chemin.
        let scoped = search_files(dir.path(), "bonjour", Some("sub"), None, false, 100).unwrap();
        assert_eq!(scoped.matches.len(), 1);
        assert_eq!(scoped.matches[0].path, "sub/b.txt");
        // Traversée refusée.
        assert!(search_files(dir.path(), "bonjour", Some("../"), None, false, 100).is_err());
    }

    #[test]
    fn search_truncates_results_lines_and_skips_large_files() {
        let dir = TempDir::new().unwrap();
        let mut many = String::new();
        for _ in 0..5 {
            many.push_str("foo ligne\n");
        }
        std::fs::write(dir.path().join("many.txt"), many).unwrap();
        let result = search_files(dir.path(), "foo", None, None, false, 2).unwrap();
        assert_eq!(result.matches.len(), 2);
        assert!(result.truncated);

        // Ligne longue tronquée à 500 caractères, trim_end appliqué.
        let long_line = format!("foo {}   ", "x".repeat(600));
        std::fs::write(dir.path().join("long.txt"), format!("{long_line}\n")).unwrap();
        let result = search_files(dir.path(), "foo", Some("long.txt"), None, false, 100).unwrap();
        assert_eq!(result.matches.len(), 1);
        assert_eq!(result.matches[0].line.chars().count(), 500);
        assert!(result.matches[0].line.starts_with("foo "));
        assert!(!result.truncated);

        // Fichier > 2 Mo ignoré (non scanné).
        let big = format!("foo\n{}", "y".repeat(2 * 1024 * 1024));
        std::fs::write(dir.path().join("big.txt"), big).unwrap();
        let result = search_files(dir.path(), "foo", Some("big.txt"), None, false, 100).unwrap();
        assert!(result.matches.is_empty());
        assert_eq!(result.files_scanned, 0);

        // max_results borné : 0 → 1 résultat, énorme → borné à 1000 sans effet ici.
        let one = search_files(dir.path(), "foo", Some("many.txt"), None, false, 0).unwrap();
        assert_eq!(one.matches.len(), 1);
        assert!(one.truncated);
    }
}
