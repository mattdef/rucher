//! Benchmark du rendu Markdown du transcript (parsing + coloration syntaxique).

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use rucher_tui::{Theme, render_markdown};

fn representative_markdown() -> String {
    let mut source = String::from(
        "# Analyse du dépôt\n\n\
         Voici un résumé avec du **gras**, de l'*italique*, du `code inline` et un [lien](https://example.test).\n\n\
         ## Points clés\n\n\
         - Premier point avec une explication suffisamment longue pour tester le retour à la ligne.\n\
         - Deuxième point avec un `identifier_long_pour_tester_le_wrapping`.\n\
         - Troisième point.\n\n\
         1. Étape un\n\
         2. Étape deux\n\n\
         > Une citation pour vérifier le style des blocs.\n\n\
         ```rust\n",
    );
    for index in 0..40 {
        source.push_str(&format!(
            "fn fonction_{index}(valeur: &str) -> Result<usize, String> {{\n    \
             let longueur = valeur.chars().filter(|c| !c.is_whitespace()).count();\n    \
             Ok(longueur + {index})\n}}\n"
        ));
    }
    source.push_str(
        "```\n\n| Colonne A | Colonne B |\n|---|---|\n| valeur 1 | valeur 2 |\n\n\
         Terminé avec un dernier paragraphe et du texte pour mesurer le rendu complet.\n",
    );
    source
}

fn bench_markdown(c: &mut Criterion) {
    let source = representative_markdown();
    let theme = Theme::load_default();
    c.bench_function("render_markdown/rust_block_plus_text", |b| {
        b.iter(|| {
            let lines = render_markdown(black_box(&source), &theme);
            black_box(lines.len());
        });
    });
}

criterion_group!(benches, bench_markdown);
criterion_main!(benches);
