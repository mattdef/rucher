//! Rendu Markdown incrémental du transcript avec coloration syntaxique des
//! blocs de code (`pulldown-cmark` + `syntect`).

mod highlight;
mod incremental;
mod links;
mod render;

pub use incremental::IncrementalMarkdown;
pub use render::{render_markdown, render_markdown_document};

#[cfg(test)]
mod tests;

use ratatui::text::Line;

/// Référence de fichier détectée dans le texte rendu (lien Markdown, code
/// inline ou chemin nu) : chemin normalisé en `/`, ligne éventuelle extraite
/// d'un suffixe `:12`, `:12:4`, `#L12` ou `#L12-L20`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileLinkTarget {
    pub path: String,
    pub line: Option<u32>,
}

/// Zone cliquable d'une référence de fichier dans les lignes rendues :
/// index de ligne logique et colonnes d'affichage début/fin (exclusif),
/// tabulation comptée pour 4 colonnes comme dans `transcript.rs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileLinkSpan {
    pub line: usize,
    pub start: u16,
    pub end: u16,
    pub target: FileLinkTarget,
}

/// Résultat d'un rendu Markdown : lignes stylées et zones de fichiers cliquables.
#[derive(Debug, Clone, Default)]
pub struct MarkdownRender {
    pub lines: Vec<Line<'static>>,
    pub file_links: Vec<FileLinkSpan>,
}
