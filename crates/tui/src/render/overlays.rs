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
