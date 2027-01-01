use std::path::Path;

use rucher_protocol::{FsSearchResult, RucherError};

use super::path::is_windows_reserved_name;
use super::{
    SearchFilesParams, create_dir, delete_entry, hash_bytes, list_entries, move_entry, read_file,
    rename_entry, resolve_workspace_path, search_files, write_file,
};
use tempfile::TempDir;

fn search_files_for_test(
    root: &Path,
    query: &str,
    path: Option<&str>,
    case_sensitive: Option<bool>,
    regex: bool,
    max_results: usize,
) -> Result<FsSearchResult, RucherError> {
    search_files(SearchFilesParams {
        root,
        query,
        path,
        case_sensitive,
        regex,
        max_results,
    })
}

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
    let result = search_files_for_test(dir.path(), "bonjour", None, None, false, 100).unwrap();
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
    let sensitive = search_files_for_test(dir.path(), "Bonjour", None, None, false, 100).unwrap();
    assert_eq!(sensitive.matches.len(), 1);
    assert_eq!(sensitive.matches[0].path, "a.txt");

    // Explicite insensible / sensible.
    let insensitive =
        search_files_for_test(dir.path(), "BONJOUR", None, Some(false), false, 100).unwrap();
    assert_eq!(insensitive.matches.len(), 3);
    let explicit =
        search_files_for_test(dir.path(), "bonjour", None, Some(true), false, 100).unwrap();
    assert_eq!(explicit.matches.len(), 1);
    assert_eq!(explicit.matches[0].line_number, 2);

    // Regex insensible : « Bonjour le… » (a.txt:1) et « bonjour aussi » (a.txt:2).
    let regex_result =
        search_files_for_test(dir.path(), "^b.njour\\s", None, Some(false), true, 100).unwrap();
    assert_eq!(regex_result.matches.len(), 2);
    // Regex invalide → erreur explicite (mode regex seulement).
    assert!(search_files_for_test(dir.path(), "(", None, None, true, 100).is_err());
    // Même requête en littéral : parenthèse échappée, aucun match, pas d'erreur.
    let literal = search_files_for_test(dir.path(), "(", None, None, false, 100).unwrap();
    assert!(literal.matches.is_empty());
    // Requête vide → erreur.
    assert!(search_files_for_test(dir.path(), "", None, None, false, 100).is_err());
    // Recherche bornée à un sous-chemin.
    let scoped =
        search_files_for_test(dir.path(), "bonjour", Some("sub"), None, false, 100).unwrap();
    assert_eq!(scoped.matches.len(), 1);
    assert_eq!(scoped.matches[0].path, "sub/b.txt");
    // Traversée refusée.
    assert!(search_files_for_test(dir.path(), "bonjour", Some("../"), None, false, 100).is_err());
}

#[test]
fn search_truncates_results_lines_and_skips_large_files() {
    let dir = TempDir::new().unwrap();
    let mut many = String::new();
    for _ in 0..5 {
        many.push_str("foo ligne\n");
    }
    std::fs::write(dir.path().join("many.txt"), many).unwrap();
    let result = search_files_for_test(dir.path(), "foo", None, None, false, 2).unwrap();
    assert_eq!(result.matches.len(), 2);
    assert!(result.truncated);

    // Ligne longue tronquée à 500 caractères, trim_end appliqué.
    let long_line = format!("foo {}   ", "x".repeat(600));
    std::fs::write(dir.path().join("long.txt"), format!("{long_line}\n")).unwrap();
    let result =
        search_files_for_test(dir.path(), "foo", Some("long.txt"), None, false, 100).unwrap();
    assert_eq!(result.matches.len(), 1);
    assert_eq!(result.matches[0].line.chars().count(), 500);
    assert!(result.matches[0].line.starts_with("foo "));
    assert!(!result.truncated);

    // Fichier > 2 Mo ignoré (non scanné).
    let big = format!("foo\n{}", "y".repeat(2 * 1024 * 1024));
    std::fs::write(dir.path().join("big.txt"), big).unwrap();
    let result =
        search_files_for_test(dir.path(), "foo", Some("big.txt"), None, false, 100).unwrap();
    assert!(result.matches.is_empty());
    assert_eq!(result.files_scanned, 0);

    // max_results borné : 0 → 1 résultat, énorme → borné à 1000 sans effet ici.
    let one = search_files_for_test(dir.path(), "foo", Some("many.txt"), None, false, 0).unwrap();
    assert_eq!(one.matches.len(), 1);
    assert!(one.truncated);
}
