//! Sélection de texte à la souris dans le transcript et le composer.
//!
//! La sélection travaille sur les lignes affichées au dernier rendu : chaque
//! zone expose un [`RenderedTextArea`] contenant le rectangle du contenu, les
//! caractères visibles et les séparateurs à réinsérer lors d'une copie
//! multi-ligne. Les décorations de continuation (filet latéral, indentation)
//! ne sont jamais copiées.

use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionArea {
    Transcript,
    Composer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct CellPos {
    pub row: u16,
    pub col: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextSelection {
    pub area: SelectionArea,
    pub anchor: CellPos,
    pub cursor: CellPos,
}

impl TextSelection {
    pub fn new(area: SelectionArea, anchor: CellPos) -> Self {
        Self {
            area,
            anchor,
            cursor: anchor,
        }
    }

    /// Vrai tant que le pointeur n'a pas quitté la cellule de départ.
    pub fn is_click(&self) -> bool {
        self.anchor == self.cursor
    }

    pub fn normalized(&self) -> (CellPos, CellPos) {
        if self.anchor <= self.cursor {
            (self.anchor, self.cursor)
        } else {
            (self.cursor, self.anchor)
        }
    }

    /// Plage de colonnes (inclusive) sélectionnée sur `row`, si la ligne est couverte.
    pub fn row_range(&self, row: u16) -> Option<(u16, u16)> {
        let (start, end) = self.normalized();
        if row < start.row || row > end.row {
            return None;
        }
        if start.row == end.row {
            Some((start.col, end.col))
        } else if row == start.row {
            Some((start.col, u16::MAX))
        } else if row == end.row {
            Some((0, end.col))
        } else {
            Some((0, u16::MAX))
        }
    }
}

/// Ligne telle qu'affichée dans une zone sélectionnable.
#[derive(Debug, Clone, Default)]
pub struct RenderedRow {
    /// Caractères affichés, décoration de continuation incluse.
    pub chars: Vec<char>,
    /// Largeur en colonnes du décor de continuation en tête de ligne.
    pub prefix_cols: u16,
    /// Texte à insérer avant cette ligne lors d'une copie sur plusieurs lignes
    /// (`"\n"` entre lignes logiques, espaces d'un retour à la ligne souple).
    pub separator_before: String,
}

impl RenderedRow {
    pub fn from_line(
        line: &Line<'_>,
        prefix_cols: u16,
        separator_before: impl Into<String>,
    ) -> Self {
        let mut chars = Vec::new();
        for span in &line.spans {
            chars.extend(span.content.chars());
        }
        Self {
            chars,
            prefix_cols,
            separator_before: separator_before.into(),
        }
    }

    #[cfg(test)]
    pub fn display_width(&self) -> u16 {
        self.chars
            .iter()
            .map(|ch| u32::from(cell_width(*ch)))
            .sum::<u32>()
            .min(u32::from(u16::MAX)) as u16
    }
}

/// Contenu affiché d'une zone sélectionnable au dernier rendu.
#[derive(Debug, Clone, Default)]
pub struct RenderedTextArea {
    /// Rectangle du contenu (hors bordures et barre de défilement).
    pub rect: Rect,
    /// Lignes visibles, dans l'ordre d'affichage.
    pub rows: Vec<RenderedRow>,
}

impl RenderedTextArea {
    /// Cellule sous le pointeur, uniquement si elle correspond à une ligne affichée.
    pub fn cell_at(&self, column: u16, row: u16) -> Option<CellPos> {
        if self.rows.is_empty() || !rect_contains(self.rect, column, row) {
            return None;
        }
        let relative_row = usize::from(row.saturating_sub(self.rect.y));
        if relative_row >= self.rows.len() {
            return None;
        }
        let col = column
            .saturating_sub(self.rect.x)
            .min(self.rect.width.saturating_sub(1));
        Some(CellPos {
            row: relative_row.min(usize::from(u16::MAX)) as u16,
            col,
        })
    }

    /// Cellule la plus proche du pointeur, en bornant aux lignes visibles.
    pub fn clamp_cell(&self, column: u16, row: u16) -> Option<CellPos> {
        if self.rows.is_empty() || self.rect.width == 0 || self.rect.height == 0 {
            return None;
        }
        let max_row = self.rows.len().saturating_sub(1).min(usize::from(u16::MAX)) as u16;
        let row = if row < self.rect.y {
            0
        } else {
            row.saturating_sub(self.rect.y).min(max_row)
        };
        let max_col = self.rect.width.saturating_sub(1);
        let col = if column < self.rect.x {
            0
        } else {
            column.saturating_sub(self.rect.x).min(max_col)
        };
        Some(CellPos { row, col })
    }
}

fn rect_contains(rect: Rect, column: u16, row: u16) -> bool {
    rect.width > 0
        && rect.height > 0
        && column >= rect.x
        && column < rect.right()
        && row >= rect.y
        && row < rect.bottom()
}

fn cell_width(ch: char) -> u16 {
    if ch == '\t' {
        4
    } else {
        UnicodeWidthChar::width(ch)
            .unwrap_or(0)
            .min(usize::from(u16::MAX)) as u16
    }
}

/// Texte correspondant à la sélection courante.
pub fn selection_text(area: &RenderedTextArea, selection: &TextSelection) -> String {
    if selection.is_click() {
        return String::new();
    }
    let (start, end) = selection.normalized();
    let mut out = String::new();
    let mut first = true;
    for row_index in start.row..=end.row {
        let Some(row) = area.rows.get(usize::from(row_index)) else {
            break;
        };
        let Some((from_col, to_col)) = selection.row_range(row_index) else {
            continue;
        };
        if first {
            first = false;
        } else {
            out.push_str(&row.separator_before);
        }
        out.push_str(&extract_row(row, from_col, to_col));
    }
    out
}

fn extract_row(row: &RenderedRow, from_col: u16, to_col: u16) -> String {
    let mut out = String::new();
    let from = u32::from(from_col);
    let to = u32::from(to_col);
    let prefix = u32::from(row.prefix_cols);
    let mut col = 0u32;
    let mut previous_selected = false;
    for ch in &row.chars {
        let width = u32::from(cell_width(*ch));
        let in_content = col >= prefix;
        let selected = if width == 0 {
            in_content && previous_selected
        } else {
            in_content && col <= to && col + width > from
        };
        if selected {
            out.push(*ch);
        }
        if width > 0 {
            previous_selected = selected;
        }
        col = col.saturating_add(width);
    }
    out
}

/// Applique le style de sélection aux colonnes `range` (inclusives) de `line`.
pub fn highlight_line(
    line: &Line<'static>,
    range: (u16, u16),
    selection_style: Style,
) -> Line<'static> {
    let from = u32::from(range.0);
    let to = u32::from(range.1);
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut col = 0u32;
    for span in &line.spans {
        let mut text = String::new();
        let mut current_style: Option<Style> = None;
        for ch in span.content.chars() {
            let width = u32::from(cell_width(ch));
            let selected = if width == 0 {
                col > 0 && {
                    let cell = col - 1;
                    cell >= from && cell <= to
                }
            } else {
                col <= to && col + width > from
            };
            let style = if selected {
                span.style.patch(selection_style)
            } else {
                span.style
            };
            if current_style == Some(style) {
                text.push(ch);
            } else {
                if let Some(previous) = current_style
                    && !text.is_empty()
                {
                    spans.push(Span::styled(std::mem::take(&mut text), previous));
                }
                current_style = Some(style);
                text.push(ch);
            }
            col = col.saturating_add(width);
        }
        if let Some(style) = current_style
            && !text.is_empty()
        {
            spans.push(Span::styled(text, style));
        }
    }
    Line {
        spans,
        style: line.style,
        alignment: line.alignment,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::{Color, Modifier};

    fn row(chars: &str, prefix_cols: u16, separator_before: &str) -> RenderedRow {
        RenderedRow {
            chars: chars.chars().collect(),
            prefix_cols,
            separator_before: separator_before.to_owned(),
        }
    }

    #[test]
    fn extracts_single_row_and_ignores_continuation_prefix() {
        let area = RenderedTextArea {
            rect: Rect::new(4, 2, 10, 1),
            rows: vec![row("│ abc", 2, "")],
        };
        let selection = TextSelection {
            area: SelectionArea::Transcript,
            anchor: CellPos { row: 0, col: 0 },
            cursor: CellPos { row: 0, col: 4 },
        };
        assert_eq!(selection_text(&area, &selection), "abc");
    }

    #[test]
    fn joins_soft_wrapped_rows_with_original_gap() {
        let area = RenderedTextArea {
            rect: Rect::new(0, 0, 20, 2),
            rows: vec![row("bonjour", 0, ""), row("│ monde", 2, " ")],
        };
        let selection = TextSelection {
            area: SelectionArea::Transcript,
            anchor: CellPos { row: 0, col: 0 },
            cursor: CellPos { row: 1, col: 6 },
        };
        assert_eq!(selection_text(&area, &selection), "bonjour monde");
    }

    #[test]
    fn joins_logical_lines_with_newline_and_keeps_blank_lines() {
        let area = RenderedTextArea {
            rect: Rect::new(0, 0, 20, 3),
            rows: vec![
                row("ligne 1", 0, ""),
                row("", 0, "\n"),
                row("ligne 3", 0, "\n"),
            ],
        };
        let selection = TextSelection {
            area: SelectionArea::Transcript,
            anchor: CellPos { row: 0, col: 0 },
            cursor: CellPos { row: 2, col: 6 },
        };
        assert_eq!(selection_text(&area, &selection), "ligne 1\n\nligne 3");
    }

    #[test]
    fn maps_pointer_to_clamped_content_cells() {
        let area = RenderedTextArea {
            rect: Rect::new(5, 3, 10, 2),
            rows: vec![row("abc", 0, ""), row("def", 0, "\n")],
        };
        assert_eq!(area.cell_at(6, 4), Some(CellPos { row: 1, col: 1 }));
        assert_eq!(area.cell_at(4, 4), None);
        assert_eq!(area.clamp_cell(99, 99), Some(CellPos { row: 1, col: 9 }));
        assert_eq!(area.clamp_cell(0, 0), Some(CellPos { row: 0, col: 0 }));
    }

    #[test]
    fn highlights_selected_columns_without_losing_base_style() {
        let line = Line::from(vec![
            Span::styled("ab", Style::default().fg(Color::Red)),
            Span::styled("cd", Style::default().fg(Color::Blue)),
        ]);
        let highlighted = highlight_line(&line, (1, 2), Style::default().bg(Color::Yellow));
        assert_eq!(highlighted.to_string(), "abcd");
        let styles: Vec<_> = highlighted
            .spans
            .iter()
            .map(|span| (span.content.to_string(), span.style))
            .collect();
        assert_eq!(styles.len(), 4, "{styles:?}");
        assert_eq!(styles[0].0, "a");
        assert_eq!(styles[0].1.fg, Some(Color::Red));
        assert_eq!(styles[0].1.bg, None);
        assert_eq!(styles[1].0, "b");
        assert_eq!(styles[1].1.fg, Some(Color::Red));
        assert_eq!(styles[1].1.bg, Some(Color::Yellow));
        assert_eq!(styles[2].0, "c");
        assert_eq!(styles[2].1.fg, Some(Color::Blue));
        assert_eq!(styles[2].1.bg, Some(Color::Yellow));
        assert_eq!(styles[3].0, "d");
        assert_eq!(styles[3].1.fg, Some(Color::Blue));
        assert_eq!(styles[3].1.bg, None);
    }

    #[test]
    fn reversed_selection_style_is_applied_as_modifier() {
        let line = Line::from("xyz");
        let highlighted = highlight_line(
            &line,
            (0, 0),
            Style::default().add_modifier(Modifier::REVERSED),
        );
        assert!(!highlighted.spans.is_empty());
        assert!(
            highlighted
                .spans
                .iter()
                .any(|span| span.style.add_modifier.contains(Modifier::REVERSED))
        );
    }
}
