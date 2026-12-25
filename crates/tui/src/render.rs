use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Clear, HighlightSpacing, List, ListItem, ListState, Padding, Paragraph,
    Scrollbar, ScrollbarOrientation, ScrollbarState, Wrap,
};
use rucher_protocol::{
    ActivityKind, DiffScope, FileDiff, FileStatus, MessageAttachment, MessageRole, RuntimeMode,
    ThreadStatus,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::commands::palette_items;
use crate::keymap::{ALL_ACTIONS, action_label, display_chord};
use crate::markdown;
use crate::state::{
    ActivityFilter, App, Focus, LayoutState, Overlay, PaletteMode, Panel, ToastKind,
};
use crate::update::runtime_mode_label;

const SPINNER_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    app.layout = LayoutState::default();
    if area.width < 60 || area.height < 15 {
        frame.render_widget(Paragraph::new("Fenêtre trop petite"), area);
        return;
    }

    let queue_height = if app.queue.is_empty() {
        0
    } else {
        (app.queue.len().min(3) as u16) + 2
    };
    let composer_h = composer_height(app, area.width);

    let mut constraints = vec![
        Constraint::Length(1), // en-tête
        Constraint::Min(5),    // corps principal
        Constraint::Length(queue_height),
        Constraint::Length(1), // respiration avant le composer
        Constraint::Length(composer_h),
        Constraint::Length(1), // respiration avant la barre de statut
        Constraint::Length(1), // barre de statut
    ];
    if queue_height == 0 {
        constraints[2] = Constraint::Length(0);
    }
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);

    let header_area = chunks[0];
    let main_area = chunks[1];
    let queue_area = chunks[2];
    let composer_area = chunks[4];
    let status_area = chunks[6];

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
    draw_composer(frame, app, composer_area);
    draw_status(frame, app, status_area);
    draw_toasts(frame, app, main_area);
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

fn runtime_mode_short(mode: RuntimeMode) -> &'static str {
    match mode {
        RuntimeMode::ReadOnly => "lecture seule",
        RuntimeMode::AutoAcceptEdits => "édits auto",
        RuntimeMode::Auto => "auto",
        RuntimeMode::FullAccess => "accès complet",
    }
}

fn format_tokens(count: u64) -> String {
    if count < 1_000 {
        count.to_string()
    } else if count < 1_000_000 {
        format!("{:.1}k", count as f64 / 1_000.0)
    } else {
        format!("{:.1}M", count as f64 / 1_000_000.0)
    }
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

fn draw_header(frame: &mut Frame, app: &App, area: Rect) {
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

fn composer_height(app: &App, terminal_width: u16) -> u16 {
    let inner_width = terminal_width.saturating_sub(4).max(1) as usize;
    let text = &app.composer.text;
    let lines: usize = if text.is_empty() {
        1
    } else {
        text.split('\n')
            .map(|line| {
                let chars: Vec<char> = line.chars().collect();
                let widths: Vec<usize> = chars
                    .iter()
                    .map(|ch| {
                        if *ch == '\t' {
                            4
                        } else {
                            UnicodeWidthChar::width(*ch).unwrap_or(0)
                        }
                    })
                    .collect();
                let spaces: Vec<bool> = chars.iter().map(|ch| *ch == ' ').collect();
                crate::transcript::wrap_ranges(&widths, &spaces, inner_width, 0).len()
            })
            .sum::<usize>()
            .max(1)
    };
    let chip_lines = usize::from(!app.composer.chips.is_empty());
    ((lines + chip_lines).min(8) as u16)
        .saturating_add(2)
        .clamp(3, 10)
}

fn draw_sidebar(frame: &mut Frame, app: &mut App, area: Rect) {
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

fn draw_transcript(frame: &mut Frame, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::Transcript;
    let mut transcript: Vec<Line<'static>> = Vec::new();
    let search = app
        .transcript
        .search
        .clone()
        .map(|query| query.to_lowercase());
    let mut cache = std::mem::take(&mut app.render_cache);

    if let Some(detail) = &app.detail {
        for message in &detail.messages {
            if !transcript.is_empty() {
                transcript.push(Line::default());
            }
            let (label, color, icon) = match message.role {
                MessageRole::User => ("Vous", app.theme.user, "●"),
                MessageRole::Assistant => ("Assistant", app.theme.assistant, "✦"),
                MessageRole::System => ("Système", app.theme.muted, "•"),
            };
            let matched = search
                .as_ref()
                .is_some_and(|query| message.content.to_lowercase().contains(query));
            let label_style = if matched {
                Style::default()
                    .fg(app.theme.warning)
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else {
                Style::default().fg(color).add_modifier(Modifier::BOLD)
            };
            let mut header_spans = vec![
                Span::styled(icon, Style::default().fg(color)),
                Span::styled(format!(" {label}"), label_style),
            ];
            if let Some(usage) = message.usage {
                header_spans.push(Span::styled(
                    format!(
                        "   {}↓ {}↑",
                        format_tokens(usage.input_tokens),
                        format_tokens(usage.output_tokens)
                    ),
                    app.theme.muted_style(),
                ));
            }
            transcript.push(Line::from(header_spans));

            if !app.zen_mode || message.role == MessageRole::User {
                let lines = match cache.get(&message.id) {
                    Some((len, lines)) if *len == message.content.len() => lines.clone(),
                    _ => {
                        let lines = markdown::render_markdown(&message.content, &app.theme);
                        cache.insert(message.id, (message.content.len(), lines.clone()));
                        lines
                    }
                };
                append_role_lines(&mut transcript, lines, message.role, &app.theme);
            }
            for attachment in &message.attachments {
                transcript.push(Line::from(vec![
                    Span::raw("  "),
                    Span::styled("↳ ", Style::default().fg(app.theme.accent)),
                    Span::styled(attachment_label(attachment), app.theme.muted_style()),
                ]));
            }
        }

        if app.show_tool_calls && !app.zen_mode {
            let tools: Vec<_> = app
                .activity
                .entries
                .iter()
                .filter(|entry| entry.kind == ActivityKind::Tool)
                .collect();
            if !tools.is_empty() {
                transcript.push(Line::default());
                if tools.len() > 30 {
                    transcript.push(Line::from(Span::styled(
                        format!(
                            "  … {} appels d'outil plus tôt (panneau Activité : {})",
                            tools.len() - 30,
                            "a"
                        ),
                        app.theme.muted_style(),
                    )));
                }
                for entry in tools.iter().rev().take(30).rev() {
                    transcript.push(Line::from(vec![
                        Span::raw("  "),
                        Span::styled("⚙ ", Style::default().fg(app.theme.accent)),
                        Span::styled(entry.message.clone(), app.theme.muted_style()),
                    ]));
                }
            }
        }

        let streaming_active: Vec<_> = detail
            .runs
            .iter()
            .filter(|run| {
                app.streaming
                    .get(&run.id)
                    .is_some_and(|text| !text.is_empty())
                    || app.thinking.get(&run.id).is_some_and(|t| !t.is_empty())
            })
            .collect();
        for run in detail.runs.iter() {
            let stream_text = app.streaming.get(&run.id).filter(|t| !t.is_empty());
            let thought = app.thinking.get(&run.id).filter(|t| !t.is_empty());
            if !streaming_active.iter().any(|r| r.id == run.id) && run.error.is_none() {
                continue;
            }
            if !transcript.is_empty() {
                transcript.push(Line::default());
            }
            if stream_text.is_some() || run.error.is_some() || thought.is_some() {
                let active_label = if stream_text.is_some() {
                    " répond…"
                } else {
                    " réfléchit…"
                };
                transcript.push(Line::from(vec![
                    Span::raw("  "),
                    Span::styled("✦", Style::default().fg(app.theme.assistant)),
                    Span::styled(
                        " Assistant",
                        Style::default()
                            .fg(app.theme.assistant)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!(" {}{active_label}", spinner(app)),
                        Style::default()
                            .fg(app.theme.accent)
                            .add_modifier(Modifier::ITALIC),
                    ),
                ]));
            }
            if let Some(thought) = thought {
                let summary = thought.split_whitespace().collect::<Vec<_>>().join(" ");
                let summary = truncate_width(&summary, 160);
                transcript.push(Line::from(vec![
                    Span::raw("  "),
                    Span::styled("◇ ", app.theme.muted_style()),
                    Span::styled(
                        summary,
                        app.theme.muted_style().add_modifier(Modifier::ITALIC),
                    ),
                ]));
            }
            if let Some(text) = stream_text {
                let lines = markdown::render_markdown(text, &app.theme);
                append_role_lines(&mut transcript, lines, MessageRole::Assistant, &app.theme);
            }
            if let Some(error) = &run.error {
                transcript.push(Line::from(vec![
                    Span::raw("  "),
                    Span::styled("✕ ", Style::default().fg(app.theme.error)),
                    Span::styled(
                        format!("Run échoué : {error}"),
                        Style::default().fg(app.theme.error),
                    ),
                ]));
            }
        }

        if transcript.is_empty() {
            transcript.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    "Nouvelle conversation",
                    Style::default()
                        .fg(app.theme.text)
                        .add_modifier(Modifier::BOLD),
                ),
            ]));
            transcript.push(Line::from(""));
            transcript.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    "Écrivez un message ci-dessous pour démarrer.",
                    app.theme.muted_style(),
                ),
            ]));
            transcript.push(Line::from(vec![
                Span::raw("  "),
                Span::styled("Ctrl+M", Style::default().fg(app.theme.accent)),
                Span::styled(" modèle/mode   ", app.theme.muted_style()),
                Span::styled("/", Style::default().fg(app.theme.accent)),
                Span::styled(" commandes dans le message", app.theme.muted_style()),
            ]));
        }
    } else {
        transcript.push(Line::from(""));
        transcript.push(Line::from(vec![
            Span::raw("  "),
            Span::styled(
                "Aucun thread sélectionné",
                Style::default()
                    .fg(app.theme.text)
                    .add_modifier(Modifier::BOLD),
            ),
        ]));
        transcript.push(Line::from(""));
        transcript.push(Line::from(vec![
            Span::raw("  "),
            Span::styled("Ctrl+N", Style::default().fg(app.theme.accent)),
            Span::styled(" créer un thread    ", app.theme.muted_style()),
            Span::styled("Ctrl+K", Style::default().fg(app.theme.accent)),
            Span::styled(" palette de commandes", app.theme.muted_style()),
        ]));
        transcript.push(Line::from(vec![
            Span::raw("  "),
            Span::styled("Ctrl+P", Style::default().fg(app.theme.accent)),
            Span::styled(
                " ajouter un projet ou un dépôt Git",
                app.theme.muted_style(),
            ),
        ]));
    }

    if cache.len() > 500 {
        cache.clear();
    }
    app.render_cache = cache;

    let title_text = app
        .detail
        .as_ref()
        .map(|detail| detail.summary.title.clone())
        .unwrap_or_else(|| "Transcript".to_owned());
    let mut title_spans = vec![Span::styled(
        format!(" {title_text} "),
        Style::default()
            .fg(if focused {
                app.theme.accent
            } else {
                app.theme.text
            })
            .add_modifier(Modifier::BOLD),
    )];
    if let Some(query) = &app.transcript.search {
        title_spans.push(Span::styled(
            format!(" recherche: {query} "),
            Style::default().fg(app.theme.warning),
        ));
    }
    if !app.transcript.follow {
        title_spans.push(Span::styled(
            " défilé ".to_owned(),
            Style::default().fg(app.theme.warning),
        ));
    }

    let mut block = pane_block(app, focused).title_top(Line::from(title_spans));
    if let Some(detail) = &app.detail {
        block = block.title_top(
            Line::from(Span::styled(
                format!(" {} messages ", detail.messages.len()),
                app.theme.muted_style(),
            ))
            .right_aligned(),
        );
    }
    block = if !app.transcript.follow {
        block.title_bottom(Line::from(Span::styled(
            " ↓ End pour suivre le flux ",
            Style::default().fg(app.theme.warning),
        )))
    } else if focused {
        block.title_bottom(Line::from(key_hints_spans(
            app,
            &[
                ("Entrée", "écrire"),
                ("PgHaut/PgBas", "défiler"),
                ("/", "rechercher"),
            ],
        )))
    } else {
        block.title_bottom(Line::from(key_hints_spans(
            app,
            &[("F5", "focus"), ("/", "rechercher")],
        )))
    };

    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let text_width = inner.width.saturating_sub(1).max(1);
    let inner_height = inner.height as usize;
    let visual_rows = crate::transcript::virtualize(&transcript, text_width as usize);
    let max_scroll = crate::transcript::max_scroll(visual_rows.len(), inner_height);
    app.transcript.max_scroll = max_scroll;
    let scroll_y = if app.transcript.follow {
        max_scroll
    } else {
        app.transcript.scroll.min(max_scroll)
    };
    let visible = crate::transcript::window(&visual_rows, scroll_y as usize, inner_height);
    frame.render_widget(
        Paragraph::new(visible),
        Rect {
            x: inner.x,
            y: inner.y,
            width: text_width,
            height: inner.height,
        },
    );

    if max_scroll > 0 {
        let mut state = ScrollbarState::new(max_scroll as usize).position(scroll_y as usize);
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .thumb_symbol("█")
                .track_symbol(Some("│"))
                .begin_symbol(None)
                .end_symbol(None)
                .thumb_style(Style::default().fg(app.theme.muted))
                .track_style(app.theme.muted_style().fg(app.theme.border)),
            Rect {
                x: inner.x + text_width,
                y: inner.y,
                width: 1,
                height: inner.height,
            },
            &mut state,
        );
    }
}

fn append_role_lines(
    out: &mut Vec<Line<'static>>,
    lines: Vec<Line<'static>>,
    role: MessageRole,
    theme: &crate::theme::Theme,
) {
    for line in lines {
        let mut spans = Vec::with_capacity(line.spans.len() + 1);
        match role {
            MessageRole::User => {
                spans.push(Span::styled("▎ ", Style::default().fg(theme.user)));
            }
            MessageRole::Assistant => {
                spans.push(Span::raw("  "));
            }
            MessageRole::System => {
                spans.push(Span::styled("  ", theme.muted_style()));
            }
        }
        spans.extend(line.spans);
        out.push(Line::from(spans));
    }
}

fn draw_queue(frame: &mut Frame, app: &App, area: Rect) {
    let block = pane_block(app, false)
        .title_top(Line::from(vec![
            Span::styled(
                " File d'attente ",
                Style::default()
                    .fg(app.theme.text)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("{} ", app.queue.len()), app.theme.muted_style()),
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
        .queue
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
        app.queue_selected.min(app.queue.len().saturating_sub(1)),
    ));
    frame.render_stateful_widget(list, inner, &mut state);
}

fn draw_status(frame: &mut Frame, app: &App, area: Rect) {
    let bar_style = app.theme.surface_style();
    frame.render_widget(Paragraph::new("").style(bar_style), area);

    let (mode_label, mode_color) = if app.panel == Panel::Terminal && app.terminals.input_focus {
        (" TERMINAL ".to_owned(), app.theme.purple)
    } else {
        match app.focus {
            Focus::Composer if app.queue_edit_run.is_some() => {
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

/// Construit les lignes visuelles du composer et la position écran relative de la zone interne du curseur.
fn build_composer_lines(app: &App, inner_width: usize) -> (Vec<Line<'static>>, (usize, usize)) {
    let cursor_byte = app.composer.cursor.min(app.composer.text.len());
    let cursor_char = app.composer.text[..cursor_byte].chars().count();
    let mut lines: Vec<Line<'static>> = Vec::new();

    if !app.composer.chips.is_empty() {
        let mut chip_spans = Vec::new();
        for (index, chip) in app.composer.chips.iter().enumerate() {
            if index > 0 {
                chip_spans.push(Span::raw(" "));
            }
            chip_spans.push(Span::styled(
                format!(" ▪ {} ", attachment_label(chip)),
                if app.theme.no_color {
                    Style::default().add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                        .fg(app.theme.accent)
                        .bg(app.theme.inline_code_bg)
                },
            ));
        }
        lines.push(Line::from(chip_spans));
    }

    if app.composer.text.is_empty() {
        lines.push(Line::from(Span::styled(
            "Écrire un message…  (/ commandes, @fichier)",
            app.theme.muted_style().add_modifier(Modifier::ITALIC),
        )));
        let y = if app.composer.chips.is_empty() { 0 } else { 1 };
        return (lines, (0, y));
    }

    let mut global_char_offset = 0usize;
    let mut cursor_target: Option<(usize, usize)> = None;

    for logical in app.composer.text.split('\n') {
        let chars: Vec<char> = logical.chars().collect();
        let line_char_start = global_char_offset;
        let line_char_end = global_char_offset + chars.len();
        let raw_widths: Vec<usize> = chars
            .iter()
            .map(|ch| {
                if *ch == '\t' {
                    4
                } else {
                    UnicodeWidthChar::width(*ch).unwrap_or(0)
                }
            })
            .collect();
        let raw_spaces: Vec<bool> = chars.iter().map(|ch| *ch == ' ').collect();
        let ranges = crate::transcript::wrap_ranges(&raw_widths, &raw_spaces, inner_width, 0);

        for (start, end) in ranges {
            let row_text: String = chars[start..end]
                .iter()
                .map(|ch| crate::transcript::display_char(*ch))
                .collect();
            lines.push(Line::from(row_text));
            if cursor_target.is_none()
                && cursor_char >= line_char_start + start
                && (cursor_char < line_char_start + end
                    || (line_char_end == global_char_offset + chars.len()
                        && cursor_char <= line_char_end))
            {
                let col = crate::transcript::width_between(&chars, start, cursor_char.min(end));
                cursor_target = Some((col, lines.len() - 1));
            }
        }
        global_char_offset = line_char_end + 1; // + '\n'
        if cursor_char == line_char_end && cursor_target.is_none() {
            let col = crate::transcript::width_between(&chars, 0, chars.len());
            cursor_target = Some((col, lines.len() - 1));
        }
    }

    let target = cursor_target.unwrap_or_else(|| {
        let last = lines.len().saturating_sub(1);
        let last_w = lines.get(last).map(|l| l.width()).unwrap_or(0);
        (last_w, last)
    });
    (lines, target)
}

fn draw_composer(frame: &mut Frame, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::Composer;
    let title = if app.queue_edit_run.is_some() {
        Line::from(Span::styled(
            " Édition message en file ",
            Style::default()
                .fg(app.theme.warning)
                .add_modifier(Modifier::BOLD),
        ))
    } else {
        Line::from(Span::styled(
            " Message ",
            Style::default()
                .fg(if focused {
                    app.theme.accent
                } else {
                    app.theme.text
                })
                .add_modifier(Modifier::BOLD),
        ))
    };

    let mut block = pane_block(app, focused).title_top(title);
    if !app.composer.text.is_empty() {
        let count = app.composer.text.matches('\n').count() + 1;
        block = block.title_top(
            Line::from(Span::styled(
                format!(" {count} ligne{} ", if count > 1 { "s" } else { "" }),
                app.theme.muted_style(),
            ))
            .right_aligned(),
        );
    }
    block = if focused {
        block
            .title_bottom(Line::from(key_hints_spans(
                app,
                &[("Entrée", "envoyer"), ("Maj+Entrée", "nouvelle ligne")],
            )))
            .title_bottom(
                Line::from(Span::styled(" Ctrl+K palette ", app.theme.muted_style()))
                    .right_aligned(),
            )
    } else {
        block.title_bottom(Line::from(key_hints_spans(
            app,
            &[("F6", "écrire"), ("Échap", "navigation")],
        )))
    };

    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let (lines, (cursor_col, cursor_row)) = build_composer_lines(app, inner.width as usize);
    let visible_height = inner.height as usize;
    let mut scroll = app.composer.scroll as usize;
    if cursor_row < scroll {
        scroll = cursor_row;
    } else if cursor_row >= scroll + visible_height {
        scroll = cursor_row + 1 - visible_height;
    }
    let max_scroll = lines.len().saturating_sub(visible_height);
    scroll = scroll.min(max_scroll);
    app.composer.scroll = scroll as u16;

    let visible: Vec<Line<'static>> = lines
        .iter()
        .skip(scroll)
        .take(visible_height)
        .cloned()
        .collect();
    frame.render_widget(Paragraph::new(visible), inner);

    if focused && app.overlay == Overlay::None {
        let cx = inner
            .x
            .saturating_add(cursor_col.min(inner.width.saturating_sub(1) as usize) as u16);
        let cy = inner
            .y
            .saturating_add((cursor_row.saturating_sub(scroll)) as u16)
            .min(inner.bottom().saturating_sub(1));
        frame.set_cursor_position((cx, cy));
    }
}

fn draw_panel(frame: &mut Frame, app: &mut App, area: Rect) {
    if app.panel == Panel::Terminal {
        app.terminal_desired = (
            area.width.saturating_sub(2).max(20),
            area.height.saturating_sub(4).max(5),
        );
    }
    let focused = app.focus == Focus::Panel;
    let block = pane_block(app, focused)
        .title_top(Line::from(Span::styled(
            format!(" {} ", app.panel.title()),
            Style::default()
                .fg(if focused {
                    app.theme.accent
                } else {
                    app.theme.text
                })
                .add_modifier(Modifier::BOLD),
        )))
        .title_bottom(Line::from(panel_hints(app)));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let lines = match app.panel {
        Panel::None => Vec::new(),
        Panel::Diff => diff_lines(app, inner.width as usize),
        Panel::Files => file_lines(app, inner.width as usize),
        Panel::Activity => activity_lines(app, inner.width as usize),
        Panel::Terminal => terminal_lines(app),
        Panel::Subagents => subagent_lines(app),
        Panel::Checkpoints => checkpoint_lines(app, inner.width as usize),
        Panel::Settings => settings_lines(app, inner.width as usize),
    };
    let scroll = match app.panel {
        Panel::Diff => app.diff.scroll,
        _ => 0,
    };
    let mut paragraph = Paragraph::new(lines).scroll((scroll, 0));
    if app.panel != Panel::Terminal {
        paragraph = paragraph.wrap(Wrap { trim: false });
    }
    frame.render_widget(paragraph, inner);
}

fn panel_hints(app: &App) -> Vec<Span<'static>> {
    match app.panel {
        Panel::None => Vec::new(),
        Panel::Diff => key_hints_spans(
            app,
            &[
                ("↑↓", "fichier"),
                ("s", "scope"),
                ("f", "filtre"),
                ("Échap", ""),
            ],
        ),
        Panel::Files => key_hints_spans(
            app,
            &[
                ("Entrée", "ouvrir"),
                ("e", "éditer"),
                ("a", "joindre"),
                ("Échap", ""),
            ],
        ),
        Panel::Activity => key_hints_spans(
            app,
            &[
                ("f", "filtre"),
                ("Entrée", "diff"),
                ("r", "recharger"),
                ("Échap", ""),
            ],
        ),
        Panel::Terminal => key_hints_spans(
            app,
            &[
                ("Entrée", "activer"),
                ("n", "nouveau"),
                ("x", "fermer"),
                ("Échap", ""),
            ],
        ),
        Panel::Subagents => key_hints_spans(app, &[("Échap", "fermer le panneau")]),
        Panel::Checkpoints => {
            key_hints_spans(app, &[("Entrée", "rollback"), ("d", "diff"), ("Échap", "")])
        }
        Panel::Settings => key_hints_spans(
            app,
            &[("←→", "modifier"), ("s", "enregistrer"), ("Échap", "")],
        ),
    }
}

fn diff_lines(app: &App, inner_width: usize) -> Vec<Line<'static>> {
    let Some(diff) = &app.diff.summary else {
        return vec![
            Line::from(""),
            Line::from(Span::styled(
                "  Aucun diff chargé",
                Style::default()
                    .fg(app.theme.text)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                "  Ouvrez un thread Git puis appuyez sur d ou r.",
                app.theme.muted_style(),
            )),
        ];
    };
    let scope = match app.diff.scope {
        DiffScope::Uncommitted => "non commité",
        DiffScope::Turn => "dernier tour",
        DiffScope::Branch => "branche vs base",
        DiffScope::Commit => "commit",
    };
    let mut lines = vec![Line::from(vec![
        Span::raw(" "),
        Span::styled(scope, Style::default().fg(app.theme.accent)),
        Span::styled(
            format!("  ·  {} fichier(s)  ", diff.files.len()),
            app.theme.muted_style(),
        ),
        Span::styled(
            format!("+{}", diff.total_additions),
            Style::default().fg(app.theme.success),
        ),
        Span::raw(" "),
        Span::styled(
            format!("-{}", diff.total_deletions),
            Style::default().fg(app.theme.error),
        ),
    ])];
    if let Some(find) = &app.diff.find
        && !find.is_empty()
    {
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled(
                format!("filtre: {find}"),
                Style::default().fg(app.theme.warning),
            ),
        ]));
    }
    lines.push(Line::from(""));

    let filter = app.diff.find.clone().unwrap_or_default().to_lowercase();
    let files: Vec<(usize, &FileDiff)> = diff
        .files
        .iter()
        .enumerate()
        .filter(|(_, file)| {
            filter.is_empty()
                || file.path.to_lowercase().contains(&filter)
                || file
                    .patch
                    .as_deref()
                    .is_some_and(|patch| patch.to_lowercase().contains(&filter))
        })
        .collect();
    for (index, file) in &files {
        let selected = *index == app.diff.selected_file;
        let (status_label, status_color) = match file.status {
            FileStatus::Added | FileStatus::Untracked => ("A", app.theme.success),
            FileStatus::Modified => ("M", app.theme.warning),
            FileStatus::Deleted => ("D", app.theme.error),
            FileStatus::Renamed => ("R", app.theme.accent),
            FileStatus::Copied => ("C", app.theme.accent),
            FileStatus::Conflicted => ("!", app.theme.error),
            FileStatus::Typechange | FileStatus::Other => ("·", app.theme.muted),
        };
        let spans = vec![
            Span::styled(
                format!("{status_label} "),
                Style::default()
                    .fg(status_color)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(file.path.clone(), Style::default().fg(app.theme.text)),
            Span::styled(
                format!(
                    "  +{} -{}{}",
                    file.additions,
                    file.deletions,
                    if file.truncated { " (tronqué)" } else { "" }
                ),
                app.theme.muted_style(),
            ),
        ];
        lines.push(styled_selection_line(app, spans, inner_width, selected));
    }
    if let Some(file) = diff.files.get(app.diff.selected_file) {
        lines.push(Line::from(""));
        if file.binary {
            lines.push(Line::from(Span::styled(
                " (fichier binaire)",
                app.theme.muted_style(),
            )));
        } else if let Some(patch) = &file.patch {
            for line in patch.lines().take(400) {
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
                lines.push(Line::from(Span::styled(line.to_owned(), style)));
            }
        }
    }
    lines
}

fn file_lines(app: &App, inner_width: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if let Some(content) = &app.files.content {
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
        lines.push(Line::from(header));
        lines.push(Line::from(""));
        if content.binary {
            lines.push(Line::from(Span::styled(
                "(fichier binaire)",
                app.theme.muted_style(),
            )));
        } else if let Some(edit) = &app.files.edit {
            for (index, line) in edit.lines().take(500).enumerate() {
                lines.push(Line::from(vec![
                    Span::styled(format!("{:>4} │ ", index + 1), app.theme.muted_style()),
                    Span::raw(line.to_owned()),
                ]));
            }
        }
        if app.files.editing {
            lines.push(Line::from(Span::styled(
                "Ctrl+S enregistrer · Échap quitter l'édition",
                Style::default().fg(app.theme.warning),
            )));
        } else {
            let _ = inner_width;
        }
        return lines;
    }
    for (index, entry) in app.files.entries.iter().enumerate() {
        let selected = index == app.files.selected;
        let suffix = if entry.is_dir { "/" } else { "" };
        let style = if entry.is_dir {
            Style::default()
                .fg(app.theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        let spans = vec![Span::styled(format!("{}{suffix}", entry.path), style)];
        lines.push(styled_selection_line(app, spans, inner_width, selected));
    }
    if app.files.entries.is_empty() {
        lines.push(Line::from(Span::styled(
            " Aucun fichier (r recharger)",
            app.theme.muted_style(),
        )));
    }
    lines
}

fn activity_lines(app: &App, inner_width: usize) -> Vec<Line<'static>> {
    let tab = |filter: ActivityFilter, label: &str| {
        if app.activity.filter == filter {
            Span::styled(
                format!(" {label} "),
                Style::default()
                    .fg(app.theme.accent)
                    .bg(app.theme.inline_code_bg)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            Span::styled(format!(" {label} "), app.theme.muted_style())
        }
    };
    let mut lines = vec![
        Line::from(vec![
            tab(ActivityFilter::All, "Tout"),
            Span::raw(" "),
            tab(ActivityFilter::Tools, "Outils"),
            Span::raw(" "),
            tab(ActivityFilter::Errors, "Erreurs"),
            Span::styled(
                format!("  {}", app.activity.entries.len()),
                app.theme.muted_style(),
            ),
        ]),
        Line::from(""),
    ];
    for (index, entry) in app.activity.entries.iter().enumerate() {
        if app.activity.filter == ActivityFilter::Tools && entry.kind != ActivityKind::Tool {
            continue;
        }
        if app.activity.filter == ActivityFilter::Errors
            && !matches!(entry.kind, ActivityKind::Error)
        {
            continue;
        }
        let (label, color) = match entry.kind {
            ActivityKind::Error => ("Erreur", app.theme.error),
            ActivityKind::Tool => ("Outil", app.theme.accent),
            ActivityKind::Checkpoint => ("Checkpoint", app.theme.success),
            ActivityKind::Git => ("Git", app.theme.success),
            ActivityKind::Permission => ("Permission", app.theme.warning),
            ActivityKind::ProviderStderr => ("stderr", app.theme.warning),
            ActivityKind::Effect => ("Effet", app.theme.purple),
            ActivityKind::Info => ("Info", app.theme.muted),
        };
        let spans = vec![
            Span::styled(format!("{label:<11}  "), Style::default().fg(color)),
            Span::raw(entry.message.clone()),
        ];
        lines.push(styled_selection_line(
            app,
            spans,
            inner_width,
            index == app.activity.selected,
        ));
    }
    if lines.len() <= 2 {
        lines.push(Line::from(Span::styled(
            " Aucune entrée pour ce filtre",
            app.theme.muted_style(),
        )));
    }
    lines
}

fn terminal_lines(app: &App) -> Vec<Line<'static>> {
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

fn subagent_lines(app: &App) -> Vec<Line<'static>> {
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

fn checkpoint_lines(app: &App, inner_width: usize) -> Vec<Line<'static>> {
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

fn settings_lines(app: &App, inner_width: usize) -> Vec<Line<'static>> {
    let Some(result) = &app.settings.result else {
        return vec![Line::from(Span::styled(
            " Chargement des paramètres…",
            app.theme.muted_style(),
        ))];
    };
    let field = |index: usize, label: &str, value: String, accent_value: bool| {
        styled_selection_line(
            app,
            vec![
                Span::styled(format!("{label:<22} "), app.theme.muted_style()),
                if accent_value {
                    Span::styled(value, Style::default().fg(app.theme.accent))
                } else {
                    Span::styled(value, Style::default().fg(app.theme.text))
                },
            ],
            inner_width,
            app.settings.selected == index,
        )
    };
    let follow_label = match result.defaults.follow_up_mode {
        rucher_protocol::FollowUpMode::Queue => "file d'attente (queue)",
        rucher_protocol::FollowUpMode::Steer => "guidage immédiat (steer)",
    };
    let mut lines = vec![
        field(0, "Suivi par défaut", follow_label.to_owned(), true),
        field(
            1,
            "Mode par défaut",
            runtime_mode_label(result.defaults.runtime_mode).to_owned(),
            true,
        ),
        field(
            2,
            "Worktree par défaut",
            if result.defaults.use_worktree {
                "oui"
            } else {
                "non"
            }
            .to_owned(),
            true,
        ),
        field(
            3,
            "Provider par défaut",
            result
                .defaults
                .provider_id
                .clone()
                .unwrap_or_else(|| "(dernier utilisé)".to_owned()),
            false,
        ),
        field(
            4,
            "Modèle par défaut",
            result
                .defaults
                .model_id
                .clone()
                .unwrap_or_else(|| "(défaut du provider)".to_owned()),
            false,
        ),
        Line::from(""),
        Line::from(Span::styled(
            " Providers ",
            Style::default()
                .fg(app.theme.text)
                .add_modifier(Modifier::BOLD),
        )),
    ];
    for provider in &result.providers {
        let color = if provider.available {
            app.theme.success
        } else {
            app.theme.error
        };
        lines.push(Line::from(vec![
            Span::styled("   ● ", Style::default().fg(color)),
            Span::styled(provider.id.clone(), Style::default().fg(app.theme.text)),
            Span::styled(
                format!("  {}", provider.detail.as_deref().unwrap_or("")),
                app.theme.muted_style(),
            ),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled(" Données : ", app.theme.muted_style()),
        Span::styled(result.data_dir.clone(), app.theme.muted_style()),
    ]));
    lines.push(Line::from(vec![
        Span::styled(" Config  : ", app.theme.muted_style()),
        Span::styled(result.config_path.clone(), app.theme.muted_style()),
    ]));
    lines
}

fn draw_toasts(frame: &mut Frame, app: &App, area: Rect) {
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

fn draw_overlay(frame: &mut Frame, app: &mut App) {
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

fn build_overlay_view(app: &mut App) -> OverlayView {
    let accent = app.theme.accent;
    let bottom = |hints: &[(&str, &str)]| key_hints_spans(app, hints);
    let form_width = 46usize;

    match app.overlay {
        Overlay::Help => {
            let mut lines = vec![
                Line::from(Span::styled(
                    " Deux modes : Édition (saisie dans le composer) et Navigation (Échap).",
                    app.theme.muted_style(),
                )),
                Line::from(vec![
                    Span::raw(" "),
                    Span::styled("Maj+Entrée", Style::default().fg(app.theme.accent)),
                    Span::styled(" ou ", app.theme.muted_style()),
                    Span::styled("Ctrl+Entrée", Style::default().fg(app.theme.accent)),
                    Span::styled(
                        " insère un saut de ligne (Alt+Entrée en secours).",
                        app.theme.muted_style(),
                    ),
                ]),
                Line::from(vec![
                    Span::raw(" "),
                    Span::styled("Ctrl+W", Style::default().fg(app.theme.accent)),
                    Span::styled(" efface le mot   ", app.theme.muted_style()),
                    Span::styled("Ctrl+U", Style::default().fg(app.theme.accent)),
                    Span::styled(" efface la ligne   ", app.theme.muted_style()),
                    Span::styled("↑/↓", Style::default().fg(app.theme.accent)),
                    Span::styled(" lignes & historique", app.theme.muted_style()),
                ]),
                Line::from(vec![
                    Span::raw(" "),
                    Span::styled("Souris", Style::default().fg(app.theme.accent)),
                    Span::styled(
                        " : clic sur un thread ou une zone pour changer de focus, molette pour défiler.",
                        app.theme.muted_style(),
                    ),
                ]),
                Line::from(""),
                Line::from(Span::styled(
                    " Raccourcis (personnalisables dans keybindings.toml) :",
                    Style::default()
                        .fg(app.theme.text)
                        .add_modifier(Modifier::BOLD),
                )),
            ];
            for action in ALL_ACTIONS {
                lines.push(Line::from(vec![
                    Span::styled(
                        format!(" {:<20} ", display_chord(&app.keymap.describe(*action))),
                        Style::default().fg(app.theme.accent),
                    ),
                    Span::raw(action_label(*action)),
                ]));
            }
            OverlayView {
                title: "Aide & raccourcis".to_owned(),
                border: accent,
                lines,
                bottom_hints: bottom(&[("↑↓/PgHaut/PgBas", "défiler"), ("Échap", "fermer")]),
                fixed_width: Some(88),
                fixed_height: Some(34),
                cursor: None,
            }
        }
        Overlay::Permission => match &app.pending_permission {
            Some(permission) => {
                let risk = permission.risk.as_deref().unwrap_or("n/a");
                let risk_color =
                    if risk.contains("high") || risk.contains("élevé") || risk.contains("critical")
                    {
                        app.theme.error
                    } else {
                        app.theme.warning
                    };
                OverlayView {
                    title: "Permission requise".to_owned(),
                    border: app.theme.warning,
                    lines: vec![
                        Line::from(vec![
                            Span::styled(" Outil  ", app.theme.muted_style()),
                            Span::styled(
                                permission.tool.clone(),
                                Style::default()
                                    .fg(app.theme.text)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled("   risque ", app.theme.muted_style()),
                            Span::styled(risk.to_owned(), Style::default().fg(risk_color)),
                        ]),
                        Line::from(vec![
                            Span::styled(" Thread ", app.theme.muted_style()),
                            Span::raw(permission.thread_id.to_string()),
                        ]),
                        Line::from(""),
                        Line::from(Span::styled(
                            truncate_width(&permission.detail, 70),
                            Style::default().fg(app.theme.text),
                        )),
                    ],
                    bottom_hints: bottom(&[
                        ("o/Entrée", "autoriser une fois"),
                        ("s", "toujours (session)"),
                        ("r/Échap", "refuser"),
                    ]),
                    fixed_width: Some(78),
                    fixed_height: None,
                    cursor: None,
                }
            }
            None => OverlayView {
                title: "Permission".to_owned(),
                border: app.theme.warning,
                lines: vec![Line::from("Aucune permission en attente")],
                bottom_hints: bottom(&[("Échap", "fermer")]),
                fixed_width: Some(48),
                fixed_height: None,
                cursor: None,
            },
        },
        Overlay::Commit => {
            let commit_input = app.commit_message.clone();
            let cursor_col = UnicodeWidthStr::width(commit_input.as_str());
            OverlayView {
                title: "Commit".to_owned(),
                border: accent,
                lines: vec![
                    Line::from(Span::styled(
                        format!(
                            "Message de commit sur « {} » :",
                            app.detail
                                .as_ref()
                                .map(|d| d.summary.title.as_str())
                                .unwrap_or("thread")
                        ),
                        app.theme.muted_style(),
                    )),
                    Line::from(""),
                    Line::from(Span::styled(
                        commit_input,
                        Style::default()
                            .fg(app.theme.text)
                            .add_modifier(Modifier::BOLD),
                    )),
                ],
                bottom_hints: bottom(&[("Entrée", "valider"), ("Échap", "annuler")]),
                fixed_width: Some(74),
                fixed_height: None,
                cursor: Some((cursor_col as u16, 2)),
            }
        }
        Overlay::AddProject => {
            let input = app.new_project_path.clone();
            let cursor_col = UnicodeWidthStr::width(input.as_str());
            OverlayView {
                title: "Ajouter un projet".to_owned(),
                border: accent,
                lines: vec![
                    Line::from(Span::styled(
                        "Chemin d'un répertoire local ou d'un dépôt Git :",
                        app.theme.muted_style(),
                    )),
                    Line::from(""),
                    Line::from(Span::styled(
                        input,
                        Style::default()
                            .fg(app.theme.text)
                            .add_modifier(Modifier::BOLD),
                    )),
                ],
                bottom_hints: bottom(&[
                    ("Entrée", "valider"),
                    ("Ctrl+U", "effacer"),
                    ("Échap", "annuler"),
                ]),
                fixed_width: Some(76),
                fixed_height: None,
                cursor: Some((cursor_col as u16, 2)),
            }
        }
        Overlay::NewThread => {
            let state = &app.new_thread;
            let project = app.projects.get(state.project);
            let project_label = project
                .map(|p| format!("{} [{}]", p.name, App::project_kind(p)))
                .unwrap_or_else(|| "Aucun projet (Ctrl+P pour ajouter)".to_owned());
            let project_is_git = project.is_some_and(|p| p.is_git);
            let provider = app
                .providers
                .get(state.provider)
                .map(|p| p.id.clone())
                .unwrap_or_else(|| "-".to_owned());
            let models = app.models_for_provider();
            let loading_suffix = if app.catalog_loading {
                " (chargement…)"
            } else {
                ""
            };
            let model = models
                .get(state.model)
                .map(|m| {
                    if m.name.trim().is_empty() {
                        m.id.clone()
                    } else {
                        m.name.clone()
                    }
                })
                .unwrap_or_else(|| "défaut".to_owned());
            let variants = app.variant_choices();
            let variant_label = if variants.len() <= 1 {
                "- (aucun variant)".to_owned()
            } else {
                variants
                    .get(state.variant.min(variants.len() - 1))
                    .map(|(_, label)| label.clone())
                    .unwrap_or_else(|| "défaut".to_owned())
            };
            let worktree_label = if !project_is_git {
                "indisponible (répertoire local)".to_owned()
            } else if state.worktree {
                "oui".to_owned()
            } else {
                "non".to_owned()
            };
            let reuse_label = if !project_is_git {
                "indisponible".to_owned()
            } else if state.reuse_worktree {
                "oui (u)".to_owned()
            } else {
                "non (u pour activer)".to_owned()
            };

            let mut lines = vec![
                field_row(app, 0, state.field, "Projet", project_label, form_width),
                field_row(app, 1, state.field, "Provider", provider, form_width),
                field_row(
                    app,
                    2,
                    state.field,
                    "Modèle",
                    format!("{model}{loading_suffix}"),
                    form_width,
                ),
                field_row(app, 3, state.field, "Variant", variant_label, form_width),
                field_row(
                    app,
                    4,
                    state.field,
                    "Mode",
                    runtime_mode_label(state.runtime_mode).to_owned(),
                    form_width,
                ),
                field_row(app, 5, state.field, "Worktree", worktree_label, form_width),
                Line::from(vec![
                    Span::raw("   "),
                    Span::styled("Réutiliser      ", app.theme.muted_style()),
                    Span::styled(reuse_label, app.theme.muted_style()),
                ]),
            ];
            if let Some(message) = &state.catalog_error {
                lines.extend(catalog_error_lines(app, message, form_width + 18));
            }
            if let Some(project) = project {
                lines.push(Line::from(Span::styled(
                    format!(" Chemin projet : {}", truncate_width(&project.path, 60)),
                    app.theme.muted_style(),
                )));
            }
            if !project_is_git {
                lines.push(Line::from(Span::styled(
                    " Worktree et checkpoints réservés aux dépôts Git.",
                    app.theme.muted_style(),
                )));
            }
            OverlayView {
                title: "Nouveau thread".to_owned(),
                border: accent,
                lines,
                bottom_hints: bottom(&[
                    ("Tab/↑↓", "champ"),
                    ("←→", "valeur"),
                    ("Ctrl+P", "projet"),
                    ("Entrée", "créer"),
                    ("Échap", ""),
                ]),
                fixed_width: Some(74),
                fixed_height: None,
                cursor: None,
            }
        }
        Overlay::Palette => {
            let items = palette_items(app);
            let prompt = if app.palette.mode == PaletteMode::Commands {
                "❯"
            } else {
                "⌕"
            };
            let mut lines = Vec::new();
            lines.push(Line::from(vec![
                Span::styled(
                    format!(" {prompt} "),
                    Style::default().fg(accent).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    app.palette.query.clone(),
                    Style::default()
                        .fg(app.theme.text)
                        .add_modifier(Modifier::BOLD),
                ),
            ]));
            lines.push(Line::from(Span::styled(
                "─".repeat(70),
                app.theme.muted_style().fg(app.theme.border),
            )));

            let max_rows = 12usize;
            let total = items.len();
            let selected = app.palette.selected.min(total.saturating_sub(1));
            let start = if total <= max_rows {
                0
            } else {
                selected.saturating_sub(max_rows / 2).min(total - max_rows)
            };
            let end = (start + max_rows).min(total);
            if items.is_empty() {
                lines.push(Line::from(Span::styled(
                    if app.palette.mode == PaletteMode::Search {
                        "  Tapez une requête puis Entrée pour rechercher dans tous les threads."
                    } else {
                        "  Aucun résultat"
                    },
                    app.theme.muted_style(),
                )));
            } else {
                if start > 0 {
                    lines.push(Line::from(Span::styled(
                        format!("   ↑ {start} résultat(s) plus haut…"),
                        app.theme.muted_style(),
                    )));
                }
                for (index, item) in items[start..end].iter().enumerate() {
                    let idx = start + index;
                    let selected_row = idx == selected;
                    let detail = match &item.kind {
                        crate::state::PaletteItemKind::SearchHit(..) => {
                            format!("message · {}", item.detail)
                        }
                        _ => item.detail.clone(),
                    };
                    let spans = vec![
                        Span::styled(
                            truncate_width(&item.label, 48),
                            Style::default().fg(app.theme.text),
                        ),
                        Span::styled(format!("   {detail}"), app.theme.muted_style()),
                    ];
                    lines.push(styled_selection_line(app, spans, 72, selected_row));
                }
                if end < total {
                    lines.push(Line::from(Span::styled(
                        format!("   ↓ {} résultat(s) plus bas…", total - end),
                        app.theme.muted_style(),
                    )));
                }
            }

            let query_w = UnicodeWidthStr::width(app.palette.query.as_str()) as u16;
            let enter_label =
                if app.palette.mode == PaletteMode::Search && app.search_result.is_none() {
                    "rechercher"
                } else {
                    "ouvrir"
                };
            let mode_label = if app.palette.mode == PaletteMode::Commands {
                "Palette de commandes"
            } else {
                "Recherche globale"
            };
            OverlayView {
                title: mode_label.to_owned(),
                border: accent,
                lines,
                bottom_hints: bottom(&[
                    ("Tab", "commandes/recherche"),
                    ("↑↓", ""),
                    ("Entrée", enter_label),
                    ("Échap", ""),
                ]),
                fixed_width: Some(80),
                fixed_height: None,
                cursor: Some((query_w + 3, 0)),
            }
        }
        Overlay::Queue => {
            let mut lines = Vec::new();
            if app.queue.is_empty() {
                lines.push(Line::from(Span::styled(
                    " File vide",
                    app.theme.muted_style(),
                )));
            }
            for (index, turn) in app.queue.iter().enumerate() {
                let content = truncate_width(&turn.message.content.replace('\n', " "), 64);
                lines.push(styled_selection_line(
                    app,
                    vec![
                        Span::styled(format!("{}. ", index + 1), app.theme.muted_style()),
                        Span::raw(content),
                    ],
                    68,
                    index == app.queue_selected,
                ));
            }
            OverlayView {
                title: format!("File de messages ({})", app.queue.len()),
                border: accent,
                lines,
                bottom_hints: bottom(&[
                    ("e/Entrée", "éditer"),
                    ("x", "supprimer"),
                    ("p", "promouvoir"),
                    ("Échap", ""),
                ]),
                fixed_width: Some(76),
                fixed_height: None,
                cursor: None,
            }
        }
        Overlay::ThreadSettings => {
            let provider = app
                .providers
                .get(app.thread_settings.provider)
                .map(|p| p.id.clone())
                .unwrap_or_else(|| "-".to_owned());
            let models = app.settings_models();
            let model = models
                .get(app.thread_settings.model)
                .map(|m| m.name.clone())
                .unwrap_or_else(|| "-".to_owned());
            let variants = app.settings_variant_choices();
            let variant = variants
                .get(
                    app.thread_settings
                        .variant
                        .min(variants.len().saturating_sub(1)),
                )
                .map(|(_, label)| label.clone())
                .unwrap_or_else(|| "défaut".to_owned());
            let loading = if app.thread_settings.loading {
                " (chargement…)"
            } else {
                ""
            };
            let f = app.thread_settings.field;
            let mut lines = vec![
                field_row(app, 0, f, "Provider", provider, form_width),
                field_row(app, 1, f, "Modèle", format!("{model}{loading}"), form_width),
                field_row(app, 2, f, "Variant", variant, form_width),
                field_row(
                    app,
                    3,
                    f,
                    "Mode",
                    runtime_mode_label(app.thread_settings.runtime_mode).to_owned(),
                    form_width,
                ),
            ];
            if let Some(message) = &app.thread_settings.catalog_error {
                lines.extend(catalog_error_lines(app, message, form_width + 18));
            }
            OverlayView {
                title: "Modifier le thread".to_owned(),
                border: accent,
                lines,
                bottom_hints: bottom(&[
                    ("Tab/↑↓", "champ"),
                    ("←→", "valeur"),
                    ("Entrée", "appliquer"),
                    ("Échap", ""),
                ]),
                fixed_width: Some(70),
                fixed_height: None,
                cursor: None,
            }
        }
        Overlay::MessageActions => {
            let mut lines = Vec::new();
            if let Some(detail) = &app.detail {
                for (index, message) in detail.messages.iter().enumerate() {
                    let (role, color) = match message.role {
                        MessageRole::User => ("Vous", app.theme.user),
                        MessageRole::Assistant => ("Assistant", app.theme.assistant),
                        MessageRole::System => ("Système", app.theme.muted),
                    };
                    let snippet = truncate_width(&message.content.replace('\n', " "), 54);
                    lines.push(styled_selection_line(
                        app,
                        vec![
                            Span::styled(format!("{role:<11}"), Style::default().fg(color)),
                            Span::raw(snippet),
                        ],
                        72,
                        index == app.message_actions.selected,
                    ));
                }
            }
            if lines.is_empty() {
                lines.push(Line::from(Span::styled(
                    " Aucun message",
                    app.theme.muted_style(),
                )));
            }
            OverlayView {
                title: "Actions sur les messages".to_owned(),
                border: accent,
                lines,
                bottom_hints: bottom(&[
                    ("↑↓", "message"),
                    ("f", "fork"),
                    ("r/R", "rewind"),
                    ("c", "citer"),
                    ("Échap", ""),
                ]),
                fixed_width: Some(78),
                fixed_height: None,
                cursor: None,
            }
        }
        Overlay::Rename => {
            let input = app.rename.input.clone();
            let cursor_col = UnicodeWidthStr::width(input.as_str()) as u16;
            OverlayView {
                title: "Renommer le thread".to_owned(),
                border: accent,
                lines: vec![Line::from(Span::styled(
                    input,
                    Style::default()
                        .fg(app.theme.text)
                        .add_modifier(Modifier::BOLD),
                ))],
                bottom_hints: bottom(&[("Entrée", "valider"), ("Échap", "annuler")]),
                fixed_width: Some(64),
                fixed_height: Some(5),
                cursor: Some((cursor_col, 0)),
            }
        }
        Overlay::Confirm => match &app.confirm {
            Some(confirm) => OverlayView {
                title: confirm.title.clone(),
                border: app.theme.warning,
                lines: vec![
                    Line::from(Span::styled(
                        confirm.message.clone(),
                        Style::default()
                            .fg(app.theme.text)
                            .add_modifier(Modifier::BOLD),
                    )),
                    Line::from(""),
                    Line::from(vec![
                        Span::styled(" y / Entrée ", app.theme.badge_style(app.theme.accent)),
                        Span::styled(" Confirmer    ", app.theme.muted_style()),
                        Span::styled(" n / Échap ", app.theme.badge_style(app.theme.muted)),
                        Span::styled(" Annuler", app.theme.muted_style()),
                    ]),
                ],
                bottom_hints: Vec::new(),
                fixed_width: Some(64),
                fixed_height: Some(7),
                cursor: None,
            },
            None => OverlayView {
                title: "Confirmation".to_owned(),
                border: app.theme.warning,
                lines: vec![Line::from("Aucune action")],
                bottom_hints: bottom(&[("Échap", "fermer")]),
                fixed_width: Some(48),
                fixed_height: None,
                cursor: None,
            },
        },
        Overlay::ReviewComment => match &app.review_comment {
            Some(state) => {
                let comment_w = UnicodeWidthStr::width(state.comment.as_str()) as u16;
                let prefix_w = UnicodeWidthStr::width(" Commentaire : ") as u16;
                OverlayView {
                    title: "Commentaire de revue".to_owned(),
                    border: accent,
                    lines: vec![
                        Line::from(vec![
                            Span::styled(
                                format!(" {} ", state.path),
                                Style::default().fg(accent).add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                format!("lignes {}-{}", state.start_line, state.end_line),
                                app.theme.muted_style(),
                            ),
                        ]),
                        Line::from(Span::styled(
                            truncate_width(&state.snippet, 66),
                            app.theme.muted_style(),
                        )),
                        Line::from(""),
                        Line::from(vec![
                            Span::styled(" Commentaire : ", app.theme.muted_style()),
                            Span::styled(
                                state.comment.clone(),
                                Style::default().fg(app.theme.text),
                            ),
                        ]),
                    ],
                    bottom_hints: bottom(&[
                        ("Tab/↑↓", "lignes"),
                        ("Entrée", "ajouter au message"),
                        ("Échap", ""),
                    ]),
                    fixed_width: Some(74),
                    fixed_height: Some(9),
                    cursor: if state.field == 2 {
                        Some((prefix_w + comment_w, 3))
                    } else {
                        None
                    },
                }
            }
            None => OverlayView {
                title: "Commentaire".to_owned(),
                border: accent,
                lines: vec![Line::from("Aucun commentaire")],
                bottom_hints: bottom(&[("Échap", "fermer")]),
                fixed_width: Some(48),
                fixed_height: None,
                cursor: None,
            },
        },
        Overlay::DiffFind => {
            let query = app.diff.find.clone().unwrap_or_default();
            let cursor_col = UnicodeWidthStr::width(query.as_str()) as u16;
            OverlayView {
                title: "Filtrer le diff".to_owned(),
                border: accent,
                lines: vec![Line::from(Span::styled(
                    query,
                    Style::default()
                        .fg(app.theme.text)
                        .add_modifier(Modifier::BOLD),
                ))],
                bottom_hints: bottom(&[("Entrée", "valider"), ("Échap", "annuler")]),
                fixed_width: Some(62),
                fixed_height: Some(5),
                cursor: Some((cursor_col, 0)),
            }
        }
        Overlay::TranscriptSearch => {
            let query = app.transcript_search_input.clone();
            let cursor_col = UnicodeWidthStr::width(query.as_str()) as u16;
            OverlayView {
                title: "Rechercher dans le transcript".to_owned(),
                border: accent,
                lines: vec![Line::from(Span::styled(
                    query,
                    Style::default()
                        .fg(app.theme.text)
                        .add_modifier(Modifier::BOLD),
                ))],
                bottom_hints: bottom(&[("Entrée", "rechercher"), ("Échap", "annuler")]),
                fixed_width: Some(64),
                fixed_height: Some(5),
                cursor: Some((cursor_col, 0)),
            }
        }
        Overlay::None => OverlayView {
            title: String::new(),
            border: accent,
            lines: Vec::new(),
            bottom_hints: Vec::new(),
            fixed_width: Some(10),
            fixed_height: Some(3),
            cursor: None,
        },
    }
}
