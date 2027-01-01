//! Virtualisation et wrapping pur des lignes du transcript.

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

use crate::markdown::{FileLinkSpan, FileLinkTarget};

fn char_width(ch: char) -> usize {
    if ch == '\t' {
        4
    } else {
        UnicodeWidthChar::width(ch).unwrap_or(0)
    }
}

fn push_expanded(out: &mut Vec<(char, Style)>, ch: char, style: Style) {
    if ch == '\t' {
        for _ in 0..4 {
            out.push((' ', style));
        }
    } else {
        out.push((ch, style));
    }
}

fn coalesce(chars: &[(char, Style)]) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    for &(ch, style) in chars {
        if let Some(last) = spans.last_mut()
            && last.style == style
        {
            last.content.to_mut().push(ch);
            continue;
        }
        let mut s = String::new();
        s.push(ch);
        spans.push(Span::styled(s, style));
    }
    spans
}

/// Calcule les segments `(début, fin)` de caractères couverts par chaque ligne visuelle.
///
/// Coupe de préférence sur les espaces (jamais au milieu d'un mot sauf mot plus long
/// que la largeur), ignore les espaces en fin de ligne et réserve `cont_indent`
/// colonnes d'indentation aux lignes de continuation.
pub fn wrap_ranges(
    widths: &[usize],
    is_space: &[bool],
    width: usize,
    cont_indent: usize,
) -> Vec<(usize, usize)> {
    let n = widths.len();
    if n == 0 {
        return vec![(0, 0)];
    }
    let width = width.max(1);
    let mut rows = Vec::new();
    let mut start = 0usize;
    let mut first_row = true;
    while start < n {
        if !first_row {
            while start < n && is_space[start] {
                start += 1;
            }
            if start >= n {
                break;
            }
        }
        let avail = if first_row {
            width
        } else {
            width.saturating_sub(cont_indent).max(1)
        };
        let mut cur = 0usize;
        let mut last_break: Option<(usize, usize)> = None;
        let mut in_space = false;
        let mut run_start = start;
        let mut j = start;
        let mut chosen: Option<(usize, usize)> = None;
        while j < n {
            let space = is_space[j];
            if space {
                if !in_space {
                    in_space = true;
                    run_start = j;
                }
            } else if in_space {
                last_break = Some((run_start, j));
                in_space = false;
            }
            cur += widths[j];
            if !space && cur > avail {
                if let Some((bs, be)) = last_break
                    && bs > start
                    && be < n
                {
                    chosen = Some((bs, be));
                } else {
                    let end = if j == start { j + 1 } else { j };
                    chosen = Some((end, end));
                }
                break;
            }
            j += 1;
        }
        match chosen {
            Some((line_end, next_start)) => {
                rows.push((start, line_end));
                start = next_start.min(n);
            }
            None => {
                rows.push((start, n));
                start = n;
            }
        }
        first_row = false;
    }
    if rows.is_empty() {
        rows.push((0, 0));
    }
    rows
}

/// Plage cliquable d'une référence de fichier sur une ligne visuelle
/// (colonnes `[start, end)` dans la ligne affichée).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowFileLink {
    pub start: u16,
    pub end: u16,
    pub target: FileLinkTarget,
}

/// Ligne visuelle produite par [`virtualize_rows_with_links`], avec les métadonnées
/// nécessaires à la sélection et à la copie de texte.
#[derive(Debug, Clone)]
pub struct VirtualRow {
    pub line: Line<'static>,
    /// Largeur en colonnes du décor de continuation (filet latéral / indentation).
    pub prefix_cols: u16,
    /// Texte à réinsérer avant cette ligne lors d'une copie multi-ligne :
    /// `"\n"` entre lignes logiques, espace(s) supprimé(s) à un retour à la ligne.
    pub separator_before: String,
    /// Références de fichiers couvrant cette ligne visuelle (vide par défaut).
    pub file_links: Vec<RowFileLink>,
}

fn line_separator(rows_empty: bool) -> String {
    if rows_empty {
        String::new()
    } else {
        "\n".to_owned()
    }
}

/// Découpe les lignes stylées en lignes visuelles de largeur `width` maximum,
/// en propageant les [`FileLinkSpan`] du transcript sur les lignes visuelles :
/// une plage wrappée est découpée par ligne visuelle et décalée de
/// l'indentation de continuation (`cont_hang`).
///
/// Préserve les styles, remplace les tabulations par 4 espaces et conserve une
/// indentation (ou un filet latéral `│`/`▎`) sur les lignes de continuation.
pub fn virtualize_rows_with_links(
    lines: &[Line<'static>],
    links: &[FileLinkSpan],
    width: usize,
) -> Vec<VirtualRow> {
    let width = width.max(1);
    let mut links_by_line: Vec<Vec<&FileLinkSpan>> = vec![Vec::new(); lines.len()];
    for link in links {
        if let Some(bucket) = links_by_line.get_mut(link.line) {
            bucket.push(link);
        }
    }
    let mut rows: Vec<VirtualRow> = Vec::with_capacity(lines.len());
    for (line_index, line) in lines.iter().enumerate() {
        materialize_line(
            line,
            &links_by_line[line_index],
            width,
            rows.is_empty(),
            &mut rows,
        );
    }
    rows
}

/// Hauteur visuelle (nombre de lignes wrappées) d'une ligne logique, sans la
/// matérialiser : utilisé par le fenêtrage pour les lignes hors écran.
pub fn wrapped_line_height(line: &Line<'static>, width: usize) -> usize {
    let width = width.max(1);
    let mut total = 0usize;
    let mut has_tab = false;
    for span in &line.spans {
        if span.content.contains('\t') {
            has_tab = true;
        }
        for ch in span.content.chars() {
            total += char_width(ch);
        }
    }
    if total <= width && !has_tab {
        return 1;
    }
    let mut chars: Vec<(char, Style)> = Vec::new();
    for span in &line.spans {
        for ch in span.content.chars() {
            push_expanded(&mut chars, ch, span.style);
        }
    }
    if chars.is_empty() {
        return 1;
    }
    let widths: Vec<usize> = chars.iter().map(|(ch, _)| char_width(*ch)).collect();
    let is_space: Vec<bool> = chars.iter().map(|(ch, _)| *ch == ' ').collect();
    let lead_spaces = chars
        .iter()
        .take_while(|(ch, _)| *ch == ' ')
        .count()
        .min(10);
    let cont_indent = continuation_indent(&chars, lead_spaces);
    wrap_ranges(&widths, &is_space, width, cont_indent).len()
}

/// Indentation des lignes de continuation d'une ligne logique (même calcul
/// que la matérialisation : filet latéral répété ou indentation alignée).
fn continuation_indent(chars: &[(char, Style)], lead_spaces: usize) -> usize {
    let mut cont_hang: Vec<(char, Style)> = Vec::new();
    let rail_style = chars
        .get(lead_spaces)
        .map(|(_, style)| *style)
        .unwrap_or_default();
    if matches!(chars.get(lead_spaces), Some(('│' | '▎' | '|', _)))
        && chars.get(lead_spaces + 1).is_some_and(|(ch, _)| *ch == ' ')
    {
        for _ in 0..lead_spaces {
            cont_hang.push((' ', rail_style));
        }
        let rail_ch = chars[lead_spaces].0;
        cont_hang.push((rail_ch, rail_style));
        cont_hang.push((' ', rail_style));
    } else {
        let bullet_extra = if matches!(chars.get(lead_spaces), Some(('•' | '-' | '*', _)))
            && chars.get(lead_spaces + 1).is_some_and(|(ch, _)| *ch == ' ')
        {
            2
        } else {
            0
        };
        let indent = (lead_spaces + bullet_extra).min(12);
        cont_hang.extend(std::iter::repeat_n((' ', Style::default()), indent));
    }
    cont_hang.iter().map(|(ch, _)| char_width(*ch)).sum()
}

/// Hauteur visuelle totale d'un jeu de lignes logiques, sans matérialiser
/// aucune ligne visuelle.
pub fn virtual_height(lines: &[Line<'static>], width: usize) -> usize {
    lines
        .iter()
        .map(|line| wrapped_line_height(line, width))
        .sum()
}

/// Ne matérialise que la fenêtre `[skip, skip+take)` des lignes visuelles :
/// les lignes logiques entièrement avant la fenêtre ne sont que mesurées,
/// celles après la fenêtre ne sont pas traitées. `first_overall` indique que
/// la première ligne passée est aussi la première du document (séparateur
/// de copie de la première ligne visuelle).
pub fn virtualize_rows_window(
    lines: &[Line<'static>],
    links: &[FileLinkSpan],
    width: usize,
    skip: usize,
    take: usize,
    first_overall: bool,
) -> Vec<VirtualRow> {
    let width = width.max(1);
    if take == 0 || lines.is_empty() {
        return Vec::new();
    }
    let mut links_by_line: Vec<Vec<&FileLinkSpan>> = vec![Vec::new(); lines.len()];
    for link in links {
        if let Some(bucket) = links_by_line.get_mut(link.line) {
            bucket.push(link);
        }
    }
    let mut rows: Vec<VirtualRow> = Vec::with_capacity(take.min(1024));
    let mut seen_visual = 0usize;
    for (line_index, line) in lines.iter().enumerate() {
        if rows.len() >= take {
            break;
        }
        let height = wrapped_line_height(line, width);
        let line_start = seen_visual;
        seen_visual += height;
        if seen_visual <= skip {
            continue;
        }
        let mut materialized: Vec<VirtualRow> = Vec::new();
        materialize_line(
            line,
            &links_by_line[line_index],
            width,
            first_overall && line_index == 0,
            &mut materialized,
        );
        let local_skip = skip.saturating_sub(line_start);
        for row in materialized
            .into_iter()
            .skip(local_skip)
            .take(take - rows.len())
        {
            rows.push(row);
        }
    }
    rows
}

fn materialize_line(
    line: &Line<'static>,
    line_links: &[&FileLinkSpan],
    width: usize,
    first_overall: bool,
    out: &mut Vec<VirtualRow>,
) {
    let width = width.max(1);
    let rows = out;
    let mut chars: Vec<(char, Style)> = Vec::new();
    for span in &line.spans {
        for ch in span.content.chars() {
            push_expanded(&mut chars, ch, span.style);
        }
    }
    let widths: Vec<usize> = chars.iter().map(|(ch, _)| char_width(*ch)).collect();
    let total: usize = widths.iter().sum();
    if total <= width && !line.spans.iter().any(|s| s.content.contains('\t')) {
        let file_links = line_links
            .iter()
            .filter_map(|link| {
                let start = usize::from(link.start).min(width);
                let end = usize::from(link.end).min(width);
                (end > start).then_some(RowFileLink {
                    start: start.min(usize::from(u16::MAX)) as u16,
                    end: end.min(usize::from(u16::MAX)) as u16,
                    target: link.target.clone(),
                })
            })
            .collect();
        rows.push(VirtualRow {
            line: line.clone(),
            prefix_cols: 0,
            separator_before: line_separator(first_overall && rows.is_empty()),
            file_links,
        });
        return;
    }
    if chars.is_empty() {
        rows.push(VirtualRow {
            line: Line::default(),
            prefix_cols: 0,
            separator_before: line_separator(first_overall && rows.is_empty()),
            file_links: Vec::new(),
        });
        return;
    }

    let is_space: Vec<bool> = chars.iter().map(|(ch, _)| *ch == ' ').collect();
    let lead_spaces = chars
        .iter()
        .take_while(|(ch, _)| *ch == ' ')
        .count()
        .min(10);
    let mut cont_hang: Vec<(char, Style)> = Vec::new();
    let rail_style = chars
        .get(lead_spaces)
        .map(|(_, style)| *style)
        .unwrap_or_default();
    if matches!(chars.get(lead_spaces), Some(('│' | '▎' | '|', _)))
        && chars.get(lead_spaces + 1).is_some_and(|(ch, _)| *ch == ' ')
    {
        // Filet latéral répété sur chaque ligne de continuation.
        for _ in 0..lead_spaces {
            cont_hang.push((' ', rail_style));
        }
        let rail_ch = chars[lead_spaces].0;
        cont_hang.push((rail_ch, rail_style));
        cont_hang.push((' ', rail_style));
    } else {
        let bullet_extra = if matches!(chars.get(lead_spaces), Some(('•' | '-' | '*', _)))
            && chars.get(lead_spaces + 1).is_some_and(|(ch, _)| *ch == ' ')
        {
            2
        } else {
            0
        };
        let indent = (lead_spaces + bullet_extra).min(12);
        cont_hang.extend(std::iter::repeat_n((' ', Style::default()), indent));
    }

    let cont_indent: usize = cont_hang.iter().map(|(ch, _)| char_width(*ch)).sum();
    // Colonne de début de chaque caractère dans la ligne logique (les
    // tabulations y sont déjà expansées en 4 espaces).
    let mut col_starts: Vec<usize> = Vec::with_capacity(widths.len() + 1);
    let mut acc = 0usize;
    for w in &widths {
        col_starts.push(acc);
        acc += *w;
    }
    col_starts.push(acc);
    let mut previous_end: Option<usize> = None;
    for (index, (start, end)) in wrap_ranges(&widths, &is_space, width, cont_indent)
        .into_iter()
        .enumerate()
    {
        let mut row_chars = Vec::new();
        if index > 0 {
            row_chars.extend_from_slice(&cont_hang);
        }
        row_chars.extend_from_slice(&chars[start..end]);
        let separator_before = if index == 0 {
            line_separator(first_overall && rows.is_empty())
        } else {
            let gap_start = previous_end.unwrap_or(start).min(start);
            chars[gap_start..start].iter().map(|(ch, _)| *ch).collect()
        };
        previous_end = Some(end);
        let hang = if index > 0 { cont_indent } else { 0 };
        let seg_start_col = col_starts[start];
        let seg_end_col = col_starts[end];
        let file_links = line_links
            .iter()
            .filter_map(|link| {
                let overlap_start = usize::from(link.start).max(seg_start_col);
                let overlap_end = usize::from(link.end).min(seg_end_col);
                if overlap_end <= overlap_start {
                    return None;
                }
                let visual_start = (overlap_start - seg_start_col + hang).min(width);
                let visual_end = (overlap_end - seg_start_col + hang).min(width);
                (visual_end > visual_start).then_some(RowFileLink {
                    start: visual_start.min(usize::from(u16::MAX)) as u16,
                    end: visual_end.min(usize::from(u16::MAX)) as u16,
                    target: link.target.clone(),
                })
            })
            .collect();
        rows.push(VirtualRow {
            line: Line::from(coalesce(&row_chars)),
            prefix_cols: if index > 0 {
                cont_indent.min(usize::from(u16::MAX)) as u16
            } else {
                0
            },
            separator_before,
            file_links,
        });
    }
}

/// Découpe les lignes stylées en lignes visuelles de largeur `width` maximum.
///
/// Préserve les styles, remplace les tabulations par 4 espaces et conserve une
/// indentation (ou un filet latéral `│`/`▎`) sur les lignes de continuation.
#[cfg(test)]
pub fn virtualize(lines: &[Line<'static>], width: usize) -> Vec<Line<'static>> {
    virtualize_rows_with_links(lines, &[], width)
        .into_iter()
        .map(|row| row.line)
        .collect()
}

/// Retourne uniquement les lignes visibles (virtualisation réelle).
#[cfg(test)]
pub fn window(rows: &[Line<'static>], scroll: usize, height: usize) -> Vec<Line<'static>> {
    rows.iter().skip(scroll).take(height).cloned().collect()
}

/// Décalage maximal pour `height` lignes visibles.
pub fn max_scroll(rows: usize, height: usize) -> u16 {
    rows.saturating_sub(height).min(u16::MAX as usize) as u16
}

/// Largeur d'affichage des caractères `chars[start..end]` (tabulations sur 4 colonnes).
pub fn width_between(chars: &[char], start: usize, end: usize) -> usize {
    chars
        .get(start..end)
        .unwrap_or(&[])
        .iter()
        .map(|ch| char_width(*ch))
        .sum()
}

/// Remplace une tabulation par 4 espaces pour l'affichage.
pub fn display_char(ch: char) -> String {
    if ch == '\t' {
        "    ".to_owned()
    } else {
        ch.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Color;
    use unicode_width::UnicodeWidthStr;

    #[test]
    fn wraps_wide_lines_and_windows_without_rendering_everything() {
        let lines = vec![Line::from("x".repeat(30))];
        let rows = virtualize(&lines, 10);
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|line| line.width() <= 10));
    }

    #[test]
    fn wraps_on_word_boundaries_not_mid_word() {
        let text = "Tu as prévu quelque chose pour Noël ?";
        let rows = virtualize(&[Line::from(text)], 18);
        let joined: Vec<String> = rows.iter().map(|l| l.to_string()).collect();
        assert!(joined.iter().all(|line| line.width() <= 18), "{joined:?}");
        assert!(!joined.iter().any(|line| line.trim_end().ends_with("prév")));
        assert_eq!(joined.join(" "), text);
    }

    #[test]
    fn preserves_rail_and_styles_on_wrapped_lines() {
        let line = Line::from(vec![
            Span::styled("│ ", Style::default().fg(Color::Cyan)),
            Span::raw("un message utilisateur assez long pour dépasser la largeur"),
        ]);
        let rows = virtualize(&[line], 24);
        assert!(rows.len() > 1);
        for row in &rows {
            assert!(row.to_string().starts_with("│ "), "{row:?}");
            assert!(row.width() <= 24);
        }
    }

    #[test]
    fn two_thousand_lines_are_windowed_to_viewport_height() {
        let lines: Vec<Line<'static>> = (0..2000)
            .map(|index| Line::from(format!("ligne {index} {}", "contenu ".repeat(4))))
            .collect();
        let rows = virtualize(&lines, 80);
        assert!(rows.len() >= 2000);
        let visible = window(&rows, 1500, 40);
        assert_eq!(visible.len(), 40);
        assert!(visible[0].to_string().contains("ligne"));
        assert_eq!(max_scroll(rows.len(), 40), (rows.len() - 40) as u16);
    }

    #[test]
    fn preserves_empty_lines() {
        let rows = virtualize(&[Line::default(), Line::from("ok")], 20);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].width(), 0);
    }

    #[test]
    fn virtualize_rows_tracks_continuation_prefix_and_copy_separators() {
        let lines = vec![Line::from(
            "│ un message utilisateur assez long pour dépasser la largeur",
        )];
        let rows = virtualize_rows_with_links(&lines, &[], 24);
        assert!(rows.len() > 1);
        assert_eq!(rows[0].prefix_cols, 0);
        assert_eq!(rows[0].separator_before, "");
        for row in rows.iter().skip(1) {
            assert_eq!(row.prefix_cols, 2);
            assert!(!row.separator_before.is_empty());
        }

        let mut with_next = lines;
        with_next.push(Line::from("ligne suivante"));
        let rows = virtualize_rows_with_links(&with_next, &[], 24);
        assert_eq!(rows.last().expect("ligne suivante").separator_before, "\n");
    }

    #[test]
    fn virtualize_rows_with_links_splits_span_across_visual_rows() {
        use crate::markdown::{FileLinkSpan, FileLinkTarget};

        let text = "  abcdefghij src/lib.rs:12 fin";
        let start = text.find("src/lib.rs").expect("chemin dans le texte");
        let link = FileLinkSpan {
            line: 0,
            start: start as u16,
            end: (start + "src/lib.rs:12".len()) as u16,
            target: FileLinkTarget {
                path: "src/lib.rs".to_owned(),
                line: Some(12),
            },
        };
        let rows = virtualize_rows_with_links(&[Line::from(text)], &[link], 12);
        assert_eq!(rows.len(), 3, "{rows:?}");
        assert!(rows[0].file_links.is_empty(), "{rows:?}");
        // Ligne de continuation : indentation de 2 colonnes ajoutée à la plage.
        assert_eq!(rows[1].prefix_cols, 2);
        assert_eq!(rows[1].file_links.len(), 1, "{rows:?}");
        assert_eq!(rows[1].file_links[0].start, 2);
        assert_eq!(rows[1].file_links[0].end, 12);
        assert_eq!(rows[1].file_links[0].target.path, "src/lib.rs");
        assert_eq!(rows[1].file_links[0].target.line, Some(12));
        assert_eq!(rows[2].file_links.len(), 1, "{rows:?}");
        assert_eq!(rows[2].file_links[0].start, 2);
        assert_eq!(rows[2].file_links[0].end, 5);
        let covered = |row: &VirtualRow| {
            let plain = row.line.to_string();
            plain
                .chars()
                .skip(usize::from(row.file_links[0].start))
                .take(usize::from(row.file_links[0].end - row.file_links[0].start))
                .collect::<String>()
        };
        assert_eq!(covered(&rows[1]), "src/lib.rs");
        assert_eq!(covered(&rows[2]), ":12");
    }

    #[test]
    fn virtualize_rows_window_matches_full_virtualization() {
        use crate::markdown::{FileLinkSpan, FileLinkTarget};

        let lines = vec![
            Line::from("Court."),
            Line::from("│ un message utilisateur assez long pour dépasser la largeur du terminal"),
            Line::from(""),
            Line::from(
                "• un élément de liste lui aussi suffisamment long pour passer sur deux lignes",
            ),
            Line::from("Voir src/lib.rs:12 pour le détail complète de ce fichier."),
        ];
        let text = "Voir src/lib.rs:12 pour le détail complète de ce fichier.";
        let start = text.find("src/lib.rs").expect("chemin");
        let links = vec![FileLinkSpan {
            line: 4,
            start: start as u16,
            end: (start + "src/lib.rs:12".len()) as u16,
            target: FileLinkTarget {
                path: "src/lib.rs".to_owned(),
                line: Some(12),
            },
        }];
        let width = 24;
        let full = virtualize_rows_with_links(&lines, &links, width);
        assert_eq!(virtual_height(&lines, width), full.len());
        let snapshot = |rows: &[VirtualRow]| {
            rows.iter()
                .map(|row| {
                    (
                        row.line.clone(),
                        row.prefix_cols,
                        row.separator_before.clone(),
                        row.file_links.clone(),
                    )
                })
                .collect::<Vec<_>>()
        };
        for (skip, take) in [(0, 3), (2, 4), (5, 100), (full.len(), 5), (1, 0), (3, 1)] {
            let window = virtualize_rows_window(&lines, &links, width, skip, take, true);
            let end = (skip + take).min(full.len());
            assert_eq!(
                snapshot(&window),
                snapshot(&full[skip.min(end)..end]),
                "fenêtre [{skip}, {skip}+{take})"
            );
        }
        // Sans être la première ligne du document, la fenêtre garde les
        // séparateurs de copie des lignes suivantes.
        let window = virtualize_rows_window(&lines, &links, width, 0, 2, false);
        assert_eq!(window[0].separator_before, "\n");
    }

    #[test]
    fn wrapped_rows_reconstruct_text_without_continuation_rail() {
        use crate::selection::{
            CellPos, RenderedRow, RenderedTextArea, SelectionArea, TextSelection, selection_text,
        };
        use ratatui::layout::Rect;

        let source = "│ un message utilisateur assez long pour dépasser la largeur";
        let width = 24usize;
        let rows: Vec<RenderedRow> = virtualize_rows_with_links(&[Line::from(source)], &[], width)
            .into_iter()
            .map(|row| {
                RenderedRow::from_line(&row.line, row.prefix_cols, row.separator_before.clone())
            })
            .collect();
        assert!(rows.len() > 1);
        let last_row = rows.len() - 1;
        let last_col = rows[last_row].display_width() - 1;
        let area = RenderedTextArea {
            rect: Rect::new(0, 0, width as u16, rows.len() as u16),
            rows,
        };
        let selection = TextSelection {
            area: SelectionArea::Transcript,
            anchor: CellPos { row: 0, col: 0 },
            cursor: CellPos {
                row: last_row as u16,
                col: last_col,
            },
        };
        assert_eq!(selection_text(&area, &selection), source);
    }
}
