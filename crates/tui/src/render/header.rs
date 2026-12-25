use super::*;

fn runtime_mode_short(mode: RuntimeMode) -> &'static str {
    match mode {
        RuntimeMode::ReadOnly => "lecture seule",
        RuntimeMode::AutoAcceptEdits => "édits auto",
        RuntimeMode::Auto => "auto",
        RuntimeMode::FullAccess => "accès complet",
    }
}

pub(super) fn draw_header(frame: &mut Frame, app: &App, area: Rect) {
    let bar_style = app.theme.surface_style();
    frame.render_widget(Paragraph::new("").style(bar_style), area);

    let mut left = vec![
        Span::styled(" ⬡ rucher ", app.theme.badge_style(app.theme.accent)),
        Span::raw(" "),
    ];
    if let Some(detail) = &app.detail {
        if let Some(project) = app
            .projects
            .iter()
            .find(|project| project.id == detail.summary.project_id)
        {
            left.push(Span::styled(
                project.name.clone(),
                Style::default()
                    .fg(app.theme.text)
                    .add_modifier(Modifier::BOLD),
            ));
            if let Some(worktree) = &detail.summary.worktree {
                left.push(Span::styled(
                    format!(" · {}", worktree.branch),
                    app.theme.muted_style(),
                ));
            } else if !project.is_git {
                left.push(Span::styled(" · local", app.theme.muted_style()));
            }
        } else {
            left.push(Span::styled(
                detail.summary.provider_id.clone(),
                app.theme.muted_style(),
            ));
        }
    } else if let Some(project) = app.projects.first() {
        left.push(Span::styled(
            project.name.clone(),
            Style::default()
                .fg(app.theme.text)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        left.push(Span::styled("Aucun projet", app.theme.muted_style()));
    }

    let connection_style = if app.connected {
        app.theme.badge_style(app.theme.success)
    } else {
        app.theme.badge_style(app.theme.error)
    };
    let connection_label = if app.connected {
        " ● connecté "
    } else {
        " ○ hors ligne "
    };
    let mut right = Vec::new();
    if let Some(detail) = &app.detail {
        right.push(Span::styled(
            detail.summary.model_id.clone(),
            Style::default().fg(app.theme.accent),
        ));
        right.push(Span::styled(" · ", app.theme.muted_style()));
        right.push(Span::styled(
            runtime_mode_short(detail.summary.runtime_mode).to_owned(),
            app.theme.muted_style(),
        ));
        right.push(Span::raw("  "));
    }
    right.push(Span::styled(connection_label, connection_style));
    right.push(Span::raw(" "));

    let right_width = Line::from(right.clone()).width() as u16;
    let left_max = area.width.saturating_sub(right_width + 2) as usize;
    let left_line = Line::from(left);
    let left_line = if left_line.width() > left_max {
        Line::from(truncate_width(&left_line.to_string(), left_max))
    } else {
        left_line
    };
    frame.render_widget(Paragraph::new(left_line).style(bar_style), area);
    if right_width < area.width {
        let right_rect = Rect {
            x: area.right().saturating_sub(right_width),
            y: area.y,
            width: right_width,
            height: 1,
        };
        frame.render_widget(
            Paragraph::new(Line::from(right)).style(bar_style),
            right_rect,
        );
    }
}
