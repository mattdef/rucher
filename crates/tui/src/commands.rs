use crate::state::{App, PaletteItem, PaletteItemKind, PaletteMode};

/// Registre central des commandes (source de vérité pour la palette et l'aide).
pub const COMMANDS: &[(&str, &str)] = &[
    ("new-thread", "Nouveau thread"),
    ("add-project", "Ajouter un projet"),
    ("projects", "Changer de projet courant"),
    ("thread-settings", "Modifier modèle / mode / provider"),
    ("queue", "Gérer la file de messages"),
    (
        "message-actions",
        "Actions sur les messages (fork, rewind, citer)",
    ),
    ("fork", "Forker le thread courant"),
    ("rewind", "Rewind au dernier message utilisateur"),
    ("rollback", "Rollback au dernier checkpoint"),
    ("stop", "Arrêter le run courant"),
    ("diff", "Ouvrir le panneau Diff"),
    ("diff-uncommitted", "Diff : non commité"),
    ("diff-turn", "Diff : dernier tour"),
    ("diff-branch", "Diff : branche vs base"),
    ("diff-commits", "Diff : commits"),
    ("files", "Ouvrir le panneau Fichiers"),
    ("activity", "Ouvrir le panneau Activité"),
    ("terminal", "Ouvrir le panneau Terminal"),
    ("subagents", "Ouvrir le panneau Sous-agents"),
    ("checkpoints", "Ouvrir le panneau Checkpoints"),
    ("settings", "Ouvrir les Paramètres"),
    ("restart-session", "Redémarrer la session agent du thread"),
    ("commit", "Committer les modifications"),
    ("push", "Push de la branche"),
    ("pr", "Créer une pull request"),
    ("refresh", "Recharger projets / providers / threads"),
    (
        "search",
        "Rechercher dans le projet courant (threads & messages)",
    ),
    ("search-transcript", "Rechercher dans le transcript"),
    ("rename", "Renommer le thread"),
    ("pin", "Épingler / désépingler le thread"),
    ("settle", "Marquer terminé / rouvrir le thread"),
    ("snooze", "Mettre en pause 1 heure"),
    ("wake", "Réveiller le thread"),
    ("archive", "Archiver le thread"),
    ("unarchive", "Désarchiver le thread"),
    ("mark-read", "Marquer comme lu"),
    ("undo", "Annuler la dernière action"),
    ("stash", "Stasher / restaurer le brouillon"),
    ("attach-file", "Attacher un fichier au message"),
    ("toggle-zen", "Basculer le mode Zen"),
    ("toggle-tools", "Afficher / masquer les appels d'outils"),
    ("toggle-thinking", "Afficher / masquer la réflexion"),
    ("help", "Aide et raccourcis"),
    ("quit", "Quitter"),
];

pub fn palette_items(app: &App) -> Vec<PaletteItem> {
    let query = app.palette.query.trim().to_lowercase();
    let mut items = Vec::new();
    match app.palette.mode {
        PaletteMode::Commands => {
            for (id, label) in COMMANDS {
                let haystack = format!("{id} {label}").to_lowercase();
                if query.is_empty() || fuzzy_match(&haystack, &query) {
                    items.push(PaletteItem {
                        label: (*label).to_owned(),
                        detail: format!("commande · {id}"),
                        kind: PaletteItemKind::Command(id),
                    });
                }
            }
            for project in &app.projects {
                let is_current = app.current_project_id == Some(project.id);
                let label = if is_current {
                    format!("Projet : {} (courant)", project.name)
                } else {
                    format!("Projet : {}", project.name)
                };
                let haystack = format!(
                    "projet project {} {} {}",
                    project.name,
                    project.path,
                    App::project_kind(project)
                )
                .to_lowercase();
                if query.is_empty() || fuzzy_match(&haystack, &query) {
                    items.push(PaletteItem {
                        label,
                        detail: format!(
                            "projet · {} · {}",
                            App::project_kind(project),
                            project.path
                        ),
                        kind: PaletteItemKind::Project(project.id),
                    });
                }
            }
            for thread in &app.threads {
                let haystack = thread.title.to_lowercase();
                if query.is_empty() || fuzzy_match(&haystack, &query) {
                    items.push(PaletteItem {
                        label: thread.title.clone(),
                        detail: format!("thread · {}", thread.provider_id),
                        kind: PaletteItemKind::Thread(thread.id),
                    });
                }
            }
            if !query.is_empty() {
                items.push(PaletteItem {
                    label: format!(
                        "Rechercher dans le projet courant : « {} »",
                        app.palette.query.trim()
                    ),
                    detail: "recherche projet".to_owned(),
                    kind: PaletteItemKind::SearchAll(app.palette.query.trim().to_owned()),
                });
            }
        }
        PaletteMode::Search => {
            if let Some(result) = &app.search_result {
                for hit in &result.hits {
                    let title = app
                        .threads
                        .iter()
                        .find(|thread| thread.id == hit.thread_id)
                        .map(|thread| thread.title.clone())
                        .unwrap_or_else(|| hit.thread_id.to_string());
                    items.push(PaletteItem {
                        label: format!("{title} — {}", hit.snippet),
                        detail: format!("{:?}", hit.kind),
                        kind: PaletteItemKind::SearchHit(hit.thread_id, hit.message_id),
                    });
                }
                for thread in &result.threads {
                    if !items.iter().any(|item| {
                        matches!(item.kind, PaletteItemKind::SearchHit(id, _) if id == thread.id)
                    }) {
                        items.push(PaletteItem {
                            label: thread.title.clone(),
                            detail: "thread".to_owned(),
                            kind: PaletteItemKind::Thread(thread.id),
                        });
                    }
                }
            }
        }
    }
    items
}

pub fn fuzzy_match(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if haystack.contains(needle) {
        return true;
    }
    let mut chars = haystack.chars();
    needle
        .chars()
        .all(|needle_char| chars.any(|candidate| candidate.eq_ignore_ascii_case(&needle_char)))
}
