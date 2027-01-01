use super::*;

fn format_tokens(count: u64) -> String {
    if count < 1_000 {
        count.to_string()
    } else if count < 1_000_000 {
        format!("{:.1}k", count as f64 / 1_000.0)
    } else {
        format!("{:.1}M", count as f64 / 1_000_000.0)
    }
}

pub(super) fn draw_transcript(frame: &mut Frame, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::Transcript;
    app.layout.transcript_file_links.clear();
    let mut cache = std::mem::take(&mut app.render_cache);
    let mut stream_cache = std::mem::take(&mut app.stream_render_cache);
    let (transcript, transcript_links) = build_transcript_lines(app, &mut cache, &mut stream_cache);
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
    let visual_rows = crate::transcript::virtualize_rows_with_links(
        &transcript,
        &transcript_links,
        text_width as usize,
    );
    let max_scroll = crate::transcript::max_scroll(visual_rows.len(), inner_height);
    app.transcript.max_scroll = max_scroll;
    let scroll_y = if app.transcript.follow {
        max_scroll
    } else {
        app.transcript.scroll.min(max_scroll)
    };
    let content_rect = Rect {
        x: inner.x,
        y: inner.y,
        width: text_width,
        height: inner.height,
    };
    let start = (scroll_y as usize).min(visual_rows.len());
    let end = (start + inner_height).min(visual_rows.len());
    let selection = app.selection.filter(|selection| {
        selection.area == crate::selection::SelectionArea::Transcript && !selection.is_click()
    });
    let selection_style = app.theme.selection_style();
    let mut visible = Vec::with_capacity(end.saturating_sub(start));
    let mut rendered_rows = Vec::with_capacity(end.saturating_sub(start));
    for (row_index, row) in visual_rows[start..end].iter().enumerate() {
        rendered_rows.push(crate::selection::RenderedRow::from_line(
            &row.line,
            row.prefix_cols,
            row.separator_before.clone(),
        ));
        let line = match selection.and_then(|selection| selection.row_range(row_index as u16)) {
            Some(range) => crate::selection::highlight_line(&row.line, range, selection_style),
            None => row.line.clone(),
        };
        visible.push(line);
    }
    app.layout.transcript_text = crate::selection::RenderedTextArea {
        rect: content_rect,
        rows: rendered_rows,
    };
    // Zones cliquables (`Ctrl+clic`) des lignes visibles uniquement, en
    // coordonnées écran et clippées à `content_rect`.
    let mut transcript_file_links = Vec::new();
    for (row_offset, row) in visual_rows[start..end].iter().enumerate() {
        for link in &row.file_links {
            let x = content_rect.x.saturating_add(link.start);
            if x >= content_rect.right() {
                continue;
            }
            let right = x.saturating_add(link.end.saturating_sub(link.start));
            let clipped_right = right.min(content_rect.right());
            let width = clipped_right.saturating_sub(x);
            if width == 0 {
                continue;
            }
            transcript_file_links.push((
                Rect {
                    x,
                    y: content_rect
                        .y
                        .saturating_add(row_offset.min(u16::MAX as usize) as u16),
                    width,
                    height: 1,
                },
                link.target.clone(),
            ));
        }
    }
    app.layout.transcript_file_links = transcript_file_links;
    frame.render_widget(Paragraph::new(visible), content_rect);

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

type MarkdownCache<K> = HashMap<
    K,
    (
        usize,
        Vec<Line<'static>>,
        Vec<crate::markdown::FileLinkSpan>,
    ),
>;

fn build_transcript_lines(
    app: &App,
    cache: &mut MarkdownCache<MessageId>,
    stream_cache: &mut MarkdownCache<RunId>,
) -> (Vec<Line<'static>>, Vec<crate::markdown::FileLinkSpan>) {
    let Some(detail) = &app.detail else {
        return (no_thread_lines(app), Vec::new());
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
        file_links: Vec::new(),
    };
    let (mut lines, file_links) = builder.build();
    if lines.is_empty() {
        lines.extend(new_conversation_lines(app));
    }
    (lines, file_links)
}

struct TranscriptBuilder<'a> {
    app: &'a App,
    detail: &'a ThreadDetail,
    search: Option<&'a str>,
    cache: &'a mut MarkdownCache<MessageId>,
    stream_cache: &'a mut MarkdownCache<RunId>,
    lines: Vec<Line<'static>>,
    file_links: Vec<crate::markdown::FileLinkSpan>,
}

impl<'a> TranscriptBuilder<'a> {
    fn build(mut self) -> (Vec<Line<'static>>, Vec<crate::markdown::FileLinkSpan>) {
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

        let mut subagents_by_run: HashMap<RunId, Vec<&'a SubagentInfo>> = HashMap::new();
        let mut orphan_subagents: Vec<&'a SubagentInfo> = Vec::new();
        for subagent in &detail.subagents {
            match subagent.parent_run_id {
                Some(run_id) if known_runs.contains_key(&run_id) => {
                    subagents_by_run.entry(run_id).or_default().push(subagent);
                }
                _ => orphan_subagents.push(subagent),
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
                    let subagents = if !app.zen_mode {
                        subagents_by_run
                            .get(&run.id)
                            .map(Vec::as_slice)
                            .unwrap_or(&[])
                    } else {
                        &[]
                    };
                    let mut tools_pending = !tools.is_empty();
                    let mut subagents_pending = !subagents.is_empty();
                    for message in messages {
                        if message.role != MessageRole::User {
                            if tools_pending {
                                self.push_tools(tools);
                                tools_pending = false;
                            }
                            if subagents_pending {
                                self.push_subagents(subagents);
                                subagents_pending = false;
                            }
                        }
                        self.push_message(message);
                    }
                    if tools_pending {
                        self.push_tools(tools);
                    }
                    if subagents_pending {
                        self.push_subagents(subagents);
                    }
                    self.push_run_activity(run);
                }
            }
        }

        if app.show_tool_calls && !app.zen_mode && !orphan_tools.is_empty() {
            self.push_tools(&orphan_tools);
        }
        if !app.zen_mode && !orphan_subagents.is_empty() {
            self.push_subagents(&orphan_subagents);
        }
        (self.lines, self.file_links)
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
            let (lines, links) = {
                let cache = &mut *self.cache;
                match cache.get(&message.id) {
                    Some((len, lines, links)) if *len == message.content.len() => {
                        (lines.clone(), links.clone())
                    }
                    _ => {
                        let rendered = markdown::render_markdown_document(&message.content, theme);
                        cache.insert(
                            message.id,
                            (
                                message.content.len(),
                                rendered.lines.clone(),
                                rendered.file_links.clone(),
                            ),
                        );
                        (rendered.lines, rendered.file_links)
                    }
                }
            };
            append_role_lines(
                &mut self.lines,
                &mut self.file_links,
                lines,
                links,
                message.role,
                theme,
            );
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

    fn push_subagents(&mut self, subagents: &[&SubagentInfo]) {
        let app = self.app;
        let theme = &app.theme;
        if subagents.is_empty() {
            return;
        }
        self.push_blank();
        const MAX_SUBAGENTS: usize = 30;
        self.lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled("⚙ ", Style::default().fg(theme.accent)),
            Span::styled(
                "Sous-agents",
                Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
            ),
        ]));
        if subagents.len() > MAX_SUBAGENTS {
            self.lines.push(Line::from(Span::styled(
                format!(
                    "  … {} sous-agents plus tôt (panneau Sous-agents)",
                    subagents.len() - MAX_SUBAGENTS
                ),
                theme.muted_style(),
            )));
        }
        for subagent in subagents
            .iter()
            .skip(subagents.len().saturating_sub(MAX_SUBAGENTS))
        {
            let (icon, label, color) = match subagent.status {
                SubagentStatus::Running => (spinner(app), "en cours", theme.accent),
                SubagentStatus::Completed => ("✓", "terminé", theme.success),
                SubagentStatus::Failed => ("✕", "échoué", theme.error),
                SubagentStatus::Cancelled => ("○", "annulé", theme.muted),
            };
            let mut spans = vec![
                Span::raw("  "),
                Span::styled(format!("{icon} "), Style::default().fg(color)),
                Span::styled(
                    subagent.name.clone(),
                    Style::default().fg(theme.text).add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("  {label}"), Style::default().fg(color)),
            ];
            let summary: String = subagent
                .summary
                .as_deref()
                .unwrap_or("")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if !summary.is_empty() {
                let summary = truncate_width(&summary, 120);
                spans.push(Span::styled(" — ", theme.muted_style()));
                spans.push(Span::styled(summary, theme.muted_style()));
            }
            self.lines.push(Line::from(spans));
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
            let (lines, links) = {
                let stream_cache = &mut *self.stream_cache;
                match stream_cache.get(&run.id) {
                    Some((len, lines, links)) if *len == text.len() => {
                        (lines.clone(), links.clone())
                    }
                    _ => {
                        let rendered = markdown::render_markdown_document(text, theme);
                        stream_cache.insert(
                            run.id,
                            (
                                text.len(),
                                rendered.lines.clone(),
                                rendered.file_links.clone(),
                            ),
                        );
                        (rendered.lines, rendered.file_links)
                    }
                }
            };
            append_role_lines(
                &mut self.lines,
                &mut self.file_links,
                lines,
                links,
                MessageRole::Assistant,
                theme,
            );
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
    out_links: &mut Vec<crate::markdown::FileLinkSpan>,
    lines: Vec<Line<'static>>,
    links: Vec<crate::markdown::FileLinkSpan>,
    role: MessageRole,
    theme: &crate::theme::Theme,
) {
    // Décalage des zones cliquables : ligne du transcript (base = lignes déjà
    // présentes avant ce message) et +2 colonnes pour le préfixe de rôle.
    let base_line = out.len();
    for link in links {
        out_links.push(crate::markdown::FileLinkSpan {
            line: base_line + link.line,
            start: link.start.saturating_add(2),
            end: link.end.saturating_add(2),
            target: link.target,
        });
    }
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
