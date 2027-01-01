use ratatui::style::{Modifier, Style};

use super::highlight::syntect_theme;
use super::links::parse_file_link;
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
    // Instantané conservé dans `src/snapshots/` (emplacement historique,
    // inchangé) bien que ce test vive désormais dans `markdown/tests.rs`.
    let mut settings = insta::Settings::clone_current();
    settings.set_snapshot_path("../snapshots");
    settings.bind(|| {
        insta::assert_snapshot!(plain(&render_markdown(markdown, &theme)));
    });
}

#[test]
fn incremental_rendering_matches_full_render_for_append_sequences() {
    let theme = Theme::load_default();
    let sequences: &[&[&str]] = &[
        &[
            "Bonjour",
            " le monde.\n\n",
            "Deuxième paragraphe ",
            "qui continue.\n\n",
            "Troisième paragraphe.",
        ],
        &[
            "Intro.\n\n",
            "- un\n- deux\n\n",
            "1. premier\n2. deuxième\n\n",
            "Fin de la liste.",
        ],
        &[
            "Avant.\n\n",
            "```rust\nfn a() {}\n",
            "fn b() {}\n```\n\n",
            "Après le code.",
        ],
        &[
            "Texte.\n\n```rust\nlet x = 1;\n",
            "let y = 2;\n",
            "let z = 3;",
        ],
        &[
            "| a | b |\n|---|---|\n",
            "| 1 | 2 |\n",
            "| 3 | 4 |\n\n",
            "Texte après le tableau.",
        ],
        &[
            "```\ncode sans langage\n",
            "deuxième ligne\n",
            "```\n\n",
            "Suite.",
        ],
    ];
    for chunks in sequences.iter() {
        let mut state = IncrementalMarkdown::new();
        let mut source = String::new();
        for &chunk in chunks.iter() {
            source.push_str(chunk);
            let got = state.render(&source, &theme).clone();
            let expected = render_markdown_document(&source, &theme);
            assert_eq!(got.lines, expected.lines, "source : {source:?}");
            assert_eq!(got.file_links, expected.file_links, "source : {source:?}");
        }
    }

    // Le chemin incrémental est réellement pris sur une séquence de
    // paragraphes (préfixe stable après la première ligne vide).
    let mut state = IncrementalMarkdown::new();
    let mut source = String::new();
    for chunk in sequences[0] {
        source.push_str(chunk);
        state.render(&source, &theme);
    }
    assert!(
        state.incremental_rerenders > 0,
        "au moins un rendu incrémental attendu"
    );
}

#[test]
fn incremental_rendering_falls_back_on_prefix_or_theme_change() {
    let theme = Theme::load_default();
    let mut state = IncrementalMarkdown::new();
    let first = "Paragraphe stable.\n\nTexte initial à modifier.";
    state.render(first, &theme);
    let full_after_stable = state.full_rerenders;

    // Édition dans la queue (après le préfixe stable) : voie incrémentale.
    let edited_tail = "Paragraphe stable.\n\nTexte modifié à corriger.";
    let got = state.render(edited_tail, &theme).clone();
    let expected = render_markdown_document(edited_tail, &theme);
    assert_eq!(got.lines, expected.lines);
    assert_eq!(got.file_links, expected.file_links);
    assert_eq!(state.full_rerenders, full_after_stable);
    assert!(state.incremental_rerenders > 0);

    // Édition avant le préfixe stable : repli complet obligatoire.
    let edited_prefix = "Paragraphe retouché.\n\nTexte modifié à corriger.";
    let got = state.render(edited_prefix, &theme).clone();
    let expected = render_markdown_document(edited_prefix, &theme);
    assert_eq!(got.lines, expected.lines);
    assert_eq!(state.full_rerenders, full_after_stable + 1);

    // Changement de thème : repli complet et rendu conforme au nouveau thème.
    let mut other_theme = Theme::load_default();
    other_theme.accent = ratatui::style::Color::Rgb(1, 2, 3);
    let got = state.render(edited_prefix, &other_theme).clone();
    let expected = render_markdown_document(edited_prefix, &other_theme);
    assert_eq!(got.lines, expected.lines);
    assert_eq!(state.full_rerenders, full_after_stable + 2);
}

#[test]
fn plain_code_blocks_skip_syntect_highlighting() {
    let theme = Theme::load_default();
    for source in [
        "```\nlet x = 1;\n```",
        "```langage-inconnu\nlet x = 1;\n```",
        "```text\nlet x = 1;\n```",
    ] {
        let render = render_markdown_document(source, &theme);
        let code_line = render
            .lines
            .iter()
            .find(|line| plain(std::slice::from_ref(line)).contains("let x = 1;"))
            .expect("ligne de code");
        // Rail + un seul span de code (pas de découpage syntect).
        assert_eq!(code_line.spans.len(), 2, "{source} : {code_line:?}");
        assert_eq!(code_line.spans[1].content.as_ref(), "let x = 1;");
        let expected_style = if theme.no_color {
            Style::default()
        } else {
            let rgb = syntect_theme().settings.foreground.expect("premier plan");
            Style::default().fg(ratatui::style::Color::Rgb(rgb.r, rgb.g, rgb.b))
        };
        assert_eq!(code_line.spans[1].style, expected_style, "{source}");
    }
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
    let render = render_markdown_document("Ouvre src/app.rs:12, puis consulte README.md.", &theme);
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
