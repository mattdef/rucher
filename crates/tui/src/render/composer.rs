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

pub(super) fn draw_composer(frame: &mut Frame, app: &mut App, area: Rect) {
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
