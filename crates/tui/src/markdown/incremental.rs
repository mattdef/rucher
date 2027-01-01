use ratatui::text::Line;

use super::highlight::line_plain_text;
use super::render::render_markdown_document;
use super::{FileLinkSpan, MarkdownRender};
use crate::theme::Theme;

fn fence_delimiter(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None;
    }
    let ch = trimmed.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let count = trimmed
        .chars()
        .take_while(|candidate| *candidate == ch)
        .count();
    (count >= 3).then_some((ch, count))
}

fn is_link_reference_line(line: &str) -> bool {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return false;
    }
    trimmed.starts_with('[') && trimmed.contains("]:")
}

fn is_list_marker_line(trimmed: &str) -> bool {
    if matches!(trimmed, l if l.starts_with("- ") || l.starts_with("* ") || l.starts_with("+ ")) {
        return true;
    }
    let digits: usize = trimmed.chars().take_while(char::is_ascii_digit).count();
    digits > 0
        && matches!(trimmed[digits..].chars().next(), Some('.' | ')'))
        && trimmed[digits + 1..].starts_with(' ')
}

/// Préfixe stable d'un document déjà rendu : `(position source, nombre de
/// lignes rendues)` du dernier bloc complet suivi d'une ligne vide, lorsque
/// ce qui suit est un paragraphe simple. Le rendu autonome de ce préfixe est
/// alors exactement le début du rendu complet, et le reste peut être
/// re-rendu seul. `None` si aucun préfixe ne peut être garanti stable.
fn compute_stable_prefix(source: &str, render: &MarkdownRender) -> Option<(usize, usize)> {
    if source.contains('\r') {
        return None;
    }
    // Lignes source avec leurs offsets octet.
    let mut lines: Vec<(usize, &str)> = Vec::new();
    let mut offset = 0usize;
    for line in source.split('\n') {
        lines.push((offset, line));
        offset += line.len() + 1;
    }
    // État « dans un bloc de code » au début de chaque ligne.
    let mut in_fence: Vec<bool> = Vec::with_capacity(lines.len());
    let mut fence: Option<(char, usize)> = None;
    for (_, line) in &lines {
        in_fence.push(fence.is_some());
        match fence {
            None => {
                if let Some(opening) = fence_delimiter(line) {
                    fence = Some(opening);
                }
            }
            Some((ch, len)) => {
                let trimmed = line.trim_start_matches(' ');
                let run = trimmed
                    .chars()
                    .take_while(|candidate| *candidate == ch)
                    .count();
                if line.len() - trimmed.len() <= 3 && run >= len && trimmed[run..].trim().is_empty()
                {
                    fence = None;
                }
            }
        }
    }
    // Candidats : début de la première ligne non vide après une ligne vide
    // hors bloc de code (une seule position par série de lignes vides).
    let mut candidates: Vec<usize> = Vec::new();
    for index in 0..lines.len() {
        if !lines[index].1.trim().is_empty() || in_fence[index] {
            continue;
        }
        if lines[..index]
            .iter()
            .all(|(_, line)| line.trim().is_empty())
        {
            continue;
        }
        let Some(next) =
            (index + 1..lines.len()).find(|candidate| !lines[*candidate].1.trim().is_empty())
        else {
            continue;
        };
        if in_fence[next] {
            continue;
        }
        let next_line = lines[next].1;
        if next_line.starts_with('\t') || next_line.starts_with("    ") {
            continue;
        }
        let pos = lines[next].0;
        if !candidates.contains(&pos) {
            candidates.push(pos);
        }
    }
    for pos in candidates.into_iter().rev() {
        if let Some(stable) = stable_prefix_at(source, render, &lines, pos) {
            return Some(stable);
        }
    }
    None
}

fn stable_prefix_at(
    source: &str,
    render: &MarkdownRender,
    lines: &[(usize, &str)],
    pos: usize,
) -> Option<(usize, usize)> {
    let segment = &source[pos..];
    let segment_lines: Vec<&str> = segment.lines().collect();
    if segment_lines.is_empty() || segment_lines.iter().any(|line| line.trim().is_empty()) {
        return None;
    }
    // Le segment doit former un paragraphe simple : aucune ligne ne démarre
    // un autre type de bloc, aucun retour forcé, aucune définition de lien.
    for (index, line) in segment_lines.iter().enumerate() {
        if line.starts_with('\t') || line.starts_with("    ") {
            return None;
        }
        if line.ends_with('\\') || line.ends_with("  ") {
            return None;
        }
        let trimmed = line.trim_start_matches(' ');
        if trimmed.len() != line.len() && line.len() - trimmed.len() > 3 {
            return None;
        }
        if fence_delimiter(line).is_some()
            || trimmed.starts_with('#')
            || trimmed.starts_with('>')
            || trimmed.starts_with('<')
            || trimmed.starts_with('|')
            || is_list_marker_line(trimmed)
            || is_link_reference_line(line)
        {
            return None;
        }
        // Ligne de soulignement (setext) ou de séparation thématique.
        if !trimmed.is_empty()
            && trimmed
                .chars()
                .all(|ch| matches!(ch, '-' | '*' | '_' | '=' | ' '))
            && trimmed
                .chars()
                .any(|ch| matches!(ch, '-' | '*' | '_' | '='))
        {
            return None;
        }
        // Délimiteur de tableau sur la deuxième ligne du segment.
        if index == 1
            && trimmed.contains('-')
            && trimmed
                .chars()
                .all(|ch| matches!(ch, '-' | '|' | ':' | ' '))
        {
            return None;
        }
    }
    // Aucune définition de référence de lien dans le préfixe : le segment
    // pourrait l'utiliser, et son rendu autonome ne la connaîtrait pas.
    if lines
        .iter()
        .take_while(|(start, _)| *start < pos)
        .any(|(_, line)| is_link_reference_line(line))
    {
        return None;
    }
    // Dans le rendu complet, le paragraphe du segment forme exactement une
    // ligne après la ligne vide de séparation (la dernière ligne vide).
    let separator = render.lines.iter().rposition(|line| line.width() == 0)?;
    if separator == 0 || render.lines.len() - separator != 2 {
        return None;
    }
    if render.lines[separator - 1].width() == 0 {
        return None;
    }
    Some((pos, separator))
}

/// Rendu Markdown incrémental pour le streaming : conserve le rendu
/// précédent et ne re-parse que la queue du document après le dernier
/// préfixe stable (voir [`compute_stable_prefix`]). Tout changement avant
/// ce préfixe (édition au milieu du message, autre thème) retombe sur un
/// rendu complet ; le résultat est toujours identique à
/// [`render_markdown_document`] sur le texte complet.
#[derive(Debug, Clone, Default)]
pub struct IncrementalMarkdown {
    source: String,
    theme_key: u64,
    render: MarkdownRender,
    stable_source_len: usize,
    stable_line_count: usize,
    /// Nombre de rendus complets effectués (diagnostic/tests).
    pub full_rerenders: usize,
    /// Nombre de rendus incrémentaux (queue seule) effectués.
    pub incremental_rerenders: usize,
}

impl IncrementalMarkdown {
    pub fn new() -> Self {
        Self::default()
    }

    /// Dernier rendu calculé.
    pub fn current(&self) -> &MarkdownRender {
        &self.render
    }

    pub fn render(&mut self, source: &str, theme: &Theme) -> &MarkdownRender {
        let theme_key = crate::state::theme_fingerprint(theme);
        if theme_key == self.theme_key && source == self.source {
            return &self.render;
        }
        if theme_key == self.theme_key
            && self.stable_source_len > 0
            && self.stable_source_len <= source.len()
            && source.is_char_boundary(self.stable_source_len)
            && self.source.len() >= self.stable_source_len
            && source[..self.stable_source_len] == self.source[..self.stable_source_len]
            && let Some(render) = self.render_tail(source, theme)
        {
            self.source = source.to_owned();
            self.render = render;
            self.incremental_rerenders += 1;
            if let Some((pos, count)) = compute_stable_prefix(&self.source, &self.render) {
                self.stable_source_len = pos;
                self.stable_line_count = count;
            }
            return &self.render;
        }
        self.render = render_markdown_document(source, theme);
        self.source = source.to_owned();
        self.theme_key = theme_key;
        self.full_rerenders += 1;
        match compute_stable_prefix(&self.source, &self.render) {
            Some((pos, count)) => {
                self.stable_source_len = pos;
                self.stable_line_count = count;
            }
            None => {
                self.stable_source_len = 0;
                self.stable_line_count = 0;
            }
        }
        &self.render
    }

    /// Re-rend uniquement `source[préfixe stable..]`, préfixée d'un
    /// paragraphe factice pour reproduire la ligne vide de séparation que
    /// le rendu complet insère entre le préfixe et la queue.
    fn render_tail(&self, source: &str, theme: &Theme) -> Option<MarkdownRender> {
        let stable_pos = self.stable_source_len;
        let stable_lines = self.stable_line_count;
        if stable_lines > self.render.lines.len() {
            return None;
        }
        let tail = &source[stable_pos..];
        if tail.is_empty() {
            return Some(MarkdownRender {
                lines: self.render.lines[..stable_lines].to_vec(),
                file_links: self
                    .render
                    .file_links
                    .iter()
                    .filter(|link| link.line < stable_lines)
                    .cloned()
                    .collect(),
            });
        }
        let tail_render = render_markdown_document(&format!("x\n\n{tail}"), theme);
        if tail_render.lines.first().map(line_plain_text) != Some("x".to_owned()) {
            return None;
        }
        if let Some(second) = tail_render.lines.get(1)
            && second.width() != 0
        {
            return None;
        }
        let mut lines: Vec<Line<'static>> = self.render.lines[..stable_lines].to_vec();
        lines.extend(tail_render.lines.iter().skip(1).cloned());
        let mut file_links: Vec<FileLinkSpan> = self
            .render
            .file_links
            .iter()
            .filter(|link| link.line < stable_lines)
            .cloned()
            .collect();
        for link in &tail_render.file_links {
            if link.line == 0 {
                return None;
            }
            file_links.push(FileLinkSpan {
                line: stable_lines + link.line - 1,
                ..link.clone()
            });
        }
        Some(MarkdownRender { lines, file_links })
    }
}
