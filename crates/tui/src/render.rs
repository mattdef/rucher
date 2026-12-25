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
    MessageId, MessageRole, Run, RunId, RuntimeMode, ThreadDetail, ThreadStatus,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::commands::palette_items;
use crate::keymap::{ALL_ACTIONS, action_label, display_chord};
use crate::markdown;
use crate::state::{
    ActivityFilter, App, Focus, LayoutState, Overlay, PaletteMode, Panel, ToastKind,
};
use crate::update::runtime_mode_label;

mod overlays;
mod panels;

use overlays::{draw_overlay, draw_toasts};
use panels::draw_panel;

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
    let mut cache = std::mem::take(&mut app.render_cache);
    let mut stream_cache = std::mem::take(&mut app.stream_render_cache);
    let transcript = build_transcript_lines(app, &mut cache, &mut stream_cache);
    if cache.len() > 500 {
        cache.clear();
    }
    if stream_cache.len() > 64 {
        stream_cache.clear();
    }
    app.render_cache = cache;
    app.stream_render_cache = stream_cache;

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

fn no_thread_lines(app: &App) -> Vec<Line<'static>> {
    vec![
        Line::from(""),
        Line::from(vec![
            Span::raw("  "),
            Span::styled(
                "Aucun thread sélectionné",
                Style::default()
                    .fg(app.theme.text)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(""),
        Line::from(vec![
            Span::raw("  "),
            Span::styled("Ctrl+N", Style::default().fg(app.theme.accent)),
            Span::styled(" créer un thread    ", app.theme.muted_style()),
            Span::styled("Ctrl+K", Style::default().fg(app.theme.accent)),
            Span::styled(" palette de commandes", app.theme.muted_style()),
        ]),
        Line::from(vec![
            Span::raw("  "),
            Span::styled("Ctrl+P", Style::default().fg(app.theme.accent)),
            Span::styled(
                " ajouter un projet ou un dépôt Git",
                app.theme.muted_style(),
            ),
        ]),
    ]
}

fn new_conversation_lines(app: &App) -> Vec<Line<'static>> {
    vec![
        Line::from(vec![
            Span::raw("  "),
            Span::styled(
                "Nouvelle conversation",
                Style::default()
                    .fg(app.theme.text)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(""),
        Line::from(vec![
            Span::raw("  "),
            Span::styled(
                "Écrivez un message ci-dessous pour démarrer.",
                app.theme.muted_style(),
            ),
        ]),
        Line::from(vec![
            Span::raw("  "),
            Span::styled("Ctrl+M", Style::default().fg(app.theme.accent)),
            Span::styled(" modèle/mode   ", app.theme.muted_style()),
            Span::styled("/", Style::default().fg(app.theme.accent)),
            Span::styled(" commandes dans le message", app.theme.muted_style()),
        ]),
    ]
}

fn build_transcript_lines(
    app: &App,
    cache: &mut HashMap<MessageId, (usize, Vec<Line<'static>>)>,
    stream_cache: &mut HashMap<RunId, (usize, Vec<Line<'static>>)>,
) -> Vec<Line<'static>> {
    let Some(detail) = &app.detail else {
        return no_thread_lines(app);
    };
    let search = app
        .transcript
        .search
        .as_ref()
        .map(|query| query.to_lowercase());
    let builder = TranscriptBuilder {
        app,
        detail,
        search: search.as_deref(),
        cache,
        stream_cache,
        lines: Vec::new(),
    };
    let mut lines = builder.build();
    if lines.is_empty() {
        lines.extend(new_conversation_lines(app));
    }
    lines
}

struct TranscriptBuilder<'a> {
    app: &'a App,
    detail: &'a ThreadDetail,
    search: Option<&'a str>,
    cache: &'a mut HashMap<MessageId, (usize, Vec<Line<'static>>)>,
    stream_cache: &'a mut HashMap<RunId, (usize, Vec<Line<'static>>)>,
    lines: Vec<Line<'static>>,
}

impl<'a> TranscriptBuilder<'a> {
    fn build(mut self) -> Vec<Line<'static>> {
        let app = self.app;
        let detail = self.detail;
        let known_runs: HashMap<RunId, ()> = detail.runs.iter().map(|run| (run.id, ())).collect();

        // Regroupe les messages et les appels d'outils par run pour restituer
        // l'ordre conversationnel (et placer le streaming actif au bon endroit).
        let mut messages_by_run: HashMap<RunId, Vec<&'a Message>> = HashMap::new();
        let mut standalone_messages: Vec<&'a Message> = Vec::new();
        for message in &detail.messages {
            if let Some(run_id) = message.run_id
                && known_runs.contains_key(&run_id)
            {
                messages_by_run.entry(run_id).or_default().push(message);
            } else {
                standalone_messages.push(message);
            }
        }

        let mut tools_by_run: HashMap<RunId, Vec<&'a ActivityEntry>> = HashMap::new();
        let mut orphan_tools: Vec<&'a ActivityEntry> = Vec::new();
        for entry in &app.activity.entries {
            if entry.kind != ActivityKind::Tool {
                continue;
            }
            if entry.thread_id.is_some_and(|id| id != detail.summary.id) {
                continue;
            }
            match entry.run_id {
                Some(run_id) if known_runs.contains_key(&run_id) => {
                    tools_by_run.entry(run_id).or_default().push(entry);
                }
                _ => orphan_tools.push(entry),
            }
        }

        enum Block<'a> {
            Run(&'a Run),
            Message(&'a Message),
        }
        let mut blocks: Vec<(i64, u8, usize, Block<'a>)> = Vec::new();
        for (index, message) in standalone_messages.iter().enumerate() {
            blocks.push((message.created_at, 0, index, Block::Message(message)));
        }
        for (index, run) in detail.runs.iter().enumerate() {
            blocks.push((run.created_at, 1, index, Block::Run(run)));
        }
        blocks.sort_by_key(|(created_at, kind, index, _)| (*created_at, *kind, *index));

        for (_, _, _, block) in blocks {
            match block {
                Block::Message(message) => self.push_message(message),
                Block::Run(run) => {
                    let messages = messages_by_run
                        .get(&run.id)
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let tools = if app.show_tool_calls && !app.zen_mode {
                        tools_by_run.get(&run.id).map(Vec::as_slice).unwrap_or(&[])
                    } else {
                        &[]
                    };
                    let mut tools_pending = !tools.is_empty();
                    for message in messages {
                        if tools_pending && message.role != MessageRole::User {
                            self.push_tools(tools);
                            tools_pending = false;
                        }
                        self.push_message(message);
                    }
                    if tools_pending {
                        self.push_tools(tools);
                    }
                    self.push_run_activity(run);
                }
            }
        }

        if app.show_tool_calls && !app.zen_mode && !orphan_tools.is_empty() {
            self.push_tools(&orphan_tools);
        }
        self.lines
    }

    fn push_blank(&mut self) {
        if !self.lines.is_empty() {
            self.lines.push(Line::default());
        }
    }

    fn push_message(&mut self, message: &Message) {
        let app = self.app;
        let theme = &app.theme;
        self.push_blank();
        let (label, color, icon) = match message.role {
            MessageRole::User => ("Vous", theme.user, "●"),
            MessageRole::Assistant => ("Assistant", theme.assistant, "✦"),
            MessageRole::System => ("Système", theme.muted, "•"),
        };
        let matched = self
            .search
            .is_some_and(|query| message.content.to_lowercase().contains(query));
        let label_style = if matched {
            Style::default()
                .fg(theme.warning)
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
                theme.muted_style(),
            ));
        }
        self.lines.push(Line::from(header_spans));

        if !app.zen_mode || message.role == MessageRole::User {
            let lines = {
                let cache = &mut *self.cache;
                match cache.get(&message.id) {
                    Some((len, lines)) if *len == message.content.len() => lines.clone(),
                    _ => {
                        let lines = markdown::render_markdown(&message.content, theme);
                        cache.insert(message.id, (message.content.len(), lines.clone()));
                        lines
                    }
                }
            };
            append_role_lines(&mut self.lines, lines, message.role, theme);
        }
        for attachment in &message.attachments {
            self.lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled("↳ ", Style::default().fg(theme.accent)),
                Span::styled(attachment_label(attachment), theme.muted_style()),
            ]));
        }
    }

    fn push_tools(&mut self, entries: &[&ActivityEntry]) {
        let app = self.app;
        let theme = &app.theme;
        if entries.is_empty() {
            return;
        }
        self.push_blank();
        const MAX_TOOL_ENTRIES: usize = 30;
        if entries.len() > MAX_TOOL_ENTRIES {
            self.lines.push(Line::from(Span::styled(
                format!(
                    "  … {} appels d'outil plus tôt (panneau Activité : a)",
                    entries.len() - MAX_TOOL_ENTRIES
                ),
                theme.muted_style(),
            )));
        }
        for entry in entries
            .iter()
            .skip(entries.len().saturating_sub(MAX_TOOL_ENTRIES))
        {
            self.lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled("⚙ ", Style::default().fg(theme.accent)),
                Span::styled(entry.message.clone(), theme.muted_style()),
            ]));
        }
    }

    fn push_run_activity(&mut self, run: &Run) {
        let app = self.app;
        let theme = &app.theme;
        let stream_text = app.streaming.get(&run.id).filter(|text| !text.is_empty());
        let raw_thought = app.thinking.get(&run.id).filter(|text| !text.is_empty());
        let thought = if app.show_thinking && !app.zen_mode {
            raw_thought
        } else {
            None
        };
        let error = run.error.as_deref();
        if stream_text.is_none() && raw_thought.is_none() && error.is_none() {
            return;
        }
        self.push_blank();
        if stream_text.is_some() || raw_thought.is_some() {
            let active_label = if stream_text.is_some() {
                " répond…"
            } else {
                " réfléchit…"
            };
            self.lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled("✦", Style::default().fg(theme.assistant)),
                Span::styled(
                    " Assistant",
                    Style::default()
                        .fg(theme.assistant)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(" {}{active_label}", spinner(app)),
                    Style::default()
                        .fg(theme.accent)
                        .add_modifier(Modifier::ITALIC),
                ),
            ]));
        }
        if let Some(thought) = thought {
            let summary = thought.split_whitespace().collect::<Vec<_>>().join(" ");
            let summary = truncate_width(&summary, 160);
            self.lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled("◇ ", theme.muted_style()),
                Span::styled(summary, theme.muted_style().add_modifier(Modifier::ITALIC)),
            ]));
        }
        if let Some(text) = stream_text {
            let lines = {
                let stream_cache = &mut *self.stream_cache;
                match stream_cache.get(&run.id) {
                    Some((len, lines)) if *len == text.len() => lines.clone(),
                    _ => {
                        let lines = markdown::render_markdown(text, theme);
                        stream_cache.insert(run.id, (text.len(), lines.clone()));
                        lines
                    }
                }
            };
            append_role_lines(&mut self.lines, lines, MessageRole::Assistant, theme);
        }
        if let Some(error) = error {
            self.lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled("✕ ", Style::default().fg(theme.error)),
                Span::styled(
                    format!("Run échoué : {error}"),
                    Style::default().fg(theme.error),
                ),
            ]));
        }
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
