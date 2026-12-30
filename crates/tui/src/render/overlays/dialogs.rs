use super::*;

pub(super) fn permission_view(app: &mut App) -> OverlayView {
    let bottom = |hints: &[(&str, &str)]| key_hints_spans(app, hints);
    match &app.pending_permission {
        Some(permission) => {
            let risk = permission.risk.as_deref().unwrap_or("n/a");
            let risk_color =
                if risk.contains("high") || risk.contains("élevé") || risk.contains("critical") {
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
    }
}

pub(super) fn commit_view(app: &mut App) -> OverlayView {
    let accent = app.theme.accent;
    let bottom = |hints: &[(&str, &str)]| key_hints_spans(app, hints);
    {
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
}

pub(super) fn add_project_view(app: &mut App) -> OverlayView {
    let accent = app.theme.accent;
    let bottom = |hints: &[(&str, &str)]| key_hints_spans(app, hints);
    {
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
}

pub(super) fn rename_view(app: &mut App) -> OverlayView {
    let accent = app.theme.accent;
    let bottom = |hints: &[(&str, &str)]| key_hints_spans(app, hints);
    {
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
}

pub(super) fn confirm_view(app: &mut App) -> OverlayView {
    let bottom = |hints: &[(&str, &str)]| key_hints_spans(app, hints);
    match &app.confirm {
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
    }
}

pub(super) fn diff_find_view(app: &mut App) -> OverlayView {
    let accent = app.theme.accent;
    let bottom = |hints: &[(&str, &str)]| key_hints_spans(app, hints);
    {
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
}

pub(super) fn transcript_search_view(app: &mut App) -> OverlayView {
    let accent = app.theme.accent;
    let bottom = |hints: &[(&str, &str)]| key_hints_spans(app, hints);
    {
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
}

pub(super) fn file_prompt_view(app: &mut App) -> OverlayView {
    let accent = app.theme.accent;
    let bottom = |hints: &[(&str, &str)]| key_hints_spans(app, hints);
    match &app.file_prompt {
        Some(state) => {
            let (title, description) = match &state.action {
                FilePromptAction::NewFolder => (
                    "Nouveau dossier".to_owned(),
                    "Chemin du nouveau dossier :".to_owned(),
                ),
                FilePromptAction::Rename { from } => {
                    ("Renommer".to_owned(), format!("Renommer « {from} » en :"))
                }
                FilePromptAction::Move { from } => {
                    ("Déplacer".to_owned(), format!("Déplacer « {from} » vers :"))
                }
            };
            let input = state.input.clone();
            let cursor_col = UnicodeWidthStr::width(input.as_str()) as u16;
            OverlayView {
                title,
                border: accent,
                lines: vec![
                    Line::from(Span::styled(description, app.theme.muted_style())),
                    Line::from(""),
                    Line::from(Span::styled(
                        input,
                        Style::default()
                            .fg(app.theme.text)
                            .add_modifier(Modifier::BOLD),
                    )),
                ],
                bottom_hints: bottom(&[("Entrée", "valider"), ("Échap", "annuler")]),
                fixed_width: Some(72),
                fixed_height: Some(5),
                cursor: Some((cursor_col, 2)),
            }
        }
        None => OverlayView {
            title: "Nouveau dossier".to_owned(),
            border: accent,
            lines: vec![Line::from(""), Line::from(""), Line::from("")],
            bottom_hints: bottom(&[("Entrée", "valider"), ("Échap", "annuler")]),
            fixed_width: Some(72),
            fixed_height: Some(5),
            cursor: Some((0, 2)),
        },
    }
}

pub(super) fn none_view(app: &mut App) -> OverlayView {
    let accent = app.theme.accent;
    OverlayView {
        title: String::new(),
        border: accent,
        lines: Vec::new(),
        bottom_hints: Vec::new(),
        fixed_width: Some(10),
        fixed_height: Some(3),
        cursor: None,
    }
}
