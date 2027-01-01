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
    let mut heights = std::mem::take(&mut app.transcript_heights);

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
        app.render_cache = cache;
        app.stream_render_cache = stream_cache;
        app.transcript_heights = heights;
        return;
    }

    let text_width = inner.width.saturating_sub(1).max(1);
    let inner_height = inner.height as usize;
    let width = text_width as usize;

    // Fenêtrage par blocs : les hauteurs (mises en cache par empreinte
    // contenu/thème/largeur) donnent le défilement total sans matérialiser
    // tout le transcript ; seules les lignes visuelles de la fenêtre sont
    // ensuite construites, bloc par bloc.
    let (visual_rows, max_scroll, scroll_y, cache, stream_cache, heights) = {
        let search_owned = app
            .transcript
            .search
            .as_ref()
            .map(|query| query.to_lowercase());
        let search = search_owned.as_deref();
        let mut messages_by_run: HashMap<RunId, Vec<&Message>> = HashMap::new();
        let mut standalone_messages: Vec<&Message> = Vec::new();
        let mut subagents_by_run: HashMap<RunId, Vec<&SubagentInfo>> = HashMap::new();
        let mut orphan_subagents: Vec<&SubagentInfo> = Vec::new();
        let mut tools_by_run: HashMap<RunId, Vec<&ActivityEntry>> = HashMap::new();
        let mut orphan_tools: Vec<&ActivityEntry> = Vec::new();
        let mut descs: Vec<BlockDesc<'_>> = Vec::new();
        if let Some(detail) = app.detail.as_ref() {
            let known_runs: HashMap<RunId, ()> =
                detail.runs.iter().map(|run| (run.id, ())).collect();
            for message in &detail.messages {
                if let Some(run_id) = message.run_id
                    && known_runs.contains_key(&run_id)
                {
                    messages_by_run.entry(run_id).or_default().push(message);
                } else {
                    standalone_messages.push(message);
                }
            }
            for subagent in &detail.subagents {
                match subagent.parent_run_id {
                    Some(run_id) if known_runs.contains_key(&run_id) => {
                        subagents_by_run.entry(run_id).or_default().push(subagent);
                    }
                    _ => orphan_subagents.push(subagent),
                }
            }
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
                    _ => {
                        orphan_tools.push(entry);
                    }
                }
            }

            enum BlockRef<'a> {
                Run(&'a Run),
                Message(&'a Message),
            }
            let mut blocks: Vec<(i64, u8, usize, BlockRef<'_>)> = Vec::new();
            for (index, message) in standalone_messages.iter().enumerate() {
                blocks.push((message.created_at, 0, index, BlockRef::Message(message)));
            }
            for (index, run) in detail.runs.iter().enumerate() {
                blocks.push((run.created_at, 1, index, BlockRef::Run(run)));
            }
            blocks.sort_by_key(|(created_at, kind, index, _)| (*created_at, *kind, *index));

            for (_, _, _, block) in blocks {
                match block {
                    BlockRef::Message(message) => descs.push(BlockDesc::Message(message)),
                    BlockRef::Run(run) => {
                        let messages = messages_by_run
                            .get(&run.id)
                            .map(Vec::as_slice)
                            .unwrap_or(&[]);
                        let tools: &[&ActivityEntry] = if app.show_tool_calls && !app.zen_mode {
                            tools_by_run.get(&run.id).map(Vec::as_slice).unwrap_or(&[])
                        } else {
                            &[]
                        };
                        let subagents: &[&SubagentInfo] = if !app.zen_mode {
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
                                    descs.push(BlockDesc::Tools(tools));
                                    tools_pending = false;
                                }
                                if subagents_pending {
                                    descs.push(BlockDesc::Subagents(subagents));
                                    subagents_pending = false;
                                }
                            }
                            descs.push(BlockDesc::Message(message));
                        }
                        if tools_pending {
                            descs.push(BlockDesc::Tools(tools));
                        }
                        if subagents_pending {
                            descs.push(BlockDesc::Subagents(subagents));
                        }
                        descs.push(BlockDesc::RunActivity(run));
                    }
                }
            }
            if app.show_tool_calls && !app.zen_mode && !orphan_tools.is_empty() {
                descs.push(BlockDesc::Tools(&orphan_tools));
            }
            if !app.zen_mode && !orphan_subagents.is_empty() {
                descs.push(BlockDesc::Subagents(&orphan_subagents));
            }
        } else {
            descs.push(BlockDesc::Static(no_thread_lines(app)));
        }

        // Hauteurs des blocs et positions (visuelles et logiques).
        let mut infos: Vec<BlockInfo> = Vec::with_capacity(descs.len());
        let mut total_visual = 0usize;
        let mut total_logical = 0usize;
        for (desc_index, desc) in descs.iter().enumerate() {
            if !desc.emits(app) {
                infos.push(BlockInfo {
                    desc_index,
                    separator: 0,
                    logical_start: total_logical,
                    visual_start: total_visual,
                    visual_height: 0,
                    logical_height: 0,
                });
                continue;
            }
            let separator = if total_logical > 0 { 1 } else { 0 };
            let logical_start = total_logical + separator;
            let visual_start = total_visual + separator;
            let (visual_height, logical_height) = block_height(BlockHeightParams {
                desc,
                app,
                search,
                cache: &mut cache,
                stream_cache: &mut stream_cache,
                heights: &mut heights,
                width,
            });
            infos.push(BlockInfo {
                desc_index,
                separator,
                logical_start,
                visual_start,
                visual_height,
                logical_height,
            });
            total_logical = logical_start + logical_height;
            total_visual = visual_start + visual_height;
        }
        if total_logical == 0 {
            descs.clear();
            descs.push(BlockDesc::Static(new_conversation_lines(app)));
            let (visual_height, logical_height) = block_height(BlockHeightParams {
                desc: &descs[0],
                app,
                search,
                cache: &mut cache,
                stream_cache: &mut stream_cache,
                heights: &mut heights,
                width,
            });
            infos.clear();
            infos.push(BlockInfo {
                desc_index: 0,
                separator: 0,
                logical_start: 0,
                visual_start: 0,
                visual_height,
                logical_height,
            });
            total_visual = visual_height;
        }

        let max_scroll = crate::transcript::max_scroll(total_visual, inner_height);
        let scroll_y = if app.transcript.follow {
            max_scroll
        } else {
            app.transcript.scroll.min(max_scroll)
        };
        let visible_start = scroll_y as usize;
        let visible_end = (visible_start + inner_height).min(total_visual);
        let mut visual_rows: Vec<crate::transcript::VirtualRow> =
            Vec::with_capacity(visible_end.saturating_sub(visible_start));
        for info in &infos {
            if info.visual_height == 0 && info.logical_height == 0 {
                continue;
            }
            if info.separator == 1 && info.visual_start > 0 {
                let sep_pos = info.visual_start - 1;
                if sep_pos >= visible_start && sep_pos < visible_end {
                    visual_rows.push(crate::transcript::VirtualRow {
                        line: Line::default(),
                        prefix_cols: 0,
                        separator_before: "\n".to_owned(),
                        file_links: Vec::new(),
                    });
                }
            }
            let block_end = info.visual_start + info.visual_height;
            if block_end <= visible_start || info.visual_start >= visible_end {
                continue;
            }
            let local_skip = visible_start.saturating_sub(info.visual_start);
            let local_take = (visible_end - visible_start).saturating_sub(visual_rows.len());
            let (lines, links) = generate_block_lines(
                &descs[info.desc_index],
                app,
                search,
                &mut cache,
                &mut stream_cache,
                info.logical_start,
            );
            let local_links: Vec<crate::markdown::FileLinkSpan> = links
                .iter()
                .map(|link| crate::markdown::FileLinkSpan {
                    line: link.line - info.logical_start,
                    start: link.start,
                    end: link.end,
                    target: link.target.clone(),
                })
                .collect();
            let rows = crate::transcript::virtualize_rows_window(
                &lines,
                &local_links,
                width,
                local_skip,
                local_take,
                info.logical_start == 0,
            );
            visual_rows.extend(rows);
        }
        (
            visual_rows,
            max_scroll,
            scroll_y,
            cache,
            stream_cache,
            heights,
        )
    };
    app.render_cache = cache;
    app.stream_render_cache = stream_cache;
    app.transcript_heights = heights;
    app.transcript.max_scroll = max_scroll;

    let content_rect = Rect {
        x: inner.x,
        y: inner.y,
        width: text_width,
        height: inner.height,
    };
    let selection = app.selection.filter(|selection| {
        selection.area == crate::selection::SelectionArea::Transcript && !selection.is_click()
    });
    let selection_style = app.theme.selection_style();
    let mut visible = Vec::with_capacity(visual_rows.len());
    let mut rendered_rows = Vec::with_capacity(visual_rows.len());
    for (row_index, row) in visual_rows.iter().enumerate() {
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
    for (row_offset, row) in visual_rows.iter().enumerate() {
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

/// Un bloc du transcript : plus petite unité de génération des lignes
/// logiques et de mesure de hauteur pour le fenêtrage.
enum BlockDesc<'a> {
    Message(&'a Message),
    Tools(&'a [&'a ActivityEntry]),
    Subagents(&'a [&'a SubagentInfo]),
    RunActivity(&'a Run),
    Static(Vec<Line<'static>>),
}

impl BlockDesc<'_> {
    /// Vrai si le bloc produit au moins une ligne logique (donc une ligne
    /// vide de séparation quand il n'est pas le premier bloc émis).
    fn emits(&self, app: &App) -> bool {
        match self {
            BlockDesc::Message(_) => true,
            BlockDesc::Tools(entries) => !entries.is_empty(),
            BlockDesc::Subagents(subagents) => !subagents.is_empty(),
            BlockDesc::RunActivity(run) => {
                app.streaming
                    .get(&run.id)
                    .is_some_and(|text| !text.is_empty())
                    || app
                        .thinking
                        .get(&run.id)
                        .is_some_and(|text| !text.is_empty())
                    || run.error.is_some()
            }
            BlockDesc::Static(lines) => !lines.is_empty(),
        }
    }
}

/// Position et hauteur d'un bloc dans le transcript complet.
struct BlockInfo {
    desc_index: usize,
    separator: usize,
    logical_start: usize,
    visual_start: usize,
    visual_height: usize,
    logical_height: usize,
}

type RenderCache = crate::state::LruCache<MessageId, crate::state::CachedMarkdown>;
type StreamRenderCache = crate::state::LruCache<RunId, crate::state::CachedStreamMarkdown>;
type HeightCache = crate::state::LruCache<u64, (usize, usize)>;

/// Génère les lignes logiques d'un seul bloc (sans la ligne vide de
/// séparation, comptée par l'appelant) ; `link_base` décale les zones de
/// fichiers vers leur ligne globale dans le transcript.
fn generate_block_lines(
    desc: &BlockDesc<'_>,
    app: &App,
    search: Option<&str>,
    cache: &mut RenderCache,
    stream_cache: &mut StreamRenderCache,
    link_base: usize,
) -> (Vec<Line<'static>>, Vec<crate::markdown::FileLinkSpan>) {
    if let BlockDesc::Static(lines) = desc {
        return (lines.clone(), Vec::new());
    }
    let mut builder = TranscriptBuilder {
        app,
        search,
        cache,
        stream_cache,
        lines: Vec::new(),
        file_links: Vec::new(),
    };
    match desc {
        BlockDesc::Message(message) => builder.push_message(message),
        BlockDesc::Tools(entries) => builder.push_tools(entries),
        BlockDesc::Subagents(subagents) => builder.push_subagents(subagents),
        BlockDesc::RunActivity(run) => builder.push_run_activity(run),
        BlockDesc::Static(_) => unreachable!("repli statique traité plus haut"),
    }
    let (lines, mut links) = (builder.lines, builder.file_links);
    if link_base > 0 {
        for link in &mut links {
            link.line += link_base;
        }
    }
    (lines, links)
}

fn height_seed(kind: u64) -> u64 {
    crate::state::fingerprint_u64(0xcbf2_9ce4_8422_2325, kind)
}

fn mix_id(seed: u64, id: impl std::hash::Hash) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&id, &mut hasher);
    crate::state::fingerprint_u64(seed, std::hash::Hasher::finish(&hasher))
}

/// Hauteur (visuelle, logique) d'un bloc à la largeur donnée, servie par le
/// cache de hauteurs quand le contenu/thème/largeur n'ont pas changé : les
/// blocs hors écran ne sont alors ni re-rendus ni re-mesurés.
struct BlockHeightParams<'a> {
    desc: &'a BlockDesc<'a>,
    app: &'a App,
    search: Option<&'a str>,
    cache: &'a mut RenderCache,
    stream_cache: &'a mut StreamRenderCache,
    heights: &'a mut HeightCache,
    width: usize,
}

fn block_height(params: BlockHeightParams<'_>) -> (usize, usize) {
    let BlockHeightParams {
        desc,
        app,
        search,
        cache,
        stream_cache,
        heights,
        width,
    } = params;
    let theme_key = crate::state::theme_fingerprint(&app.theme);
    let measured =
        |lines: &[Line<'static>]| (crate::transcript::virtual_height(lines, width), lines.len());
    match desc {
        BlockDesc::Static(lines) => measured(lines),
        BlockDesc::Message(message) => {
            let mut seed = height_seed(1);
            seed = mix_id(seed, message.id);
            seed = crate::state::fingerprint_u64(
                seed,
                crate::state::content_fingerprint(&message.content),
            );
            seed = crate::state::fingerprint_u64(seed, theme_key);
            seed = crate::state::fingerprint_u64(seed, width as u64);
            seed = crate::state::fingerprint_u64(seed, u64::from(app.zen_mode));
            seed = crate::state::fingerprint_u64(
                seed,
                match message.role {
                    MessageRole::User => 1,
                    MessageRole::Assistant => 2,
                    MessageRole::System => 3,
                },
            );
            seed = crate::state::fingerprint_u64(
                seed,
                match message.usage {
                    Some(usage) => (usage.input_tokens ^ usage.output_tokens.rotate_left(32)) | 1,
                    None => 0,
                },
            );
            for attachment in &message.attachments {
                seed = crate::state::fingerprint_bytes(seed, format!("{attachment:?}").as_bytes());
            }
            if let Some(cached) = heights.get_mut(&seed) {
                return *cached;
            }
            let (lines, _) = generate_block_lines(desc, app, search, cache, stream_cache, 0);
            let value = measured(&lines);
            heights.insert(seed, value);
            value
        }
        BlockDesc::RunActivity(run) => {
            let mut seed = height_seed(2);
            seed = mix_id(seed, run.id);
            match app.streaming.get(&run.id).filter(|text| !text.is_empty()) {
                Some(text) => {
                    seed = crate::state::fingerprint_u64(seed, 1);
                    seed = crate::state::fingerprint_u64(
                        seed,
                        crate::state::content_fingerprint(text),
                    );
                }
                None => seed = crate::state::fingerprint_u64(seed, 0),
            }
            let thought_displayed = app.show_thinking && !app.zen_mode;
            match app.thinking.get(&run.id).filter(|text| !text.is_empty()) {
                Some(text) => {
                    seed = crate::state::fingerprint_u64(seed, 2);
                    if thought_displayed {
                        seed = crate::state::fingerprint_u64(
                            seed,
                            crate::state::content_fingerprint(text),
                        );
                    }
                }
                None => seed = crate::state::fingerprint_u64(seed, 0),
            }
            match &run.error {
                Some(error) => {
                    seed = crate::state::fingerprint_u64(seed, 3);
                    seed = crate::state::fingerprint_u64(
                        seed,
                        crate::state::content_fingerprint(error),
                    );
                }
                None => seed = crate::state::fingerprint_u64(seed, 0),
            }
            seed = crate::state::fingerprint_u64(seed, u64::from(thought_displayed));
            seed = crate::state::fingerprint_u64(seed, u64::from(app.zen_mode));
            seed = crate::state::fingerprint_u64(seed, theme_key);
            seed = crate::state::fingerprint_u64(seed, width as u64);
            if let Some(cached) = heights.get_mut(&seed) {
                return *cached;
            }
            let (lines, _) = generate_block_lines(desc, app, search, cache, stream_cache, 0);
            let value = measured(&lines);
            heights.insert(seed, value);
            value
        }
        BlockDesc::Tools(entries) => {
            let mut seed = height_seed(3);
            seed = crate::state::fingerprint_u64(seed, entries.len() as u64);
            const MAX_TOOL_ENTRIES: usize = 30;
            for entry in entries
                .iter()
                .skip(entries.len().saturating_sub(MAX_TOOL_ENTRIES))
            {
                seed = crate::state::fingerprint_bytes(seed, entry.message.as_bytes());
                seed =
                    crate::state::fingerprint_bytes(seed, format!("{:?}", entry.kind).as_bytes());
            }
            seed = crate::state::fingerprint_u64(seed, theme_key);
            seed = crate::state::fingerprint_u64(seed, width as u64);
            if let Some(cached) = heights.get_mut(&seed) {
                return *cached;
            }
            let (lines, _) = generate_block_lines(desc, app, search, cache, stream_cache, 0);
            let value = measured(&lines);
            heights.insert(seed, value);
            value
        }
        BlockDesc::Subagents(subagents) => {
            // Toutes les frames du spinner ont la même largeur : la hauteur
            // n'en dépend pas, inutile d'invalider le cache à chaque tick.
            let mut seed = height_seed(4);
            seed = crate::state::fingerprint_u64(seed, subagents.len() as u64);
            const MAX_SUBAGENTS: usize = 30;
            for subagent in subagents
                .iter()
                .skip(subagents.len().saturating_sub(MAX_SUBAGENTS))
            {
                seed = crate::state::fingerprint_bytes(seed, subagent.name.as_bytes());
                seed = crate::state::fingerprint_bytes(
                    seed,
                    subagent.summary.as_deref().unwrap_or("").as_bytes(),
                );
                seed = crate::state::fingerprint_u64(
                    seed,
                    match subagent.status {
                        SubagentStatus::Running => 1,
                        SubagentStatus::Completed => 2,
                        SubagentStatus::Failed => 3,
                        SubagentStatus::Cancelled => 4,
                    },
                );
            }
            seed = crate::state::fingerprint_u64(seed, theme_key);
            seed = crate::state::fingerprint_u64(seed, width as u64);
            if let Some(cached) = heights.get_mut(&seed) {
                return *cached;
            }
            let (lines, _) = generate_block_lines(desc, app, search, cache, stream_cache, 0);
            let value = measured(&lines);
            heights.insert(seed, value);
            value
        }
    }
}

struct TranscriptBuilder<'a> {
    app: &'a App,
    search: Option<&'a str>,
    cache: &'a mut RenderCache,
    stream_cache: &'a mut StreamRenderCache,
    lines: Vec<Line<'static>>,
    file_links: Vec<crate::markdown::FileLinkSpan>,
}

impl<'a> TranscriptBuilder<'a> {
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
                // Clé par empreinte du contenu et du thème : une édition à
                // longueur égale (ou un thème rechargé) re-rend le message.
                let fingerprint = crate::state::content_fingerprint(&message.content);
                let theme_key = crate::state::theme_fingerprint(theme);
                let cached = self
                    .cache
                    .get_mut(&message.id)
                    .filter(|entry| {
                        entry.fingerprint == fingerprint && entry.theme_key == theme_key
                    })
                    .map(|entry| (entry.lines.clone(), entry.file_links.clone()));
                match cached {
                    Some(pair) => pair,
                    None => {
                        let rendered = markdown::render_markdown_document(&message.content, theme);
                        self.cache.insert(
                            message.id,
                            crate::state::CachedMarkdown {
                                fingerprint,
                                theme_key,
                                lines: rendered.lines.clone(),
                                file_links: rendered.file_links.clone(),
                            },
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
                // Rendu incrémental : le préfixe stable du message n'est pas
                // re-parsé à chaque flush, seule la queue est re-rendue (avec
                // repli complet si le préfixe change ou si le thème change).
                let fingerprint = crate::state::content_fingerprint(text);
                let theme_key = crate::state::theme_fingerprint(theme);
                if !self.stream_cache.contains_key(&run.id) {
                    self.stream_cache.insert(
                        run.id,
                        crate::state::CachedStreamMarkdown {
                            fingerprint: 0,
                            theme_key: 0,
                            state: crate::markdown::IncrementalMarkdown::new(),
                        },
                    );
                }
                let entry = self
                    .stream_cache
                    .get_mut(&run.id)
                    .expect("entrée de cache de streaming créée juste avant");
                entry.fingerprint = fingerprint;
                entry.theme_key = theme_key;
                entry.state.render(text, theme);
                let rendered = entry.state.current().clone();
                (rendered.lines, rendered.file_links)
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
