use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use unicode_width::UnicodeWidthChar;

use super::{FileLinkSpan, FileLinkTarget};
use crate::theme::Theme;

pub(super) fn display_width(text: &str) -> usize {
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

pub(super) fn spans_display_width(spans: &[Span<'static>]) -> usize {
    spans.iter().map(|span| display_width(&span.content)).sum()
}

pub(super) fn clamp_col(col: usize) -> u16 {
    u16::try_from(col).unwrap_or(u16::MAX)
}

pub(super) fn push_file_link(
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

pub(super) fn percent_decode(input: &str) -> String {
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

pub(super) fn windows_drive_prefix(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// Vrai pour les schémas externes (`http://`, `mailto:`, `www.`, …) ; un préfixe
/// monoLettre suivi de `:` est un lecteur Windows, pas un schéma.
pub(super) fn is_external_scheme(text: &str) -> bool {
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

pub(super) fn has_valid_extension(segment: &str) -> bool {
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

pub(super) fn looks_like_file_path(path: &str) -> bool {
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

pub(super) fn fragment_line(fragment: &str) -> Option<u32> {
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

pub(super) fn split_line_suffix(path: &str) -> (String, Option<u32>) {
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
pub(super) fn parse_file_link(raw: &str) -> Option<FileLinkTarget> {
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
pub(super) fn find_bare_file_segments(part: &str) -> Vec<(usize, usize, FileLinkTarget)> {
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

pub(super) fn push_text_with_file_links(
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
