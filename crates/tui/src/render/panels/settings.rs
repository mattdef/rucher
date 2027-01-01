use super::*;

pub(super) fn settings_lines(app: &App, inner_width: usize) -> Vec<Line<'static>> {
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
