use super::*;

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

pub(super) fn file_lines(app: &App, inner_width: usize) -> PanelContent {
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
