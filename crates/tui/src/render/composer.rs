use super::*;

pub(super) fn composer_height(app: &App, terminal_width: u16) -> u16 {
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

/// Construit les lignes visuelles du composer, la position écran relative de la zone
/// interne du curseur et les métadonnées de sélection/copie associées.
fn build_composer_lines(
    app: &App,
    inner_width: usize,
) -> (
    Vec<Line<'static>>,
    (usize, usize),
    Vec<crate::selection::RenderedRow>,
) {
    let cursor_byte = app.composer.cursor.min(app.composer.text.len());
    let cursor_char = app.composer.text[..cursor_byte].chars().count();
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut rows_meta: Vec<crate::selection::RenderedRow> = Vec::new();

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
        let line = Line::from(chip_spans);
        rows_meta.push(crate::selection::RenderedRow::from_line(&line, 0, ""));
        lines.push(line);
    }

    if app.composer.text.is_empty() {
        let line = Line::from(Span::styled(
            "Écrire un message…  (/ commandes, @fichier)",
            app.theme.muted_style().add_modifier(Modifier::ITALIC),
        ));
        let separator = if rows_meta.is_empty() {
            String::new()
        } else {
            "\n".to_owned()
        };
        rows_meta.push(crate::selection::RenderedRow::from_line(
            &line, 0, separator,
        ));
        lines.push(line);
        let y = if app.composer.chips.is_empty() { 0 } else { 1 };
        return (lines, (0, y), rows_meta);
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
        let mut previous_end: Option<usize> = None;

        for (range_index, (start, end)) in ranges.into_iter().enumerate() {
            let row_text: String = chars[start..end]
                .iter()
                .map(|ch| crate::transcript::display_char(*ch))
                .collect();
            let line = Line::from(row_text);
            let separator_before = if range_index == 0 {
                if rows_meta.is_empty() {
                    String::new()
                } else {
                    "\n".to_owned()
                }
            } else {
                let gap_start = previous_end.unwrap_or(start).min(start);
                chars[gap_start..start]
                    .iter()
                    .map(|ch| crate::transcript::display_char(*ch))
                    .collect()
            };
            previous_end = Some(end);
            rows_meta.push(crate::selection::RenderedRow::from_line(
                &line,
                0,
                separator_before,
            ));
            lines.push(line);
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
    (lines, target, rows_meta)
}

pub(super) fn draw_composer(frame: &mut Frame, app: &mut App, area: Rect) {
    let focused = app.focus == Focus::Composer;
    let title = if app.queue_state.edit_run.is_some() {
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

    let (lines, (cursor_col, cursor_row), rows_meta) =
        build_composer_lines(app, inner.width as usize);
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

    let selection = app.selection.filter(|selection| {
        selection.area == crate::selection::SelectionArea::Composer && !selection.is_click()
    });
    let selection_style = app.theme.selection_style();
    let visible: Vec<Line<'static>> = lines
        .iter()
        .enumerate()
        .skip(scroll)
        .take(visible_height)
        .map(|(row_index, line)| {
            match selection.and_then(|selection| selection.row_range(row_index as u16)) {
                Some(range) => crate::selection::highlight_line(line, range, selection_style),
                None => line.clone(),
            }
        })
        .collect();
    let visible_meta: Vec<crate::selection::RenderedRow> = rows_meta
        .into_iter()
        .skip(scroll)
        .take(visible_height)
        .collect();
    app.layout.composer_text = crate::selection::RenderedTextArea {
        rect: inner,
        rows: visible_meta,
    };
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

/// Menu overlay des commandes slash affiché juste au-dessus du composer.
///
/// Visible quand le texte du composer est une commande en cours de saisie
/// (`/`). La liste se filtre à chaque frappe ; le menu est ancré au-dessus du
/// composer et ne recouvre jamais l'en-tête.
pub(super) fn draw_slash_menu(frame: &mut Frame, app: &App, composer_area: Rect) {
    let Some(query) = crate::commands::slash_menu_query(app) else {
        return;
    };
    let suggestions = crate::commands::slash_suggestions(app, query);
    let total = suggestions.len();
    let available_height = composer_area.y.saturating_sub(1);
    if available_height < 3 {
        return;
    }
    let max_content_rows = (available_height - 2) as usize;
    let width = composer_area.width.saturating_sub(2).min(80);
    if width < 24 {
        return;
    }
    let inner_width = width.saturating_sub(4) as usize;
    let max_items = max_content_rows.min(8);
    let overflow_budget = total > max_items && max_content_rows >= 3;
    let item_slots = if overflow_budget {
        max_items.min(max_content_rows - 2).max(1)
    } else {
        max_items
    };
    let selected = app.composer.slash_selected.min(total.saturating_sub(1));
    let mut lines: Vec<Line<'static>> = Vec::new();
    if total == 0 {
        lines.push(Line::from(Span::styled(
            " Aucune commande correspondante",
            app.theme.muted_style(),
        )));
    } else {
        let start = if total <= item_slots {
            0
        } else {
            selected
                .saturating_sub(item_slots / 2)
                .min(total - item_slots)
        };
        let end = (start + item_slots).min(total);
        if start > 0 && overflow_budget {
            lines.push(Line::from(Span::styled(
                format!(" ↑ {start} commande(s) plus haut…"),
                app.theme.muted_style(),
            )));
        }
        for (offset, command) in suggestions[start..end].iter().enumerate() {
            let index = start + offset;
            let mut label = format!("/{}", command.name);
            if let Some(args) = &command.args {
                label.push(' ');
                label.push_str(args);
            }
            let aliases = match command.source {
                crate::commands::SlashSource::Builtin if !command.aliases.is_empty() => {
                    format!(
                        "  · alias {}",
                        command
                            .aliases
                            .iter()
                            .map(|alias| format!("/{alias}"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }
                crate::commands::SlashSource::Template => "  · template".to_owned(),
                crate::commands::SlashSource::Provider => "  · provider".to_owned(),
                crate::commands::SlashSource::Builtin => String::new(),
            };
            let spans = vec![
                Span::styled(
                    label,
                    Style::default()
                        .fg(app.theme.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  {}", command.description),
                    app.theme.muted_style(),
                ),
                Span::styled(aliases, app.theme.muted_style()),
            ];
            lines.push(styled_selection_line(
                app,
                spans,
                inner_width,
                index == selected,
            ));
        }
        if end < total && overflow_budget {
            lines.push(Line::from(Span::styled(
                format!(" ↓ {} commande(s) plus bas…", total - end),
                app.theme.muted_style(),
            )));
        }
    }
    let height = lines.len() as u16 + 2;
    let x = composer_area.x + (composer_area.width.saturating_sub(width)) / 2;
    let y = composer_area.y.saturating_sub(height);
    let popup = Rect {
        x,
        y,
        width,
        height,
    };
    frame.render_widget(Clear, popup);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(app.theme.accent))
        .style(app.theme.surface_style())
        .title_top(Line::from(Span::styled(
            format!(" Commandes ({total}) "),
            Style::default()
                .fg(app.theme.accent)
                .add_modifier(Modifier::BOLD),
        )))
        .title_bottom(Line::from(key_hints_spans(
            app,
            &[
                ("↑↓", ""),
                ("Tab", "compléter"),
                ("Entrée", "exécuter"),
                ("Échap", "fermer"),
            ],
        )))
        .padding(Padding::horizontal(1));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    frame.render_widget(Paragraph::new(lines), inner);
}

/// Menu overlay des mentions `@fichier` affiché juste au-dessus du composer.
///
/// Visible quand le curseur est dans un token commençant par `@` (voir
/// `commands::mention_menu_query`) : les fichiers du workspace du thread
/// courant sont filtrés au fil de la saisie. Même ancrage, largeur et
/// fenêtrage que le menu slash.
pub(super) fn draw_mention_menu(frame: &mut Frame, app: &App, composer_area: Rect) {
    let Some(query) = crate::commands::mention_menu_query(app) else {
        return;
    };
    let suggestions = crate::commands::mention_suggestions(&app.mention_files.files, query.query);
    let total = suggestions.len();
    let available_height = composer_area.y.saturating_sub(1);
    if available_height < 3 {
        return;
    }
    let max_content_rows = (available_height - 2) as usize;
    let width = composer_area.width.saturating_sub(2).min(80);
    if width < 24 {
        return;
    }
    let inner_width = width.saturating_sub(4) as usize;
    let max_items = max_content_rows.min(8);
    let overflow_budget = total > max_items && max_content_rows >= 3;
    let item_slots = if overflow_budget {
        max_items.min(max_content_rows - 2).max(1)
    } else {
        max_items
    };
    let selected = app.composer.mention_selected.min(total.saturating_sub(1));
    let mut lines: Vec<Line<'static>> = Vec::new();
    if total == 0 {
        lines.push(Line::from(Span::styled(
            " Aucun fichier correspondant",
            app.theme.muted_style(),
        )));
    } else {
        let start = if total <= item_slots {
            0
        } else {
            selected
                .saturating_sub(item_slots / 2)
                .min(total - item_slots)
        };
        let end = (start + item_slots).min(total);
        if start > 0 && overflow_budget {
            lines.push(Line::from(Span::styled(
                format!(" ↑ {start} fichier(s) plus haut…"),
                app.theme.muted_style(),
            )));
        }
        for (offset, path) in suggestions[start..end].iter().enumerate() {
            let index = start + offset;
            let spans = vec![Span::styled(
                format!("@{path}"),
                Style::default()
                    .fg(app.theme.accent)
                    .add_modifier(Modifier::BOLD),
            )];
            lines.push(styled_selection_line(
                app,
                spans,
                inner_width,
                index == selected,
            ));
        }
        if end < total && overflow_budget {
            lines.push(Line::from(Span::styled(
                format!(" ↓ {} fichier(s) plus bas…", total - end),
                app.theme.muted_style(),
            )));
        }
    }
    let height = lines.len() as u16 + 2;
    let x = composer_area.x + (composer_area.width.saturating_sub(width)) / 2;
    let y = composer_area.y.saturating_sub(height);
    let popup = Rect {
        x,
        y,
        width,
        height,
    };
    frame.render_widget(Clear, popup);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(app.theme.accent))
        .style(app.theme.surface_style())
        .title_top(Line::from(Span::styled(
            format!(" Fichiers ({total}) "),
            Style::default()
                .fg(app.theme.accent)
                .add_modifier(Modifier::BOLD),
        )))
        .title_bottom(Line::from(key_hints_spans(
            app,
            &[
                ("↑↓", ""),
                ("Tab", "insérer"),
                ("Entrée", "insérer"),
                ("Échap", "fermer"),
            ],
        )))
        .padding(Padding::horizontal(1));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    frame.render_widget(Paragraph::new(lines), inner);
}
