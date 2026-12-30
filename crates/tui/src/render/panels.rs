use super::*;

use std::collections::VecDeque;

/// Cible cliquable exprimée en ligne logique et colonnes du contenu du panneau.
#[derive(Debug, Clone, Copy)]
struct PanelHit {
    line: usize,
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
        self.hits.push(PanelHit { line, cols, target });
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
        Panel::Diff => diff_lines(app, inner.width as usize),
        Panel::Files => file_lines(app, inner.width as usize),
        Panel::Activity => activity_lines(app, inner.width as usize),
        Panel::Terminal => PanelContent::plain(terminal_lines(app)),
        Panel::Subagents => PanelContent::plain(subagent_lines(app)),
        Panel::Checkpoints => PanelContent::plain(checkpoint_lines(app, inner.width as usize)),
        Panel::Settings => PanelContent::plain(settings_lines(app, inner.width as usize)),
    };
    let scroll = match app.panel {
        Panel::Diff => app.diff.scroll,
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
        let top = top - scroll_i;
        let bottom = top + heights[hit.line];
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
            ("Entrée", "diff"),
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

fn diff_lines(app: &App, inner_width: usize) -> PanelContent {
    let Some(diff) = &app.diff.summary else {
        return PanelContent::plain(vec![
            Line::from(""),
            Line::from(Span::styled(
                "  Aucun diff chargé",
                Style::default()
                    .fg(app.theme.text)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                "  Ouvrez un thread Git puis appuyez sur d ou r.",
                app.theme.muted_style(),
            )),
        ]);
    };
    let scope = match app.diff.scope {
        DiffScope::Uncommitted => "non commité",
        DiffScope::Turn => "dernier tour",
        DiffScope::Branch => "branche vs base",
        DiffScope::Commit => "commit",
    };
    let scope_width = UnicodeWidthStr::width(scope) as u16;
    let mut content = PanelContent::default();
    content.push_line(Line::from(vec![
        Span::raw(" "),
        Span::styled(scope, Style::default().fg(app.theme.accent)),
        Span::styled(
            format!("  ·  {} fichier(s)  ", diff.files.len()),
            app.theme.muted_style(),
        ),
        Span::styled(
            format!("+{}", diff.total_additions),
            Style::default().fg(app.theme.success),
        ),
        Span::raw(" "),
        Span::styled(
            format!("-{}", diff.total_deletions),
            Style::default().fg(app.theme.error),
        ),
    ]));
    content.push_hit(0, Some((1, 1 + scope_width)), PanelTarget::DiffScope);
    if let Some(find) = &app.diff.find
        && !find.is_empty()
    {
        content.push_line(Line::from(vec![
            Span::raw(" "),
            Span::styled(
                format!("filtre: {find}"),
                Style::default().fg(app.theme.warning),
            ),
        ]));
    }
    content.push_line(Line::from(""));

    let filter = app.diff.find.clone().unwrap_or_default().to_lowercase();
    let files: Vec<(usize, &FileDiff)> = diff
        .files
        .iter()
        .enumerate()
        .filter(|(_, file)| {
            filter.is_empty()
                || file.path.to_lowercase().contains(&filter)
                || file
                    .patch
                    .as_deref()
                    .is_some_and(|patch| patch.to_lowercase().contains(&filter))
        })
        .collect();
    for (index, file) in &files {
        let selected = *index == app.diff.selected_file;
        let (status_label, status_color) = match file.status {
            FileStatus::Added | FileStatus::Untracked => ("A", app.theme.success),
            FileStatus::Modified => ("M", app.theme.warning),
            FileStatus::Deleted => ("D", app.theme.error),
            FileStatus::Renamed => ("R", app.theme.accent),
            FileStatus::Copied => ("C", app.theme.accent),
            FileStatus::Conflicted => ("!", app.theme.error),
            FileStatus::Typechange | FileStatus::Other => ("·", app.theme.muted),
        };
        let spans = vec![
            Span::styled(
                format!("{status_label} "),
                Style::default()
                    .fg(status_color)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(file.path.clone(), Style::default().fg(app.theme.text)),
            Span::styled(
                format!(
                    "  +{} -{}{}",
                    file.additions,
                    file.deletions,
                    if file.truncated { " (tronqué)" } else { "" }
                ),
                app.theme.muted_style(),
            ),
        ];
        let line_index = content.lines.len();
        content.push_line(styled_selection_line(app, spans, inner_width, selected));
        content.push_hit(line_index, None, PanelTarget::DiffFile(*index));
    }
    if let Some(file) = diff.files.get(app.diff.selected_file) {
        content.push_line(Line::from(""));
        if file.binary {
            content.push_line(Line::from(Span::styled(
                " (fichier binaire)",
                app.theme.muted_style(),
            )));
        } else if let Some(patch) = &file.patch {
            for line in patch.lines().take(400) {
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
                content.push_line(Line::from(Span::styled(line.to_owned(), style)));
            }
        }
    }
    content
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
    for (index, entry) in app.files.entries.iter().enumerate() {
        let selected = index == app.files.selected;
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
        content.push_hit(line_index, None, PanelTarget::FilesEntry(index));
    }
    if app.files.entries.is_empty() {
        content.push_line(Line::from(Span::styled(
            " Aucun fichier (r recharger)",
            app.theme.muted_style(),
        )));
    }
    content
}

fn activity_lines(app: &App, inner_width: usize) -> PanelContent {
    let tab = |filter: ActivityFilter, label: &str| {
        if app.activity.filter == filter {
            Span::styled(
                format!(" {label} "),
                Style::default()
                    .fg(app.theme.accent)
                    .bg(app.theme.inline_code_bg)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            Span::styled(format!(" {label} "), app.theme.muted_style())
        }
    };
    let mut content = PanelContent::default();
    content.push_line(Line::from(vec![
        tab(ActivityFilter::All, "Tout"),
        Span::raw(" "),
        tab(ActivityFilter::Tools, "Outils"),
        Span::raw(" "),
        tab(ActivityFilter::Errors, "Erreurs"),
        Span::styled(
            format!("  {}", app.activity.entries.len()),
            app.theme.muted_style(),
        ),
    ]));
    let mut col: u16 = 0;
    for (index, (filter, label)) in [
        (ActivityFilter::All, "Tout"),
        (ActivityFilter::Tools, "Outils"),
        (ActivityFilter::Errors, "Erreurs"),
    ]
    .into_iter()
    .enumerate()
    {
        if index > 0 {
            col += 1; // espace entre les onglets
        }
        let width = UnicodeWidthStr::width(label) as u16 + 2;
        content.push_hit(
            0,
            Some((col, col + width)),
            PanelTarget::ActivityTab(filter),
        );
        col += width;
    }
    content.push_line(Line::from(""));
    for (index, entry) in app.activity.entries.iter().enumerate() {
        if !app.activity.filter.matches(entry.kind) {
            continue;
        }
        let (label, color) = match entry.kind {
            ActivityKind::Error => ("Erreur", app.theme.error),
            ActivityKind::Tool => ("Outil", app.theme.accent),
            ActivityKind::Checkpoint => ("Checkpoint", app.theme.success),
            ActivityKind::Git => ("Git", app.theme.success),
            ActivityKind::Permission => ("Permission", app.theme.warning),
            ActivityKind::ProviderStderr => ("stderr", app.theme.warning),
            ActivityKind::Effect => ("Effet", app.theme.purple),
            ActivityKind::Info => ("Info", app.theme.muted),
        };
        let spans = vec![
            Span::styled(format!("{label:<11}  "), Style::default().fg(color)),
            Span::raw(entry.message.clone()),
        ];
        let line_index = content.lines.len();
        content.push_line(styled_selection_line(
            app,
            spans,
            inner_width,
            index == app.activity.selected,
        ));
        content.push_hit(line_index, None, PanelTarget::ActivityEntry(index));
    }
    if content.lines.len() <= 2 {
        content.push_line(Line::from(Span::styled(
            " Aucune entrée pour ce filtre",
            app.theme.muted_style(),
        )));
    }
    content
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
