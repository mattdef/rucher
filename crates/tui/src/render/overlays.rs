use super::*;

pub(super) fn draw_toasts(frame: &mut Frame, app: &App, area: Rect) {
    if app.toasts.is_empty() || app.overlay != Overlay::None {
        return;
    }
    let toasts: Vec<_> = app.toasts.iter().rev().take(3).collect();
    let width = toasts
        .iter()
        .map(|toast| UnicodeWidthStr::width(toast.message.as_str()) + 6)
        .max()
        .unwrap_or(24)
        .clamp(24, (area.width as usize).saturating_sub(4).max(24)) as u16;
    let width = width.min(area.width.saturating_sub(2).max(1));
    let height = (toasts.len() as u16) + 2;
    if area.height <= height || area.width <= width {
        return;
    }
    let popup = Rect {
        x: area.right().saturating_sub(width + 1),
        y: area.bottom().saturating_sub(height + 1),
        width,
        height,
    };
    let accent = match toasts.first().map(|t| t.kind) {
        Some(ToastKind::Error) => app.theme.error,
        Some(ToastKind::Success) => app.theme.success,
        _ => app.theme.accent,
    };
    frame.render_widget(Clear, popup);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(accent))
        .style(app.theme.surface_style());
    let lines: Vec<Line<'static>> = toasts
        .iter()
        .map(|toast| {
            let color = match toast.kind {
                ToastKind::Info => app.theme.accent,
                ToastKind::Success => app.theme.success,
                ToastKind::Error => app.theme.error,
            };
            Line::from(vec![
                Span::styled("● ", Style::default().fg(color)),
                Span::styled(
                    truncate_width(&toast.message, width.saturating_sub(6) as usize),
                    Style::default().fg(app.theme.text),
                ),
            ])
        })
        .collect();
    frame.render_widget(Paragraph::new(lines).block(block), popup);
}

fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width.saturating_sub(2)).max(1);
    let height = height.min(area.height.saturating_sub(2)).max(1);
    Rect {
        x: area.x + area.width.saturating_sub(width) / 2,
        y: area.y + area.height.saturating_sub(height) / 2,
        width,
        height,
    }
}

struct OverlayView {
    title: String,
    border: Color,
    lines: Vec<Line<'static>>,
    bottom_hints: Vec<Span<'static>>,
    fixed_width: Option<u16>,
    fixed_height: Option<u16>,
    cursor: Option<(u16, u16)>, // position relative au contenu interne (col, row)
}

fn overlay_block(app: &App, view: &OverlayView) -> Block<'static> {
    let mut block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(view.border))
        .style(app.theme.surface_style())
        .title_top(Line::from(Span::styled(
            format!(" {} ", view.title),
            Style::default()
                .fg(view.border)
                .add_modifier(Modifier::BOLD),
        )))
        .padding(Padding::horizontal(1));
    if !view.bottom_hints.is_empty() {
        block = block.title_bottom(Line::from(view.bottom_hints.clone()));
    }
    block
}

pub(super) fn draw_overlay(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    let view = build_overlay_view(app);
    let block = overlay_block(app, &view);

    let inner_width_hint = view
        .lines
        .iter()
        .map(|line| line.width())
        .max()
        .unwrap_or(0)
        .max(24) as u16;
    let width = view
        .fixed_width
        .unwrap_or_else(|| inner_width_hint.saturating_add(6).clamp(44, 92))
        .min(area.width.saturating_sub(2).max(1));
    let content_lines = view.lines.len() as u16;
    let desired_height = content_lines
        .saturating_add(2)
        .clamp(4, area.height.saturating_sub(4).max(4));
    let height = view
        .fixed_height
        .unwrap_or(desired_height)
        .min(area.height.saturating_sub(2).max(1));

    let popup = centered_rect(area, width, height);
    frame.render_widget(Clear, popup);
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let scroll = if app.overlay == Overlay::Help {
        app.overlay_scroll
    } else {
        0
    };
    let visible: Vec<Line<'static>> = view
        .lines
        .iter()
        .skip(scroll as usize)
        .take(inner.height as usize)
        .cloned()
        .collect();
    frame.render_widget(Paragraph::new(visible), inner);

    if let Some((col, row)) = view.cursor {
        let row = row.saturating_sub(scroll);
        if row < inner.height {
            let cx = inner
                .x
                .saturating_add(col.min(inner.width.saturating_sub(1)));
            let cy = inner.y.saturating_add(row);
            frame.set_cursor_position((cx, cy));
        }
    }
}

fn wrap_text(text: &str, max_width: usize) -> Vec<String> {
    let max_width = max_width.max(1);
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut current_width = 0usize;
    for token in text.split_whitespace() {
        let token_width = UnicodeWidthStr::width(token);
        let separator = usize::from(!current.is_empty());
        if current_width + separator + token_width <= max_width {
            if separator == 1 {
                current.push(' ');
                current_width += 1;
            }
            current.push_str(token);
            current_width += token_width;
            continue;
        }
        if !current.is_empty() {
            lines.push(std::mem::take(&mut current));
            current_width = 0;
        }
        if token_width <= max_width {
            current.push_str(token);
            current_width = token_width;
            continue;
        }
        for ch in token.chars() {
            let ch_width = UnicodeWidthChar::width(ch).unwrap_or(0);
            if !current.is_empty() && current_width + ch_width > max_width {
                lines.push(std::mem::take(&mut current));
                current_width = 0;
            }
            current.push(ch);
            current_width += ch_width;
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn catalog_error_lines(app: &App, message: &str, max_width: usize) -> Vec<Line<'static>> {
    let style = Style::default()
        .fg(app.theme.error)
        .add_modifier(Modifier::BOLD);
    let body_width = max_width.saturating_sub(3).max(8);
    wrap_text(message, body_width)
        .into_iter()
        .enumerate()
        .map(|(index, text)| {
            let prefix = if index == 0 { " ! " } else { "   " };
            Line::from(vec![Span::styled(prefix, style), Span::styled(text, style)])
        })
        .collect()
}

fn field_row(
    app: &App,
    field_index: usize,
    current_field: usize,
    label: &str,
    value: String,
    inner_width: usize,
) -> Line<'static> {
    let selected = field_index == current_field;
    let value_style = if selected {
        Style::default()
            .fg(app.theme.accent)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(app.theme.text)
    };
    styled_selection_line(
        app,
        vec![
            Span::styled(format!("{label:<14} "), app.theme.muted_style()),
            Span::styled(value, value_style),
        ],
        inner_width,
        selected,
    )
}

mod dialogs;
mod forms;
mod lists;
mod setup;

fn build_overlay_view(app: &mut App) -> OverlayView {
    match app.overlay {
        Overlay::Help => lists::help_view(app),
        Overlay::Permission => dialogs::permission_view(app),
        Overlay::Commit => dialogs::commit_view(app),
        Overlay::AddProject => dialogs::add_project_view(app),
        Overlay::Projects => lists::projects_view(app),
        Overlay::NewThread => forms::new_thread_view(app),
        Overlay::Palette => lists::palette_view(app),
        Overlay::Queue => lists::queue_view(app),
        Overlay::ThreadSettings => forms::thread_settings_view(app),
        Overlay::MessageActions => lists::message_actions_view(app),
        Overlay::Rename => dialogs::rename_view(app),
        Overlay::Confirm => dialogs::confirm_view(app),
        Overlay::ReviewComment => forms::review_comment_view(app),
        Overlay::DiffFind => dialogs::diff_find_view(app),
        Overlay::TranscriptSearch => dialogs::transcript_search_view(app),
        Overlay::FilePrompt => dialogs::file_prompt_view(app),
        Overlay::Setup => setup::setup_view(app),
        Overlay::None => dialogs::none_view(app),
    }
}
