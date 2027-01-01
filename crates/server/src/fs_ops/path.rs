//! Validation et normalisation des chemins du workspace : refus de toute
//! évasion (traversée, absolu, lien/jonction, noms réservés Windows).

use std::path::{Component, Path, PathBuf};

use rucher_protocol::RucherError;

/// Résout un chemin relatif dans le workspace en refusant toute évasion.
pub fn resolve_workspace_path(root: &Path, relative: &str) -> Result<PathBuf, RucherError> {
    let root_canonical = root
        .canonicalize()
        .map_err(|err| RucherError::msg(format!("workspace introuvable: {err}")))?;
    if relative.contains('\0') {
        return Err(RucherError::msg("chemin invalide"));
    }
    let clean = relative.trim().replace('\\', "/");
    // Refuse aussi les chemins à lecteur Windows (`C:...`) sur toutes les
    // plateformes pour un comportement identique et testable sous Unix.
    if clean.len() >= 2 && clean.as_bytes()[0].is_ascii_alphabetic() && clean.as_bytes()[1] == b':'
    {
        return Err(RucherError::msg("chemin absolu refusé"));
    }
    let candidate = if clean.is_empty() || clean == "." {
        root_canonical.clone()
    } else {
        let path = Path::new(&clean);
        if path.is_absolute() {
            return Err(RucherError::msg("chemin absolu refusé"));
        }
        if path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::Prefix(_) | Component::RootDir
            )
        }) {
            return Err(RucherError::msg("chemin hors workspace refusé"));
        }
        #[cfg(windows)]
        for component in path.components() {
            if let Component::Normal(part) = component {
                let part = part.to_string_lossy();
                if part.contains(':') || is_windows_reserved_name(&part) {
                    return Err(RucherError::msg("nom de chemin refusé"));
                }
            }
        }
        root_canonical.join(path)
    };
    // Vérifie l'ancêtre existant le plus proche (pour autoriser les fichiers à créer).
    let mut existing = candidate.clone();
    while !existing.exists() {
        let Some(parent) = existing.parent() else {
            return Err(RucherError::msg("chemin invalide"));
        };
        existing = parent.to_path_buf();
    }
    let existing_canonical = existing
        .canonicalize()
        .map_err(|err| RucherError::msg(format!("chemin invalide: {err}")))?;
    if !existing_canonical.starts_with(&root_canonical) {
        return Err(RucherError::msg("chemin hors workspace refusé"));
    }
    Ok(candidate)
}

/// Noms de périphériques réservés Windows (`CON`, `NUL`, `COM1`, …) : `foo.txt`
/// et `foo` sont refusés car Windows les résout vers le périphérique.
pub(super) fn is_windows_reserved_name(component: &str) -> bool {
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
pub(super) fn is_link_or_reparse(metadata: &std::fs::Metadata) -> bool {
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

/// Chemin relatif normalisé (séparateurs `/`) de `path` sous `root`.
pub(super) fn normalized_relative(root: &Path, path: &Path) -> Result<String, RucherError> {
    let base = root
        .canonicalize()
        .map_err(|err| RucherError::msg(format!("workspace introuvable: {err}")))?;
    let relative = path
        .strip_prefix(&base)
        .map_err(|_| RucherError::msg("chemin hors workspace refusé"))?;
    Ok(relative.to_string_lossy().replace('\\', "/"))
}

/// Refuse si `path` ou l'un de ses ancêtres existants (jusqu'à la racine du
/// workspace incluse) est un lien symbolique ou une jonction.
pub(super) fn ensure_no_link_components(
    root_canonical: &Path,
    path: &Path,
) -> Result<(), RucherError> {
    let mut current = path.to_path_buf();
    loop {
        if let Ok(metadata) = std::fs::symlink_metadata(&current)
            && is_link_or_reparse(&metadata)
        {
            return Err(RucherError::msg("lien symbolique ou jonction refusé"));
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
pub(super) fn is_workspace_root_relative(relative: &str) -> bool {
    let clean = relative.trim().replace('\\', "/");
    clean.is_empty() || clean == "."
}
