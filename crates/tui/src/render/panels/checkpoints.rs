use super::*;

pub(super) fn checkpoint_lines(app: &App, inner_width: usize) -> Vec<Line<'static>> {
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
