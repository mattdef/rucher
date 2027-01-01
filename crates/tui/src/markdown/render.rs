use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::links::{
    parse_file_link, push_file_link, push_text_with_file_links, spans_display_width,
};
use super::{FileLinkSpan, FileLinkTarget, MarkdownRender};
use crate::markdown::highlight::highlight_code;
use crate::theme::Theme;

pub(super) fn ensure_blank_line(lines: &mut Vec<Line<'static>>) {
    if let Some(last) = lines.last()
        && last.width() == 0
    {
        return;
    }
    if !lines.is_empty() {
        lines.push(Line::default());
    }
}

/// Convertit un Markdown en lignes stylées pour ratatui, avec les zones des
/// références de fichiers cliquables (`Ctrl+clic` dans le transcript).
pub fn render_markdown(source: &str, theme: &Theme) -> Vec<Line<'static>> {
    render_markdown_document(source, theme).lines
}

/// Convertit un Markdown en lignes stylées et zones de fichiers cliquables.
pub fn render_markdown_document(source: &str, theme: &Theme) -> MarkdownRender {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut style = Style::default();
    let mut code_block: Option<Option<String>> = None;
    let mut code_buffer = String::new();
    let mut list_stack: Vec<Option<u64>> = Vec::new();
    let mut link_url: Option<String> = None;
    let mut link_target: Option<FileLinkTarget> = None;
    let mut link_text = String::new();
    let mut file_links: Vec<FileLinkSpan> = Vec::new();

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
                    link_target = parse_file_link(&dest_url);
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
                    let target = link_target.take();
                    if let Some(url) = link_url.take()
                        && !url.is_empty()
                        && url != link_text
                    {
                        let line_idx = lines.len();
                        let base_col = spans_display_width(&spans);
                        let url_text = format!(" ({url})");
                        spans.push(Span::styled(url_text.clone(), theme.muted_style()));
                        if let Some(target) = &target {
                            push_file_link(&mut file_links, line_idx, base_col, &url_text, target);
                        }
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
                    if part.is_empty() {
                        continue;
                    }
                    let line_idx = lines.len();
                    let base_col = spans_display_width(&spans);
                    if let Some(target) = &link_target {
                        spans.push(Span::styled(part.to_owned(), style));
                        push_file_link(&mut file_links, line_idx, base_col, part, target);
                    } else if link_url.is_some() {
                        spans.push(Span::styled(part.to_owned(), style));
                    } else {
                        push_text_with_file_links(
                            part,
                            style,
                            theme,
                            &mut spans,
                            &mut file_links,
                            line_idx,
                            base_col,
                        );
                    }
                }
            }
            Event::Code(code) => {
                let line_idx = lines.len();
                let base_col = spans_display_width(&spans);
                let target = link_target.clone().or_else(|| parse_file_link(&code));
                let mut code_style = if theme.no_color {
                    Style::default().add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(theme.user).bg(theme.inline_code_bg)
                };
                if target.is_some() {
                    code_style = code_style.add_modifier(Modifier::UNDERLINED);
                    if !theme.no_color {
                        code_style = code_style.fg(theme.accent);
                    }
                }
                spans.push(Span::styled(code.to_string(), code_style));
                if let Some(target) = &target {
                    push_file_link(&mut file_links, line_idx, base_col, &code, target);
                }
            }
            Event::SoftBreak => {
                if let Some(target) = &link_target {
                    push_file_link(
                        &mut file_links,
                        lines.len(),
                        spans_display_width(&spans),
                        " ",
                        target,
                    );
                }
                spans.push(Span::raw(" "));
            }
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
    MarkdownRender { lines, file_links }
}
