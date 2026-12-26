use super::*;

pub(super) fn draw_sidebar(frame: &mut Frame, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::Sidebar;
    type SectionPredicate = fn(&rucher_protocol::ThreadSummary) -> bool;
    let sections: [(&str, SectionPredicate); 5] = [
        ("Épinglés", |thread| thread.pinned),
        ("Actifs", |thread| {
            !thread.archived && !thread.pinned && !thread.settled && thread.snoozed_until.is_none()
        }),
        ("En pause", |thread| {
            !thread.archived && !thread.pinned && thread.snoozed_until.is_some()
        }),
        ("Terminés", |thread| {
            !thread.archived && !thread.pinned && thread.settled
        }),
        ("Archivés", |thread| thread.archived),
    ];

    let mut items: Vec<ListItem<'static>> = Vec::new();
    let mut row_threads: Vec<Option<usize>> = Vec::new();
    let mut selected_row: Option<usize> = None;
    for (title, predicate) in sections {
        let matching: Vec<(usize, &rucher_protocol::ThreadSummary)> = app
            .threads
            .iter()
            .enumerate()
            .filter(|(_, thread)| predicate(thread))
            .collect();
        if matching.is_empty() {
            continue;
        }
        items.push(ListItem::new(Line::from(Span::styled(
            format!("{title} · {}", matching.len()),
            app.theme.muted_style().add_modifier(Modifier::BOLD),
        ))));
        row_threads.push(None);
        for (index, thread) in matching {
            if index == app.selected {
                selected_row = Some(items.len());
            }
            let (icon, icon_color) = match thread.status {
                ThreadStatus::Running => (spinner(app), app.theme.accent),
                ThreadStatus::WaitingPermission => ("!", app.theme.warning),
                ThreadStatus::Idle => ("○", app.theme.muted),
            };
            let is_selected = index == app.selected;
            let title_style = if is_selected {
                Style::default()
                    .fg(app.theme.text)
                    .add_modifier(Modifier::BOLD)
            } else if thread.unread {
                Style::default()
                    .fg(app.theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            let mut spans = vec![
                Span::styled(icon, Style::default().fg(icon_color)),
                Span::raw(" "),
            ];
            if app.marked.contains(&thread.id) {
                spans.push(Span::styled("✓ ", Style::default().fg(app.theme.success)));
            }
            spans.push(Span::styled(thread.title.clone(), title_style));
            if thread.unread {
                spans.push(Span::styled(" ●", Style::default().fg(app.theme.accent)));
            }
            items.push(ListItem::new(Line::from(spans)));
            row_threads.push(Some(index));
        }
    }

    if items.is_empty() {
        items.push(ListItem::new(Line::from(Span::styled(
            "Aucun thread",
            app.theme.muted_style(),
        ))));
        items.push(ListItem::new(Line::from(Span::styled(
            "Ctrl+N pour créer",
            app.theme.muted_style(),
        ))));
        row_threads.push(None);
        row_threads.push(None);
    }

    let project_name = app
        .current_project()
        .map(|project| project.name.as_str())
        .unwrap_or("aucun projet");
    let title = Line::from(vec![
        Span::styled(
            " Threads ",
            Style::default()
                .fg(if focused {
                    app.theme.accent
                } else {
                    app.theme.text
                })
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("{} ", app.threads.len()), app.theme.muted_style()),
        Span::styled(format!("· {project_name} "), app.theme.muted_style()),
    ]);
    let mut block = pane_block(app, focused).title_top(title);
    block = if focused {
        block.title_bottom(Line::from(key_hints_spans(
            app,
            &[("↑↓", "sélection"), ("Entrée", "ouvrir")],
        )))
    } else {
        block.title_bottom(Line::from(Span::styled(
            " F4 threads · F6 composer ",
            app.theme.muted_style(),
        )))
    };
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let list = List::new(items)
        .highlight_symbol(Line::from(Span::styled(
            "▎ ",
            Style::default()
                .fg(app.theme.accent)
                .add_modifier(Modifier::BOLD),
        )))
        .highlight_spacing(HighlightSpacing::Always)
        .highlight_style(app.theme.selected_style());
    let mut state = ListState::default().with_selected(if app.threads.is_empty() {
        None
    } else {
        selected_row
    });
    frame.render_stateful_widget(list, inner, &mut state);
    app.layout.sidebar_inner = inner;
    app.layout.sidebar_offset = state.offset();
    app.layout.sidebar_rows = row_threads;
}
