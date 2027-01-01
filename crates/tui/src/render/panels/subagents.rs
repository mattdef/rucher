use super::*;

pub(super) fn subagent_lines(app: &App) -> Vec<Line<'static>> {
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
