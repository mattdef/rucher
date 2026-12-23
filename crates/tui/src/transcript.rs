//! Virtualisation et wrapping pur des lignes du transcript.

use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

/// Découpe les lignes stylées en lignes visuelles de largeur `width` maximum.
pub fn virtualize(lines: &[Line<'static>], width: usize) -> Vec<Line<'static>> {
    let width = width.max(1);
    let mut rows = Vec::with_capacity(lines.len());
    for line in lines {
        if line.width() <= width {
            rows.push(line.clone());
            continue;
        }
        let mut current: Vec<Span<'static>> = Vec::new();
        let mut current_text = String::new();
        let mut current_width = 0usize;
        let mut current_style = None;
        for span in &line.spans {
            let style = span.style;
            for ch in span.content.chars() {
                let char_width = UnicodeWidthChar::width(ch).unwrap_or(0);
                if current_width > 0 && current_width + char_width > width {
                    if !current_text.is_empty() {
                        current.push(Span::styled(
                            std::mem::take(&mut current_text),
                            current_style.unwrap_or(style),
                        ));
                    }
                    rows.push(Line::from(std::mem::take(&mut current)));
                    current_width = 0;
                }
                if current_style != Some(style) && !current_text.is_empty() {
                    current.push(Span::styled(
                        std::mem::take(&mut current_text),
                        current_style.unwrap_or(style),
                    ));
                }
                current_style = Some(style);
                current_text.push(ch);
                current_width += char_width;
            }
        }
        if !current_text.is_empty() {
            current.push(Span::styled(
                current_text,
                current_style.unwrap_or_default(),
            ));
        }
        if current.is_empty() {
            rows.push(Line::default());
        } else {
            rows.push(Line::from(current));
        }
    }
    rows
}

/// Retourne uniquement les lignes visibles (virtualisation réelle).
pub fn window(rows: &[Line<'static>], scroll: usize, height: usize) -> Vec<Line<'static>> {
    rows.iter().skip(scroll).take(height).cloned().collect()
}

/// Décalage maximal pour `height` lignes visibles.
pub fn max_scroll(rows: usize, height: usize) -> u16 {
    rows.saturating_sub(height).min(u16::MAX as usize) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_wide_lines_and_windows_without_rendering_everything() {
        let lines = vec![Line::from("x".repeat(30))];
        let rows = virtualize(&lines, 10);
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|line| line.width() <= 10));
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
}
