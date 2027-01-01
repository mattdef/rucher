use super::*;

/// Nombre maximal de fichiers listés dans le panneau Diff : la liste est bornée
/// pour que le patch du fichier sélectionné reste visible sans défilement.
const DIFF_MAX_FILE_ROWS: usize = 8;
/// Hauteur minimale réservée au patch du fichier sélectionné.
const DIFF_MIN_PATCH_ROWS: usize = 4;
/// Nombre maximal de lignes de patch affichées pour un fichier.
const DIFF_MAX_PATCH_LINES: usize = 400;

/// Contenu du panneau Diff : en-tête fixe (périmètre, statistiques, filtre),
/// liste fenêtrée des fichiers visibles et patch du fichier sélectionné.
pub(super) struct DiffPanelContent {
    pub(super) head_lines: Vec<Line<'static>>,
    pub(super) head_hits: Vec<PanelHit>,
    pub(super) list_lines: Vec<Line<'static>>,
    pub(super) list_hits: Vec<PanelHit>,
    pub(super) patch_lines: Vec<Line<'static>>,
}

pub(super) fn draw_diff_panel(frame: &mut Frame, app: &mut App, inner: Rect) {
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

pub(super) fn diff_content(
    app: &mut App,
    inner_width: usize,
    inner_height: usize,
) -> DiffPanelContent {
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
pub(super) fn diff_empty_lines(app: &App) -> Vec<Line<'static>> {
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
pub(super) fn shorten_path(path: &str, width: usize) -> String {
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
