//! Rendu Markdown incrémental du transcript avec coloration syntaxique des
//! blocs de code (`pulldown-cmark` + `syntect`).

use std::sync::OnceLock;

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use syntect::easy::HighlightLines;
use syntect::highlighting::ThemeSet;
use syntect::parsing::SyntaxSet;

fn syntaxes() -> &'static SyntaxSet {
    static SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();
    SYNTAXES.get_or_init(SyntaxSet::load_defaults_newlines)
}

fn themes() -> &'static ThemeSet {
    static THEMES: OnceLock<ThemeSet> = OnceLock::new();
    THEMES.get_or_init(ThemeSet::load_defaults)
}

/// Convertit un Markdown en lignes stylées pour ratatui.
pub fn render_markdown(source: &str) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut style = Style::default();
    let mut code_block: Option<Option<String>> = None;
    let mut code_buffer = String::new();
    let mut list_depth: usize = 0;

    let flush = |lines: &mut Vec<Line<'static>>, spans: &mut Vec<Span<'static>>| {
        if spans.is_empty() {
            lines.push(Line::default());
        } else {
            lines.push(Line::from(std::mem::take(spans)));
        }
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
                    lines.extend(highlight_code(&language, &code_buffer));
                    code_buffer.clear();
                    code_block = None;
                }
                _ => {}
            }
            continue;
        }
        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => {}
                Tag::Heading { level, .. } => {
                    let marker = "#".repeat(heading_depth(level));
                    style = Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD);
                    spans.push(Span::styled(format!("{marker} "), style));
                }
                Tag::CodeBlock(kind) => {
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
                Tag::List(_) => list_depth += 1,
                Tag::Item => {
                    spans.push(Span::raw(format!(
                        "{}- ",
                        "  ".repeat(list_depth.saturating_sub(1))
                    )));
                }
                Tag::Emphasis => style = style.add_modifier(Modifier::ITALIC),
                Tag::Strong => style = style.add_modifier(Modifier::BOLD),
                Tag::BlockQuote(_) => {
                    spans.push(Span::styled("│ ", Style::default().fg(Color::DarkGray)));
                    style = style.fg(Color::Gray).add_modifier(Modifier::ITALIC);
                }
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item | TagEnd::BlockQuote(_) => {
                    flush(&mut lines, &mut spans);
                    if matches!(tag, TagEnd::Heading(_) | TagEnd::BlockQuote(_)) {
                        style = Style::default();
                    }
                }
                TagEnd::List(_) => {
                    list_depth = list_depth.saturating_sub(1);
                }
                TagEnd::Emphasis => style = style.remove_modifier(Modifier::ITALIC),
                TagEnd::Strong => style = style.remove_modifier(Modifier::BOLD),
                _ => {}
            },
            Event::Text(text) => {
                for (index, part) in text.split('\n').enumerate() {
                    if index > 0 {
                        flush(&mut lines, &mut spans);
                    }
                    if !part.is_empty() {
                        spans.push(Span::styled(part.to_owned(), style));
                    }
                }
            }
            Event::Code(code) => spans.push(Span::styled(
                format!("`{code}`"),
                Style::default().fg(Color::Cyan).bg(Color::DarkGray),
            )),
            Event::SoftBreak => spans.push(Span::raw(" ")),
            Event::HardBreak => flush(&mut lines, &mut spans),
            Event::Rule => {
                flush(&mut lines, &mut spans);
                lines.push(Line::from(Span::styled(
                    "────────────────",
                    Style::default().fg(Color::DarkGray),
                )));
            }
            _ => {}
        }
    }
    if let Some(lang) = code_block {
        lines.extend(highlight_code(lang.as_deref().unwrap_or(""), &code_buffer));
    }
    if !spans.is_empty() {
        lines.push(Line::from(spans));
    }
    if lines.is_empty() {
        lines.push(Line::from(Span::raw(source.to_owned())));
    }
    lines
}

fn heading_depth(level: pulldown_cmark::HeadingLevel) -> usize {
    use pulldown_cmark::HeadingLevel::*;
    match level {
        H1 => 1,
        H2 => 2,
        H3 => 3,
        H4 => 4,
        H5 => 5,
        H6 => 6,
    }
}

fn highlight_code(language: &str, code: &str) -> Vec<Line<'static>> {
    let syntax_set = syntaxes();
    let theme_set = themes();
    let theme = theme_set
        .themes
        .get("base16-ocean.dark")
        .or_else(|| theme_set.themes.values().next());
    let Some(theme) = theme else {
        return code
            .lines()
            .map(|line| Line::from(line.to_owned()))
            .collect();
    };
    let syntax = if language.is_empty() {
        syntax_set.find_syntax_plain_text()
    } else {
        syntax_set
            .find_syntax_by_token(language)
            .unwrap_or_else(|| syntax_set.find_syntax_plain_text())
    };
    let mut highlighter = HighlightLines::new(syntax, theme);
    let mut lines = Vec::new();
    lines.push(Line::from(Span::styled(
        format!("```{language}"),
        Style::default().fg(Color::DarkGray),
    )));
    for line in code.lines() {
        let mut spans = Vec::new();
        match highlighter.highlight_line(line, syntax_set) {
            Ok(ranges) => {
                for (style, text) in ranges {
                    let rgb = style.foreground;
                    let color = Color::Rgb(rgb.r, rgb.g, rgb.b);
                    spans.push(Span::styled(
                        text.trim_end_matches('\n').to_owned(),
                        Style::default().fg(color),
                    ));
                }
            }
            Err(_) => spans.push(Span::raw(line.to_owned())),
        }
        lines.push(Line::from(spans));
    }
    lines.push(Line::from(Span::styled(
        "```",
        Style::default().fg(Color::DarkGray),
    )));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let lines = render_markdown(markdown);
        let text = plain(&lines);
        assert!(text.contains("# Titre"));
        assert!(text.contains("gras"));
        assert!(text.contains("`code`"));
        assert!(text.contains("- premier"));
        assert!(text.contains("- second"));
        assert!(text.contains("```rust"));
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
        insta::assert_snapshot!(plain(&render_markdown(markdown)));
    }

    #[test]
    fn partial_unclosed_code_block_does_not_panic() {
        let lines = render_markdown("```\nlet x = 1;");
        assert!(plain(&lines).contains("let x = 1;"));
    }
}
