use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Clear, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState, Wrap,
};
use rucher_protocol::{ActivityKind, DiffScope, FileDiff, MessageRole, ThreadStatus};
use unicode_width::UnicodeWidthStr;

use crate::commands::palette_items;
use crate::keymap::ALL_ACTIONS;
use crate::markdown;
use crate::state::{ActivityFilter, App, Focus, Overlay, PaletteMode, Panel, ToastKind};
use crate::update::runtime_mode_label;

pub fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    if area.width < 60 || area.height < 15 {
        frame.render_widget(Paragraph::new("Fenêtre trop petite"), area);
        return;
    }
    let queue_height = if app.queue.is_empty() {
        0
    } else {
        (app.queue.len() as u16 + 2).min(6)
    };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(5),
            Constraint::Length(queue_height),
            Constraint::Length(1),
            Constraint::Length(composer_height(app, area.width)),
        ])
        .split(area);
    let main_area = chunks[0];
    let queue_area = chunks[1];
    let status_area = chunks[2];
    let composer_area = chunks[3];

    let show_panel = app.panel != Panel::None;
    let main = if show_panel {
        Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Percentage(24),
                Constraint::Percentage(36),
                Constraint::Percentage(40),
            ])
            .split(main_area)
    } else {
        Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(28), Constraint::Percentage(72)])
            .split(main_area)
    };

    draw_sidebar(frame, app, main[0]);
    draw_transcript(frame, app, main[1]);
    if show_panel {
        draw_panel(frame, app, main[2]);
    }
    if queue_height > 0 {
        draw_queue(frame, app, queue_area);
    }
    draw_status(frame, app, status_area);
    draw_composer(frame, app, composer_area);
    draw_toasts(frame, app, main_area);
    if app.overlay != Overlay::None {
        draw_overlay(frame, app);
    }
}

fn composer_height(app: &App, terminal_width: u16) -> u16 {
    let inner_width = terminal_width.saturating_sub(2).max(1) as usize;
    let text = &app.composer.text;
    let lines: usize = if text.is_empty() {
        1
    } else {
        text.lines()
            .map(|line| {
                let width = UnicodeWidthStr::width(line);
                if width == 0 {
                    1
                } else {
                    width.div_ceil(inner_width)
                }
            })
            .sum()
    };
    let chip_lines = usize::from(!app.composer.chips.is_empty());
    ((lines + chip_lines).min(8) as u16)
        .saturating_add(2)
        .clamp(3, 10)
}

fn border_style(app: &App) -> Style {
    Style::default().fg(app.theme.border)
}

fn draw_sidebar(frame: &mut Frame, app: &App, area: Rect) {
    let mut lines: Vec<Line> = Vec::new();
    type SectionPredicate = Box<dyn Fn(&rucher_protocol::ThreadSummary) -> bool>;
    let sections: [(&str, SectionPredicate); 5] = [
        ("Épinglés", Box::new(|thread| thread.pinned)),
        (
            "Actifs",
            Box::new(|thread| {
                !thread.archived
                    && !thread.pinned
                    && !thread.settled
                    && thread.snoozed_until.is_none()
            }),
        ),
        (
            "En pause",
            Box::new(|thread| !thread.archived && !thread.pinned && thread.snoozed_until.is_some()),
        ),
        (
            "Terminés",
            Box::new(|thread| !thread.archived && !thread.pinned && thread.settled),
        ),
        ("Archivés", Box::new(|thread| thread.archived)),
    ];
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
        lines.push(Line::from(Span::styled(
            format!("── {title} ──"),
            Style::default().fg(app.theme.muted),
        )));
        for (index, thread) in matching {
            let marker = if index == app.selected { "> " } else { "  " };
            let marked = if app.marked.contains(&thread.id) {
                "*"
            } else {
                " "
            };
            let badge = match thread.status {
                ThreadStatus::Running => "[run]",
                ThreadStatus::WaitingPermission => "[perm]",
                ThreadStatus::Idle => "[idle]",
            };
            let unread = if thread.unread { "● " } else { "" };
            let style = if index == app.selected {
                Style::default()
                    .fg(app.theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            lines.push(Line::from(Span::styled(
                format!("{marker}{marked}{badge} {unread}{}", thread.title),
                style,
            )));
        }
    }
    if lines.is_empty() {
        lines.push(Line::from("Aucun thread (Ctrl+N)"));
    }
    let title = if app.focus == Focus::Sidebar {
        " Threads [focus] "
    } else {
        " Threads "
    };
    frame.render_widget(
        Paragraph::new(lines)
            .block(
                Block::bordered()
                    .title(title)
                    .border_style(border_style(app)),
            )
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn draw_transcript(frame: &mut Frame, app: &mut App, area: Rect) {
    let mut transcript: Vec<Line> = Vec::new();
    let search = app
        .transcript
        .search
        .clone()
        .map(|query| query.to_lowercase());
    let mut cache = std::mem::take(&mut app.render_cache);
    if let Some(detail) = &app.detail {
        for message in &detail.messages {
            let (label, color) = match message.role {
                MessageRole::User => ("Vous", app.theme.user),
                MessageRole::Assistant => ("Assistant", app.theme.assistant),
                MessageRole::System => ("Système", app.theme.muted),
            };
            let matched = search
                .as_ref()
                .is_some_and(|query| message.content.to_lowercase().contains(query));
            let prefix = if matched { "» " } else { "" };
            let usage = message
                .usage
                .map(|usage| format!(" ({}↓/{}↑)", usage.input_tokens, usage.output_tokens))
                .unwrap_or_default();
            transcript.push(Line::from(Span::styled(
                format!("{prefix}{label}:{usage}"),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            )));
            if !app.zen_mode || message.role == MessageRole::User {
                let lines = match cache.get(&message.id) {
                    Some((len, lines)) if *len == message.content.len() => lines.clone(),
                    _ => {
                        let lines = markdown::render_markdown(&message.content);
                        cache.insert(message.id, (message.content.len(), lines.clone()));
                        lines
                    }
                };
                transcript.extend(lines);
            }
            for attachment in &message.attachments {
                transcript.push(Line::from(Span::styled(
                    format!("  [pièce jointe] {attachment:?}"),
                    Style::default().fg(app.theme.muted),
                )));
            }
        }
        if app.show_tool_calls && !app.zen_mode {
            for entry in &app.activity.entries {
                if entry.kind == ActivityKind::Tool {
                    transcript.push(Line::from(Span::styled(
                        format!("  ⚙ {}", entry.message),
                        Style::default().fg(app.theme.muted),
                    )));
                }
            }
        }
        for run in &detail.runs {
            if let Some(text) = app.streaming.get(&run.id)
                && !text.is_empty()
            {
                transcript.push(Line::from(Span::styled(
                    "Assistant (streaming):",
                    Style::default()
                        .fg(app.theme.assistant)
                        .add_modifier(Modifier::BOLD),
                )));
                transcript.extend(markdown::render_markdown(text));
            }
            if let Some(thought) = app.thinking.get(&run.id)
                && !thought.is_empty()
            {
                transcript.push(Line::from(Span::styled(
                    format!("Réflexion: {}", thought.lines().next().unwrap_or("")),
                    Style::default()
                        .fg(app.theme.muted)
                        .add_modifier(Modifier::ITALIC),
                )));
            }
            if let Some(error) = &run.error {
                transcript.push(Line::from(Span::styled(
                    format!("Run échoué: {error}"),
                    Style::default().fg(app.theme.error),
                )));
            }
        }
    } else {
        transcript.push(Line::from(
            "Aucun thread sélectionné. Ctrl+N pour créer, Ctrl+K pour la palette.",
        ));
    }
    if cache.len() > 500 {
        cache.clear();
    }
    app.render_cache = cache;
    let scroll_suffix = if app.transcript.follow {
        ""
    } else {
        " (défilé - End pour suivre)"
    };
    let search_suffix = app
        .transcript
        .search
        .as_ref()
        .map(|query| format!(" [recherche: {query}]"))
        .unwrap_or_default();
    let title = app
        .detail
        .as_ref()
        .map(|detail| format!(" {}{scroll_suffix}{search_suffix} ", detail.summary.title))
        .unwrap_or_else(|| format!(" Transcript{scroll_suffix}{search_suffix} "));
    let inner_width = area.width.saturating_sub(2).max(1) as usize;
    let inner_height = area.height.saturating_sub(2).max(1) as usize;
    let visual_rows = crate::transcript::virtualize(&transcript, inner_width);
    let max_scroll = crate::transcript::max_scroll(visual_rows.len(), inner_height);
    app.transcript.max_scroll = max_scroll;
    let scroll_y = if app.transcript.follow {
        max_scroll
    } else {
        app.transcript.scroll.min(max_scroll)
    };
    let visible = crate::transcript::window(&visual_rows, scroll_y as usize, inner_height);
    let title_style = if app.focus == Focus::Transcript {
        Style::default().fg(app.theme.accent)
    } else {
        border_style(app)
    };
    frame.render_widget(
        Paragraph::new(visible).block(Block::bordered().title(title).border_style(title_style)),
        area,
    );
    if max_scroll > 0 {
        let mut state = ScrollbarState::new(max_scroll as usize).position(scroll_y as usize);
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight),
            area,
            &mut state,
        );
    }
}

fn draw_queue(frame: &mut Frame, app: &App, area: Rect) {
    let lines: Vec<Line> = app
        .queue
        .iter()
        .enumerate()
        .map(|(index, turn)| {
            let marker = if index == app.queue_selected {
                "> "
            } else {
                "  "
            };
            let content: String = turn.message.content.chars().take(120).collect();
            Line::from(format!("{marker}{content}"))
        })
        .collect();
    frame.render_widget(
        Paragraph::new(lines).block(Block::bordered().title(" File de messages (Ctrl+Q) ")),
        area,
    );
}

fn draw_status(frame: &mut Frame, app: &App, area: Rect) {
    let connection = if app.connected {
        "● connecté"
    } else {
        "○ déconnecté"
    };
    let thread_info = app
        .detail
        .as_ref()
        .map(|detail| {
            format!(
                "{} · {} · {}",
                detail.summary.model_id,
                runtime_mode_label(detail.summary.runtime_mode),
                detail
                    .summary
                    .worktree
                    .as_ref()
                    .map(|worktree| worktree.branch.as_str())
                    .unwrap_or("sans worktree")
            )
        })
        .unwrap_or_default();
    let usage = app
        .detail
        .as_ref()
        .and_then(|detail| detail.summary.total_usage)
        .map(|usage| format!(" · {}↓/{}↑", usage.input_tokens, usage.output_tokens))
        .unwrap_or_default();
    let queue = if app.queue.is_empty() {
        String::new()
    } else {
        format!(" · file:{}", app.queue.len())
    };
    let focus = match app.focus {
        Focus::Sidebar => "sidebar",
        Focus::Transcript => "transcript",
        Focus::Composer => "composer",
        Focus::Panel => app.panel.title(),
    };
    let status = format!(
        "{connection} | {} | {thread_info}{usage}{queue} | focus:{focus} | Ctrl+K palette · ? aide",
        app.status
    );
    frame.render_widget(Paragraph::new(status), area);
}

fn draw_composer(frame: &mut Frame, app: &App, area: Rect) {
    let mut lines: Vec<Line> = Vec::new();
    if !app.composer.chips.is_empty() {
        let chips: Vec<String> = app
            .composer
            .chips
            .iter()
            .map(|chip| match chip {
                rucher_protocol::MessageAttachment::File { path, .. } => {
                    format!("[fichier:{path}]")
                }
                rucher_protocol::MessageAttachment::Quote {
                    path,
                    start_line,
                    end_line,
                    ..
                } => format!("[citation:{path}:{start_line}-{end_line}]"),
                rucher_protocol::MessageAttachment::Thread { title, .. } => {
                    format!("[thread:{title}]")
                }
                rucher_protocol::MessageAttachment::Model {
                    provider_id,
                    model_id,
                } => {
                    format!("[modèle:{provider_id}/{model_id}]")
                }
                rucher_protocol::MessageAttachment::Project { name, .. } => {
                    format!("[projet:{name}]")
                }
                rucher_protocol::MessageAttachment::PullRequest { reference } => {
                    format!("[PR:{reference}]")
                }
            })
            .collect();
        lines.push(Line::from(Span::styled(
            chips.join(" "),
            Style::default().fg(app.theme.accent),
        )));
    }
    for line in app.composer.text.lines() {
        lines.push(Line::from(line.to_owned()));
    }
    if app.composer.text.is_empty() {
        lines.push(Line::from(Span::styled(
            "Écrire un message… (/ pour commandes, @fichier pour mentionner)",
            Style::default().fg(app.theme.muted),
        )));
    }
    let (title, color) = if app.focus == Focus::Composer {
        (
            if app.queue_edit_run.is_some() {
                " Édition message en file (Entrée enregistrer · Échap annuler) "
            } else {
                " Message (Entrée envoyer · Ctrl+J nouvelle ligne · Échap transcript) "
            },
            app.theme.accent,
        )
    } else {
        (" Message (F6 pour écrire) ", app.theme.border)
    };
    frame.render_widget(
        Paragraph::new(lines)
            .block(
                Block::bordered()
                    .title(title)
                    .border_style(Style::default().fg(color)),
            )
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn draw_panel(frame: &mut Frame, app: &mut App, area: Rect) {
    if app.panel == Panel::Terminal {
        app.terminal_desired = (
            area.width.saturating_sub(2).max(20),
            area.height.saturating_sub(4).max(5),
        );
    }
    let title = format!(
        " {} {} ",
        app.panel.title(),
        if app.focus == Focus::Panel {
            "[focus]"
        } else {
            ""
        }
    );
    let border = if app.focus == Focus::Panel {
        Style::default().fg(app.theme.accent)
    } else {
        border_style(app)
    };
    let lines = match app.panel {
        Panel::None => Vec::new(),
        Panel::Diff => diff_lines(app),
        Panel::Files => file_lines(app),
        Panel::Activity => activity_lines(app),
        Panel::Terminal => terminal_lines(app),
        Panel::Subagents => subagent_lines(app),
        Panel::Checkpoints => checkpoint_lines(app),
        Panel::Settings => settings_lines(app),
    };
    let scroll = match app.panel {
        Panel::Diff => app.diff.scroll,
        _ => 0,
    };
    frame.render_widget(
        Paragraph::new(lines)
            .block(Block::bordered().title(title).border_style(border))
            .wrap(Wrap { trim: false })
            .scroll((scroll, 0)),
        area,
    );
}

fn diff_lines(app: &App) -> Vec<Line<'static>> {
    let Some(diff) = &app.diff.summary else {
        return vec![Line::from("Aucun diff chargé (d ou palette)")];
    };
    let scope = match app.diff.scope {
        DiffScope::Uncommitted => "non commité",
        DiffScope::Turn => "dernier tour",
        DiffScope::Branch => "branche vs base",
        DiffScope::Commit => "commit",
    };
    let mut lines = vec![Line::from(Span::styled(
        format!(
            "scope: {scope} (s changer) · {} fichier(s) +{} -{}",
            diff.files.len(),
            diff.total_additions,
            diff.total_deletions
        ),
        Style::default().fg(app.theme.muted),
    ))];
    if let Some(find) = &app.diff.find
        && !find.is_empty()
    {
        lines.push(Line::from(format!("filtre: {find}")));
    }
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
        let marker = if *index == app.diff.selected_file {
            "> "
        } else {
            "  "
        };
        lines.push(Line::from(Span::styled(
            format!(
                "{marker}{} [{:?}] +{} -{}{}",
                file.path,
                file.status,
                file.additions,
                file.deletions,
                if file.truncated { " (tronqué)" } else { "" }
            ),
            if *index == app.diff.selected_file {
                Style::default()
                    .fg(app.theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            },
        )));
    }
    if let Some(file) = diff.files.get(app.diff.selected_file) {
        lines.push(Line::from(""));
        if file.binary {
            lines.push(Line::from("(binaire)"));
        } else if let Some(patch) = &file.patch {
            for line in patch.lines().take(400) {
                let style = if line.starts_with('+') {
                    Style::default().fg(app.theme.success)
                } else if line.starts_with('-') {
                    Style::default().fg(app.theme.error)
                } else if line.starts_with("@@") {
                    Style::default().fg(app.theme.accent)
                } else {
                    Style::default()
                };
                lines.push(Line::from(Span::styled(line.to_owned(), style)));
            }
        }
    }
    lines.push(Line::from(Span::styled(
        "↑↓ fichier · s scope · f filtre · c commenter · r recharger · Échap",
        Style::default().fg(app.theme.muted),
    )));
    lines
}

fn file_lines(app: &App) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if let Some(content) = &app.files.content {
        let path = app.files.path.clone().unwrap_or_default();
        lines.push(Line::from(Span::styled(
            format!("{}{}", path, if app.files.dirty { " *modifié" } else { "" }),
            Style::default().fg(app.theme.accent),
        )));
        if content.binary {
            lines.push(Line::from("(fichier binaire)"));
        } else if let Some(edit) = &app.files.edit {
            for (index, line) in edit.lines().take(500).enumerate() {
                lines.push(Line::from(format!("{:>4} {line}", index + 1)));
            }
        }
        lines.push(Line::from(Span::styled(
            if app.files.editing {
                "ÉDITION — Ctrl+S enregistrer · Échap quitter l'édition"
            } else {
                "e éditer · c commenter · a attacher · Échap fermer"
            },
            Style::default().fg(app.theme.muted),
        )));
        return lines;
    }
    for (index, entry) in app.files.entries.iter().enumerate() {
        let marker = if index == app.files.selected {
            "> "
        } else {
            "  "
        };
        let suffix = if entry.is_dir { "/" } else { "" };
        lines.push(Line::from(format!("{marker}{}{suffix}", entry.path)));
    }
    if app.files.entries.is_empty() {
        lines.push(Line::from("Aucun fichier (r recharger)"));
    }
    lines.push(Line::from(Span::styled(
        "↑↓ · Entrée ouvrir · r recharger · Échap",
        Style::default().fg(app.theme.muted),
    )));
    lines
}

fn activity_lines(app: &App) -> Vec<Line<'static>> {
    let mut lines = vec![Line::from(Span::styled(
        format!(
            "filtre: {} (f) · {} entrée(s) · z zen",
            app.activity.filter.label(),
            app.activity.entries.len()
        ),
        Style::default().fg(app.theme.muted),
    ))];
    for (index, entry) in app.activity.entries.iter().enumerate() {
        if app.activity.filter == ActivityFilter::Tools && entry.kind != ActivityKind::Tool {
            continue;
        }
        if app.activity.filter == ActivityFilter::Errors
            && !matches!(entry.kind, ActivityKind::Error)
        {
            continue;
        }
        let marker = if index == app.activity.selected {
            "> "
        } else {
            "  "
        };
        let color = match entry.kind {
            ActivityKind::Error => app.theme.error,
            ActivityKind::Tool => app.theme.accent,
            ActivityKind::Checkpoint => app.theme.success,
            _ => app.theme.muted,
        };
        lines.push(Line::from(Span::styled(
            format!("{marker}[{:?}] {}", entry.kind, entry.message),
            Style::default().fg(color),
        )));
    }
    lines.push(Line::from(Span::styled(
        "↑↓ · Entrée: diff du tool call sélectionné · f filtre · z zen · r recharger",
        Style::default().fg(app.theme.muted),
    )));
    lines
}

fn terminal_lines(app: &App) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if app.terminals.terminals.is_empty() {
        lines.push(Line::from("Aucun terminal — 'n' pour en créer un"));
    } else {
        let list: Vec<String> = app
            .terminals
            .terminals
            .iter()
            .enumerate()
            .map(|(index, terminal)| {
                format!(
                    "{}{} {}{}",
                    if index == app.terminals.selected {
                        ">"
                    } else {
                        " "
                    },
                    terminal.title,
                    if terminal.alive { "" } else { " (terminé)" },
                    if app.terminals.active.as_deref() == Some(terminal.id.as_str()) {
                        " *"
                    } else {
                        ""
                    }
                )
            })
            .collect();
        lines.push(Line::from(list.join(" | ")));
    }
    if let Some(active) = &app.terminals.active
        && let Some(parser) = app.terminals.parsers.get(active)
    {
        let screen = parser.screen();
        let (rows, cols) = screen.size();
        let rows = rows.get();
        let cols = cols.get();
        for row in 0..rows {
            let mut text = String::new();
            for col in 0..cols {
                if let Some(cell) = screen.cell(row, col) {
                    text.push_str(cell.contents());
                }
            }
            lines.push(Line::from(text.trim_end().to_owned()));
        }
    } else {
        lines.push(Line::from(Span::styled(
            "Entrée pour activer le terminal · n nouveau · x fermer · r recharger",
            Style::default().fg(app.theme.muted),
        )));
    }
    lines
}

fn subagent_lines(app: &App) -> Vec<Line<'static>> {
    let subagents = app.subagents();
    if subagents.is_empty() {
        return vec![Line::from("Aucun sous-agent pour ce thread")];
    }
    subagents
        .iter()
        .map(|subagent| {
            Line::from(format!(
                "{:?} {} — {}",
                subagent.status,
                subagent.name,
                subagent.summary.as_deref().unwrap_or("")
            ))
        })
        .collect()
}

fn checkpoint_lines(app: &App) -> Vec<Line<'static>> {
    let Some(detail) = &app.detail else {
        return vec![Line::from("Aucun thread")];
    };
    if detail.checkpoints.is_empty() {
        return vec![Line::from("Aucun checkpoint")];
    }
    let mut lines = Vec::new();
    for (index, checkpoint) in detail.checkpoints.iter().enumerate() {
        let marker = if index == app.checkpoints.selected {
            "> "
        } else {
            "  "
        };
        lines.push(Line::from(format!(
            "{marker}{} run {} ({})",
            &checkpoint.commit[..checkpoint.commit.len().min(8)],
            checkpoint.run_id,
            checkpoint.created_at
        )));
    }
    lines.push(Line::from(Span::styled(
        "↑↓ · Entrée rollback · d diff checkpoint · Échap",
        Style::default().fg(app.theme.muted),
    )));
    lines
}

fn settings_lines(app: &App) -> Vec<Line<'static>> {
    let Some(result) = &app.settings.result else {
        return vec![Line::from("Chargement des paramètres…")];
    };
    let marker = |index: usize| {
        if app.settings.selected == index {
            ">"
        } else {
            " "
        }
    };
    let mut lines = vec![
        Line::from(format!(
            "{} Suivi par défaut : {:?}",
            marker(0),
            result.defaults.follow_up_mode
        )),
        Line::from(format!(
            "{} Mode par défaut : {}",
            marker(1),
            runtime_mode_label(result.defaults.runtime_mode)
        )),
        Line::from(format!(
            "{} Worktree par défaut : {}",
            marker(2),
            if result.defaults.use_worktree {
                "oui"
            } else {
                "non"
            }
        )),
        Line::from(format!(
            "{} Provider par défaut : {}",
            marker(3),
            result
                .defaults
                .provider_id
                .as_deref()
                .unwrap_or("(dernier utilisé)")
        )),
        Line::from(format!(
            "{} Modèle par défaut   : {}",
            marker(4),
            result
                .defaults
                .model_id
                .as_deref()
                .unwrap_or("(défaut du provider)")
        )),
        Line::from(""),
        Line::from(Span::styled(
            "Providers :",
            Style::default().fg(app.theme.accent),
        )),
    ];
    for provider in &result.providers {
        lines.push(Line::from(format!(
            "  {} {} {}",
            if provider.available { "●" } else { "○" },
            provider.id,
            provider.detail.as_deref().unwrap_or("")
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(format!("Données : {}", result.data_dir)));
    lines.push(Line::from(format!("Config  : {}", result.config_path)));
    lines.push(Line::from(Span::styled(
        "↑↓ champ · ←→ modifier · s enregistrer · r recharger · Échap",
        Style::default().fg(app.theme.muted),
    )));
    lines
}

fn draw_toasts(frame: &mut Frame, app: &App, area: Rect) {
    if app.toasts.is_empty() {
        return;
    }
    let count = app.toasts.len().min(4) as u16;
    let width = area.width.min(60);
    let height = count + 2;
    if area.height <= height || area.width <= width {
        return;
    }
    let popup = Rect {
        x: area.x + area.width - width,
        y: area.y + area.height - height,
        width,
        height,
    };
    frame.render_widget(Clear, popup);
    let lines: Vec<Line> = app
        .toasts
        .iter()
        .rev()
        .take(4)
        .map(|toast| {
            let color = match toast.kind {
                ToastKind::Info => app.theme.accent,
                ToastKind::Success => app.theme.success,
                ToastKind::Error => app.theme.error,
            };
            Line::from(Span::styled(
                toast.message.clone(),
                Style::default().fg(color),
            ))
        })
        .collect();
    frame.render_widget(
        Paragraph::new(lines)
            .block(Block::bordered().title(" Notifications "))
            .wrap(Wrap { trim: false }),
        popup,
    );
}

fn draw_overlay(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let popup = Rect {
        x: area.x + area.width / 10,
        y: area.y + area.height / 10,
        width: area.width.saturating_sub(area.width / 5).max(1),
        height: area.height.saturating_sub(area.height / 5).max(1),
    };
    frame.render_widget(Clear, popup);
    let (title, content): (&str, String) = match app.overlay {
        Overlay::Help => {
            let mut lines = vec![
                "Palette : Ctrl+K · Recherche : Ctrl+F · Aide : ?".to_owned(),
                "Focus : F4 sidebar · F5 transcript · F6 composer · F7 panneau · F2/F3 panneaux".to_owned(),
                "Thread : Ctrl+N nouveau · Ctrl+M modèle/mode · Ctrl+Q file · Ctrl+O messages".to_owned(),
                "Run : Ctrl+X stop · Ctrl+B fork · Ctrl+R rewind · Ctrl+G rollback · Ctrl+Z undo".to_owned(),
                "Composer : Entrée envoyer · Ctrl+J nouvelle ligne · Ctrl+S stash · Ctrl+A attacher".to_owned(),
                "".to_owned(),
                "Raccourcis configurés :".to_owned(),
            ];
            for action in ALL_ACTIONS {
                lines.push(format!(
                    "  {:<18} {}",
                    app.keymap.describe(*action),
                    action.name()
                ));
            }
            (" Aide ", lines.join("\n"))
        }
        Overlay::Permission => match &app.pending_permission {
            Some(permission) => (
                " Permission requise ",
                format!(
                    "Thread : {}\nOutil  : {}\nDétail : {}\nRisque : {}\n\n[o] Autoriser une fois   [s] Toujours (session)   [r] Refuser",
                    permission.thread_id,
                    permission.tool,
                    permission.detail,
                    permission.risk.as_deref().unwrap_or("n/a")
                ),
            ),
            None => (" Permission ", "Aucune permission en attente".to_owned()),
        },
        Overlay::Commit => (
            " Commit ",
            format!(
                "Message de commit pour « {} » :\n\n{}▌\n\nEntrée valider · Échap annuler",
                app.detail
                    .as_ref()
                    .map(|detail| detail.summary.title.as_str())
                    .unwrap_or("thread"),
                app.commit_message
            ),
        ),
        Overlay::AddProject => (
            " Ajouter un projet ",
            format!(
                "Chemin absolu (ou relatif) d'un répertoire local ou d'un dépôt Git :\n\n{}▌\n\nEntrée valider · Échap annuler · Ctrl+U effacer",
                app.new_project_path
            ),
        ),
        Overlay::NewThread => new_thread_overlay(app),
        Overlay::Palette => palette_overlay(app),
        Overlay::Queue => queue_overlay(app),
        Overlay::ThreadSettings => thread_settings_overlay(app),
        Overlay::MessageActions => message_actions_overlay(app),
        Overlay::Rename => (
            " Renommer le thread ",
            format!("{}\n\nEntrée valider · Échap annuler", app.rename.input),
        ),
        Overlay::Confirm => match &app.confirm {
            Some(confirm) => (
                " Confirmation ",
                format!(
                    "{}\n\n{}\n\n[y/Entrée] Confirmer   [n/Échap] Annuler",
                    confirm.title, confirm.message
                ),
            ),
            None => (" Confirmation ", "Aucune action".to_owned()),
        },
        Overlay::ReviewComment => match &app.review_comment {
            Some(state) => (
                " Commentaire de revue ",
                format!(
                    "{} (lignes {}-{})\n{}\n\nCommentaire : {}▌\n\nEntrée ajouter au composer · Échap annuler",
                    state.path, state.start_line, state.end_line, state.snippet, state.comment
                ),
            ),
            None => (" Commentaire ", "Aucun commentaire".to_owned()),
        },
        Overlay::DiffFind => (
            " Filtrer le diff ",
            format!(
                "{}▌\n\nEntrée valider · Échap annuler",
                app.diff.find.clone().unwrap_or_default()
            ),
        ),
        Overlay::TranscriptSearch => (
            " Rechercher dans le transcript ",
            format!(
                "{}▌\n\nEntrée rechercher · Échap annuler",
                app.transcript_search_input
            ),
        ),
        Overlay::None => ("", String::new()),
    };
    frame.render_widget(
        Paragraph::new(content)
            .block(Block::bordered().title(title))
            .wrap(Wrap { trim: false })
            .scroll((app.overlay_scroll, 0)),
        popup,
    );
}

fn new_thread_overlay(app: &App) -> (&'static str, String) {
    let project = app.projects.get(app.new_thread.project);
    let project_label = project
        .map(|project| format!("{} [{}]", project.name, App::project_kind(project)))
        .unwrap_or_else(|| "-".to_owned());
    let project_is_git = project.is_some_and(|project| project.is_git);
    let provider = app
        .providers
        .get(app.new_thread.provider)
        .map(|provider| provider.id.clone())
        .unwrap_or_else(|| "-".to_owned());
    let models = app.models_for_provider();
    let loading_suffix = if app.catalog_loading {
        " (chargement…)"
    } else {
        ""
    };
    let model = models
        .get(app.new_thread.model)
        .map(|model| {
            if model.name.trim().is_empty() {
                model.id.clone()
            } else {
                model.name.clone()
            }
        })
        .unwrap_or_else(|| "défaut".to_owned());
    let variant_choices = app.variant_choices();
    let variant_label = if variant_choices.len() <= 1 {
        "- (aucun variant)".to_owned()
    } else {
        variant_choices
            .get(app.new_thread.variant.min(variant_choices.len() - 1))
            .map(|(_, label)| label.clone())
            .unwrap_or_else(|| "défaut".to_owned())
    };
    let marker = |field: usize| {
        if app.new_thread.field == field {
            ">"
        } else {
            " "
        }
    };
    let worktree_label = if !project_is_git {
        "indisponible (répertoire local sans Git)"
    } else if app.new_thread.worktree {
        "oui"
    } else {
        "non"
    };
    let reuse_label = if !project_is_git {
        "indisponible"
    } else if app.new_thread.reuse_worktree {
        "oui"
    } else {
        "non"
    };
    (
        " Nouveau thread ",
        format!(
            "{} Projet   : {}\n{} Provider : {}\n{} Modèle   : {}{}\n{} Variant  : {}\n{} Mode     : {}\n{} Worktree : {}\n{} Réutiliser worktree : {}\n\nTab/↑↓ champ · ←→ valeur · w worktree · u réutiliser · Ctrl+P projet · Entrée créer · Échap annuler",
            marker(0),
            project_label,
            marker(1),
            provider,
            marker(2),
            model,
            loading_suffix,
            marker(3),
            variant_label,
            marker(4),
            runtime_mode_label(app.new_thread.runtime_mode),
            marker(5),
            worktree_label,
            marker(5),
            reuse_label
        ),
    )
}

fn palette_overlay(app: &App) -> (&'static str, String) {
    let items = palette_items(app);
    let mut lines = vec![format!(
        "{} {}▌",
        if app.palette.mode == PaletteMode::Commands {
            ">"
        } else {
            "recherche >"
        },
        app.palette.query
    )];
    lines.push(String::new());
    if items.is_empty() {
        lines.push(if app.palette.mode == PaletteMode::Search {
            "Tapez une requête puis Entrée pour rechercher dans tous les threads.".to_owned()
        } else {
            "Aucun résultat".to_owned()
        });
    }
    for (index, item) in items.iter().take(40).enumerate() {
        let marker = if index == app.palette.selected {
            ">"
        } else {
            " "
        };
        lines.push(format!("{marker} {}  —  {}", item.label, item.detail));
    }
    lines.push(String::new());
    lines.push("Tab commandes/recherche · ↑↓ sélection · Entrée ouvrir · Échap fermer".to_owned());
    (" Palette ", lines.join("\n"))
}

fn queue_overlay(app: &App) -> (&'static str, String) {
    let mut lines = Vec::new();
    if app.queue.is_empty() {
        lines.push("File vide".to_owned());
    }
    for (index, turn) in app.queue.iter().enumerate() {
        let marker = if index == app.queue_selected {
            ">"
        } else {
            " "
        };
        let content: String = turn.message.content.chars().take(160).collect();
        lines.push(format!("{marker} {content}"));
    }
    lines.push(String::new());
    lines.push("↑↓ · e/Entrée éditer · x supprimer · p promouvoir · Échap".to_owned());
    (" File de messages ", lines.join("\n"))
}

fn thread_settings_overlay(app: &App) -> (&'static str, String) {
    let provider = app
        .providers
        .get(app.thread_settings.provider)
        .map(|provider| provider.id.clone())
        .unwrap_or_else(|| "-".to_owned());
    let models = app.settings_models();
    let model = models
        .get(app.thread_settings.model)
        .map(|model| model.name.clone())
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
    let marker = |field: usize| {
        if app.thread_settings.field == field {
            ">"
        } else {
            " "
        }
    };
    let loading = if app.thread_settings.loading {
        " (chargement…)"
    } else {
        ""
    };
    (
        " Modifier le thread ",
        format!(
            "{} Provider : {}\n{} Modèle   : {}{}\n{} Variant  : {}\n{} Mode     : {}\n\nTab/↑↓ champ · ←→ valeur · Entrée appliquer · Échap annuler",
            marker(0),
            provider,
            marker(1),
            model,
            loading,
            marker(2),
            variant,
            marker(3),
            runtime_mode_label(app.thread_settings.runtime_mode)
        ),
    )
}

fn message_actions_overlay(app: &App) -> (&'static str, String) {
    let mut lines = Vec::new();
    if let Some(detail) = &app.detail {
        for (index, message) in detail.messages.iter().enumerate() {
            let marker = if index == app.message_actions.selected {
                ">"
            } else {
                " "
            };
            let role = match message.role {
                MessageRole::User => "Vous",
                MessageRole::Assistant => "Assistant",
                MessageRole::System => "Système",
            };
            let snippet: String = message.content.chars().take(100).collect();
            lines.push(format!("{marker} {role}: {snippet}"));
        }
    }
    lines.push(String::new());
    lines.push("↑↓ message · f fork · r rewind · R rewind+fichiers · c citer · Échap".to_owned());
    (" Actions sur les messages ", lines.join("\n"))
}
