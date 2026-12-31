use super::*;

use std::collections::VecDeque;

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
        app.terminal_desired = (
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

/// Nombre maximal de fichiers listés dans le panneau Diff : la liste est bornée
/// pour que le patch du fichier sélectionné reste visible sans défilement.
const DIFF_MAX_FILE_ROWS: usize = 8;
/// Hauteur minimale réservée au patch du fichier sélectionné.
const DIFF_MIN_PATCH_ROWS: usize = 4;
/// Nombre maximal de lignes de patch affichées pour un fichier.
const DIFF_MAX_PATCH_LINES: usize = 400;

/// Contenu du panneau Diff : en-tête fixe (périmètre, statistiques, filtre),
/// liste fenêtrée des fichiers visibles et patch du fichier sélectionné.
struct DiffPanelContent {
    head_lines: Vec<Line<'static>>,
    head_hits: Vec<PanelHit>,
    list_lines: Vec<Line<'static>>,
    list_hits: Vec<PanelHit>,
    patch_lines: Vec<Line<'static>>,
}

fn draw_diff_panel(frame: &mut Frame, app: &mut App, inner: Rect) {
    app.layout.panel_inner = Some(inner);
    let content = diff_content(app, inner.width as usize, inner.height as usize);
    let mut targets = Vec::new();

    let head_height = (content.head_lines.len() as u16).min(inner.height);
    if head_height > 0 {
        let area = Rect::new(inner.x, inner.y, inner.width, head_height);
        targets.extend(screen_targets(
            area,
            &content.head_lines,
            &content.head_hits,
            0,
        ));
        frame.render_widget(Paragraph::new(content.head_lines), area);
    }

    let remaining = inner.height.saturating_sub(head_height);
    let list_height = (content.list_lines.len() as u16).min(remaining);
    if list_height > 0 {
        let area = Rect::new(inner.x, inner.y + head_height, inner.width, list_height);
        targets.extend(screen_targets(
            area,
            &content.list_lines,
            &content.list_hits,
            0,
        ));
        frame.render_widget(Paragraph::new(content.list_lines), area);
    }

    let patch_height = remaining.saturating_sub(list_height);
    if patch_height == 0 || content.patch_lines.is_empty() {
        app.diff.scroll = 0;
    } else {
        let area = Rect::new(
            inner.x,
            inner.y + head_height + list_height,
            inner.width,
            patch_height,
        );
        // Le défilement du patch est borné : le contenu reste toujours visible.
        let total: usize = content
            .patch_lines
            .iter()
            .map(|line| wrapped_line_count(line, area.width))
            .sum();
        let max_scroll = total
            .saturating_sub(usize::from(patch_height))
            .min(usize::from(u16::MAX)) as u16;
        app.diff.scroll = app.diff.scroll.min(max_scroll);
        let paragraph = Paragraph::new(content.patch_lines)
            .scroll((app.diff.scroll, 0))
            .wrap(Wrap { trim: false });
        frame.render_widget(paragraph, area);
    }
    app.layout.panel_targets = targets;
}

fn diff_content(app: &mut App, inner_width: usize, inner_height: usize) -> DiffPanelContent {
    // Garde-fou : la sélection porte toujours sur un fichier visible.
    app.diff.normalize_selection();

    if app.diff.summary.is_none() {
        return DiffPanelContent {
            head_lines: diff_empty_lines(app),
            head_hits: Vec::new(),
            list_lines: Vec::new(),
            list_hits: Vec::new(),
            patch_lines: Vec::new(),
        };
    }

    let visible = app.diff.visible_indices();
    let (head_lines, head_hits) = diff_head_lines(app, inner_width, visible.len());

    // Fenêtre de liste bornée : la sélection reste visible et le patch dispose
    // toujours d'une hauteur minimale.
    let list_budget = inner_height
        .saturating_sub(head_lines.len() + 1 + DIFF_MIN_PATCH_ROWS)
        .min(DIFF_MAX_FILE_ROWS);
    let rows = list_budget.max(1).min(visible.len());
    let start = diff_file_window(app, &visible, rows);

    let app: &App = app;
    let (mut list_lines, list_hits) = diff_list_lines(app, &visible, start, rows, inner_width);
    // Filet discret entre la liste des fichiers et le patch (uniquement quand il
    // y a des fichiers à séparer).
    if !list_hits.is_empty() && inner_width > 0 {
        list_lines.push(Line::from(Span::styled(
            "─".repeat(inner_width),
            Style::default().fg(app.theme.border),
        )));
    }

    DiffPanelContent {
        head_lines,
        head_hits,
        list_lines,
        list_hits,
        patch_lines: diff_patch_lines(app),
    }
}

/// Message affiché quand aucun diff n'est chargé.
fn diff_empty_lines(app: &App) -> Vec<Line<'static>> {
    let (title, hint) = if app.selected_thread().is_none() {
        (
            "Aucun thread sélectionné",
            "Ouvrez un thread Git pour voir son diff",
        )
    } else if !app.selected_project_is_git() {
        ("Projet local non Git", "Le diff nécessite un dépôt Git")
    } else {
        ("Aucun diff chargé", "r charge le diff non commité")
    };
    vec![
        Line::from(""),
        Line::from(Span::styled(
            format!("  {title}"),
            Style::default()
                .fg(app.theme.text)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(format!("  {hint}"), app.theme.muted_style())),
    ]
}

/// En-tête compact : périmètre cliquable, compteur de fichiers (filtré/total),
/// puis lignes ajoutées/supprimées. Les éléments qui ne tiennent pas sont omis.
fn diff_head_lines(
    app: &App,
    inner_width: usize,
    visible: usize,
) -> (Vec<Line<'static>>, Vec<PanelHit>) {
    let Some(diff) = app.diff.summary.as_ref() else {
        return (Vec::new(), Vec::new());
    };
    let scope = diff_scope_label(app);
    let scope_text = truncate_width(&scope, inner_width.saturating_sub(1));
    let scope_width = UnicodeWidthStr::width(scope_text.as_str());
    let mut spans = vec![
        Span::raw(" "),
        Span::styled(
            scope_text,
            Style::default()
                .fg(app.theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    let mut used = 1 + scope_width;

    let total = diff.files.len();
    let filtered = app.diff.is_filtered();
    let counts = if filtered {
        format!("{visible}/{total} fichiers")
    } else if total > 1 {
        format!("{total} fichiers")
    } else {
        format!("{total} fichier")
    };
    let compact_counts = if filtered {
        format!("{visible}/{total} f.")
    } else {
        format!("{total} f.")
    };
    // Le compteur de fichiers prime sur les lignes ajoutées/supprimées : il
    // indique le filtrage, et se replie sur une forme courte si la place manque.
    for (separator, text) in [("  ·  ", counts), (" · ", compact_counts)] {
        let width = UnicodeWidthStr::width(text.as_str());
        if used + separator.len() + width <= inner_width {
            spans.push(Span::styled(separator, app.theme.muted_style()));
            spans.push(Span::styled(text, app.theme.muted_style()));
            used += separator.len() + width;
            break;
        }
    }

    let additions = format!("+{}", diff.total_additions);
    let deletions = format!("-{}", diff.total_deletions);
    let stats_width =
        UnicodeWidthStr::width(additions.as_str()) + 1 + UnicodeWidthStr::width(deletions.as_str());
    if used + 2 + stats_width <= inner_width {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(
            additions,
            Style::default().fg(app.theme.success),
        ));
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            deletions,
            Style::default().fg(app.theme.error),
        ));
    }

    let mut lines = vec![Line::from(spans)];
    let hit_end = (1 + scope_width).min(inner_width) as u16;
    let mut hits = Vec::new();
    if hit_end > 1 {
        hits.push(PanelHit {
            line: 0,
            span: 1,
            cols: Some((1, hit_end)),
            target: PanelTarget::DiffScope,
        });
    }

    if let Some(find) = app.diff.find.as_deref().filter(|find| !find.is_empty()) {
        lines.push(Line::from(Span::styled(
            truncate_width(&format!(" filtre « {find} »"), inner_width),
            Style::default().fg(app.theme.warning),
        )));
    }
    (lines, hits)
}

/// Libellé du périmètre affiché (avec le commit ou le checkpoint courant).
fn diff_scope_label(app: &App) -> String {
    if let Some(checkpoint) = app.diff.checkpoint {
        let sha = app
            .detail
            .as_ref()
            .and_then(|detail| {
                detail
                    .checkpoints
                    .iter()
                    .find(|entry| entry.id == checkpoint)
            })
            .map(|entry| entry.commit.chars().take(8).collect::<String>());
        return match sha {
            Some(sha) => format!("checkpoint {sha}"),
            None => "checkpoint".to_owned(),
        };
    }
    match app.diff.scope {
        DiffScope::Uncommitted => "non commité".to_owned(),
        DiffScope::Turn => "dernier tour".to_owned(),
        DiffScope::Branch => "branche vs base".to_owned(),
        DiffScope::Commit => match app.diff.commit.as_deref() {
            Some(hash) if !hash.is_empty() => {
                format!("commit {}", hash.chars().take(8).collect::<String>())
            }
            _ => "commit".to_owned(),
        },
    }
}

/// Recale la fenêtre de liste pour que la sélection reste visible (la liste ne
/// bouge que lorsque c'est nécessaire) et retourne le premier index affiché.
fn diff_file_window(app: &mut App, visible: &[usize], rows: usize) -> usize {
    if rows == 0 || visible.is_empty() {
        app.diff.file_scroll = 0;
        return 0;
    }
    let position = visible
        .iter()
        .position(|index| *index == app.diff.selected_file)
        .unwrap_or(0);
    let mut start = app.diff.file_scroll.min(visible.len() - rows);
    if position < start {
        start = position;
    } else if position >= start + rows {
        start = position + 1 - rows;
    }
    app.diff.file_scroll = start;
    start
}

/// Liste fenêtrée des fichiers visibles, avec indicateurs de débordement.
fn diff_list_lines(
    app: &App,
    visible: &[usize],
    start: usize,
    rows: usize,
    inner_width: usize,
) -> (Vec<Line<'static>>, Vec<PanelHit>) {
    let mut lines = Vec::new();
    let mut hits = Vec::new();
    let Some(diff) = app.diff.summary.as_ref() else {
        return (lines, hits);
    };
    if visible.is_empty() {
        let message = if app.diff.file_count() == 0 {
            " Aucune modification dans ce périmètre"
        } else {
            " Aucun fichier ne correspond au filtre"
        };
        lines.push(Line::from(Span::styled(
            truncate_width(message, inner_width),
            app.theme.muted_style(),
        )));
        if app.diff.file_count() > 0 {
            lines.push(Line::from(Span::styled(
                truncate_width(" f pour modifier le filtre", inner_width),
                app.theme.muted_style(),
            )));
        }
        return (lines, hits);
    }

    let overflow = |count: usize, above: bool| {
        let text = if inner_width < 20 {
            format!("  {} {count}", if above { "↑" } else { "↓" })
        } else if above {
            format!("  ↑ {count} au-dessus")
        } else {
            format!("  ↓ {count} en dessous")
        };
        Line::from(Span::styled(
            truncate_width(&text, inner_width),
            app.theme.muted_style(),
        ))
    };

    if start > 0 {
        lines.push(overflow(start, true));
    }
    for index in visible.iter().skip(start).take(rows) {
        let Some(file) = diff.files.get(*index) else {
            continue;
        };
        let selected = *index == app.diff.selected_file;
        let line_index = lines.len();
        lines.push(diff_file_line(app, file, inner_width, selected));
        hits.push(PanelHit {
            line: line_index,
            span: 1,
            cols: None,
            target: PanelTarget::DiffFile(*index),
        });
    }
    let below = visible.len().saturating_sub(start + rows);
    if below > 0 {
        lines.push(overflow(below, false));
    }
    (lines, hits)
}

/// Ligne d'un fichier : statut, chemin (raccourci si la place manque) et
/// compteurs, avec la surbrillance de sélection du thème.
fn diff_file_line(app: &App, file: &FileDiff, inner_width: usize, selected: bool) -> Line<'static> {
    let (status_label, status_color) = match file.status {
        FileStatus::Added | FileStatus::Untracked => ("A", app.theme.success),
        FileStatus::Modified => ("M", app.theme.warning),
        FileStatus::Deleted => ("D", app.theme.error),
        FileStatus::Renamed => ("R", app.theme.accent),
        FileStatus::Copied => ("C", app.theme.accent),
        FileStatus::Conflicted => ("!", app.theme.error),
        FileStatus::Typechange | FileStatus::Other => ("·", app.theme.muted),
    };
    // Marqueur de sélection (`styled_selection_line`) + statut + espace.
    let prefix_width = 4;
    let stats = format!("+{} -{}", file.additions, file.deletions);
    let stats_width = 1 + UnicodeWidthStr::width(stats.as_str());
    let truncated_label = if file.truncated { " (tronqué)" } else { "" };
    let truncated_width = UnicodeWidthStr::width(truncated_label);
    // Les suffixes ne sont affichés que s'il reste de la place pour le chemin :
    // une ligne de fichier ne doit jamais se replier dans le panneau étroit.
    let show_stats = inner_width >= prefix_width + stats_width + 8;
    let show_truncated =
        file.truncated && inner_width >= prefix_width + stats_width + truncated_width + 8;
    let reserved = prefix_width
        + if show_stats { stats_width } else { 0 }
        + if show_truncated { truncated_width } else { 0 };
    let path_width = inner_width.saturating_sub(reserved);
    let mut spans = vec![
        Span::styled(
            format!("{status_label} "),
            Style::default()
                .fg(status_color)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            shorten_path(&file.path, path_width),
            Style::default().fg(app.theme.text),
        ),
    ];
    if show_stats {
        spans.push(Span::styled(format!(" {stats}"), app.theme.muted_style()));
    }
    if show_truncated {
        spans.push(Span::styled(
            truncated_label,
            Style::default().fg(app.theme.warning),
        ));
    }
    styled_selection_line(app, spans, inner_width, selected)
}

/// Chemin affiché dans la liste : complet s'il tient, sinon `…/nom`, sinon
/// tronqué par la fin.
fn shorten_path(path: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(path) <= width {
        return path.to_owned();
    }
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    if UnicodeWidthStr::width(name) + 2 <= width {
        return format!("…/{name}");
    }
    truncate_width(name, width)
}

/// Patch du fichier sélectionné (coloration `+` / `-` / `@@` du thème).
fn diff_patch_lines(app: &App) -> Vec<Line<'static>> {
    let Some(file) = app.diff.selected_file_entry() else {
        return Vec::new();
    };
    if file.binary {
        return vec![Line::from(Span::styled(
            " (fichier binaire)",
            app.theme.muted_style(),
        ))];
    }
    let Some(patch) = file.patch.as_deref() else {
        return vec![Line::from(Span::styled(
            " (aucun patch pour ce fichier)",
            app.theme.muted_style(),
        ))];
    };
    let mut lines: Vec<Line<'static>> = patch
        .lines()
        .take(DIFF_MAX_PATCH_LINES)
        .map(|line| {
            let style = if line.starts_with('+') {
                Style::default().fg(app.theme.success)
            } else if line.starts_with('-') {
                Style::default().fg(app.theme.error)
            } else if line.starts_with("@@") {
                Style::default()
                    .fg(app.theme.purple)
                    .add_modifier(Modifier::BOLD)
            } else {
                app.theme.muted_style()
            };
            Line::from(Span::styled(line.to_owned(), style))
        })
        .collect();
    if patch.lines().count() > DIFF_MAX_PATCH_LINES {
        lines.push(Line::from(Span::styled(
            " … (patch tronqué)",
            app.theme.muted_style(),
        )));
    }
    lines
}

fn file_search_lines(app: &App, inner_width: usize) -> PanelContent {
    let mut content = PanelContent::default();
    let query_display = if app.files.search_editing && app.files.search_input.is_empty() {
        "Rechercher dans les fichiers…".to_owned()
    } else {
        app.files.search_input.clone()
    };
    let mut header = vec![
        Span::styled(
            format!("⌕ {query_display}"),
            Style::default()
                .fg(app.theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(
                "  ({} résultat(s), {} fichier(s) scanné(s))",
                app.files.search_results.len(),
                app.files.search_files_scanned
            ),
            app.theme.muted_style(),
        ),
    ];
    if app.files.search_truncated {
        header.push(Span::styled(
            "  (tronqué)",
            Style::default().fg(app.theme.warning),
        ));
    }
    content.push_line(Line::from(header));
    if app.files.search_editing {
        content.push_line(Line::from(Span::styled(
            " Entrée rechercher · Échap annuler",
            app.theme.muted_style(),
        )));
        return content;
    }
    content.push_line(Line::from(""));
    if app.files.search_results.is_empty() {
        content.push_line(Line::from(Span::styled(
            " Aucun résultat",
            app.theme.muted_style(),
        )));
        return content;
    }
    for (index, found) in app.files.search_results.iter().take(200).enumerate() {
        let spans = vec![
            Span::styled(found.path.clone(), Style::default().fg(app.theme.accent)),
            Span::styled(format!(":{}:", found.line_number), app.theme.muted_style()),
            Span::raw(format!("  {}", found.line)),
        ];
        content.push_line(styled_selection_line(
            app,
            spans,
            inner_width,
            index == app.files.search_selected,
        ));
    }
    content
}

fn file_lines(app: &App, inner_width: usize) -> PanelContent {
    if app.files.search_active || app.files.search_editing {
        return file_search_lines(app, inner_width);
    }
    let mut content = PanelContent::default();
    if let Some(content_view) = &app.files.content {
        let path = app.files.path.clone().unwrap_or_default();
        let mut header = vec![Span::styled(
            path,
            Style::default()
                .fg(app.theme.accent)
                .add_modifier(Modifier::BOLD),
        )];
        if app.files.dirty {
            header.push(Span::styled(
                "  ● modifié",
                Style::default().fg(app.theme.warning),
            ));
        }
        if app.files.editing {
            header.push(Span::styled(
                "  ÉDITION",
                app.theme.badge_style(app.theme.warning),
            ));
        }
        content.push_line(Line::from(header));
        content.push_line(Line::from(""));
        if content_view.binary {
            content.push_line(Line::from(Span::styled(
                "(fichier binaire)",
                app.theme.muted_style(),
            )));
        } else if let Some(edit) = &app.files.edit {
            for (index, line) in edit.lines().take(500).enumerate() {
                content.push_line(Line::from(vec![
                    Span::styled(format!("{:>4} │ ", index + 1), app.theme.muted_style()),
                    Span::raw(line.to_owned()),
                ]));
            }
        }
        if app.files.editing {
            content.push_line(Line::from(Span::styled(
                "Ctrl+S enregistrer · Échap quitter l'édition",
                Style::default().fg(app.theme.warning),
            )));
        } else {
            let _ = inner_width;
        }
        return content;
    }
    let nav_count = app.files.nav_count();
    for row in 0..nav_count {
        let Some(nav) = app.files.nav_entry(row) else {
            continue;
        };
        let style = Style::default()
            .fg(app.theme.accent)
            .add_modifier(Modifier::BOLD);
        let spans = vec![Span::styled(nav.label().to_owned(), style)];
        let line_index = content.lines.len();
        content.push_line(styled_selection_line(
            app,
            spans,
            inner_width,
            row == app.files.selected,
        ));
        content.push_hit(line_index, None, PanelTarget::FilesEntry(row));
    }
    for (index, entry) in app.files.entries.iter().enumerate() {
        let row = nav_count + index;
        let selected = row == app.files.selected;
        let suffix = if entry.is_dir { "/" } else { "" };
        let style = if entry.is_dir {
            Style::default()
                .fg(app.theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        let spans = vec![Span::styled(format!("{}{suffix}", entry.path), style)];
        let line_index = content.lines.len();
        content.push_line(styled_selection_line(app, spans, inner_width, selected));
        content.push_hit(line_index, None, PanelTarget::FilesEntry(row));
    }
    if app.files.entries.is_empty() {
        content.push_line(Line::from(Span::styled(
            " Aucun fichier (r recharger)",
            app.theme.muted_style(),
        )));
    }
    content
}

/// Onglets de filtre du panneau Activité (filtre, libellé, libellé abrégé).
const ACTIVITY_TABS: [(ActivityFilter, &str, &str); 3] = [
    (ActivityFilter::All, "Tout", "Tout"),
    (ActivityFilter::Tools, "Outils", "Out."),
    (ActivityFilter::Errors, "Erreurs", "Err."),
];

/// Largeur du marqueur de sélection (`▎ ` ou deux espaces).
const ACTIVITY_MARKER_WIDTH: usize = 2;
/// Largeur de la colonne d'icône (icône + espace).
const ACTIVITY_ICON_WIDTH: usize = 2;
/// Largeur de la colonne de libellé de type.
const ACTIVITY_LABEL_WIDTH: usize = 6;
/// Préfixe complet d'une entrée : marqueur + icône + libellé + espace.
const ACTIVITY_PREFIX_WIDTH: usize =
    ACTIVITY_MARKER_WIDTH + ACTIVITY_ICON_WIDTH + ACTIVITY_LABEL_WIDTH + 1;
/// Préfixe réduit (panneau étroit) : marqueur + icône.
const ACTIVITY_COMPACT_PREFIX_WIDTH: usize = ACTIVITY_MARKER_WIDTH + ACTIVITY_ICON_WIDTH;
/// En dessous de cette largeur interne, le libellé de type est masqué.
const ACTIVITY_LABEL_MIN_WIDTH: usize = 26;
/// Nombre maximal de lignes visuelles occupées par une entrée.
const ACTIVITY_MAX_LINES: usize = 3;

/// Contenu du panneau Activité : en-tête fixe (onglets + filet) et corps
/// défilant (entrées), avec les cibles cliquables associées.
struct ActivityContent {
    header_lines: Vec<Line<'static>>,
    header_hits: Vec<PanelHit>,
    body_lines: Vec<Line<'static>>,
    body_hits: Vec<PanelHit>,
    /// Décalage vertical du corps, en lignes visuelles.
    scroll: u16,
}

fn draw_activity_panel(frame: &mut Frame, app: &mut App, inner: Rect) {
    let content = activity_content(app, inner.width as usize, inner.height);
    app.layout.panel_inner = Some(inner);
    let mut targets = Vec::new();

    let header_height = (content.header_lines.len() as u16).min(inner.height);
    if header_height > 0 {
        let header_area = Rect::new(inner.x, inner.y, inner.width, header_height);
        targets.extend(screen_targets(
            header_area,
            &content.header_lines,
            &content.header_hits,
            0,
        ));
        frame.render_widget(Paragraph::new(content.header_lines), header_area);
    }

    let body_area = Rect::new(
        inner.x,
        inner.y + header_height,
        inner.width,
        inner.height.saturating_sub(header_height),
    );
    if body_area.height > 0 && !content.body_lines.is_empty() {
        targets.extend(screen_targets(
            body_area,
            &content.body_lines,
            &content.body_hits,
            content.scroll,
        ));
        let paragraph = Paragraph::new(content.body_lines)
            .scroll((content.scroll, 0))
            .wrap(Wrap { trim: false });
        frame.render_widget(paragraph, body_area);
    }
    app.layout.panel_targets = targets;
}

fn activity_content(app: &mut App, inner_width: usize, inner_height: u16) -> ActivityContent {
    // Garde-fou : la sélection porte toujours sur une entrée visible.
    app.activity.normalize_selection();
    let mut header_lines = Vec::new();
    let mut header_hits = Vec::new();
    if inner_width > 0 && inner_height > 0 {
        let (spans, hits) = activity_tab_line(app, inner_width);
        header_lines.push(Line::from(spans));
        header_hits = hits;
    }
    // Filet discret entre les onglets et la liste (uniquement si la place suit).
    if inner_width > 0 && inner_height >= 3 {
        header_lines.push(Line::from(Span::styled(
            "─".repeat(inner_width),
            Style::default().fg(app.theme.border),
        )));
    }

    let viewport = usize::from(inner_height.saturating_sub(header_lines.len() as u16));
    let compact = inner_width < ACTIVITY_LABEL_MIN_WIDTH;
    let prefix_width = if compact {
        ACTIVITY_COMPACT_PREFIX_WIDTH
    } else {
        ACTIVITY_PREFIX_WIDTH
    };
    let message_width = inner_width.saturating_sub(prefix_width).max(1);

    let selected = app.activity.selected;
    let mut body_lines: Vec<Line<'static>> = Vec::new();
    let mut body_hits: Vec<PanelHit> = Vec::new();
    let mut selected_block: Option<(usize, usize)> = None;

    for index in app.activity.visible_indices() {
        let entry = &app.activity.entries[index];
        let (icon, label, color) = activity_kind_visuals(entry.kind, &app.theme);
        let message = normalize_activity_message(&entry.message);
        let chunks = wrap_activity_message(&message, message_width, ACTIVITY_MAX_LINES);
        let is_selected = index == selected;
        let first_line = body_lines.len();
        for (row, chunk) in chunks.iter().enumerate() {
            let mut spans: Vec<Span<'static>> = Vec::new();
            if row == 0 {
                spans.push(if is_selected {
                    Span::styled("▎ ", Style::default().fg(app.theme.accent))
                } else {
                    Span::raw("  ")
                });
                spans.push(Span::styled(format!("{icon} "), Style::default().fg(color)));
                if !compact {
                    spans.push(Span::styled(
                        format!("{label:<width$} ", width = ACTIVITY_LABEL_WIDTH),
                        Style::default().fg(color),
                    ));
                }
            } else {
                // Indentation suspendue : les lignes suivantes s'alignent sur le message.
                spans.push(Span::raw(" ".repeat(prefix_width)));
            }
            spans.push(Span::styled(
                chunk.clone(),
                Style::default().fg(app.theme.text),
            ));
            // Complète la ligne pour que la surbrillance couvre toute la largeur.
            let used: usize = spans.iter().map(Span::width).sum();
            if used < inner_width {
                spans.push(Span::raw(" ".repeat(inner_width - used)));
            }
            let mut line = Line::from(spans);
            if is_selected {
                line = line.style(app.theme.selected_style());
            }
            body_lines.push(line);
        }
        let span = chunks.len().max(1);
        body_hits.push(PanelHit {
            line: first_line,
            span,
            cols: None,
            target: PanelTarget::ActivityEntry(index),
        });
        if is_selected {
            selected_block = Some((first_line, span));
        }
    }

    if body_hits.is_empty() {
        let text = if app.activity.entries.is_empty() {
            " Aucune activité pour ce thread"
        } else {
            " Aucune entrée pour ce filtre"
        };
        body_lines.push(Line::from(Span::styled(text, app.theme.muted_style())));
    }

    // Viewport : la sélection reste toujours visible, le défilement ne bouge que
    // lorsque c'est nécessaire (comme une console qui suit le curseur).
    let total = body_lines.len();
    let mut scroll = usize::from(app.activity.scroll);
    match selected_block {
        Some((top, span)) if total > viewport && viewport > 0 => {
            let bottom = top + span;
            if span >= viewport || scroll > top {
                // Bloc plus haut que la vue, ou sélection au-dessus de la vue.
                scroll = top;
            } else if scroll + viewport < bottom {
                scroll = bottom - viewport;
            }
            scroll = scroll.min(total - viewport);
        }
        _ => scroll = 0,
    }
    let scroll = scroll.min(usize::from(u16::MAX)) as u16;
    app.activity.scroll = scroll;

    ActivityContent {
        header_lines,
        header_hits,
        body_lines,
        body_hits,
        scroll,
    }
}

/// Ligne d'onglets avec compteurs par filtre, et cibles cliquables alignées.
fn activity_tab_line(app: &App, inner_width: usize) -> (Vec<Span<'static>>, Vec<PanelHit>) {
    let row_width = |texts: &[String]| {
        texts
            .iter()
            .map(|text| UnicodeWidthStr::width(text.as_str()))
            .sum::<usize>()
            + texts.len().saturating_sub(1)
    };
    // Du plus lisible au plus compact : compteurs, libellés, libellés abrégés.
    let candidates: [Vec<String>; 3] = [
        ACTIVITY_TABS
            .iter()
            .map(|(filter, label, _)| format!(" {label} {} ", filter.count(&app.activity.entries)))
            .collect(),
        ACTIVITY_TABS
            .iter()
            .map(|(_, label, _)| format!(" {label} "))
            .collect(),
        ACTIVITY_TABS
            .iter()
            .map(|(_, _, short)| format!(" {short} "))
            .collect(),
    ];
    let mut texts = candidates[2].clone();
    for candidate in candidates {
        if row_width(&candidate) <= inner_width {
            texts = candidate;
            break;
        }
    }

    let mut spans = Vec::with_capacity(texts.len() * 2);
    let mut hits = Vec::with_capacity(ACTIVITY_TABS.len());
    let mut col: u16 = 0;
    for (index, (filter, _, _)) in ACTIVITY_TABS.iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw(" "));
            col += 1;
        }
        let width = UnicodeWidthStr::width(texts[index].as_str()) as u16;
        let style = if app.activity.filter == *filter {
            Style::default()
                .fg(app.theme.accent)
                .bg(app.theme.inline_code_bg)
                .add_modifier(Modifier::BOLD)
        } else {
            app.theme.muted_style()
        };
        spans.push(Span::styled(texts[index].clone(), style));
        hits.push(PanelHit {
            line: 0,
            span: 1,
            cols: Some((col, col + width)),
            target: PanelTarget::ActivityTab(*filter),
        });
        col += width;
    }
    (spans, hits)
}

/// Icône, libellé court et couleur d'un type d'entrée d'activité.
fn activity_kind_visuals(
    kind: ActivityKind,
    theme: &crate::theme::Theme,
) -> (&'static str, &'static str, Color) {
    match kind {
        ActivityKind::Tool => ("⚙", "Outil", theme.accent),
        ActivityKind::Error => ("✕", "Erreur", theme.error),
        ActivityKind::ProviderStderr => ("⚠", "stderr", theme.warning),
        ActivityKind::Checkpoint => ("✓", "Ckpt", theme.success),
        ActivityKind::Git => ("◆", "Git", theme.success),
        ActivityKind::Permission => ("●", "Permis", theme.warning),
        ActivityKind::Effect => ("✦", "Effet", theme.purple),
        ActivityKind::Info => ("•", "Info", theme.muted),
    }
}

/// Nettoie un message d'activité : retours à la ligne, tabulations et espaces
/// multiples ramenés à un espace simple, caractères de contrôle supprimés.
fn normalize_activity_message(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut pending_space = false;
    for ch in message.chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    out
}

/// Replie `text` sur au plus `max_lines` lignes d'au plus `width` colonnes.
/// La dernière ligne est terminée par « … » quand le message est tronqué.
fn wrap_activity_message(text: &str, width: usize, max_lines: usize) -> Vec<String> {
    if width == 0 || max_lines == 0 {
        return vec![String::new()];
    }
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for word in text.split(' ').filter(|word| !word.is_empty()) {
        let mut rest = word;
        loop {
            let rest_width = UnicodeWidthStr::width(rest);
            let current_width = UnicodeWidthStr::width(current.as_str());
            if current.is_empty() {
                if rest_width <= width {
                    current.push_str(rest);
                    break;
                }
                // Mot plus large que la ligne : découpage au caractère.
                let (head, tail) = split_at_width(rest, width);
                lines.push(head.to_owned());
                rest = tail;
                continue;
            }
            if current_width + 1 + rest_width <= width {
                current.push(' ');
                current.push_str(rest);
                break;
            }
            lines.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    if lines.len() > max_lines {
        lines.truncate(max_lines);
        let last = lines.pop().unwrap_or_default();
        lines.push(truncate_with_ellipsis(&last, width));
    }
    lines
}

/// Coupe `text` au plus près de `width` colonnes sans la dépasser (au moins un
/// caractère, pour toujours progresser).
fn split_at_width(text: &str, width: usize) -> (&str, &str) {
    let mut used = 0usize;
    for (offset, ch) in text.char_indices() {
        let char_width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + char_width > width && offset > 0 {
            return (&text[..offset], &text[offset..]);
        }
        used += char_width;
    }
    (text, "")
}

/// Tronque `text` pour tenir dans `width` colonnes en la terminant par « … ».
fn truncate_with_ellipsis(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let char_width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + char_width + 1 > width {
            break;
        }
        out.push(ch);
        used += char_width;
    }
    out.push('…');
    out
}

fn terminal_lines(app: &App) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if app.terminals.terminals.is_empty() {
        lines.push(Line::from(Span::styled(
            " Aucun terminal — 'n' pour en créer un",
            app.theme.muted_style(),
        )));
        return lines;
    }
    let mut tabs: Vec<Span<'static>> = Vec::new();
    for (index, terminal) in app.terminals.terminals.iter().enumerate() {
        let active = app.terminals.active.as_deref() == Some(terminal.id.as_str());
        let selected = index == app.terminals.selected;
        let label = format!(
            " {} {} ",
            terminal.title,
            if !terminal.alive {
                "✕"
            } else if active {
                "●"
            } else {
                "○"
            }
        );
        let style = if active {
            Style::default()
                .fg(app.theme.accent)
                .bg(app.theme.inline_code_bg)
                .add_modifier(Modifier::BOLD)
        } else if selected {
            Style::default()
                .fg(app.theme.text)
                .add_modifier(Modifier::BOLD)
        } else {
            app.theme.muted_style()
        };
        tabs.push(Span::styled(label, style));
        tabs.push(Span::raw(" "));
    }
    lines.push(Line::from(tabs));
    lines.push(Line::from(""));

    if let Some(active) = &app.terminals.active
        && let Some(parser) = app.terminals.parsers.get(active)
    {
        let screen = parser.screen();
        let (rows, cols) = screen.size();
        for row in 0..rows.get() {
            let mut text = String::new();
            for col in 0..cols.get() {
                if let Some(cell) = screen.cell(row, col) {
                    text.push_str(cell.contents());
                }
            }
            lines.push(Line::from(text.trim_end().to_owned()));
        }
    } else {
        lines.push(Line::from(Span::styled(
            "Entrée pour activer le terminal",
            app.theme.muted_style(),
        )));
    }
    lines
}

fn subagent_lines(app: &App) -> Vec<Line<'static>> {
    let subagents = app.subagents();
    if subagents.is_empty() {
        return vec![
            Line::from(""),
            Line::from(Span::styled(
                " Aucun sous-agent pour ce thread",
                app.theme.muted_style(),
            )),
        ];
    }
    let mut lines = Vec::new();
    for subagent in subagents {
        let color = match subagent.status {
            rucher_protocol::SubagentStatus::Completed => app.theme.success,
            rucher_protocol::SubagentStatus::Failed => app.theme.error,
            _ => app.theme.accent,
        };
        lines.push(Line::from(vec![
            Span::styled(" ● ", Style::default().fg(color)),
            Span::styled(
                subagent.name.clone(),
                Style::default()
                    .fg(app.theme.text)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("  {:?}", subagent.status), app.theme.muted_style()),
        ]));
        if let Some(summary) = &subagent.summary
            && !summary.is_empty()
        {
            lines.push(Line::from(vec![
                Span::raw("    "),
                Span::styled(summary.clone(), app.theme.muted_style()),
            ]));
        }
        lines.push(Line::from(""));
    }
    lines
}

fn checkpoint_lines(app: &App, inner_width: usize) -> Vec<Line<'static>> {
    let Some(detail) = &app.detail else {
        return vec![Line::from(Span::styled(
            " Aucun thread",
            app.theme.muted_style(),
        ))];
    };
    if detail.checkpoints.is_empty() {
        return vec![
            Line::from(""),
            Line::from(Span::styled(" Aucun checkpoint", app.theme.muted_style())),
        ];
    }
    detail
        .checkpoints
        .iter()
        .enumerate()
        .map(|(index, checkpoint)| {
            let sha: String = checkpoint.commit.chars().take(8).collect();
            let run: String = checkpoint.run_id.to_string().chars().take(8).collect();
            styled_selection_line(
                app,
                vec![
                    Span::styled(
                        format!("{sha}  "),
                        Style::default()
                            .fg(app.theme.accent)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(format!("run {run}"), app.theme.muted_style()),
                ],
                inner_width,
                index == app.checkpoints.selected,
            )
        })
        .collect()
}

fn settings_lines(app: &App, inner_width: usize) -> Vec<Line<'static>> {
    let Some(result) = &app.settings.result else {
        return vec![Line::from(Span::styled(
            " Chargement des paramètres…",
            app.theme.muted_style(),
        ))];
    };
    let field = |index: usize, label: &str, value: String, accent_value: bool| {
        styled_selection_line(
            app,
            vec![
                Span::styled(format!("{label:<22} "), app.theme.muted_style()),
                if accent_value {
                    Span::styled(value, Style::default().fg(app.theme.accent))
                } else {
                    Span::styled(value, Style::default().fg(app.theme.text))
                },
            ],
            inner_width,
            app.settings.selected == index,
        )
    };
    let follow_label = match result.defaults.follow_up_mode {
        rucher_protocol::FollowUpMode::Queue => "file d'attente (queue)",
        rucher_protocol::FollowUpMode::Steer => "guidage immédiat (steer)",
    };
    let mut lines = vec![
        field(0, "Suivi par défaut", follow_label.to_owned(), true),
        field(
            1,
            "Mode par défaut",
            runtime_mode_label(result.defaults.runtime_mode).to_owned(),
            true,
        ),
        field(
            2,
            "Worktree par défaut",
            if result.defaults.use_worktree {
                "oui"
            } else {
                "non"
            }
            .to_owned(),
            true,
        ),
        field(
            3,
            "Provider par défaut",
            result
                .defaults
                .provider_id
                .clone()
                .unwrap_or_else(|| "(dernier utilisé)".to_owned()),
            false,
        ),
        field(
            4,
            "Modèle par défaut",
            result
                .defaults
                .model_id
                .clone()
                .unwrap_or_else(|| "(défaut du provider)".to_owned()),
            false,
        ),
        Line::from(""),
        Line::from(Span::styled(
            " Providers ",
            Style::default()
                .fg(app.theme.text)
                .add_modifier(Modifier::BOLD),
        )),
    ];
    for provider in &result.providers {
        let color = if provider.available {
            app.theme.success
        } else {
            app.theme.error
        };
        lines.push(Line::from(vec![
            Span::styled("   ● ", Style::default().fg(color)),
            Span::styled(provider.id.clone(), Style::default().fg(app.theme.text)),
            Span::styled(
                format!("  {}", provider.detail.as_deref().unwrap_or("")),
                app.theme.muted_style(),
            ),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled(" Données : ", app.theme.muted_style()),
        Span::styled(result.data_dir.clone(), app.theme.muted_style()),
    ]));
    lines.push(Line::from(vec![
        Span::styled(" Config  : ", app.theme.muted_style()),
        Span::styled(result.config_path.clone(), app.theme.muted_style()),
    ]));
    lines
}
