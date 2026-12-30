//! Dérivation d'un titre de thread depuis le premier message utilisateur.

/// Longueur maximale (en caractères) d'un titre dérivé.
const MAX_TITLE_CHARS: usize = 60;

/// Dérive un titre depuis `content` : espaces collapsés en une seule,
/// préfixes markdown simples retirés, tronqué à 60 caractères (`…` si
/// tronqué). `None` si le contenu est vide après nettoyage.
pub(crate) fn derive_thread_title(content: &str) -> Option<String> {
    let mut text = content.trim().to_owned();
    // Retire des préfixes markdown simples en tête (`#`, `-`, `*`), éventuellement répétés.
    loop {
        let trimmed = text.trim_start();
        let stripped = trimmed
            .strip_prefix('#')
            .or_else(|| trimmed.strip_prefix('-'))
            .or_else(|| trimmed.strip_prefix('*'));
        match stripped {
            Some(rest) => text = rest.trim_start().to_owned(),
            None => {
                text = trimmed.to_owned();
                break;
            }
        }
    }
    // Collapse toute suite d'espaces/retours en une seule espace.
    let mut collapsed = String::with_capacity(text.len());
    let mut in_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !in_space && !collapsed.is_empty() {
                collapsed.push(' ');
            }
            in_space = true;
        } else {
            collapsed.push(ch);
            in_space = false;
        }
    }
    let collapsed = collapsed.trim().to_owned();
    if collapsed.is_empty() {
        return None;
    }
    if collapsed.chars().count() > MAX_TITLE_CHARS {
        let truncated: String = collapsed.chars().take(MAX_TITLE_CHARS).collect();
        Some(format!("{truncated}…"))
    } else {
        Some(collapsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_title_from_simple_content() {
        assert_eq!(
            derive_thread_title("Ajoute un test pour le parseur"),
            Some("Ajoute un test pour le parseur".to_owned())
        );
        assert_eq!(derive_thread_title(""), None);
        assert_eq!(derive_thread_title("   \n\t  "), None);
    }

    #[test]
    fn collapses_whitespace_and_strips_markdown_prefixes() {
        assert_eq!(
            derive_thread_title("  #   Bonjour\n\n  le   monde  "),
            Some("Bonjour le monde".to_owned())
        );
        assert_eq!(
            derive_thread_title("- item de liste"),
            Some("item de liste".to_owned())
        );
        assert_eq!(
            derive_thread_title("* puce markdown"),
            Some("puce markdown".to_owned())
        );
        assert_eq!(derive_thread_title("## Titre"), Some("Titre".to_owned()));
    }

    #[test]
    fn truncates_at_char_boundary_with_ellipsis() {
        let long = "a".repeat(70);
        let title = derive_thread_title(&long).unwrap();
        assert_eq!(title.chars().count(), MAX_TITLE_CHARS + 1);
        assert!(title.ends_with('…'));
        // Frontière multibyte : aucun caractère coupé.
        let accents = "é".repeat(70);
        let title = derive_thread_title(&accents).unwrap();
        assert_eq!(title.chars().count(), MAX_TITLE_CHARS + 1);
        assert!(
            title[..title.len() - '…'.len_utf8()]
                .chars()
                .all(|ch| ch == 'é')
        );
        // Exactement à la limite : pas de troncature.
        let exact = "b".repeat(60);
        assert_eq!(derive_thread_title(&exact), Some(exact));
    }
}
