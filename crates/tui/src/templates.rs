//! Commandes slash personnalisées : gabarits Markdown chargés depuis
//! `<config_dir>/commands/*.md` (`RUCHER_CONFIG_DIR` respecté, sinon
//! `~/.config/rucher/commands`).

use std::path::{Path, PathBuf};

/// Taille maximale d'un fichier de gabarit (64 Kio) ; au-delà, le fichier est ignoré.
const MAX_TEMPLATE_BYTES: u64 = 64 * 1024;

/// Gabarit de prompt chargé depuis un fichier Markdown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptTemplate {
    pub name: String,
    pub description: String,
    pub argument_hint: Option<String>,
    pub body: String,
    pub path: PathBuf,
}

/// Répertoire des gabarits : `<config_dir>/commands`.
pub fn commands_dir() -> Option<PathBuf> {
    crate::keymap::config_dir().map(|dir| dir.join("commands"))
}

/// Charge les gabarits du répertoire configuré (vide si aucun).
pub fn load_templates() -> Vec<PromptTemplate> {
    match commands_dir() {
        Some(dir) => load_templates_from(&dir),
        None => Vec::new(),
    }
}

/// Charge les gabarits `*.md` (extension insensible à la casse) d'un répertoire,
/// triés par nom. Les fichiers illisibles, vides ou de plus de 64 Kio sont ignorés.
pub fn load_templates_from(dir: &Path) -> Vec<PromptTemplate> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return Vec::new(),
    };
    let mut templates = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path
            .extension()
            .filter(|ext| ext.eq_ignore_ascii_case("md"))
            .and_then(|_| path.file_stem())
            .map(|stem| stem.to_string_lossy().trim().to_owned())
        else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        if let Ok(metadata) = entry.metadata()
            && metadata.len() > MAX_TEMPLATE_BYTES
        {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if bytes.len() as u64 > MAX_TEMPLATE_BYTES || bytes.is_empty() {
            continue;
        }
        let content = String::from_utf8_lossy(&bytes);
        if let Some(template) = parse_template(&name, &content, path.clone()) {
            templates.push(template);
        }
    }
    templates.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
    templates
}

fn parse_template(name: &str, content: &str, path: PathBuf) -> Option<PromptTemplate> {
    let (mut description, mut argument_hint, body) = parse_content(content);
    if description.is_none() {
        description = body
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(|line| line.chars().take(80).collect::<String>());
    }
    if body.trim().is_empty() {
        return None;
    }
    Some(PromptTemplate {
        name: name.to_owned(),
        description: description.unwrap_or_else(|| format!("Template /{name}")),
        argument_hint: argument_hint.take().filter(|hint| !hint.is_empty()),
        body,
        path,
    })
}

/// Sépare un frontmatter optionnel (`---` en première ligne) du corps.
///
/// Retourne `(description, argument_hint, corps)` ; le corps est débarrassé de
/// ses lignes vides de tête et de queue. Sans frontmatter fermé, tout le contenu
/// fait office de corps.
fn parse_content(content: &str) -> (Option<String>, Option<String>, String) {
    let mut lines: Vec<&str> = content.lines().collect();
    let mut description = None;
    let mut argument_hint = None;
    let closing = if lines.first().is_some_and(|line| line.trim() == "---") {
        lines[1..]
            .iter()
            .position(|line| line.trim() == "---")
            .map(|index| index + 1)
    } else {
        None
    };
    if let Some(closing) = closing {
        for line in &lines[1..closing] {
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let value = unquote(value.trim());
            match key.trim().to_lowercase().as_str() {
                "description" if !value.is_empty() => {
                    description = Some(value.to_owned());
                }
                "argument-hint" | "argument_hint" | "args" if !value.is_empty() => {
                    argument_hint = Some(value.to_owned());
                }
                _ => {}
            }
        }
        lines.drain(..=closing);
    }
    let mut start = 0;
    let mut end = lines.len();
    while start < end && lines[start].trim().is_empty() {
        start += 1;
    }
    while end > start && lines[end - 1].trim().is_empty() {
        end -= 1;
    }
    (description, argument_hint, lines[start..end].join("\n"))
}

fn unquote(value: &str) -> &str {
    let value = value.trim();
    if value.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
    {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

/// Expande un gabarit avec les arguments saisis après la commande.
///
/// `$ARGUMENTS` est remplacé par l'ensemble des arguments, `$1`..`$9` par le
/// token (séparé par des blancs) correspondant, en numérotation à partir de 1
/// (chaîne vide si le token est absent). Si le corps ne contient aucun de ces
/// marqueurs et que les arguments ne sont pas vides, ils sont ajoutés à la fin,
/// séparés par une ligne vide. Le résultat est tronqué des blancs de bord.
pub fn expand_template(template: &PromptTemplate, arguments: &str) -> String {
    let tokens: Vec<&str> = arguments.split_whitespace().collect();
    let mut out = String::with_capacity(template.body.len());
    let mut has_placeholder = false;
    let mut chars = template.body.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '$' {
            out.push(ch);
            continue;
        }
        // `$ARGUMENTS` : le plus long marqueur possible.
        let rest: String = chars.clone().take(9).collect();
        if rest.starts_with("ARGUMENTS") {
            has_placeholder = true;
            out.push_str(arguments);
            chars.nth(8);
            continue;
        }
        match chars.peek() {
            Some(digit @ '1'..='9') => {
                has_placeholder = true;
                let index = digit.to_digit(10).unwrap_or(1) as usize - 1;
                out.push_str(tokens.get(index).copied().unwrap_or_default());
                chars.next();
            }
            _ => out.push('$'),
        }
    }
    let mut result = out;
    if !has_placeholder && !arguments.trim().is_empty() {
        result.push_str("\n\n");
        result.push_str(arguments);
    }
    result.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    fn template(body: &str) -> PromptTemplate {
        PromptTemplate {
            name: "demo".to_owned(),
            description: "démo".to_owned(),
            argument_hint: None,
            body: body.to_owned(),
            path: PathBuf::from("demo.md"),
        }
    }

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "rucher-tui-templates-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("création du répertoire temporaire");
        dir
    }

    #[test]
    fn frontmatter_description_and_argument_hints_are_parsed() {
        let dir = temp_dir("frontmatter");
        std::fs::write(
            dir.join("review.md"),
            "---\ndescription: \"Relire le code\"\nargument-hint: <fichier>\n---\n\nRelis $1.\n\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("explain.md"),
            "---\ndescription: 'Expliquer'\nargument_hint: <sujet>\n---\nExplique $ARGUMENTS.",
        )
        .unwrap();
        std::fs::write(
            dir.join("args.md"),
            "---\nargs: \"<a> <b>\"\n---\nCorps $2 puis $1.",
        )
        .unwrap();

        let templates = load_templates_from(&dir);
        let by_name = |name: &str| {
            templates
                .iter()
                .find(|template| template.name == name)
                .unwrap_or_else(|| panic!("gabarit {name} absent"))
        };
        assert_eq!(by_name("review").description, "Relire le code");
        assert_eq!(
            by_name("review").argument_hint.as_deref(),
            Some("<fichier>")
        );
        assert_eq!(by_name("review").body, "Relis $1.");
        assert_eq!(by_name("explain").description, "Expliquer");
        assert_eq!(by_name("explain").argument_hint.as_deref(), Some("<sujet>"));
        assert_eq!(by_name("args").argument_hint.as_deref(), Some("<a> <b>"));
        // Sans description dans le frontmatter : première ligne du corps.
        assert_eq!(by_name("args").description, "Corps $2 puis $1.");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn description_defaults_to_first_line_truncated_to_80_chars() {
        let first = "x".repeat(100);
        let parsed = parse_template("long", &format!("\n\n{first}\nSuite."), PathBuf::new())
            .expect("gabarit valide");
        assert_eq!(parsed.description.chars().count(), 80);
        assert_eq!(parsed.description, "x".repeat(80));
        assert_eq!(parsed.body, format!("{first}\nSuite."));

        let short = parse_template("court", "Bonjour le monde\nrestant", PathBuf::new()).unwrap();
        assert_eq!(short.description, "Bonjour le monde");
    }

    #[test]
    fn expand_replaces_arguments_and_positional_tokens() {
        assert_eq!(
            expand_template(&template("Analyse : $ARGUMENTS !"), "les tests"),
            "Analyse : les tests !"
        );
        assert_eq!(
            expand_template(&template("$2 faits par $1"), "alice  bob"),
            "bob faits par alice"
        );
        // Token absent : remplacé par du vide.
        assert_eq!(expand_template(&template("[$3]"), "un deux"), "[]");
        // Le texte inséré n'est pas réinterprété.
        assert_eq!(
            expand_template(&template("$ARGUMENTS"), "$1 double"),
            "$1 double"
        );
    }

    #[test]
    fn expand_appends_arguments_when_no_placeholder() {
        assert_eq!(
            expand_template(&template("Relis ce code."), "src/lib.rs"),
            "Relis ce code.\n\nsrc/lib.rs"
        );
        // Sans arguments, rien n'est ajouté ; le résultat est tronqué.
        assert_eq!(
            expand_template(&template("\nRelis ce code.\n\n"), ""),
            "Relis ce code."
        );
    }

    #[test]
    fn loading_filters_sorts_and_ignores_empty_and_oversized_files() {
        let dir = temp_dir("loading");
        std::fs::write(dir.join("beta.md"), "Second gabarit").unwrap();
        std::fs::write(dir.join("Alpha.MD"), "Premier gabarit").unwrap();
        std::fs::write(dir.join("gamma.txt"), "ignoré, pas un .md").unwrap();
        std::fs::write(dir.join("empty.md"), "").unwrap();
        std::fs::write(dir.join("blank.md"), "  \n\n \n").unwrap();
        std::fs::write(dir.join("big.md"), "x".repeat(64 * 1024 + 1)).unwrap();
        std::fs::create_dir_all(dir.join("dossier.md")).unwrap();

        let templates = load_templates_from(&dir);
        let names: Vec<&str> = templates.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Alpha", "beta"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loading_missing_dir_returns_empty() {
        assert!(
            load_templates_from(Path::new("rucher-tui-dossier-inexistant-templates")).is_empty()
        );
    }

    #[test]
    fn unclosed_frontmatter_is_treated_as_body() {
        let parsed = parse_template(
            "ouvert",
            "---\ndescription: jamais fermé\nCorps",
            PathBuf::new(),
        )
        .expect("gabarit valide");
        assert_eq!(parsed.description, "---");
        assert!(parsed.body.contains("description: jamais fermé"));
    }
}
