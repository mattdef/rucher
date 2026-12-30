//! Parseur pur des blocs de délégation émis par un agent orchestrateur.
//!
//! Format attendu, hors fences Markdown :
//! `<rucher-delegation>{"agent":"<id>","task":"<texte>"}</rucher-delegation>`

use rucher_providers::{MAX_DELEGATION_TASK_BYTES, MAX_DELEGATIONS_PER_ROUND};
use serde::Deserialize;

const OPEN_TAG: &str = "<rucher-delegation>";
const CLOSE_TAG: &str = "</rucher-delegation>";

/// Délégation demandée par l'orchestrateur à un agent spécialisé.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delegation {
    pub agent: String,
    pub task: String,
}

/// Résultat du parsing : contenu nettoyé (blocs retirés, trim final) et
/// délégations extraites, ou message d'erreur clair en français.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDelegations {
    pub cleaned: String,
    pub result: Result<Vec<Delegation>, String>,
}

#[derive(Debug, Deserialize)]
struct RawDelegation {
    agent: Option<String>,
    task: Option<String>,
}

/// Parse les blocs `<rucher-delegation>…</rucher-delegation>` d'un contenu.
///
/// Les blocs situés dans des fences Markdown (``` ou ~~~ en début de ligne,
/// espaces optionnels avant) sont ignorés et conservés tels quels.
pub fn parse_delegations(content: &str) -> ParsedDelegations {
    let fences = fence_ranges(content);
    let mut delegations: Vec<Delegation> = Vec::new();
    let mut error: Option<String> = None;
    let mut cleaned = String::with_capacity(content.len());
    let mut emitted = 0usize;
    let mut search_from = 0usize;

    while let Some(relative) = content[search_from..].find(OPEN_TAG) {
        let open_start = search_from + relative;
        if is_inside_fence(&fences, open_start) {
            search_from = open_start + OPEN_TAG.len();
            continue;
        }
        let body_start = open_start + OPEN_TAG.len();
        let Some(relative_close) = content[body_start..].find(CLOSE_TAG) else {
            if error.is_none() {
                error = Some(
                    "balise <rucher-delegation> non fermée (</rucher-delegation> introuvable)"
                        .to_owned(),
                );
            }
            cleaned.push_str(&content[emitted..open_start]);
            emitted = content.len();
            break;
        };
        let close_start = body_start + relative_close;
        let close_end = close_start + CLOSE_TAG.len();
        cleaned.push_str(&content[emitted..open_start]);
        let body = &content[body_start..close_start];
        match parse_block(body) {
            Ok(delegation) => delegations.push(delegation),
            Err(message) => {
                if error.is_none() {
                    error = Some(message);
                }
            }
        }
        if delegations.len() > MAX_DELEGATIONS_PER_ROUND && error.is_none() {
            error = Some(format!(
                "trop de blocs de délégation : maximum {MAX_DELEGATIONS_PER_ROUND} par tour"
            ));
        }
        emitted = close_end;
        search_from = close_end;
    }
    if emitted < content.len() {
        cleaned.push_str(&content[emitted..]);
    }
    let cleaned = cleaned.trim().to_owned();
    let result = match error {
        Some(message) => Err(message),
        None => Ok(delegations),
    };
    ParsedDelegations { cleaned, result }
}

/// Valide le corps JSON d'un bloc et retourne la délégation (champs trimmés).
fn parse_block(body: &str) -> Result<Delegation, String> {
    let raw: RawDelegation = serde_json::from_str(body)
        .map_err(|err| format!("bloc <rucher-delegation> invalide : JSON illisible ({err})"))?;
    let agent = raw
        .agent
        .as_deref()
        .map(str::trim)
        .filter(|agent| !agent.is_empty())
        .ok_or_else(|| {
            "bloc <rucher-delegation> invalide : champ « agent » manquant ou vide".to_owned()
        })?;
    let task = raw
        .task
        .as_deref()
        .map(str::trim)
        .filter(|task| !task.is_empty())
        .ok_or_else(|| {
            "bloc <rucher-delegation> invalide : champ « task » manquant ou vide".to_owned()
        })?;
    if task.len() > MAX_DELEGATION_TASK_BYTES {
        return Err(format!(
            "tâche déléguée trop volumineuse : {} octets (maximum {MAX_DELEGATION_TASK_BYTES})",
            task.len()
        ));
    }
    Ok(Delegation {
        agent: agent.to_owned(),
        task: task.to_owned(),
    })
}

/// Intervalles `[début, fin)` des lignes appartenant à une fence Markdown :
/// la ligne délimitante et toutes les lignes jusqu'à la fermeture incluse.
fn fence_ranges(content: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut in_fence: Option<char> = None;
    let mut offset = 0usize;
    for line in content.split_inclusive('\n') {
        let start = offset;
        let end = offset + line.len();
        let fence = fence_marker(line);
        match in_fence {
            None => {
                if let Some(marker) = fence {
                    in_fence = Some(marker);
                    ranges.push((start, end));
                }
            }
            Some(marker) => {
                ranges.push((start, end));
                if fence == Some(marker) {
                    in_fence = None;
                }
            }
        }
        offset = end;
    }
    ranges
}

/// Caractère de fence (`` ` `` ou `~`) si la ligne commence — espaces
/// optionnels en tête — par ``` ou ~~~.
fn fence_marker(line: &str) -> Option<char> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    if trimmed.starts_with("```") {
        Some('`')
    } else if trimmed.starts_with("~~~") {
        Some('~')
    } else {
        None
    }
}

fn is_inside_fence(ranges: &[(usize, usize)], position: usize) -> bool {
    ranges
        .iter()
        .any(|&(start, end)| position >= start && position < end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bloc(agent: &str, task: &str) -> String {
        format!(
            "<rucher-delegation>{{\"agent\":\"{agent}\",\"task\":\"{task}\"}}</rucher-delegation>"
        )
    }

    #[test]
    fn sans_bloc_le_contenu_reste_inchange() {
        let parsed = parse_delegations("Bonjour, tout va bien.");
        assert_eq!(parsed.cleaned, "Bonjour, tout va bien.");
        assert_eq!(parsed.result, Ok(Vec::new()));

        let parsed = parse_delegations("");
        assert_eq!(parsed.cleaned, "");
        assert_eq!(parsed.result, Ok(Vec::new()));
    }

    #[test]
    fn un_bloc_et_prose_autour() {
        let content = format!(
            "Je délègue.\n{}\nMerci.",
            bloc("explorer", "Lister les fichiers")
        );
        let parsed = parse_delegations(&content);
        assert_eq!(parsed.cleaned, "Je délègue.\n\nMerci.");
        assert_eq!(
            parsed.result,
            Ok(vec![Delegation {
                agent: "explorer".to_owned(),
                task: "Lister les fichiers".to_owned(),
            }])
        );
    }

    #[test]
    fn plusieurs_blocs_sur_la_meme_ligne_et_multilignes() {
        let content = format!(
            "Début {b1} milieu\n{b2}\nFin",
            b1 = bloc("explorer", "Explorer le dépôt"),
            b2 = bloc("coder", "Corriger le bug\\navec soin")
        );
        let parsed = parse_delegations(&content);
        assert_eq!(parsed.cleaned, "Début  milieu\n\nFin");
        assert_eq!(
            parsed.result,
            Ok(vec![
                Delegation {
                    agent: "explorer".to_owned(),
                    task: "Explorer le dépôt".to_owned(),
                },
                Delegation {
                    agent: "coder".to_owned(),
                    task: "Corriger le bug\navec soin".to_owned(),
                },
            ])
        );
    }

    #[test]
    fn corps_json_multiligne_et_utf8() {
        let content = "Avant\n<rucher-delegation>\n{\n  \"agent\": \"search\",\n  \"task\": \"Chercher la documentation — été ☀️\"\n}\n</rucher-delegation>\nAprès";
        let parsed = parse_delegations(content);
        assert_eq!(parsed.cleaned, "Avant\n\nAprès");
        assert_eq!(
            parsed.result,
            Ok(vec![Delegation {
                agent: "search".to_owned(),
                task: "Chercher la documentation — été ☀️".to_owned(),
            }])
        );
    }

    #[test]
    fn blocs_en_fence_sont_ignores_et_conserves() {
        let exemple = bloc("explorer", "ne pas exécuter");
        let content = format!(
            "Exemple :\n```json\n{exemple}\n```\n{reel}",
            reel = bloc("coder", "vrai travail")
        );
        let parsed = parse_delegations(&content);
        assert_eq!(
            parsed.result,
            Ok(vec![Delegation {
                agent: "coder".to_owned(),
                task: "vrai travail".to_owned(),
            }])
        );
        assert!(parsed.cleaned.contains(&exemple));
        assert!(parsed.cleaned.contains("```json"));
    }

    #[test]
    fn fence_avec_tilde_et_indentation() {
        let content = format!(
            "  ~~~text\n{}\n   ~~~\n{}",
            bloc("explorer", "ignoré"),
            bloc("docs", "rédiger")
        );
        let parsed = parse_delegations(&content);
        assert_eq!(
            parsed.result,
            Ok(vec![Delegation {
                agent: "docs".to_owned(),
                task: "rédiger".to_owned(),
            }])
        );
        assert!(parsed.cleaned.contains("ignoré"));
    }

    #[test]
    fn balise_ouverte_non_fermee_est_une_erreur() {
        let parsed = parse_delegations("Texte <rucher-delegation>{\"agent\":\"x\",\"task\":\"y\"}");
        assert!(matches!(parsed.result, Err(ref message) if message.contains("non fermée")));
        assert_eq!(parsed.cleaned, "Texte");
    }

    #[test]
    fn json_invalide_est_une_erreur() {
        let parsed = parse_delegations("<rucher-delegation>pas du json</rucher-delegation>");
        assert!(matches!(parsed.result, Err(ref message) if message.contains("JSON")));
        assert_eq!(parsed.cleaned, "");
    }

    #[test]
    fn champs_manquants_ou_vides_sont_des_erreurs() {
        for body in [
            "{\"task\":\"faire\"}",
            "{\"agent\":\"coder\"}",
            "{\"agent\":\"  \",\"task\":\"faire\"}",
            "{\"agent\":\"coder\",\"task\":\"   \"}",
            "{\"agent\":42,\"task\":\"faire\"}",
        ] {
            let content = format!("<rucher-delegation>{body}</rucher-delegation>");
            let parsed = parse_delegations(&content);
            assert!(
                parsed.result.is_err(),
                "corps accepté à tort: {body} -> {:?}",
                parsed.result
            );
        }
    }

    #[test]
    fn trop_de_blocs_est_une_erreur() {
        let mut content = String::new();
        for _ in 0..=MAX_DELEGATIONS_PER_ROUND {
            content.push_str(&bloc("explorer", "tâche"));
            content.push('\n');
        }
        let parsed = parse_delegations(&content);
        assert!(
            matches!(parsed.result, Err(ref message) if message.contains("trop de blocs")),
            "{:?}",
            parsed.result
        );
        // Les blocs bien formés sont quand même retirés du contenu nettoyé.
        assert_eq!(parsed.cleaned, "");
    }

    #[test]
    fn tache_trop_grande_est_une_erreur() {
        let grande = "é".repeat(MAX_DELEGATION_TASK_BYTES);
        let content = bloc("explorer", &grande);
        let parsed = parse_delegations(&content);
        assert!(
            matches!(parsed.result, Err(ref message) if message.contains("trop volumineuse")),
            "{:?}",
            parsed.result
        );
    }

    #[test]
    fn erreurs_conservent_les_blocs_valides_dans_cleaned() {
        let content = format!(
            "Avant {}\n<rucher-delegation>{{invalid}}</rucher-delegation>\nAprès",
            bloc("explorer", "valide")
        );
        let parsed = parse_delegations(&content);
        assert!(parsed.result.is_err());
        assert_eq!(parsed.cleaned, "Avant \n\nAprès");
    }
}
