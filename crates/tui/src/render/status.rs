use super::*;

pub(super) fn draw_queue(frame: &mut Frame, app: &App, area: Rect) {
    let block = pane_block(app, false)
        .title_top(Line::from(vec![
            Span::styled(
                " File d'attente ",
                Style::default()
                    .fg(app.theme.text)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{} ", app.queue_state.turns.len()),
                app.theme.muted_style(),
            ),
        ]))
        .title_bottom(Line::from(key_hints_spans(
            app,
            &[("Ctrl+Q", "gérer la file")],
        )));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height == 0 {
        return;
    }
    let items: Vec<ListItem<'static>> = app
        .queue_state
        .turns
        .iter()
        .enumerate()
        .map(|(index, turn)| {
            let content = turn.message.content.replace('\n', " ");
            ListItem::new(Line::from(vec![
                Span::styled(format!("{}. ", index + 1), app.theme.muted_style()),
                Span::raw(content),
            ]))
        })
        .collect();
    let list = List::new(items)
        .highlight_symbol(Line::from(Span::styled(
            "▎ ",
            Style::default().fg(app.theme.accent),
        )))
        .highlight_spacing(HighlightSpacing::Always)
        .highlight_style(app.theme.selected_style());
    let mut state = ListState::default().with_selected(Some(
        app.queue_state
            .selected
            .min(app.queue_state.turns.len().saturating_sub(1)),
    ));
    frame.render_stateful_widget(list, inner, &mut state);
}

pub(super) fn draw_plan(frame: &mut Frame, app: &App, area: Rect) {
    let total = app.plan.len();
    let done = app
        .plan
        .iter()
        .filter(|entry| entry.status == rucher_protocol::PlanEntryStatus::Completed)
        .count();
    let block = pane_block(app, false).title_top(Line::from(vec![
        Span::styled(
            " Plan ",
            Style::default()
                .fg(app.theme.text)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("{done}/{total} "), app.theme.muted_style()),
    ]));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height == 0 || inner.width == 0 {
        return;
    }
    let inner_width = inner.width as usize;
    // Au plus 4 lignes internes : au-delà de 4 entrées, la dernière ligne
    // visible annonce les entrées restantes.
    let overflow = (total > 4).then_some(total - 3);
    let visible = overflow.map_or(total.min(4), |_| 3);
    let mut lines: Vec<Line<'static>> = Vec::new();
    for entry in app.plan.iter().take(visible) {
        let (marker, style) = match entry.status {
            rucher_protocol::PlanEntryStatus::Completed => {
                ("[x]", Style::default().fg(app.theme.success))
            }
            rucher_protocol::PlanEntryStatus::InProgress => (
                "[~]",
                Style::default()
                    .fg(app.theme.warning)
                    .add_modifier(Modifier::BOLD),
            ),
            rucher_protocol::PlanEntryStatus::Pending => ("[ ]", app.theme.muted_style()),
        };
        let content = entry.content.replace('\n', " ");
        let content = truncate_width(&content, inner_width.saturating_sub(marker.len() + 1));
        lines.push(Line::from(vec![
            Span::styled(format!("{marker} "), style),
            Span::raw(content),
        ]));
    }
    if let Some(remaining) = overflow {
        lines.push(Line::from(Span::styled(
            format!("… +{remaining} autre(s)"),
            app.theme.muted_style(),
        )));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

pub(super) fn draw_status(frame: &mut Frame, app: &App, area: Rect) {
    let bar_style = app.theme.surface_style();
    frame.render_widget(Paragraph::new("").style(bar_style), area);

    let (mode_label, mode_color) = if app.panel == Panel::Terminal && app.terminals.input_focus {
        (" TERMINAL ".to_owned(), app.theme.purple)
    } else {
        match app.focus {
            Focus::Composer if app.queue_state.edit_run.is_some() => {
                (" ÉDIT FILE ".to_owned(), app.theme.warning)
            }
            Focus::Composer => (" ÉDITION ".to_owned(), app.theme.accent),
            Focus::Transcript => (" NAVIGATION ".to_owned(), app.theme.warning),
            Focus::Sidebar => (" THREADS ".to_owned(), app.theme.purple),
            Focus::Panel => (
                format!(" {} ", app.panel.title().to_uppercase()),
                app.theme.purple,
            ),
        }
    };
    let badge = Span::styled(mode_label.clone(), app.theme.badge_style(mode_color));

    let status_color = app
        .toasts
        .last()
        .map(|toast| match toast.kind {
            ToastKind::Error => app.theme.error,
            ToastKind::Success => app.theme.success,
            ToastKind::Info => app.theme.text,
        })
        .unwrap_or(app.theme.text);

    let hints: Vec<(&str, &str)> = match app.focus {
        Focus::Composer => vec![("Ctrl+N", "thread"), ("Ctrl+K", "palette"), ("?", "aide")],
        Focus::Transcript => vec![
            ("Entrée", "écrire"),
            ("PgHaut", "défiler"),
            ("Ctrl+K", "palette"),
            ("?", "aide"),
        ],
        Focus::Sidebar => vec![
            ("↑↓", "choisir"),
            ("Entrée", "ouvrir"),
            ("Ctrl+N", "nouveau"),
        ],
        Focus::Panel => vec![
            ("F3", "suivant"),
            ("Échap", "fermer"),
            ("Ctrl+K", "palette"),
        ],
    };
    let right_line = Line::from(key_hints_spans(app, &hints));
    let right_width = right_line.width() as u16;
    let badge_width = badge.width() as u16;
    let left_space = area.width.saturating_sub(badge_width + right_width + 4) as usize;

    let mut status_text = format!("  {}  ", app.status);
    status_text = truncate_width(&status_text, left_space);
    let left_line = Line::from(vec![
        badge,
        Span::styled(status_text, Style::default().fg(status_color)),
    ]);
    frame.render_widget(Paragraph::new(left_line).style(bar_style), area);
    if right_width < area.width {
        frame.render_widget(
            Paragraph::new(right_line).style(bar_style),
            Rect {
                x: area.right().saturating_sub(right_width),
                y: area.y,
                width: right_width,
                height: 1,
            },
        );
    }
}
