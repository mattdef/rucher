use super::*;

pub(super) fn draw_panel(frame: &mut Frame, app: &mut App, area: Rect) {
    if app.panel == Panel::Terminal {
        app.terminal_desired = (
            area.width.saturating_sub(2).max(20),
            area.height.saturating_sub(4).max(5),
        );
    }
    let focused = app.focus == Focus::Panel;
    let block = pane_block(app, focused)
        .title_top(Line::from(Span::styled(
            format!(" {} ", app.panel.title()),
            Style::default()
                .fg(if focused {
                    app.theme.accent
                } else {
                    app.theme.text
                })
                .add_modifier(Modifier::BOLD),
        )))
        .title_bottom(Line::from(panel_hints(app)));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let lines = match app.panel {
        Panel::None => Vec::new(),
        Panel::Diff => diff_lines(app, inner.width as usize),
        Panel::Files => file_lines(app, inner.width as usize),
        Panel::Activity => activity_lines(app, inner.width as usize),
        Panel::Terminal => terminal_lines(app),
        Panel::Subagents => subagent_lines(app),
        Panel::Checkpoints => checkpoint_lines(app, inner.width as usize),
        Panel::Settings => settings_lines(app, inner.width as usize),
    };
    let scroll = match app.panel {
        Panel::Diff => app.diff.scroll,
        _ => 0,
    };
    let mut paragraph = Paragraph::new(lines).scroll((scroll, 0));
    if app.panel != Panel::Terminal {
        paragraph = paragraph.wrap(Wrap { trim: false });
    }
    frame.render_widget(paragraph, inner);
}

fn panel_hints(app: &App) -> Vec<Span<'static>> {
    match app.panel {
        Panel::None => Vec::new(),
        Panel::Diff => key_hints_spans(
            app,
            &[
                ("↑↓", "fichier"),
                ("s", "scope"),
                ("f", "filtre"),
                ("Échap", ""),
            ],
        ),
        Panel::Files => key_hints_spans(
            app,
            &[
                ("↵", "ouvrir"),
                ("e", "éditer"),
                ("a", "joindre"),
                ("o", "externe"),
            ],
        ),
        Panel::Activity => key_hints_spans(
            app,
            &[
                ("f", "filtre"),
                ("Entrée", "diff"),
                ("r", "recharger"),
                ("Échap", ""),
            ],
        ),
        Panel::Terminal => key_hints_spans(
            app,
            &[
                ("Entrée", "activer"),
                ("n", "nouveau"),
                ("x", "fermer"),
                ("Échap", ""),
            ],
        ),
        Panel::Subagents => key_hints_spans(app, &[("Échap", "fermer le panneau")]),
        Panel::Checkpoints => {
            key_hints_spans(app, &[("Entrée", "rollback"), ("d", "diff"), ("Échap", "")])
        }
        Panel::Settings => key_hints_spans(
            app,
            &[("←→", "modifier"), ("s", "enregistrer"), ("Échap", "")],
        ),
    }
}

fn diff_lines(app: &App, inner_width: usize) -> Vec<Line<'static>> {
    let Some(diff) = &app.diff.summary else {
        return vec![
            Line::from(""),
            Line::from(Span::styled(
                "  Aucun diff chargé",
                Style::default()
                    .fg(app.theme.text)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                "  Ouvrez un thread Git puis appuyez sur d ou r.",
                app.theme.muted_style(),
            )),
        ];
    };
    let scope = match app.diff.scope {
        DiffScope::Uncommitted => "non commité",
        DiffScope::Turn => "dernier tour",
        DiffScope::Branch => "branche vs base",
        DiffScope::Commit => "commit",
    };
    let mut lines = vec![Line::from(vec![
        Span::raw(" "),
        Span::styled(scope, Style::default().fg(app.theme.accent)),
        Span::styled(
            format!("  ·  {} fichier(s)  ", diff.files.len()),
            app.theme.muted_style(),
        ),
        Span::styled(
            format!("+{}", diff.total_additions),
            Style::default().fg(app.theme.success),
        ),
        Span::raw(" "),
        Span::styled(
            format!("-{}", diff.total_deletions),
            Style::default().fg(app.theme.error),
        ),
    ])];
    if let Some(find) = &app.diff.find
        && !find.is_empty()
    {
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled(
                format!("filtre: {find}"),
                Style::default().fg(app.theme.warning),
            ),
        ]));
    }
    lines.push(Line::from(""));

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
        let selected = *index == app.diff.selected_file;
        let (status_label, status_color) = match file.status {
            FileStatus::Added | FileStatus::Untracked => ("A", app.theme.success),
            FileStatus::Modified => ("M", app.theme.warning),
            FileStatus::Deleted => ("D", app.theme.error),
            FileStatus::Renamed => ("R", app.theme.accent),
            FileStatus::Copied => ("C", app.theme.accent),
            FileStatus::Conflicted => ("!", app.theme.error),
            FileStatus::Typechange | FileStatus::Other => ("·", app.theme.muted),
        };
        let spans = vec![
            Span::styled(
                format!("{status_label} "),
                Style::default()
                    .fg(status_color)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(file.path.clone(), Style::default().fg(app.theme.text)),
            Span::styled(
                format!(
                    "  +{} -{}{}",
                    file.additions,
                    file.deletions,
                    if file.truncated { " (tronqué)" } else { "" }
                ),
                app.theme.muted_style(),
            ),
        ];
        lines.push(styled_selection_line(app, spans, inner_width, selected));
    }
    if let Some(file) = diff.files.get(app.diff.selected_file) {
        lines.push(Line::from(""));
        if file.binary {
            lines.push(Line::from(Span::styled(
                " (fichier binaire)",
                app.theme.muted_style(),
            )));
        } else if let Some(patch) = &file.patch {
            for line in patch.lines().take(400) {
                let style = if line.starts_with('+') {
                    Style::default().fg(app.theme.success)
                } else if line.starts_with('-') {
                    Style::default().fg(app.theme.error)
                } else if line.starts_with("@@") {
                    Style::default()
                        .fg(app.theme.purple)
                        .add_modifier(Modifier::BOLD)
                } else {
                    app.theme.muted_style()
                };
                lines.push(Line::from(Span::styled(line.to_owned(), style)));
            }
        }
    }
    lines
}

fn file_lines(app: &App, inner_width: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if let Some(content) = &app.files.content {
        let path = app.files.path.clone().unwrap_or_default();
        let mut header = vec![Span::styled(
            path,
            Style::default()
                .fg(app.theme.accent)
                .add_modifier(Modifier::BOLD),
        )];
        if app.files.dirty {
            header.push(Span::styled(
                "  ● modifié",
                Style::default().fg(app.theme.warning),
            ));
        }
        if app.files.editing {
            header.push(Span::styled(
                "  ÉDITION",
                app.theme.badge_style(app.theme.warning),
            ));
        }
        lines.push(Line::from(header));
        lines.push(Line::from(""));
        if content.binary {
            lines.push(Line::from(Span::styled(
                "(fichier binaire)",
                app.theme.muted_style(),
            )));
        } else if let Some(edit) = &app.files.edit {
            for (index, line) in edit.lines().take(500).enumerate() {
                lines.push(Line::from(vec![
                    Span::styled(format!("{:>4} │ ", index + 1), app.theme.muted_style()),
                    Span::raw(line.to_owned()),
                ]));
            }
        }
        if app.files.editing {
            lines.push(Line::from(Span::styled(
                "Ctrl+S enregistrer · Échap quitter l'édition",
                Style::default().fg(app.theme.warning),
            )));
        } else {
            let _ = inner_width;
        }
        return lines;
    }
    for (index, entry) in app.files.entries.iter().enumerate() {
        let selected = index == app.files.selected;
        let suffix = if entry.is_dir { "/" } else { "" };
        let style = if entry.is_dir {
            Style::default()
                .fg(app.theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        let spans = vec![Span::styled(format!("{}{suffix}", entry.path), style)];
        lines.push(styled_selection_line(app, spans, inner_width, selected));
    }
    if app.files.entries.is_empty() {
        lines.push(Line::from(Span::styled(
            " Aucun fichier (r recharger)",
            app.theme.muted_style(),
        )));
    }
    lines
}

fn activity_lines(app: &App, inner_width: usize) -> Vec<Line<'static>> {
    let tab = |filter: ActivityFilter, label: &str| {
        if app.activity.filter == filter {
            Span::styled(
                format!(" {label} "),
                Style::default()
                    .fg(app.theme.accent)
                    .bg(app.theme.inline_code_bg)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            Span::styled(format!(" {label} "), app.theme.muted_style())
        }
    };
    let mut lines = vec![
        Line::from(vec![
            tab(ActivityFilter::All, "Tout"),
            Span::raw(" "),
            tab(ActivityFilter::Tools, "Outils"),
            Span::raw(" "),
            tab(ActivityFilter::Errors, "Erreurs"),
            Span::styled(
                format!("  {}", app.activity.entries.len()),
                app.theme.muted_style(),
            ),
        ]),
        Line::from(""),
    ];
    for (index, entry) in app.activity.entries.iter().enumerate() {
        if app.activity.filter == ActivityFilter::Tools && entry.kind != ActivityKind::Tool {
            continue;
        }
        if app.activity.filter == ActivityFilter::Errors
            && !matches!(entry.kind, ActivityKind::Error)
        {
            continue;
        }
        let (label, color) = match entry.kind {
            ActivityKind::Error => ("Erreur", app.theme.error),
            ActivityKind::Tool => ("Outil", app.theme.accent),
            ActivityKind::Checkpoint => ("Checkpoint", app.theme.success),
            ActivityKind::Git => ("Git", app.theme.success),
            ActivityKind::Permission => ("Permission", app.theme.warning),
            ActivityKind::ProviderStderr => ("stderr", app.theme.warning),
            ActivityKind::Effect => ("Effet", app.theme.purple),
            ActivityKind::Info => ("Info", app.theme.muted),
        };
        let spans = vec![
            Span::styled(format!("{label:<11}  "), Style::default().fg(color)),
            Span::raw(entry.message.clone()),
        ];
        lines.push(styled_selection_line(
            app,
            spans,
            inner_width,
            index == app.activity.selected,
        ));
    }
    if lines.len() <= 2 {
        lines.push(Line::from(Span::styled(
            " Aucune entrée pour ce filtre",
            app.theme.muted_style(),
        )));
    }
    lines
}

fn terminal_lines(app: &App) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if app.terminals.terminals.is_empty() {
        lines.push(Line::from(Span::styled(
            " Aucun terminal — 'n' pour en créer un",
            app.theme.muted_style(),
        )));
        return lines;
    }
    let mut tabs: Vec<Span<'static>> = Vec::new();
    for (index, terminal) in app.terminals.terminals.iter().enumerate() {
        let active = app.terminals.active.as_deref() == Some(terminal.id.as_str());
        let selected = index == app.terminals.selected;
        let label = format!(
            " {} {} ",
            terminal.title,
            if !terminal.alive {
                "✕"
            } else if active {
                "●"
            } else {
                "○"
            }
        );
        let style = if active {
            Style::default()
                .fg(app.theme.accent)
                .bg(app.theme.inline_code_bg)
                .add_modifier(Modifier::BOLD)
        } else if selected {
            Style::default()
                .fg(app.theme.text)
                .add_modifier(Modifier::BOLD)
        } else {
            app.theme.muted_style()
        };
        tabs.push(Span::styled(label, style));
        tabs.push(Span::raw(" "));
    }
    lines.push(Line::from(tabs));
    lines.push(Line::from(""));

    if let Some(active) = &app.terminals.active
        && let Some(parser) = app.terminals.parsers.get(active)
    {
        let screen = parser.screen();
        let (rows, cols) = screen.size();
        for row in 0..rows.get() {
            let mut text = String::new();
            for col in 0..cols.get() {
                if let Some(cell) = screen.cell(row, col) {
                    text.push_str(cell.contents());
                }
            }
            lines.push(Line::from(text.trim_end().to_owned()));
        }
    } else {
        lines.push(Line::from(Span::styled(
            "Entrée pour activer le terminal",
            app.theme.muted_style(),
        )));
    }
    lines
}

fn subagent_lines(app: &App) -> Vec<Line<'static>> {
    let subagents = app.subagents();
    if subagents.is_empty() {
        return vec![
            Line::from(""),
            Line::from(Span::styled(
                " Aucun sous-agent pour ce thread",
                app.theme.muted_style(),
            )),
        ];
    }
    let mut lines = Vec::new();
    for subagent in subagents {
        let color = match subagent.status {
            rucher_protocol::SubagentStatus::Completed => app.theme.success,
            rucher_protocol::SubagentStatus::Failed => app.theme.error,
            _ => app.theme.accent,
        };
        lines.push(Line::from(vec![
            Span::styled(" ● ", Style::default().fg(color)),
            Span::styled(
                subagent.name.clone(),
                Style::default()
                    .fg(app.theme.text)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!("  {:?}", subagent.status), app.theme.muted_style()),
        ]));
        if let Some(summary) = &subagent.summary
            && !summary.is_empty()
        {
            lines.push(Line::from(vec![
                Span::raw("    "),
                Span::styled(summary.clone(), app.theme.muted_style()),
            ]));
        }
        lines.push(Line::from(""));
    }
    lines
}

fn checkpoint_lines(app: &App, inner_width: usize) -> Vec<Line<'static>> {
    let Some(detail) = &app.detail else {
        return vec![Line::from(Span::styled(
            " Aucun thread",
            app.theme.muted_style(),
        ))];
    };
    if detail.checkpoints.is_empty() {
        return vec![
            Line::from(""),
            Line::from(Span::styled(" Aucun checkpoint", app.theme.muted_style())),
        ];
    }
    detail
        .checkpoints
        .iter()
        .enumerate()
        .map(|(index, checkpoint)| {
            let sha: String = checkpoint.commit.chars().take(8).collect();
            let run: String = checkpoint.run_id.to_string().chars().take(8).collect();
            styled_selection_line(
                app,
                vec![
                    Span::styled(
                        format!("{sha}  "),
                        Style::default()
                            .fg(app.theme.accent)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(format!("run {run}"), app.theme.muted_style()),
                ],
                inner_width,
                index == app.checkpoints.selected,
            )
        })
        .collect()
}

fn settings_lines(app: &App, inner_width: usize) -> Vec<Line<'static>> {
    let Some(result) = &app.settings.result else {
        return vec![Line::from(Span::styled(
            " Chargement des paramètres…",
            app.theme.muted_style(),
        ))];
    };
    let field = |index: usize, label: &str, value: String, accent_value: bool| {
        styled_selection_line(
            app,
            vec![
                Span::styled(format!("{label:<22} "), app.theme.muted_style()),
                if accent_value {
                    Span::styled(value, Style::default().fg(app.theme.accent))
                } else {
                    Span::styled(value, Style::default().fg(app.theme.text))
                },
            ],
            inner_width,
            app.settings.selected == index,
        )
    };
    let follow_label = match result.defaults.follow_up_mode {
        rucher_protocol::FollowUpMode::Queue => "file d'attente (queue)",
        rucher_protocol::FollowUpMode::Steer => "guidage immédiat (steer)",
    };
    let mut lines = vec![
        field(0, "Suivi par défaut", follow_label.to_owned(), true),
        field(
            1,
            "Mode par défaut",
            runtime_mode_label(result.defaults.runtime_mode).to_owned(),
            true,
        ),
        field(
            2,
            "Worktree par défaut",
            if result.defaults.use_worktree {
                "oui"
            } else {
                "non"
            }
            .to_owned(),
            true,
        ),
        field(
            3,
            "Provider par défaut",
            result
                .defaults
                .provider_id
                .clone()
                .unwrap_or_else(|| "(dernier utilisé)".to_owned()),
            false,
        ),
        field(
            4,
            "Modèle par défaut",
            result
                .defaults
                .model_id
                .clone()
                .unwrap_or_else(|| "(défaut du provider)".to_owned()),
            false,
        ),
        Line::from(""),
        Line::from(Span::styled(
            " Providers ",
            Style::default()
                .fg(app.theme.text)
                .add_modifier(Modifier::BOLD),
        )),
    ];
    for provider in &result.providers {
        let color = if provider.available {
            app.theme.success
        } else {
            app.theme.error
        };
        lines.push(Line::from(vec![
            Span::styled("   ● ", Style::default().fg(color)),
            Span::styled(provider.id.clone(), Style::default().fg(app.theme.text)),
            Span::styled(
                format!("  {}", provider.detail.as_deref().unwrap_or("")),
                app.theme.muted_style(),
            ),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled(" Données : ", app.theme.muted_style()),
        Span::styled(result.data_dir.clone(), app.theme.muted_style()),
    ]));
    lines.push(Line::from(vec![
        Span::styled(" Config  : ", app.theme.muted_style()),
        Span::styled(result.config_path.clone(), app.theme.muted_style()),
    ]));
    lines
}
