use super::*;

pub(super) fn terminal_lines(app: &App) -> Vec<Line<'static>> {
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
