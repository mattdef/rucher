//! Rendu Markdown incrémental du transcript avec coloration syntaxique des
//! blocs de code (`pulldown-cmark` + `syntect`).

use std::sync::OnceLock;

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use syntect::easy::HighlightLines;
use syntect::highlighting::ThemeSet;
use syntect::parsing::SyntaxSet;

use crate::theme::Theme;

fn syntaxes() -> &'static SyntaxSet {
    static SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();
    SYNTAXES.get_or_init(SyntaxSet::load_defaults_newlines)
}

fn themes() -> &'static ThemeSet {
    static THEMES: OnceLock<ThemeSet> = OnceLock::new();
    THEMES.get_or_init(ThemeSet::load_defaults)
}

fn ensure_blank_line(lines: &mut Vec<Line<'static>>) {
    if let Some(last) = lines.last()
        && last.width() == 0
    {
        return;
    }
    if !lines.is_empty() {
        lines.push(Line::default());
    }
}

/// Convertit un Markdown en lignes stylées pour ratatui.
pub fn render_markdown(source: &str, theme: &Theme) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut style = Style::default();
    let mut code_block: Option<Option<String>> = None;
    let mut code_buffer = String::new();
    let mut list_stack: Vec<Option<u64>> = Vec::new();
    let mut link_url: Option<String> = None;
    let mut link_text = String::new();

    let flush = |lines: &mut Vec<Line<'static>>, spans: &mut Vec<Span<'static>>| {
        lines.push(Line::from(std::mem::take(spans)));
    };

    for event in Parser::new_ext(
        source,
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH,
    ) {
        if let Some(lang) = &code_block {
            match event {
                Event::Text(text) | Event::Code(text) => code_buffer.push_str(&text),
                Event::End(TagEnd::CodeBlock) => {
                    let language = lang.clone().unwrap_or_default();
                    if !spans.is_empty() {
                        flush(&mut lines, &mut spans);
                    }
                    lines.extend(highlight_code(&language, &code_buffer, theme));
                    code_buffer.clear();
                    code_block = None;
                }
                _ => {}
            }
            continue;
        }
        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => {
                    if spans.is_empty() {
                        ensure_blank_line(&mut lines);
                    }
                }
                Tag::Heading { level, .. } => {
                    ensure_blank_line(&mut lines);
                    let color = match level {
                        HeadingLevel::H1 => theme.accent,
                        HeadingLevel::H2 => theme.purple,
                        _ => theme.user,
                    };
                    let marker_color = theme.muted;
                    spans.push(Span::styled("▎ ", Style::default().fg(marker_color)));
                    style = Style::default().fg(color).add_modifier(Modifier::BOLD);
                }
                Tag::CodeBlock(kind) => {
                    if !spans.is_empty() {
                        flush(&mut lines, &mut spans);
                    }
                    ensure_blank_line(&mut lines);
                    let lang = match kind {
                        CodeBlockKind::Fenced(lang) => {
                            let lang = lang.trim().to_owned();
                            (!lang.is_empty()).then_some(lang)
                        }
                        CodeBlockKind::Indented => None,
                    };
                    code_block = Some(lang);
                    code_buffer.clear();
                }
                Tag::List(start) => {
                    if list_stack.is_empty() {
                        ensure_blank_line(&mut lines);
                    }
                    list_stack.push(start);
                }
                Tag::Item => {
                    let indent = "  ".repeat(list_stack.len().saturating_sub(1));
                    let marker = match list_stack.last_mut() {
                        Some(Some(number)) => {
                            let label = format!("{number}. ");
                            *number += 1;
                            label
                        }
                        _ => "• ".to_owned(),
                    };
                    style = Style::default();
                    spans.push(Span::styled(
                        format!("{indent}{marker}"),
                        Style::default().fg(theme.accent),
                    ));
                }
                Tag::Emphasis => style = style.add_modifier(Modifier::ITALIC),
                Tag::Strong => style = style.add_modifier(Modifier::BOLD),
                Tag::Strikethrough => style = style.add_modifier(Modifier::CROSSED_OUT),
                Tag::BlockQuote(_) => {
                    ensure_blank_line(&mut lines);
                    style = theme.muted_style().add_modifier(Modifier::ITALIC);
                    spans.push(Span::styled("▎ ", Style::default().fg(theme.border)));
                }
                Tag::Link { dest_url, .. } => {
                    link_url = Some(dest_url.to_string());
                    link_text.clear();
                    style = style.fg(theme.accent).add_modifier(Modifier::UNDERLINED);
                }
                Tag::Table(_) => {
                    ensure_blank_line(&mut lines);
                }
                Tag::TableRow => {}
                Tag::TableCell if !spans.is_empty() => {
                    spans.push(Span::styled(" │ ", theme.muted_style()));
                }
                Tag::TableCell => {}
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Paragraph => {
                    flush(&mut lines, &mut spans);
                    style = Style::default();
                }
                TagEnd::Heading(_) | TagEnd::BlockQuote(_) => {
                    flush(&mut lines, &mut spans);
                    style = Style::default();
                }
                TagEnd::TableRow => {
                    flush(&mut lines, &mut spans);
                }
                TagEnd::Table => {
                    style = Style::default();
                }
                TagEnd::List(_) => {
                    list_stack.pop();
                    if list_stack.is_empty() {
                        style = Style::default();
                    }
                }
                TagEnd::Item => {
                    flush(&mut lines, &mut spans);
                    style = Style::default();
                }
                TagEnd::Emphasis => style = style.remove_modifier(Modifier::ITALIC),
                TagEnd::Strong => style = style.remove_modifier(Modifier::BOLD),
                TagEnd::Strikethrough => style = style.remove_modifier(Modifier::CROSSED_OUT),
                TagEnd::Link => {
                    style = Style::default();
                    if let Some(url) = link_url.take()
                        && !url.is_empty()
                        && url != link_text
                    {
                        spans.push(Span::styled(format!(" ({url})"), theme.muted_style()));
                    }
                }
                _ => {}
            },
            Event::Text(text) => {
                if link_url.is_some() {
                    link_text.push_str(&text);
                }
                for (index, part) in text.split('\n').enumerate() {
                    if index > 0 {
                        flush(&mut lines, &mut spans);
                    }
                    if !part.is_empty() {
                        spans.push(Span::styled(part.to_owned(), style));
                    }
                }
            }
            Event::Code(code) => {
                let code_style = if theme.no_color {
                    Style::default().add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(theme.user).bg(theme.inline_code_bg)
                };
                spans.push(Span::styled(code.to_string(), code_style));
            }
            Event::SoftBreak => spans.push(Span::raw(" ")),
            Event::HardBreak => flush(&mut lines, &mut spans),
            Event::Rule => {
                if !spans.is_empty() {
                    flush(&mut lines, &mut spans);
                }
                ensure_blank_line(&mut lines);
                lines.push(Line::from(Span::styled(
                    "────────────────────────────────────────",
                    theme.muted_style(),
                )));
            }
            Event::TaskListMarker(done) => {
                spans.push(Span::styled(
                    if done { "☑ " } else { "☐ " },
                    Style::default().fg(if done { theme.success } else { theme.muted }),
                ));
            }
            _ => {}
        }
    }
    if let Some(lang) = code_block {
        if !spans.is_empty() {
            flush(&mut lines, &mut spans);
        }
        lines.extend(highlight_code(
            lang.as_deref().unwrap_or(""),
            &code_buffer,
            theme,
        ));
    }
    if !spans.is_empty() {
        lines.push(Line::from(spans));
    }
    while lines.len() > 1 && lines.last().is_some_and(|line| line.width() == 0) {
        lines.pop();
    }
    if lines.is_empty() {
        lines.push(Line::from(Span::raw(source.to_owned())));
    }
    lines
}

fn highlight_code(language: &str, code: &str, theme: &Theme) -> Vec<Line<'static>> {
    let syntax_set = syntaxes();
    let theme_set = themes();
    let syntect_theme = theme_set
        .themes
        .get("base16-ocean.dark")
        .or_else(|| theme_set.themes.values().next());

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

    let syntax = if language.is_empty() {
        syntax_set.find_syntax_plain_text()
    } else {
        syntax_set
            .find_syntax_by_token(language)
            .unwrap_or_else(|| syntax_set.find_syntax_plain_text())
    };
    let mut highlighter = syntect_theme.map(|t| HighlightLines::new(syntax, t));

    for line in code.lines() {
        let mut spans = vec![Span::styled("│ ", rail_style)];
        if let Some(highlighter) = highlighter.as_mut()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;

    fn plain(lines: &[Line<'static>]) -> String {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn renders_heading_lists_inline_and_code_block() {
        let markdown = "# Titre\n\nUn **gras** et `code`.\n\n- premier\n- second\n\n```rust\nfn main() { println!(\"hi\"); }\n```\n";
        let theme = Theme::load_default();
        let lines = render_markdown(markdown, &theme);
        let text = plain(&lines);
        assert!(text.contains("Titre"));
        assert!(text.contains("▎ Titre"));
        assert!(text.contains("gras"));
        assert!(text.contains("et code."), "{text}");
        assert!(text.contains("• premier"));
        assert!(text.contains("• second"));
        assert!(text.contains("╭─ rust"));
        assert!(text.contains("fn main()"));
        // La coloration syntaxique doit produire plusieurs spans colorés.
        let code_line = lines
            .iter()
            .find(|line| plain(std::slice::from_ref(*line)).contains("fn main()"))
            .expect("ligne de code");
        assert!(code_line.spans.len() > 1);
    }

    #[test]
    fn snapshot_representative_markdown() {
        let markdown = "# Rapport\n\nTexte avec **important** et `inline`.\n\n1. un\n2. deux\n\n```rust\nlet x = 42;\n```\n";
        let theme = Theme::load_default();
        insta::assert_snapshot!(plain(&render_markdown(markdown, &theme)));
    }

    #[test]
    fn partial_unclosed_code_block_does_not_panic() {
        let theme = Theme::load_default();
        let lines = render_markdown("```\nlet x = 1;", &theme);
        assert!(plain(&lines).contains("let x = 1;"));
    }
}
