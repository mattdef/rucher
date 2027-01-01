use std::collections::HashMap;

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Clear, HighlightSpacing, List, ListItem, ListState, Padding, Paragraph,
    Scrollbar, ScrollbarOrientation, ScrollbarState, Wrap,
};
use rucher_protocol::{
    ActivityEntry, ActivityKind, DiffScope, FileDiff, FileStatus, Message, MessageAttachment,
    MessageId, MessageRole, Run, RunId, RuntimeMode, SubagentInfo, SubagentStatus, ThreadStatus,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::commands::palette_items;
use crate::keymap::{ALL_ACTIONS, action_label, display_chord};
use crate::markdown;
use crate::state::{
    ActivityFilter, App, FilePromptAction, Focus, LayoutState, Overlay, PaletteMode, Panel,
    PanelTarget, ToastKind,
};
use crate::update::runtime_mode_label;

mod composer;
mod header;
mod overlays;
mod panels;
mod sidebar;
mod status;
mod transcript;

use composer::{composer_height, draw_composer, draw_mention_menu, draw_slash_menu};
use header::draw_header;
use overlays::{draw_overlay, draw_toasts};
use panels::draw_panel;
use sidebar::draw_sidebar;
use status::{draw_plan, draw_queue, draw_status};
use transcript::draw_transcript;

const SPINNER_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    app.layout = LayoutState::default();
    if area.width < 60 || area.height < 15 {
        frame.render_widget(Paragraph::new("Fenêtre trop petite"), area);
        return;
    }

    let queue_height = if app.queue_state.turns.is_empty() {
        0
    } else {
        (app.queue_state.turns.len().min(3) as u16) + 2
    };
    let plan_height = if app.plan.is_empty() {
        0
    } else {
        (app.plan.len().min(4) + 2) as u16
    };
    let composer_h = composer_height(app, area.width);

    let constraints = vec![
        Constraint::Length(1), // en-tête
        Constraint::Min(5),    // corps principal
        Constraint::Length(queue_height),
        Constraint::Length(plan_height),
        Constraint::Length(1), // respiration avant le composer
        Constraint::Length(composer_h),
        Constraint::Length(1), // respiration avant la barre de statut
        Constraint::Length(1), // barre de statut
    ];
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);

    let header_area = chunks[0];
    let main_area = chunks[1];
    let queue_area = chunks[2];
    let plan_area = chunks[3];
    let composer_area = chunks[5];
    let status_area = chunks[7];

    draw_header(frame, app, header_area);

    let sidebar_width = if main_area.width < 90 { 24 } else { 30 };
    let main = if app.panel != Panel::None {
        Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Length(sidebar_width),
                Constraint::Percentage(38),
                Constraint::Min(20),
            ])
            .spacing(1)
            .split(main_area)
    } else {
        Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(sidebar_width), Constraint::Min(20)])
            .spacing(1)
            .split(main_area)
    };

    app.layout.sidebar = main[0];
    app.layout.transcript = main[1];
    app.layout.composer = composer_area;
    app.layout.panel = if app.panel != Panel::None {
        Some(main[2])
    } else {
        None
    };

    draw_sidebar(frame, app, main[0]);
    draw_transcript(frame, app, main[1]);
    if app.panel != Panel::None {
        draw_panel(frame, app, main[2]);
    }
    if queue_height > 0 {
        draw_queue(frame, app, queue_area);
    }
    if plan_height > 0 {
        draw_plan(frame, app, plan_area);
    }
    draw_composer(frame, app, composer_area);
    draw_status(frame, app, status_area);
    draw_toasts(frame, app, main_area);
    draw_slash_menu(frame, app, composer_area);
    draw_mention_menu(frame, app, composer_area);
    if app.overlay != Overlay::None {
        draw_overlay(frame, app);
    }
}

fn pane_block(app: &App, focused: bool) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(app.theme.border_style(focused))
        .padding(Padding::horizontal(1))
}

fn spinner(app: &App) -> &'static str {
    SPINNER_FRAMES[app.spinner_tick % SPINNER_FRAMES.len()]
}

fn truncate_width(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(text) <= max_width {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut width = 0usize;
    for ch in text.chars() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if width + cw + 1 > max_width {
            break;
        }
        out.push(ch);
        width += cw;
    }
    out.push('…');
    out
}

fn key_hints_spans(app: &App, hints: &[(&str, &str)]) -> Vec<Span<'static>> {
    let mut spans = vec![Span::raw(" ")];
    for (index, (key, label)) in hints.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled("  ", app.theme.muted_style()));
        }
        spans.push(Span::styled(
            (*key).to_owned(),
            Style::default()
                .fg(app.theme.accent)
                .add_modifier(Modifier::BOLD),
        ));
        if !label.is_empty() {
            spans.push(Span::styled(format!(" {label}"), app.theme.muted_style()));
        }
    }
    spans.push(Span::raw(" "));
    spans
}

fn attachment_label(attachment: &MessageAttachment) -> String {
    match attachment {
        MessageAttachment::File { path, label } => label.clone().unwrap_or_else(|| path.clone()),
        MessageAttachment::Quote {
            path,
            start_line,
            end_line,
            ..
        } => format!("{path}:{start_line}-{end_line}"),
        MessageAttachment::Thread { title, .. } => format!("thread « {title} »"),
        MessageAttachment::Model {
            provider_id,
            model_id,
        } => format!("{provider_id}/{model_id}"),
        MessageAttachment::Project { name, .. } => format!("projet {name}"),
        MessageAttachment::PullRequest { reference } => format!("PR {reference}"),
        MessageAttachment::Image { label, .. } => {
            label.clone().unwrap_or_else(|| "image".to_owned())
        }
    }
}

fn styled_selection_line(
    app: &App,
    mut spans: Vec<Span<'static>>,
    inner_width: usize,
    selected: bool,
) -> Line<'static> {
    let prefix = if selected {
        Span::styled("▎ ", Style::default().fg(app.theme.accent))
    } else {
        Span::raw("  ")
    };
    let prefix_w = prefix.width();
    let used: usize = spans.iter().map(|span| span.width()).sum();
    spans.insert(0, prefix);
    if selected && used + prefix_w < inner_width {
        let pad = inner_width - (used + prefix_w);
        spans.push(Span::styled(" ".repeat(pad), app.theme.selected_style()));
    }
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachment_label_for_images() {
        let with_label = MessageAttachment::Image {
            blob: "a".repeat(64),
            mime_type: "image/png".to_owned(),
            label: Some("capture.png".to_owned()),
            size: 10,
        };
        assert_eq!(attachment_label(&with_label), "capture.png");
        let without_label = MessageAttachment::Image {
            blob: "b".repeat(64),
            mime_type: "image/jpeg".to_owned(),
            label: None,
            size: 10,
        };
        assert_eq!(attachment_label(&without_label), "image");
    }
}
