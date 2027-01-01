use std::sync::OnceLock;

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use syntect::easy::HighlightLines;
use syntect::highlighting::ThemeSet;
use syntect::parsing::SyntaxSet;

use crate::theme::Theme;

pub(super) fn syntaxes() -> &'static SyntaxSet {
    static SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();
    SYNTAXES.get_or_init(SyntaxSet::load_defaults_newlines)
}

/// Seul thème syntect utilisé (`base16-ocean.dark`). Syntect 5 n'expose pas
/// de chargement d'un thème unique depuis l'asset embarqué (le dump est un
/// `ThemeSet` complet) : on extrait ce thème au premier usage et on ne
/// conserve que lui en mémoire statique, les autres ne sont jamais gardés.
pub(super) fn syntect_theme() -> &'static syntect::highlighting::Theme {
    static THEME: OnceLock<syntect::highlighting::Theme> = OnceLock::new();
    THEME.get_or_init(|| {
        let themes = ThemeSet::load_defaults();
        themes
            .themes
            .get("base16-ocean.dark")
            .cloned()
            .or_else(|| themes.themes.values().next().cloned())
            .expect("thème syntect par défaut introuvable")
    })
}

pub(super) fn line_plain_text(line: &Line<'static>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

pub(super) fn highlight_code(language: &str, code: &str, theme: &Theme) -> Vec<Line<'static>> {
    let syntax_set = syntaxes();
    let syntect_theme = syntect_theme();

    let rail_style = theme.muted_style().fg(theme.border);
    let mut header_spans = vec![Span::styled("╭─ ", rail_style)];
    if !language.is_empty() {
        header_spans.push(Span::styled(
            language.to_owned(),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ));
        header_spans.push(Span::styled(" ", rail_style));
    }
    header_spans.push(Span::styled(
        "─".repeat(28usize.saturating_sub(language.len()).max(4)),
        rail_style,
    ));
    let mut lines = vec![Line::from(header_spans)];

    // Aucun langage (ou langage inconnu / texte brut) : pas de surbrillance
    // syntect, un simple span par ligne dans la couleur de premier plan du
    // thème — exactement le rendu de `HighlightLines` sur du texte brut.
    let syntax = if language.is_empty() {
        None
    } else {
        syntax_set.find_syntax_by_token(language)
    };
    let plain_text = syntax.is_none_or(|syntax| syntax.name == "Plain Text");
    let mut highlighter = if plain_text {
        None
    } else {
        syntax.map(|syntax| HighlightLines::new(syntax, syntect_theme))
    };
    let plain_style = if theme.no_color {
        Style::default()
    } else {
        match syntect_theme.settings.foreground {
            Some(rgb) => Style::default().fg(ratatui::style::Color::Rgb(rgb.r, rgb.g, rgb.b)),
            None => Style::default(),
        }
    };

    for line in code.lines() {
        let mut spans = vec![Span::styled("│ ", rail_style)];
        if plain_text {
            if !line.is_empty() {
                spans.push(Span::styled(line.to_owned(), plain_style));
            }
        } else if let Some(highlighter) = highlighter.as_mut()
            && let Ok(ranges) = highlighter.highlight_line(line, syntax_set)
        {
            for (style, text) in ranges {
                let trimmed = text.trim_end_matches(['\n', '\r']);
                if trimmed.is_empty() {
                    continue;
                }
                let style_span = if theme.no_color {
                    Style::default()
                } else {
                    let rgb = style.foreground;
                    Style::default().fg(ratatui::style::Color::Rgb(rgb.r, rgb.g, rgb.b))
                };
                spans.push(Span::styled(trimmed.to_owned(), style_span));
            }
        } else {
            spans.push(Span::raw(line.to_owned()));
        }
        lines.push(Line::from(spans));
    }

    let top_width = lines.first().map(|line| line.width()).unwrap_or(32);
    lines.push(Line::from(Span::styled(
        format!("╰{}", "─".repeat(top_width.saturating_sub(1))),
        rail_style,
    )));
    lines
}
