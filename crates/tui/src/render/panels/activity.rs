use super::*;

/// Onglets de filtre du panneau Activité (filtre, libellé, libellé abrégé).
const ACTIVITY_TABS: [(ActivityFilter, &str, &str); 3] = [
    (ActivityFilter::All, "Tout", "Tout"),
    (ActivityFilter::Tools, "Outils", "Out."),
    (ActivityFilter::Errors, "Erreurs", "Err."),
];

/// Largeur du marqueur de sélection (`▎ ` ou deux espaces).
const ACTIVITY_MARKER_WIDTH: usize = 2;
/// Largeur de la colonne d'icône (icône + espace).
const ACTIVITY_ICON_WIDTH: usize = 2;
/// Largeur de la colonne de libellé de type.
const ACTIVITY_LABEL_WIDTH: usize = 6;
/// Préfixe complet d'une entrée : marqueur + icône + libellé + espace.
const ACTIVITY_PREFIX_WIDTH: usize =
    ACTIVITY_MARKER_WIDTH + ACTIVITY_ICON_WIDTH + ACTIVITY_LABEL_WIDTH + 1;
/// Préfixe réduit (panneau étroit) : marqueur + icône.
const ACTIVITY_COMPACT_PREFIX_WIDTH: usize = ACTIVITY_MARKER_WIDTH + ACTIVITY_ICON_WIDTH;
/// En dessous de cette largeur interne, le libellé de type est masqué.
const ACTIVITY_LABEL_MIN_WIDTH: usize = 26;
/// Nombre maximal de lignes visuelles occupées par une entrée.
const ACTIVITY_MAX_LINES: usize = 3;

/// Contenu du panneau Activité : en-tête fixe (onglets + filet) et corps
/// défilant (entrées), avec les cibles cliquables associées.
pub(super) struct ActivityContent {
    pub(super) header_lines: Vec<Line<'static>>,
    pub(super) header_hits: Vec<PanelHit>,
    pub(super) body_lines: Vec<Line<'static>>,
    pub(super) body_hits: Vec<PanelHit>,
    /// Décalage vertical du corps, en lignes visuelles.
    pub(super) scroll: u16,
}

pub(super) fn draw_activity_panel(frame: &mut Frame, app: &mut App, inner: Rect) {
    let content = activity_content(app, inner.width as usize, inner.height);
    app.layout.panel_inner = Some(inner);
    let mut targets = Vec::new();

    let header_height = (content.header_lines.len() as u16).min(inner.height);
    if header_height > 0 {
        let header_area = Rect::new(inner.x, inner.y, inner.width, header_height);
        targets.extend(screen_targets(
            header_area,
            &content.header_lines,
            &content.header_hits,
            0,
        ));
        frame.render_widget(Paragraph::new(content.header_lines), header_area);
    }

    let body_area = Rect::new(
        inner.x,
        inner.y + header_height,
        inner.width,
        inner.height.saturating_sub(header_height),
    );
    if body_area.height > 0 && !content.body_lines.is_empty() {
        targets.extend(screen_targets(
            body_area,
            &content.body_lines,
            &content.body_hits,
            content.scroll,
        ));
        let paragraph = Paragraph::new(content.body_lines)
            .scroll((content.scroll, 0))
            .wrap(Wrap { trim: false });
        frame.render_widget(paragraph, body_area);
    }
    app.layout.panel_targets = targets;
}

pub(super) fn activity_content(
    app: &mut App,
    inner_width: usize,
    inner_height: u16,
) -> ActivityContent {
    // Garde-fou : la sélection porte toujours sur une entrée visible.
    app.activity.normalize_selection();
    let mut header_lines = Vec::new();
    let mut header_hits = Vec::new();
    if inner_width > 0 && inner_height > 0 {
        let (spans, hits) = activity_tab_line(app, inner_width);
        header_lines.push(Line::from(spans));
        header_hits = hits;
    }
    // Filet discret entre les onglets et la liste (uniquement si la place suit).
    if inner_width > 0 && inner_height >= 3 {
        header_lines.push(Line::from(Span::styled(
            "─".repeat(inner_width),
            Style::default().fg(app.theme.border),
        )));
    }

    let viewport = usize::from(inner_height.saturating_sub(header_lines.len() as u16));
    let compact = inner_width < ACTIVITY_LABEL_MIN_WIDTH;
    let prefix_width = if compact {
        ACTIVITY_COMPACT_PREFIX_WIDTH
    } else {
        ACTIVITY_PREFIX_WIDTH
    };
    let message_width = inner_width.saturating_sub(prefix_width).max(1);

    let selected = app.activity.selected;
    let mut body_lines: Vec<Line<'static>> = Vec::new();
    let mut body_hits: Vec<PanelHit> = Vec::new();
    let mut selected_block: Option<(usize, usize)> = None;

    for index in app.activity.visible_indices() {
        let entry = &app.activity.entries[index];
        let (icon, label, color) = activity_kind_visuals(entry.kind, &app.theme);
        let message = normalize_activity_message(&entry.message);
        let chunks = wrap_activity_message(&message, message_width, ACTIVITY_MAX_LINES);
        let is_selected = index == selected;
        let first_line = body_lines.len();
        for (row, chunk) in chunks.iter().enumerate() {
            let mut spans: Vec<Span<'static>> = Vec::new();
            if row == 0 {
                spans.push(if is_selected {
                    Span::styled("▎ ", Style::default().fg(app.theme.accent))
                } else {
                    Span::raw("  ")
                });
                spans.push(Span::styled(format!("{icon} "), Style::default().fg(color)));
                if !compact {
                    spans.push(Span::styled(
                        format!("{label:<width$} ", width = ACTIVITY_LABEL_WIDTH),
                        Style::default().fg(color),
                    ));
                }
            } else {
                // Indentation suspendue : les lignes suivantes s'alignent sur le message.
                spans.push(Span::raw(" ".repeat(prefix_width)));
            }
            spans.push(Span::styled(
                chunk.clone(),
                Style::default().fg(app.theme.text),
            ));
            // Complète la ligne pour que la surbrillance couvre toute la largeur.
            let used: usize = spans.iter().map(Span::width).sum();
            if used < inner_width {
                spans.push(Span::raw(" ".repeat(inner_width - used)));
            }
            let mut line = Line::from(spans);
            if is_selected {
                line = line.style(app.theme.selected_style());
            }
            body_lines.push(line);
        }
        let span = chunks.len().max(1);
        body_hits.push(PanelHit {
            line: first_line,
            span,
            cols: None,
            target: PanelTarget::ActivityEntry(index),
        });
        if is_selected {
            selected_block = Some((first_line, span));
        }
    }

    if body_hits.is_empty() {
        let text = if app.activity.entries.is_empty() {
            " Aucune activité pour ce thread"
        } else {
            " Aucune entrée pour ce filtre"
        };
        body_lines.push(Line::from(Span::styled(text, app.theme.muted_style())));
    }

    // Viewport : la sélection reste toujours visible, le défilement ne bouge que
    // lorsque c'est nécessaire (comme une console qui suit le curseur).
    let total = body_lines.len();
    let mut scroll = usize::from(app.activity.scroll);
    match selected_block {
        Some((top, span)) if total > viewport && viewport > 0 => {
            let bottom = top + span;
            if span >= viewport || scroll > top {
                // Bloc plus haut que la vue, ou sélection au-dessus de la vue.
                scroll = top;
            } else if scroll + viewport < bottom {
                scroll = bottom - viewport;
            }
            scroll = scroll.min(total - viewport);
        }
        _ => scroll = 0,
    }
    let scroll = scroll.min(usize::from(u16::MAX)) as u16;
    app.activity.scroll = scroll;

    ActivityContent {
        header_lines,
        header_hits,
        body_lines,
        body_hits,
        scroll,
    }
}

/// Ligne d'onglets avec compteurs par filtre, et cibles cliquables alignées.
pub(super) fn activity_tab_line(
    app: &App,
    inner_width: usize,
) -> (Vec<Span<'static>>, Vec<PanelHit>) {
    let row_width = |texts: &[String]| {
        texts
            .iter()
            .map(|text| UnicodeWidthStr::width(text.as_str()))
            .sum::<usize>()
            + texts.len().saturating_sub(1)
    };
    // Du plus lisible au plus compact : compteurs, libellés, libellés abrégés.
    let candidates: [Vec<String>; 3] = [
        ACTIVITY_TABS
            .iter()
            .map(|(filter, label, _)| format!(" {label} {} ", filter.count(&app.activity.entries)))
            .collect(),
        ACTIVITY_TABS
            .iter()
            .map(|(_, label, _)| format!(" {label} "))
            .collect(),
        ACTIVITY_TABS
            .iter()
            .map(|(_, _, short)| format!(" {short} "))
            .collect(),
    ];
    let mut texts = candidates[2].clone();
    for candidate in candidates {
        if row_width(&candidate) <= inner_width {
            texts = candidate;
            break;
        }
    }

    let mut spans = Vec::with_capacity(texts.len() * 2);
    let mut hits = Vec::with_capacity(ACTIVITY_TABS.len());
    let mut col: u16 = 0;
    for (index, (filter, _, _)) in ACTIVITY_TABS.iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw(" "));
            col += 1;
        }
        let width = UnicodeWidthStr::width(texts[index].as_str()) as u16;
        let style = if app.activity.filter == *filter {
            Style::default()
                .fg(app.theme.accent)
                .bg(app.theme.inline_code_bg)
                .add_modifier(Modifier::BOLD)
        } else {
            app.theme.muted_style()
        };
        spans.push(Span::styled(texts[index].clone(), style));
        hits.push(PanelHit {
            line: 0,
            span: 1,
            cols: Some((col, col + width)),
            target: PanelTarget::ActivityTab(*filter),
        });
        col += width;
    }
    (spans, hits)
}

/// Icône, libellé court et couleur d'un type d'entrée d'activité.
fn activity_kind_visuals(
    kind: ActivityKind,
    theme: &crate::theme::Theme,
) -> (&'static str, &'static str, Color) {
    match kind {
        ActivityKind::Tool => ("⚙", "Outil", theme.accent),
        ActivityKind::Error => ("✕", "Erreur", theme.error),
        ActivityKind::ProviderStderr => ("⚠", "stderr", theme.warning),
        ActivityKind::Checkpoint => ("✓", "Ckpt", theme.success),
        ActivityKind::Git => ("◆", "Git", theme.success),
        ActivityKind::Permission => ("●", "Permis", theme.warning),
        ActivityKind::Effect => ("✦", "Effet", theme.purple),
        ActivityKind::Info => ("•", "Info", theme.muted),
    }
}

/// Nettoie un message d'activité : retours à la ligne, tabulations et espaces
/// multiples ramenés à un espace simple, caractères de contrôle supprimés.
pub(super) fn normalize_activity_message(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut pending_space = false;
    for ch in message.chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if ch.is_control() {
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    out
}

/// Replie `text` sur au plus `max_lines` lignes d'au plus `width` colonnes.
/// La dernière ligne est terminée par « … » quand le message est tronqué.
pub(super) fn wrap_activity_message(text: &str, width: usize, max_lines: usize) -> Vec<String> {
    if width == 0 || max_lines == 0 {
        return vec![String::new()];
    }
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for word in text.split(' ').filter(|word| !word.is_empty()) {
        let mut rest = word;
        loop {
            let rest_width = UnicodeWidthStr::width(rest);
            let current_width = UnicodeWidthStr::width(current.as_str());
            if current.is_empty() {
                if rest_width <= width {
                    current.push_str(rest);
                    break;
                }
                // Mot plus large que la ligne : découpage au caractère.
                let (head, tail) = split_at_width(rest, width);
                lines.push(head.to_owned());
                rest = tail;
                continue;
            }
            if current_width + 1 + rest_width <= width {
                current.push(' ');
                current.push_str(rest);
                break;
            }
            lines.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    if lines.len() > max_lines {
        lines.truncate(max_lines);
        let last = lines.pop().unwrap_or_default();
        lines.push(truncate_with_ellipsis(&last, width));
    }
    lines
}

/// Coupe `text` au plus près de `width` colonnes sans la dépasser (au moins un
/// caractère, pour toujours progresser).
pub(super) fn split_at_width(text: &str, width: usize) -> (&str, &str) {
    let mut used = 0usize;
    for (offset, ch) in text.char_indices() {
        let char_width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + char_width > width && offset > 0 {
            return (&text[..offset], &text[offset..]);
        }
        used += char_width;
    }
    (text, "")
}

/// Tronque `text` pour tenir dans `width` colonnes en la terminant par « … ».
pub(super) fn truncate_with_ellipsis(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let char_width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + char_width + 1 > width {
            break;
        }
        out.push(ch);
        used += char_width;
    }
    out.push('…');
    out
}
