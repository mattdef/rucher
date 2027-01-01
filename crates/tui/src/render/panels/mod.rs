use super::*;

mod activity;
mod checkpoints;
mod diff;
mod files;
mod settings;
mod subagents;
mod terminal;

use std::collections::VecDeque;

use activity::draw_activity_panel;
use checkpoints::checkpoint_lines;
use diff::draw_diff_panel;
use files::file_lines;
use settings::settings_lines;
use subagents::subagent_lines;
use terminal::terminal_lines;

#[cfg(test)]
mod tests;

/// Cible cliquable exprimée en ligne logique et colonnes du contenu du panneau.
#[derive(Debug, Clone, Copy)]
struct PanelHit {
    line: usize,
    /// Nombre de lignes logiques couvertes par la cible (au moins 1).
    span: usize,
    /// Plage de colonnes dans la ligne (`None` = toute la largeur du panneau).
    cols: Option<(u16, u16)>,
    target: PanelTarget,
}

#[derive(Debug, Clone, Default)]
struct PanelContent {
    lines: Vec<Line<'static>>,
    hits: Vec<PanelHit>,
}

impl PanelContent {
    fn plain(lines: Vec<Line<'static>>) -> Self {
        Self {
            lines,
            hits: Vec::new(),
        }
    }

    fn push_line(&mut self, line: Line<'static>) {
        self.lines.push(line);
    }

    fn push_hit(&mut self, line: usize, cols: Option<(u16, u16)>, target: PanelTarget) {
        self.hits.push(PanelHit {
            line,
            span: 1,
            cols,
            target,
        });
    }
}

pub(super) fn draw_panel(frame: &mut Frame, app: &mut App, area: Rect) {
    if app.panel == Panel::Terminal {
        app.terminals.desired = (
            area.width.saturating_sub(2).max(20),
            area.height.saturating_sub(4).max(5),
        );
    }
    let focused = app.focus == Focus::Panel;
    let block = pane_block(app, focused)
        .title_top(Line::from(Span::styled(
            format!(" {} ", app.panel.title()),
            Style::default()
                .fg(if focused {
                    app.theme.accent
                } else {
                    app.theme.text
                })
                .add_modifier(Modifier::BOLD),
        )))
        .title_bottom(Line::from(panel_hints(app)));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let content = match app.panel {
        Panel::None => PanelContent::default(),
        // Le panneau Diff gère lui-même son en-tête fixe, sa liste fenêtrée et
        // le patch du fichier sélectionné (défilement indépendant).
        Panel::Diff => {
            draw_diff_panel(frame, app, inner);
            return;
        }
        Panel::Files => file_lines(app, inner.width as usize),
        // Le panneau Activité gère lui-même son en-tête fixe et son viewport.
        Panel::Activity => {
            draw_activity_panel(frame, app, inner);
            return;
        }
        Panel::Terminal => PanelContent::plain(terminal_lines(app)),
        Panel::Subagents => PanelContent::plain(subagent_lines(app)),
        Panel::Checkpoints => PanelContent::plain(checkpoint_lines(app, inner.width as usize)),
        Panel::Settings => PanelContent::plain(settings_lines(app, inner.width as usize)),
    };
    let scroll = match app.panel {
        Panel::Files => {
            if app.files.search_active || app.files.search_editing {
                0
            } else {
                app.files.scroll
            }
        }
        _ => 0,
    };
    app.layout.panel_inner = Some(inner);
    app.layout.panel_targets = screen_targets(inner, &content.lines, &content.hits, scroll);
    let mut paragraph = Paragraph::new(content.lines).scroll((scroll, 0));
    if app.panel != Panel::Terminal {
        paragraph = paragraph.wrap(Wrap { trim: false });
    }
    frame.render_widget(paragraph, inner);
}

/// Convertit les cibles logiques en rectangles écran, en tenant compte du
/// retour à la ligne et du défilement du paragraphe.
fn screen_targets(
    inner: Rect,
    lines: &[Line<'static>],
    hits: &[PanelHit],
    scroll: u16,
) -> Vec<(Rect, PanelTarget)> {
    if inner.width == 0 || inner.height == 0 || hits.is_empty() {
        return Vec::new();
    }
    let mut tops = Vec::with_capacity(lines.len());
    let mut heights = Vec::with_capacity(lines.len());
    let mut acc: i32 = 0;
    for line in lines {
        let height = wrapped_line_count(line, inner.width) as i32;
        tops.push(acc);
        heights.push(height);
        acc += height;
    }
    let scroll_i = i32::from(scroll);
    let max_height = i32::from(inner.height);
    let mut targets = Vec::with_capacity(hits.len());
    for hit in hits {
        let Some(&top) = tops.get(hit.line) else {
            continue;
        };
        let last = hit.line + hit.span.max(1) - 1;
        let Some(&last_top) = tops.get(last) else {
            continue;
        };
        let height = last_top + heights[last] - top;
        let top = top - scroll_i;
        let bottom = top + height;
        let visible_top = top.max(0);
        let visible_bottom = bottom.min(max_height);
        if visible_bottom <= visible_top {
            continue;
        }
        let (x_offset, width) = match hit.cols {
            Some((start, end)) => {
                if start >= inner.width {
                    continue;
                }
                let end = end.min(inner.width);
                if end <= start {
                    continue;
                }
                (start, end - start)
            }
            None => (0, inner.width),
        };
        let rect = Rect::new(
            inner.x + x_offset,
            inner.y + visible_top as u16,
            width,
            (visible_bottom - visible_top) as u16,
        );
        targets.push((rect, hit.target));
    }
    targets
}

/// Nombre de lignes visuelles occupées par `line` avec `Wrap { trim: false }`
/// dans une largeur donnée (même algorithme que `ratatui::widgets::WordWrapper`).
fn wrapped_line_count(line: &Line<'_>, max_width: u16) -> usize {
    if max_width == 0 {
        return 0;
    }
    let max = u32::from(max_width);
    let mut wrapped = 0usize;
    let mut pending_line_len = 0usize;
    let mut line_width = 0u32;
    let mut word_width = 0u32;
    let mut whitespace_width = 0u32;
    let mut pending_word_len = 0usize;
    let mut pending_whitespace: VecDeque<u16> = VecDeque::new();
    let mut non_whitespace_previous = false;
    for span in &line.spans {
        for ch in span.content.chars() {
            let is_whitespace = ch.is_whitespace();
            let symbol_width = UnicodeWidthChar::width(ch).unwrap_or(0) as u32;
            if symbol_width > max {
                continue;
            }
            let word_found = non_whitespace_previous && is_whitespace;
            let untrimmed_overflow =
                pending_line_len == 0 && word_width + whitespace_width + symbol_width > max;
            if word_found || untrimmed_overflow {
                pending_line_len += pending_whitespace.len();
                line_width += whitespace_width;
                pending_line_len += pending_word_len;
                line_width += word_width;
                pending_whitespace.clear();
                whitespace_width = 0;
                word_width = 0;
                pending_word_len = 0;
            }
            let line_full = line_width >= max;
            let pending_word_overflow =
                symbol_width > 0 && line_width + whitespace_width + word_width >= max;
            if line_full || pending_word_overflow {
                let mut remaining_width = max.saturating_sub(line_width);
                wrapped += 1;
                pending_line_len = 0;
                line_width = 0;
                while let Some(front) = pending_whitespace.front().copied() {
                    let width = u32::from(front);
                    if width > remaining_width {
                        break;
                    }
                    whitespace_width -= width;
                    remaining_width -= width;
                    pending_whitespace.pop_front();
                }
                if is_whitespace && pending_whitespace.is_empty() {
                    continue;
                }
            }
            if is_whitespace {
                whitespace_width += symbol_width;
                pending_whitespace.push_back(symbol_width as u16);
            } else {
                word_width += symbol_width;
                pending_word_len += 1;
            }
            non_whitespace_previous = !is_whitespace;
        }
    }
    pending_line_len += pending_whitespace.len();
    pending_line_len += pending_word_len;
    if pending_line_len != 0 {
        wrapped += 1;
    }
    wrapped.max(1)
}

pub(super) fn panel_hint_pairs(panel: Panel) -> &'static [(&'static str, &'static str)] {
    match panel {
        Panel::None => &[],
        Panel::Diff => &[
            ("↑↓", "fichier"),
            ("s", "scope"),
            ("f", "filtre"),
            ("Échap", ""),
        ],
        Panel::Files => &[
            ("↵", "ouvrir"),
            ("e", "éditer"),
            ("/", "recherche"),
            ("n", "dossier"),
            ("R", "renommer"),
            ("m", "déplacer"),
            ("d", "suppr."),
        ],
        Panel::Activity => &[
            ("f", "filtre"),
            ("↵", "diff"),
            ("r", "recharger"),
            ("Échap", ""),
        ],
        Panel::Terminal => &[
            ("Entrée", "activer"),
            ("n", "nouveau"),
            ("x", "fermer"),
            ("Échap", ""),
        ],
        Panel::Subagents => &[("Échap", "fermer le panneau")],
        Panel::Checkpoints => &[("Entrée", "rollback"), ("d", "diff"), ("Échap", "")],
        Panel::Settings => &[("←→", "modifier"), ("s", "enregistrer"), ("Échap", "")],
    }
}

fn panel_hints(app: &App) -> Vec<Span<'static>> {
    key_hints_spans(app, panel_hint_pairs(app.panel))
}
