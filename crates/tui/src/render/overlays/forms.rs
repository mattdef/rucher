use super::*;

pub(super) fn new_thread_view(app: &mut App) -> OverlayView {
    let accent = app.theme.accent;
    let bottom = |hints: &[(&str, &str)]| key_hints_spans(app, hints);
    let form_width = 46usize;
    {
        let state = &app.new_thread;
        let project = app.projects.get(state.project);
        let project_label = project
            .map(|p| format!("{} [{}]", p.name, App::project_kind(p)))
            .unwrap_or_else(|| "Aucun projet (Ctrl+P pour ajouter)".to_owned());
        let project_is_git = project.is_some_and(|p| p.is_git);
        let agent_label = app
            .agents
            .get(state.agent)
            .map(|a| {
                if a.name.trim().is_empty() || a.name == a.id {
                    a.id.clone()
                } else {
                    format!("{} ({})", a.name, a.id)
                }
            })
            .unwrap_or_else(|| "-".to_owned());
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
            field_row(app, 1, state.field, "Agent", agent_label, form_width),
            field_row(app, 2, state.field, "Provider", provider, form_width),
            field_row(
                app,
                3,
                state.field,
                "Modèle",
                format!("{model}{loading_suffix}"),
                form_width,
            ),
            field_row(app, 4, state.field, "Variant", variant_label, form_width),
            field_row(
                app,
                5,
                state.field,
                "Mode",
                runtime_mode_label(state.runtime_mode).to_owned(),
                form_width,
            ),
            field_row(app, 6, state.field, "Worktree", worktree_label, form_width),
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
}

pub(super) fn thread_settings_view(app: &mut App) -> OverlayView {
    let accent = app.theme.accent;
    let bottom = |hints: &[(&str, &str)]| key_hints_spans(app, hints);
    let form_width = 46usize;
    {
        let agent_label = app
            .agents
            .get(app.thread_settings.agent)
            .map(|a| {
                if a.name.trim().is_empty() || a.name == a.id {
                    a.id.clone()
                } else {
                    format!("{} ({})", a.name, a.id)
                }
            })
            .unwrap_or_else(|| "-".to_owned());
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
            field_row(app, 0, f, "Agent", agent_label, form_width),
            field_row(app, 1, f, "Provider", provider, form_width),
            field_row(app, 2, f, "Modèle", format!("{model}{loading}"), form_width),
            field_row(app, 3, f, "Variant", variant, form_width),
            field_row(
                app,
                4,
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
}

pub(super) fn review_comment_view(app: &mut App) -> OverlayView {
    let accent = app.theme.accent;
    let bottom = |hints: &[(&str, &str)]| key_hints_spans(app, hints);
    match &app.review_comment {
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
                        Span::styled(state.comment.clone(), Style::default().fg(app.theme.text)),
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
    }
}
