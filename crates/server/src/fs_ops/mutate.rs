//! Mutations du workspace : création de dossiers, rename/move/delete.

use std::path::Path;

use rucher_protocol::RucherError;

use super::path::{
    ensure_no_link_components, is_workspace_root_relative, normalized_relative,
    resolve_workspace_path,
};

pub fn create_dir(root: &Path, relative: &str) -> Result<String, RucherError> {
    let path = resolve_workspace_path(root, relative)?;
    let root_canonical = root
        .canonicalize()
        .map_err(|err| RucherError::msg(format!("workspace introuvable: {err}")))?;
    ensure_no_link_components(&root_canonical, &path)?;
    if std::fs::symlink_metadata(&path).is_ok() {
        return Err(RucherError::msg("le chemin existe déjà"));
    }
    std::fs::create_dir_all(&path)?;
    normalized_relative(root, &path)
}

fn rename_or_move(root: &Path, from: &str, to: &str) -> Result<(String, String), RucherError> {
    if is_workspace_root_relative(from) || is_workspace_root_relative(to) {
        return Err(RucherError::msg("chemin racine refusé"));
    }
    let from_path = resolve_workspace_path(root, from)?;
    let to_path = resolve_workspace_path(root, to)?;
    let root_canonical = root
        .canonicalize()
        .map_err(|err| RucherError::msg(format!("workspace introuvable: {err}")))?;
    ensure_no_link_components(&root_canonical, &from_path)?;
    ensure_no_link_components(&root_canonical, &to_path)?;
    if std::fs::symlink_metadata(&from_path).is_err() {
        return Err(RucherError::msg("source introuvable"));
    }
    if std::fs::symlink_metadata(&to_path).is_ok() {
        return Err(RucherError::msg("la destination existe déjà"));
    }
    if to_path == from_path || to_path.starts_with(&from_path) {
        return Err(RucherError::msg("déplacement dans soi-même refusé"));
    }
    let parent = to_path
        .parent()
        .ok_or_else(|| RucherError::msg("chemin invalide"))?;
    std::fs::create_dir_all(parent)?;
    std::fs::rename(&from_path, &to_path)?;
    Ok((
        normalized_relative(root, &from_path)?,
        normalized_relative(root, &to_path)?,
    ))
}

pub fn rename_entry(root: &Path, from: &str, to: &str) -> Result<(String, String), RucherError> {
    rename_or_move(root, from, to)
}

pub fn move_entry(root: &Path, from: &str, to: &str) -> Result<(String, String), RucherError> {
    rename_or_move(root, from, to)
}

pub fn delete_entry(root: &Path, relative: &str, recursive: bool) -> Result<String, RucherError> {
    if is_workspace_root_relative(relative) {
        return Err(RucherError::msg(
            "suppression de la racine du workspace refusée",
        ));
    }
    let path = resolve_workspace_path(root, relative)?;
    let root_canonical = root
        .canonicalize()
        .map_err(|err| RucherError::msg(format!("workspace introuvable: {err}")))?;
    if path == root_canonical {
        return Err(RucherError::msg(
            "suppression de la racine du workspace refusée",
        ));
    }
    ensure_no_link_components(&root_canonical, &path)?;
    let metadata =
        std::fs::symlink_metadata(&path).map_err(|_| RucherError::msg("chemin introuvable"))?;
    if metadata.is_dir() {
        if !recursive {
            return Err(RucherError::msg(
                "suppression d'un répertoire : `recursive` requis",
            ));
        }
        std::fs::remove_dir_all(&path)?;
    } else {
        std::fs::remove_file(&path)?;
    }
    normalized_relative(root, &path)
}
