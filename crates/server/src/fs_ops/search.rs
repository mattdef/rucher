//! Recherche textuelle/regex bornée dans le workspace.

use std::path::{Path, PathBuf};

use rucher_protocol::{FileSearchMatch, FsSearchResult, RucherError};

use super::BINARY_SCAN_BYTES;
use super::path::{is_link_or_reparse, resolve_workspace_path};

/// Taille maximale d'un fichier pris en compte par `search_files`.
const SEARCH_MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// Nombre maximal de résultats retournés par défaut (borne haute).
const SEARCH_MAX_RESULTS_CAP: usize = 1000;
/// Longueur maximale de la ligne retournée par `search_files`.
const SEARCH_LINE_MAX_CHARS: usize = 500;
/// Dossiers ignorés lors d'une recherche récursive.
const SEARCH_IGNORED_DIRS: [&str; 3] = [".git", "node_modules", "target"];

/// Paramètres de [`search_files`].
pub struct SearchFilesParams<'a> {
    pub root: &'a Path,
    pub query: &'a str,
    pub path: Option<&'a str>,
    pub case_sensitive: Option<bool>,
    pub regex: bool,
    pub max_results: usize,
}

pub fn search_files(params: SearchFilesParams<'_>) -> Result<FsSearchResult, RucherError> {
    let SearchFilesParams {
        root,
        query,
        path,
        case_sensitive,
        regex,
        max_results,
    } = params;
    if query.is_empty() {
        return Err(RucherError::msg("requête de recherche vide"));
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
        .map_err(|err| RucherError::msg(format!("regex invalide: {err}")))?;

    let base = root
        .canonicalize()
        .map_err(|err| RucherError::msg(format!("workspace introuvable: {err}")))?;
    let start = resolve_workspace_path(root, path.unwrap_or(""))?;
    if let Ok(metadata) = std::fs::symlink_metadata(&start)
        && is_link_or_reparse(&metadata)
    {
        return Err(RucherError::msg("lien symbolique ou jonction refusé"));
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
        return Err(RucherError::msg("chemin de recherche introuvable"));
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
