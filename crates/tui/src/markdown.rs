//! Rendu Markdown incrémental du transcript avec coloration syntaxique des
//! blocs de code (`pulldown-cmark` + `syntect`).

use std::sync::OnceLock;

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use syntect::easy::HighlightLines;
use syntect::highlighting::ThemeSet;
use syntect::parsing::SyntaxSet;
use unicode_width::UnicodeWidthChar;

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

/// Référence de fichier détectée dans le texte rendu (lien Markdown, code
/// inline ou chemin nu) : chemin normalisé en `/`, ligne éventuelle extraite
/// d'un suffixe `:12`, `:12:4`, `#L12` ou `#L12-L20`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileLinkTarget {
    pub path: String,
    pub line: Option<u32>,
}

/// Zone cliquable d'une référence de fichier dans les lignes rendues :
/// index de ligne logique et colonnes d'affichage début/fin (exclusif),
/// tabulation comptée pour 4 colonnes comme dans `transcript.rs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileLinkSpan {
    pub line: usize,
    pub start: u16,
    pub end: u16,
    pub target: FileLinkTarget,
}

/// Résultat d'un rendu Markdown : lignes stylées et zones de fichiers cliquables.
#[derive(Debug, Clone, Default)]
pub struct MarkdownRender {
    pub lines: Vec<Line<'static>>,
    pub file_links: Vec<FileLinkSpan>,
}

fn display_width(text: &str) -> usize {
    text.chars()
        .map(|ch| {
            if ch == '\t' {
                4
            } else {
                UnicodeWidthChar::width(ch).unwrap_or(0)
            }
        })
        .sum()
}

fn spans_display_width(spans: &[Span<'static>]) -> usize {
    spans.iter().map(|span| display_width(&span.content)).sum()
}

fn clamp_col(col: usize) -> u16 {
    u16::try_from(col).unwrap_or(u16::MAX)
}

fn push_file_link(
    links: &mut Vec<FileLinkSpan>,
    line: usize,
    start_col: usize,
    text: &str,
    target: &FileLinkTarget,
) {
    let width = display_width(text);
    if width == 0 {
        return;
    }
    links.push(FileLinkSpan {
        line,
        start: clamp_col(start_col),
        end: clamp_col(start_col + width),
        target: target.clone(),
    });
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let Ok(value) = u8::from_str_radix(
                std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or_default(),
                16,
            )
        {
            out.push(value);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn windows_drive_prefix(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// Vrai pour les schémas externes (`http://`, `mailto:`, `www.`, …) ; un préfixe
/// monoLettre suivi de `:` est un lecteur Windows, pas un schéma.
fn is_external_scheme(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("www.") {
        return true;
    }
    if text.contains("://") {
        return !lower.starts_with("file://");
    }
    if let Some(colon) = text.find(':') {
        let before = &text[..colon];
        if before.len() == 1 && before.as_bytes()[0].is_ascii_alphabetic() {
            return false;
        }
        let slash = text.find('/').unwrap_or(usize::MAX);
        if colon < slash
            && before
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_alphabetic())
            && before
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.'))
            && !before.contains('.')
        {
            return true;
        }
    }
    false
}

fn has_valid_extension(segment: &str) -> bool {
    // Fichier caché sans autre point, type `.gitignore`.
    if let Some(rest) = segment.strip_prefix('.')
        && !rest.contains('.')
    {
        return !rest.is_empty()
            && rest
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
            && !rest.chars().all(|ch| ch.is_ascii_digit());
    }
    let Some(dot) = segment.rfind('.') else {
        return false;
    };
    let (stem, ext_with_dot) = segment.split_at(dot);
    let ext = &ext_with_dot[1..];
    !stem.is_empty()
        && !ext.is_empty()
        && ext.chars().all(|ch| ch.is_ascii_alphanumeric())
        && !ext.chars().all(|ch| ch.is_ascii_digit())
}

fn looks_like_file_path(path: &str) -> bool {
    if path.is_empty() || path.starts_with('#') || path.ends_with('/') {
        return false;
    }
    if path
        .chars()
        .any(|ch| ch.is_control() || matches!(ch, '<' | '>' | '"' | '|' | '*' | '?'))
    {
        return false;
    }
    if is_external_scheme(path) || path.to_ascii_lowercase().starts_with("www.") {
        return false;
    }
    if path.contains('@') && !path.contains('/') {
        return false;
    }
    let last = path.rsplit('/').next().unwrap_or(path);
    if last.is_empty() || last == "." || last == ".." || last.chars().all(|ch| ch.is_ascii_digit())
    {
        return false;
    }
    if !path.contains('/') {
        let lower = path.to_ascii_lowercase();
        if lower == "e.g" || lower == "i.e" {
            return false;
        }
    }
    let bytes = path.as_bytes();
    let is_absolute = path.starts_with('/')
        || (windows_drive_prefix(path) && bytes.len() > 2 && bytes[2] == b'/');
    if is_absolute {
        return true;
    }
    if path.contains('/') {
        return true;
    }
    has_valid_extension(last)
}

fn fragment_line(fragment: &str) -> Option<u32> {
    let rest = fragment
        .strip_prefix('L')
        .or_else(|| fragment.strip_prefix('l'))?;
    let digits: String = rest.chars().take_while(|ch| ch.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let remainder = &rest[digits.len()..];
    if remainder.is_empty()
        || remainder.starts_with('-')
        || remainder.starts_with('C')
        || remainder.starts_with('c')
        || remainder.starts_with(':')
    {
        digits.parse().ok()
    } else {
        None
    }
}

fn split_line_suffix(path: &str) -> (String, Option<u32>) {
    let mut line = None;
    let mut rest = path;
    if let Some(hash) = path.find('#') {
        line = fragment_line(&path[hash + 1..]);
        rest = &path[..hash];
    }
    let mut current = rest.to_owned();
    // Suffixes `:12`, `:12:4` (itération depuis la droite : `:4` colonne est
    // retiré d'abord, puis `:12` ligne écrase) et `:12-20`. Le `:` d'un
    // lecteur Windows (`C:`) n'est jamais un séparateur. Un `#L12` prime.
    let mut colon_line = None;
    while let Some(colon) = current.rfind(':') {
        if colon <= 1 || current[..colon].ends_with('/') {
            break;
        }
        let tail = &current[colon + 1..];
        let digits: String = tail.chars().take_while(|ch| ch.is_ascii_digit()).collect();
        if digits.is_empty() {
            break;
        }
        let remainder = &tail[digits.len()..];
        let remainder_ok = remainder.is_empty()
            || (remainder.starts_with('-')
                && remainder.len() > 1
                && remainder[1..].chars().all(|ch| ch.is_ascii_digit()));
        if !remainder_ok {
            break;
        }
        let Ok(parsed) = digits.parse::<u32>() else {
            break;
        };
        colon_line = Some(parsed);
        current.truncate(colon);
        if current.is_empty() {
            break;
        }
    }
    if line.is_none() {
        line = colon_line;
    }
    (current, line)
}

/// Interprète `raw` comme référence de fichier locale ; `None` pour les URLs
/// externes, les ancres, les adresses et les chaînes qui ne ressemblent pas à
/// un chemin.
fn parse_file_link(raw: &str) -> Option<FileLinkTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return None;
    }
    let trimmed = trimmed.trim_end_matches(['.', ',', ';', '!', '?']);
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let mut candidate = trimmed.to_owned();
    let lower = candidate.to_ascii_lowercase();
    if lower.starts_with("file://") {
        candidate = candidate["file://".len()..].to_owned();
        // `file:///C:/…` → `C:/…` sous Windows.
        if candidate.starts_with('/')
            && candidate.len() > 2
            && windows_drive_prefix(&candidate[1..])
        {
            candidate.remove(0);
        }
    } else if lower.starts_with("file:") {
        candidate = candidate["file:".len()..].to_owned();
    }
    if candidate.contains('@') && !candidate.contains('/') && !candidate.contains('\\') {
        return None;
    }
    if is_external_scheme(&candidate) {
        return None;
    }
    let decoded = percent_decode(&candidate);
    if decoded.chars().any(|ch| ch.is_control()) {
        return None;
    }
    let normalized = decoded
        .replace('\\', "/")
        .trim_end_matches(['.', ',', ';', '!', '?'])
        .to_owned();
    let (mut path, line) = split_line_suffix(&normalized);
    while let Some(rest) = path.strip_prefix("./") {
        path = rest.to_owned();
    }
    if path.is_empty() || path == "." || path == ".." || !looks_like_file_path(&path) {
        return None;
    }
    Some(FileLinkTarget { path, line })
}

/// Repère les chemins nus d'un fragment de texte (découpé sur les blancs),
/// en retirant la ponctuation qui les entoure (parenthèses, guillemets,
/// ponctuation finale de phrase). Retourne `(début, fin, cible)` en octets.
fn find_bare_file_segments(part: &str) -> Vec<(usize, usize, FileLinkTarget)> {
    const LEADING: &str = "([{\"'‘“«<…";
    const TRAILING: &str = ".,;!?) ]}\"'’»”>:";
    let mut segments = Vec::new();
    let mut index = 0;
    while index < part.len() {
        let ch = part[index..].chars().next().unwrap_or(' ');
        if ch.is_whitespace() {
            index += ch.len_utf8();
            continue;
        }
        let word_start = index;
        while index < part.len() {
            let ch = part[index..].chars().next().unwrap_or(' ');
            if ch.is_whitespace() {
                break;
            }
            index += ch.len_utf8();
        }
        let word_end = index;
        let mut token_start = word_start;
        while token_start < word_end {
            let ch = part[token_start..].chars().next().unwrap_or(' ');
            if LEADING.contains(ch) {
                token_start += ch.len_utf8();
            } else {
                break;
            }
        }
        let mut token_end = word_end;
        while token_end > token_start {
            let Some(ch) = part[..token_end].chars().next_back() else {
                break;
            };
            if ch != ' ' && TRAILING.contains(ch) {
                token_end -= ch.len_utf8();
            } else {
                break;
            }
        }
        if token_start >= token_end {
            continue;
        }
        if let Some(target) = parse_file_link(&part[token_start..token_end]) {
            segments.push((token_start, token_end, target));
        }
    }
    segments
}

fn push_text_with_file_links(
    part: &str,
    style: Style,
    theme: &Theme,
    spans: &mut Vec<Span<'static>>,
    links: &mut Vec<FileLinkSpan>,
    line_idx: usize,
    base_col: usize,
) {
    let segments = find_bare_file_segments(part);
    if segments.is_empty() {
        if !part.is_empty() {
            spans.push(Span::styled(part.to_owned(), style));
        }
        return;
    }
    let link_style = style.fg(theme.accent).add_modifier(Modifier::UNDERLINED);
    let mut cursor = 0;
    let mut col = base_col;
    for (start, end, target) in segments {
        if start > cursor {
            let plain = &part[cursor..start];
            col += display_width(plain);
            spans.push(Span::styled(plain.to_owned(), style));
        }
        let text = &part[start..end];
        spans.push(Span::styled(text.to_owned(), link_style));
        push_file_link(links, line_idx, col, text, &target);
        col += display_width(text);
        cursor = end;
    }
    if cursor < part.len() {
        spans.push(Span::styled(part[cursor..].to_owned(), style));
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

    fn covered(render: &MarkdownRender, link: &FileLinkSpan) -> String {
        let line = &render.lines[link.line];
        let text = plain(std::slice::from_ref(line));
        text.chars()
            .skip(usize::from(link.start))
            .take(usize::from(link.end - link.start))
            .collect()
    }

    #[test]
    fn detects_relative_markdown_link() {
        let theme = Theme::load_default();
        let render = render_markdown_document("Voir [src/lib.rs](src/lib.rs) ici.", &theme);
        assert_eq!(render.file_links.len(), 1, "{:?}", render.file_links);
        let link = &render.file_links[0];
        assert_eq!(link.target.path, "src/lib.rs");
        assert_eq!(link.target.line, None);
        assert_eq!(covered(&render, link), "src/lib.rs");
    }

    #[test]
    fn detects_inline_code_path_with_line_and_underlines_it() {
        let theme = Theme::load_default();
        let render = render_markdown_document("Ouvre `src/app.rs:12` maintenant.", &theme);
        assert_eq!(render.file_links.len(), 1, "{:?}", render.file_links);
        let link = &render.file_links[0];
        assert_eq!(
            link.target,
            FileLinkTarget {
                path: "src/app.rs".to_owned(),
                line: Some(12),
            }
        );
        assert_eq!(covered(&render, link), "src/app.rs:12");
        let line = &render.lines[link.line];
        assert!(
            line.spans
                .iter()
                .any(|span| span.content.as_ref() == "src/app.rs:12"
                    && span.style.add_modifier.contains(Modifier::UNDERLINED)),
            "{:?}",
            line.spans
        );
    }

    #[test]
    fn detects_bare_path_and_strips_sentence_punctuation() {
        let theme = Theme::load_default();
        let render =
            render_markdown_document("Ouvre src/app.rs:12, puis consulte README.md.", &theme);
        assert_eq!(render.file_links.len(), 2, "{:?}", render.file_links);
        assert_eq!(render.file_links[0].target.path, "src/app.rs");
        assert_eq!(render.file_links[0].target.line, Some(12));
        assert_eq!(covered(&render, &render.file_links[0]), "src/app.rs:12");
        assert_eq!(render.file_links[1].target.path, "README.md");
        assert_eq!(covered(&render, &render.file_links[1]), "README.md");
    }

    #[test]
    fn ignores_external_urls() {
        let theme = Theme::load_default();
        let render = render_markdown_document(
            "[site](https://example.com/lib.rs) et https://example.com/x.rs et www.example.com/y.rs",
            &theme,
        );
        assert!(render.file_links.is_empty(), "{:?}", render.file_links);
    }

    #[test]
    fn detects_file_url_with_fragment_line_and_displayed_url() {
        let theme = Theme::load_default();
        let render = render_markdown_document("[lib](file:///C:/repo/src/lib.rs#L12)", &theme);
        assert!(!render.file_links.is_empty(), "{:?}", render.file_links);
        assert!(
            render.file_links.iter().all(|link| {
                link.target.path == "C:/repo/src/lib.rs" && link.target.line == Some(12)
            }),
            "{:?}",
            render.file_links
        );
        let covered_texts: Vec<String> = render
            .file_links
            .iter()
            .map(|link| covered(&render, link))
            .collect();
        assert!(
            covered_texts.iter().any(|text| text == "lib"),
            "{covered_texts:?}"
        );
        assert!(
            covered_texts
                .iter()
                .any(|text| text.contains("file:///C:/repo/src/lib.rs#L12")),
            "{covered_texts:?}"
        );
    }

    #[test]
    fn does_not_scan_code_blocks() {
        let theme = Theme::load_default();
        let render = render_markdown_document("```\nsrc/lib.rs\n```", &theme);
        assert!(render.file_links.is_empty(), "{:?}", render.file_links);
    }

    #[test]
    fn parse_file_link_handles_suffixes_and_rejects_non_files() {
        assert_eq!(
            parse_file_link("src/app.rs:12:4").map(|target| (target.path, target.line)),
            Some(("src/app.rs".to_owned(), Some(12)))
        );
        assert_eq!(
            parse_file_link("src/app.rs#L12-L20").map(|target| (target.path, target.line)),
            Some(("src/app.rs".to_owned(), Some(12)))
        );
        assert_eq!(
            parse_file_link(r"C:\repo\src\lib.rs").map(|target| target.path),
            Some("C:/repo/src/lib.rs".to_owned())
        );
        assert_eq!(
            parse_file_link(".gitignore").map(|target| target.path),
            Some(".gitignore".to_owned())
        );
        assert_eq!(
            parse_file_link("src/my%20file.rs").map(|target| target.path),
            Some("src/my file.rs".to_owned())
        );
        for rejected in [
            "https://example.com/lib.rs",
            "mailto:dev@example.com",
            "#section",
            "www.example.com/lib.rs",
            "utilisateur@example.com",
            "src/",
            "version.2",
            "bonjour",
        ] {
            assert_eq!(parse_file_link(rejected), None, "{rejected}");
        }
    }
}
