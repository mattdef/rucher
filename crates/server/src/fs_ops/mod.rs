//! Opérations fichiers du workspace : validation de chemins, lecture/
//! écriture bornées, mutations (mkdir/rename/move/delete) et recherche.

mod file_ops;
mod mutate;
mod path;
mod search;

#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub use file_ops::{hash_bytes, list_entries, read_file, write_file};
pub use mutate::{create_dir, delete_entry, move_entry, rename_entry};
#[allow(unused_imports)]
pub use path::resolve_workspace_path;
pub use search::{SearchFilesParams, search_files};

/// Taille maximale scannée pour détecter un contenu binaire.
pub(super) const BINARY_SCAN_BYTES: usize = 8192;
/// Taille des blocs lus/écrits en streaming.
pub(super) const IO_BUFFER_BYTES: usize = 64 * 1024;
