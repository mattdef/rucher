use super::*;

use crate::keymap::Action as KeyAction;

fn help_context_lines(app: &App) -> Vec<Line<'static>> {
    let heading = |title: String| {
        Line::from(vec![
            Span::styled(" Contexte actuel : ", app.theme.muted_style()),
            Span::styled(
                title,
                Style::default()
                    .fg(app.theme.accent)
                    .add_modifier(Modifier::BOLD),
            ),
        ])
    };
    let mut lines = Vec::new();
    match app.focus {
        Focus::Panel => {
            lines.push(heading(format!("panneau {}", app.panel.title())));
            let hints = crate::render::panels::panel_hint_pairs(app.panel);
            if hints.is_empty() {
                lines.push(Line::from(Span::styled(
                    " Aucun panneau ouvert — F2 pour ouvrir, F3 pour changer de panneau",
                    app.theme.muted_style(),
                )));
            } else {
                lines.push(Line::from(key_hints_spans(app, hints)));
            }
        }
        Focus::Sidebar => {
            lines.push(heading("liste des threads".to_owned()));
            let rename = display_chord(&app.keymap.describe(KeyAction::Rename));
            let new_thread = display_chord(&app.keymap.describe(KeyAction::NewThread));
            let palette = display_chord(&app.keymap.describe(KeyAction::Palette));
            let help = display_chord(&app.keymap.describe(KeyAction::Help));
            lines.push(Line::from(key_hints_spans(
                app,
                &[
                    ("↑↓", "thread"),
                    ("Entrée", "ouvrir"),
                    ("Espace", "sélectionner"),
                    (rename.as_str(), "renommer"),
                ],
            )));
            lines.push(Line::from(key_hints_spans(
                app,
                &[
                    (new_thread.as_str(), "nouveau thread"),
                    (palette.as_str(), "palette"),
                    (help.as_str(), "aide"),
                ],
            )));
        }
        Focus::Transcript => {
            lines.push(heading("transcript".to_owned()));
            let search = display_chord(&app.keymap.describe(KeyAction::Search));
            let search_transcript =
                display_chord(&app.keymap.describe(KeyAction::SearchTranscript));
            let tools = display_chord(&app.keymap.describe(KeyAction::ToggleTools));
            let thinking = display_chord(&app.keymap.describe(KeyAction::ToggleThinking));
            let fork = display_chord(&app.keymap.describe(KeyAction::Fork));
            let rewind = display_chord(&app.keymap.describe(KeyAction::Rewind));
            lines.push(Line::from(key_hints_spans(
                app,
                &[
                    ("PageUp/PageDown/Home/End", "défiler"),
                    (search_transcript.as_str(), "rechercher dans le transcript"),
                ],
            )));
            lines.push(Line::from(key_hints_spans(
                app,
                &[
                    (search.as_str(), "recherche globale"),
                    (tools.as_str(), "appels d'outils"),
                    (thinking.as_str(), "réflexion"),
                ],
            )));
            lines.push(Line::from(key_hints_spans(
                app,
                &[
                    (fork.as_str(), "forker"),
                    (rewind.as_str(), "rewind"),
                    ("y", "copier la réponse"),
                ],
            )));
        }
        Focus::Composer => {
            lines.push(heading("composer".to_owned()));
            let send = display_chord(&app.keymap.describe(KeyAction::Send));
            let newline = display_chord(&app.keymap.describe(KeyAction::Newline));
            let palette = display_chord(&app.keymap.describe(KeyAction::Palette));
            let copy = display_chord(&app.keymap.describe(KeyAction::Copy));
            let copy_composer = display_chord(&app.keymap.describe(KeyAction::CopyComposer));
            lines.push(Line::from(key_hints_spans(
                app,
                &[
                    (send.as_str(), "envoyer"),
                    (newline.as_str(), "nouvelle ligne"),
                    ("Ctrl+W/Ctrl+U", "mot / ligne"),
                ],
            )));
            lines.push(Line::from(key_hints_spans(
                app,
                &[
                    ("↑", "historique"),
                    (palette.as_str(), "palette"),
                    (copy.as_str(), "copier"),
                    ("@fichier", "mentionner"),
                ],
            )));
            lines.push(Line::from(key_hints_spans(
                app,
                &[
                    (copy_composer.as_str(), "copier le composer"),
                    ("/exit", "quitter"),
                ],
            )));
        }
    }
    if app.overlay != Overlay::None {
        let mut spans = vec![Span::styled(" Overlay :", app.theme.muted_style())];
        spans.extend(key_hints_spans(
            app,
            &[("Échap", "fermer"), ("↑↓/PgHaut/PgBas", "défiler")],
        ));
        lines.push(Line::from(spans));
    }
    lines
}

pub(super) fn help_view(app: &mut App) -> OverlayView {
    let accent = app.theme.accent;
    let bottom = |hints: &[(&str, &str)]| key_hints_spans(app, hints);
    let copy_chord = display_chord(&app.keymap.describe(KeyAction::Copy));
    {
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
                    " : clic pour le focus, glisser sur le transcript ou le composer pour sélectionner et copier, clic sur les fichiers/entrées/onglets des panneaux, molette pour défiler.",
                    app.theme.muted_style(),
                ),
            ]),
            Line::from(vec![
                Span::raw(" "),
                Span::styled("/exit", Style::default().fg(app.theme.accent)),
                Span::styled(" quitte l'application   ", app.theme.muted_style()),
                Span::styled(copy_chord, Style::default().fg(app.theme.accent)),
                Span::styled(
                    " copie la sélection ou le texte actif (sans quitter).",
                    app.theme.muted_style(),
                ),
            ]),
            Line::from(""),
        ];
        lines.extend(help_context_lines(app));
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            " Raccourcis (personnalisables dans keybindings.toml) :",
            Style::default()
                .fg(app.theme.text)
                .add_modifier(Modifier::BOLD),
        )));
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
}

pub(super) fn palette_view(app: &mut App) -> OverlayView {
    let accent = app.theme.accent;
    // Valeurs extraites avant l'emprunt du cache de la palette : les éléments
    // mis en cache sont empruntés de façon exclusive pendant le rendu.
    let is_search = app.palette.mode == PaletteMode::Search;
    let prompt = if is_search { "⌕" } else { "❯" };
    let query = app.palette.query.clone();
    let text_color = app.theme.text;
    let muted_style = app.theme.muted_style();
    let separator_style = app.theme.muted_style().fg(app.theme.border);
    let selected_style = app.theme.selected_style();
    let palette_selected = app.palette.selected;
    let enter_label = if is_search && app.search_result.is_none() {
        "rechercher"
    } else {
        "ouvrir"
    };
    let mode_label = if is_search {
        "Recherche globale"
    } else {
        "Palette de commandes"
    };
    let bottom_hints = key_hints_spans(
        app,
        &[
            ("Tab", "commandes/recherche"),
            ("↑↓", ""),
            ("Entrée", enter_label),
            ("Échap", ""),
        ],
    );
    let query_w = UnicodeWidthStr::width(query.as_str()) as u16;
    {
        let items = palette_items(app);
        let mut lines = Vec::new();
        lines.push(Line::from(vec![
            Span::styled(
                format!(" {prompt} "),
                Style::default().fg(accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                query,
                Style::default().fg(text_color).add_modifier(Modifier::BOLD),
            ),
        ]));
        lines.push(Line::from(Span::styled("─".repeat(70), separator_style)));

        let max_rows = 12usize;
        let total = items.len();
        let selected = palette_selected.min(total.saturating_sub(1));
        let start = if total <= max_rows {
            0
        } else {
            selected.saturating_sub(max_rows / 2).min(total - max_rows)
        };
        let end = (start + max_rows).min(total);
        if items.is_empty() {
            lines.push(Line::from(Span::styled(
                if is_search {
                    "  Tapez une requête puis Entrée pour rechercher dans tous les projets."
                } else {
                    "  Aucun résultat"
                },
                muted_style,
            )));
        } else {
            if start > 0 {
                lines.push(Line::from(Span::styled(
                    format!("   ↑ {start} résultat(s) plus haut…"),
                    muted_style,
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
                let mut spans = vec![
                    if selected_row {
                        Span::styled("▎ ", Style::default().fg(accent))
                    } else {
                        Span::raw("  ")
                    },
                    Span::styled(
                        truncate_width(&item.label, 48),
                        Style::default().fg(text_color),
                    ),
                    Span::styled(format!("   {detail}"), muted_style),
                ];
                if selected_row {
                    let used: usize = spans.iter().map(|span| span.width()).sum();
                    if used < 72 {
                        spans.push(Span::styled(" ".repeat(72 - used), selected_style));
                    }
                }
                lines.push(Line::from(spans));
            }
            if end < total {
                lines.push(Line::from(Span::styled(
                    format!("   ↓ {} résultat(s) plus bas…", total - end),
                    muted_style,
                )));
            }
        }

        OverlayView {
            title: mode_label.to_owned(),
            border: accent,
            lines,
            bottom_hints,
            fixed_width: Some(80),
            fixed_height: None,
            cursor: Some((query_w + 3, 0)),
        }
    }
}

pub(super) fn projects_view(app: &mut App) -> OverlayView {
    let accent = app.theme.accent;
    let bottom = |hints: &[(&str, &str)]| key_hints_spans(app, hints);
    {
        let total = app.projects.len();
        let selected = app.project_selection.min(total.saturating_sub(1));
        let max_rows = 12usize;
        let start = if total <= max_rows {
            0
        } else {
            selected.saturating_sub(max_rows / 2).min(total - max_rows)
        };
        let end = (start + max_rows).min(total);
        let mut lines = Vec::new();
        if total == 0 {
            lines.push(Line::from(Span::styled(
                " Aucun projet (Ctrl+P pour ajouter)",
                app.theme.muted_style(),
            )));
        } else {
            if start > 0 {
                lines.push(Line::from(Span::styled(
                    format!("   ↑ {start} projet(s) plus haut…"),
                    app.theme.muted_style(),
                )));
            }
            for (offset, project) in app.projects[start..end].iter().enumerate() {
                let index = start + offset;
                let is_current = app.current_project_id == Some(project.id);
                let marker = if is_current { "● " } else { "○ " };
                let marker_style = if is_current {
                    Style::default().fg(app.theme.success)
                } else {
                    app.theme.muted_style()
                };
                let name_style = if is_current {
                    Style::default()
                        .fg(app.theme.text)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(app.theme.text)
                };
                let spans = vec![
                    Span::styled(marker, marker_style),
                    Span::styled(truncate_width(&project.name, 28), name_style),
                    Span::styled(
                        format!(
                            "  {} · {}",
                            App::project_kind(project),
                            truncate_width(&project.path, 42)
                        ),
                        app.theme.muted_style(),
                    ),
                ];
                lines.push(styled_selection_line(app, spans, 90, index == selected));
            }
            if end < total {
                lines.push(Line::from(Span::styled(
                    format!("   ↓ {} projet(s) plus bas…", total - end),
                    app.theme.muted_style(),
                )));
            }
        }
        let current = app
            .current_project()
            .map(|project| project.name.as_str())
            .unwrap_or("aucun");
        OverlayView {
            title: format!("Projets ({total}) · courant : {current}"),
            border: accent,
            lines,
            bottom_hints: bottom(&[
                ("↑↓", "projet"),
                ("Entrée", "basculer"),
                ("Échap", "fermer"),
            ]),
            fixed_width: Some(96),
            fixed_height: None,
            cursor: None,
        }
    }
}

pub(super) fn queue_view(app: &mut App) -> OverlayView {
    let accent = app.theme.accent;
    let bottom = |hints: &[(&str, &str)]| key_hints_spans(app, hints);
    {
        let mut lines = Vec::new();
        if app.queue_state.turns.is_empty() {
            lines.push(Line::from(Span::styled(
                " File vide",
                app.theme.muted_style(),
            )));
        }
        for (index, turn) in app.queue_state.turns.iter().enumerate() {
            let content = truncate_width(&turn.message.content.replace('\n', " "), 64);
            lines.push(styled_selection_line(
                app,
                vec![
                    Span::styled(format!("{}. ", index + 1), app.theme.muted_style()),
                    Span::raw(content),
                ],
                68,
                index == app.queue_state.selected,
            ));
        }
        OverlayView {
            title: format!("File de messages ({})", app.queue_state.turns.len()),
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
}

pub(super) fn message_actions_view(app: &mut App) -> OverlayView {
    let accent = app.theme.accent;
    let bottom = |hints: &[(&str, &str)]| key_hints_spans(app, hints);
    {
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
                ("y", "copier"),
                ("Échap", ""),
            ]),
            fixed_width: Some(78),
            fixed_height: None,
            cursor: None,
        }
    }
}
