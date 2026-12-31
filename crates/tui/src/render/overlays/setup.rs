use super::*;

use crate::state::{SetupEditor, SetupTab};

const SETUP_WIDTH: usize = 88;

/// Fenêtre de liste autour de `selected` : `(début, fin)` sur `total` éléments.
fn window_around(selected: usize, total: usize, max_rows: usize) -> (usize, usize) {
    if total <= max_rows {
        return (0, total);
    }
    let selected = selected.min(total - 1);
    let start = selected.saturating_sub(max_rows / 2).min(total - max_rows);
    (start, (start + max_rows).min(total))
}

fn detection_text(provider: &rucher_protocol::ProviderConfigSnapshot) -> String {
    match &provider.detected_program {
        Some(program) => format!(
            "détecté: {} ({})",
            truncate_width(program, 30),
            provider.detected_source.as_deref().unwrap_or("auto")
        ),
        None => "non détecté".to_owned(),
    }
}

fn cli_summary(provider: &rucher_protocol::ProviderConfigSnapshot) -> String {
    let command = provider.command.as_deref().unwrap_or("auto");
    if provider.args.is_empty() {
        format!("CLI: {command}")
    } else {
        format!("CLI: {command} {}", provider.args.join(" "))
    }
}

/// Lignes de pied communes : sauvegarde en cours, erreur de config du
/// snapshot, message de succès et erreur inline (les toasts sont masqués
/// tant qu'un overlay est ouvert).
fn setup_status_lines(app: &App, lines: &mut Vec<Line<'static>>) {
    if app.setup.saving {
        lines.push(Line::from(Span::styled(
            " Enregistrement…",
            app.theme.muted_style(),
        )));
    }
    if let Some(snapshot) = &app.setup.snapshot
        && let Some(parse_error) = &snapshot.parse_error
        && app.setup.error.is_none()
    {
        lines.extend(catalog_error_lines(
            app,
            &format!("Config invalide : {parse_error}"),
            SETUP_WIDTH,
        ));
    }
    if let Some(message) = &app.setup.message {
        lines.push(Line::from(vec![
            Span::styled(" ✓ ", Style::default().fg(app.theme.success)),
            Span::styled(
                truncate_width(message, SETUP_WIDTH - 4),
                Style::default().fg(app.theme.success),
            ),
        ]));
    }
    if let Some(error) = &app.setup.error {
        lines.extend(catalog_error_lines(app, error, SETUP_WIDTH - 4));
    }
}

fn tab_header(app: &App) -> Line<'static> {
    let tab_span = |label: &str, active: bool| {
        let style = if active {
            Style::default()
                .fg(app.theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            app.theme.muted_style()
        };
        Span::styled(
            if active {
                format!("[{label}]")
            } else {
                format!(" {label} ")
            },
            style,
        )
    };
    Line::from(vec![
        Span::raw(" "),
        tab_span("Providers", app.setup.tab == SetupTab::Providers),
        Span::raw("  "),
        tab_span("Agents", app.setup.tab == SetupTab::Agents),
    ])
}

fn providers_lines(app: &App, lines: &mut Vec<Line<'static>>) {
    let Some(snapshot) = &app.setup.snapshot else {
        lines.push(Line::from(Span::styled(
            " Chargement de la configuration…",
            app.theme.muted_style(),
        )));
        return;
    };
    lines.push(Line::from(Span::styled(
        format!(
            " Config : {}",
            truncate_width(&snapshot.path, SETUP_WIDTH - 12)
        ),
        app.theme.muted_style(),
    )));
    let total = snapshot.providers.len();
    if total == 0 {
        lines.push(Line::from(Span::styled(
            " Aucun provider",
            app.theme.muted_style(),
        )));
        return;
    }
    let selected = app.setup.selected.min(total - 1);
    let (start, end) = window_around(selected, total, 8);
    if start > 0 {
        lines.push(Line::from(Span::styled(
            format!(" ↑ {start} au-dessus"),
            app.theme.muted_style(),
        )));
    }
    for (index, provider) in snapshot.providers[start..end].iter().enumerate() {
        let global = start + index;
        let checkbox = if provider.enabled { "[✓]" } else { "[ ]" };
        let checkbox_style = if provider.enabled {
            Style::default().fg(app.theme.success)
        } else {
            app.theme.muted_style()
        };
        let detection_style = if provider.detected_program.is_some() {
            Style::default().fg(app.theme.success)
        } else {
            app.theme.muted_style()
        };
        let mut spans = vec![
            Span::styled(format!("{checkbox} "), checkbox_style),
            Span::styled(
                truncate_width(&format!("{} ({})", provider.label, provider.id), 34),
                Style::default().fg(app.theme.text),
            ),
            Span::styled(
                format!(" · {}", truncate_width(&cli_summary(provider), 30)),
                app.theme.muted_style(),
            ),
            Span::styled(format!(" · {}", detection_text(provider)), detection_style),
        ];
        if !provider.available {
            spans.push(Span::styled(
                " · indisponible",
                Style::default().fg(app.theme.warning),
            ));
        }
        lines.push(styled_selection_line(
            app,
            spans,
            SETUP_WIDTH,
            global == selected,
        ));
    }
    if end < total {
        lines.push(Line::from(Span::styled(
            format!(" ↓ {} en dessous", total - end),
            app.theme.muted_style(),
        )));
    }
    if let Some(provider) = snapshot.providers.get(selected)
        && !provider.description.is_empty()
    {
        lines.push(Line::from(Span::styled(
            format!(
                "   {}",
                truncate_width(&provider.description, SETUP_WIDTH - 6)
            ),
            app.theme.muted_style(),
        )));
    }
}

fn agent_summary(agent: &rucher_protocol::AgentConfigSnapshot) -> String {
    let Some(provider_id) = &agent.provider_id else {
        return "défaut du thread".to_owned();
    };
    let mut parts = vec![provider_id.clone()];
    if let Some(model_id) = &agent.model_id {
        parts.push(model_id.clone());
    }
    if let Some(variant) = &agent.model_variant {
        parts.push(variant.clone());
    }
    parts.join(" / ")
}

fn agents_lines(app: &App, lines: &mut Vec<Line<'static>>) {
    let Some(snapshot) = &app.setup.snapshot else {
        lines.push(Line::from(Span::styled(
            " Chargement de la configuration…",
            app.theme.muted_style(),
        )));
        return;
    };
    let total = snapshot.agents.len();
    if total == 0 {
        lines.push(Line::from(Span::styled(
            " Aucun agent",
            app.theme.muted_style(),
        )));
        return;
    }
    let selected = app.setup.selected.min(total - 1);
    let (start, end) = window_around(selected, total, 8);
    if start > 0 {
        lines.push(Line::from(Span::styled(
            format!(" ↑ {start} au-dessus"),
            app.theme.muted_style(),
        )));
    }
    for (index, agent) in snapshot.agents[start..end].iter().enumerate() {
        let global = start + index;
        let name = if agent.name.is_empty() || agent.name == agent.id {
            agent.id.clone()
        } else {
            format!("{} ({})", agent.name, agent.id)
        };
        let mut spans = vec![
            Span::styled(
                truncate_width(&name, 34),
                Style::default().fg(app.theme.text),
            ),
            Span::styled(
                format!(" · {}", truncate_width(&agent_summary(agent), 44)),
                app.theme.muted_style(),
            ),
        ];
        if !agent.enabled {
            spans.push(Span::styled(
                " · désactivé",
                Style::default().fg(app.theme.warning),
            ));
        }
        lines.push(styled_selection_line(
            app,
            spans,
            SETUP_WIDTH,
            global == selected,
        ));
    }
    if end < total {
        lines.push(Line::from(Span::styled(
            format!(" ↓ {} en dessous", total - end),
            app.theme.muted_style(),
        )));
    }
}

/// Colonne du curseur de saisie : préfixe de sélection (2) + libellé paddé (15).
fn input_cursor(row: usize, buffer: &str) -> Option<(u16, u16)> {
    let row_u16 = u16::try_from(row).ok()?;
    let width = UnicodeWidthStr::width(buffer);
    Some(((17 + width) as u16, row_u16))
}

fn provider_cli_lines(
    app: &App,
    lines: &mut Vec<Line<'static>>,
    provider_index: usize,
    field: usize,
    input: &Option<String>,
) -> Option<(u16, u16)> {
    let snapshot = app.setup.snapshot.as_ref()?;
    let provider = snapshot.providers.get(provider_index)?;
    lines.push(Line::from(vec![
        Span::styled(
            format!(" {} ({})", provider.label, provider.id),
            Style::default()
                .fg(app.theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(
                " · {} · {}",
                detection_text(provider),
                cli_summary(provider)
            ),
            app.theme.muted_style(),
        ),
    ]));
    let command_value = match input {
        Some(buffer) if field == 0 => buffer.clone(),
        _ => provider
            .command
            .clone()
            .unwrap_or_else(|| "auto".to_owned()),
    };
    let args_value = match input {
        Some(buffer) if field == 1 => buffer.clone(),
        _ if provider.args.is_empty() && !provider.default_args.is_empty() => {
            format!("{} (par défaut)", provider.default_args.join(" "))
        }
        _ => provider.args.join(" "),
    };
    let command_row = lines.len();
    lines.push(field_row(
        app,
        0,
        field,
        "Command",
        command_value,
        SETUP_WIDTH,
    ));
    let args_row = lines.len();
    lines.push(field_row(app, 1, field, "Args", args_value, SETUP_WIDTH));
    match input {
        Some(buffer) => input_cursor(if field == 0 { command_row } else { args_row }, buffer),
        None => None,
    }
}

fn agent_editor_lines(
    app: &App,
    lines: &mut Vec<Line<'static>>,
    agent_index: usize,
    field: usize,
    input: &Option<String>,
) -> Option<(u16, u16)> {
    let snapshot = app.setup.snapshot.as_ref()?;
    let agent = snapshot.agents.get(agent_index)?;
    lines.push(Line::from(vec![
        Span::styled(
            format!(" {} ", agent.id),
            Style::default()
                .fg(app.theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            if agent.name.is_empty() || agent.name == agent.id {
                String::new()
            } else {
                format!("({}) · ", agent.name)
            },
            app.theme.muted_style(),
        ),
    ]));
    let loading = agent.provider_id.is_some()
        && app
            .setup
            .catalog_loading_provider
            .as_deref()
            .is_some_and(|provider_id| Some(provider_id) == agent.provider_id.as_deref());
    let provider_value = agent
        .provider_id
        .clone()
        .unwrap_or_else(|| "défaut du thread".to_owned());
    let model_display = match input {
        Some(buffer) if field == 1 => buffer.clone(),
        _ => agent.model_id.clone().unwrap_or_else(|| {
            if agent.provider_id.is_none() {
                "défaut du thread".to_owned()
            } else {
                "défaut du provider".to_owned()
            }
        }),
    };
    let model_value = if loading && input.is_none() {
        format!("{model_display} (chargement…)")
    } else {
        model_display
    };
    let variant_value = match input {
        Some(buffer) if field == 2 => buffer.clone(),
        _ => agent
            .model_variant
            .clone()
            .unwrap_or_else(|| "défaut".to_owned()),
    };
    let provider_row = lines.len();
    lines.push(field_row(
        app,
        0,
        field,
        "Provider",
        provider_value,
        SETUP_WIDTH,
    ));
    let model_row = lines.len();
    lines.push(field_row(app, 1, field, "Modèle", model_value, SETUP_WIDTH));
    let variant_row = lines.len();
    lines.push(field_row(
        app,
        2,
        field,
        "Variant",
        variant_value,
        SETUP_WIDTH,
    ));
    lines.push(field_row(
        app,
        3,
        field,
        "Valider",
        String::new(),
        SETUP_WIDTH,
    ));
    if let Some(message) = &app.setup.catalog_error {
        lines.extend(catalog_error_lines(app, message, SETUP_WIDTH - 4));
    }
    match input {
        Some(buffer) => {
            let row = match field {
                0 => provider_row,
                1 => model_row,
                _ => variant_row,
            };
            input_cursor(row, buffer)
        }
        None => None,
    }
}

pub(super) fn setup_view(app: &mut App) -> OverlayView {
    let accent = app.theme.accent;
    let bottom = |hints: &[(&str, &str)]| key_hints_spans(app, hints);
    let title = if app.setup.first_run {
        "Configuration — premier démarrage".to_owned()
    } else {
        "Configuration".to_owned()
    };
    let title = if app.setup.dirty {
        format!("{title} · non enregistré")
    } else {
        title
    };

    let mut lines = vec![tab_header(app), Line::from("")];
    let mut cursor = None;
    let hints: Vec<Span<'static>> = match &app.setup.editor {
        Some(SetupEditor::ProviderCli {
            provider,
            field,
            input,
        }) => {
            cursor = provider_cli_lines(app, &mut lines, *provider, *field, input);
            if input.is_some() {
                bottom(&[("Entrée", "valider"), ("Échap", "annuler")])
            } else {
                bottom(&[
                    ("↑↓/Tab", "champ"),
                    ("Entrée", "éditer"),
                    ("d", "défaut"),
                    ("Échap", "retour"),
                ])
            }
        }
        Some(SetupEditor::Agent {
            agent,
            field,
            input,
        }) => {
            cursor = agent_editor_lines(app, &mut lines, *agent, *field, input);
            if input.is_some() {
                bottom(&[("Entrée", "valider"), ("Échap", "annuler")])
            } else {
                bottom(&[
                    ("↑↓/Tab", "champ"),
                    ("←→", "valeur"),
                    ("Entrée", "éditer/valider"),
                    ("Échap", "retour"),
                ])
            }
        }
        None => {
            match app.setup.tab {
                SetupTab::Providers => providers_lines(app, &mut lines),
                SetupTab::Agents => agents_lines(app, &mut lines),
            }
            bottom(&[
                ("Tab", "section"),
                ("↑↓", "choisir"),
                ("Espace/←→", "activer"),
                ("Entrée", "configurer"),
                ("s", "enregistrer"),
                ("r", "recharger"),
                ("Échap", "fermer"),
            ])
        }
    };
    setup_status_lines(app, &mut lines);

    OverlayView {
        title,
        border: accent,
        lines,
        bottom_hints: hints,
        fixed_width: Some(92),
        fixed_height: None,
        cursor,
    }
}
