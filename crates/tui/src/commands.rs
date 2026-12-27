use crate::state::{App, Focus, Overlay, PaletteItem, PaletteItemKind, PaletteMode};

/// Registre central des commandes (source de vérité pour la palette et l'aide).
pub const COMMANDS: &[(&str, &str)] = &[
    ("new-thread", "Nouveau thread"),
    ("add-project", "Ajouter un projet"),
    ("projects", "Changer de projet courant"),
    ("thread-settings", "Modifier modèle / mode / provider"),
    ("queue", "Gérer la file de messages"),
    (
        "message-actions",
        "Actions sur les messages (fork, rewind, citer, copier)",
    ),
    ("copy-response", "Copier la dernière réponse de l'assistant"),
    ("copy-composer", "Copier le texte du composer"),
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

/// Cible d'exécution d'une commande slash du composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlashAction {
    /// Commande du registre `COMMANDS` (même exécution que la palette).
    Command(&'static str),
    /// Panneau Diff, avec le périmètre passé en argument.
    Diff,
    /// Recherche dans le projet courant, avec la requête passée en argument.
    Search,
}

/// Définition d'une commande slash reconnue dans le composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlashCommand {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub args: Option<&'static str>,
    pub description: &'static str,
    pub action: SlashAction,
}

const fn slash(
    name: &'static str,
    aliases: &'static [&'static str],
    args: Option<&'static str>,
    description: &'static str,
    action: SlashAction,
) -> SlashCommand {
    SlashCommand {
        name,
        aliases,
        args,
        description,
        action,
    }
}

/// Registre des commandes slash (source de vérité pour le menu du composer et l'exécution).
pub const SLASH_COMMANDS: &[SlashCommand] = &[
    slash(
        "help",
        &[],
        None,
        "Aide et raccourcis",
        SlashAction::Command("help"),
    ),
    slash(
        "new",
        &[],
        None,
        "Nouveau thread",
        SlashAction::Command("new-thread"),
    ),
    slash(
        "projet",
        &["projects"],
        None,
        "Changer de projet courant",
        SlashAction::Command("projects"),
    ),
    slash(
        "diff",
        &[],
        Some("[turn|branch|commits]"),
        "Ouvrir le panneau Diff",
        SlashAction::Diff,
    ),
    slash(
        "files",
        &[],
        None,
        "Ouvrir le panneau Fichiers",
        SlashAction::Command("files"),
    ),
    slash(
        "activity",
        &[],
        None,
        "Ouvrir le panneau Activité",
        SlashAction::Command("activity"),
    ),
    slash(
        "terminal",
        &[],
        None,
        "Ouvrir le panneau Terminal",
        SlashAction::Command("terminal"),
    ),
    slash(
        "settings",
        &[],
        None,
        "Ouvrir les Paramètres",
        SlashAction::Command("settings"),
    ),
    slash(
        "model",
        &["mode"],
        None,
        "Modifier modèle / mode / provider",
        SlashAction::Command("thread-settings"),
    ),
    slash(
        "stop",
        &[],
        None,
        "Arrêter le run courant",
        SlashAction::Command("stop"),
    ),
    slash(
        "queue",
        &[],
        None,
        "Gérer la file de messages",
        SlashAction::Command("queue"),
    ),
    slash(
        "fork",
        &[],
        None,
        "Forker le thread courant",
        SlashAction::Command("fork"),
    ),
    slash(
        "rewind",
        &[],
        None,
        "Rewind au dernier message utilisateur",
        SlashAction::Command("rewind"),
    ),
    slash(
        "rollback",
        &[],
        None,
        "Rollback au dernier checkpoint",
        SlashAction::Command("rollback"),
    ),
    slash(
        "search",
        &[],
        Some("<requête>"),
        "Rechercher dans le projet courant",
        SlashAction::Search,
    ),
    slash(
        "tools",
        &[],
        None,
        "Afficher / masquer les appels d'outils",
        SlashAction::Command("toggle-tools"),
    ),
    slash(
        "thinking",
        &["reflexion", "réflexion"],
        None,
        "Afficher / masquer la réflexion",
        SlashAction::Command("toggle-thinking"),
    ),
    slash(
        "zen",
        &[],
        None,
        "Basculer le mode Zen",
        SlashAction::Command("toggle-zen"),
    ),
];

/// Extrait la requête de commande slash d'un texte de composer.
///
/// Retourne `Some(query)` uniquement si le texte (espaces de tête ignorés)
/// commence par `/` et ne contient aucun blanc ensuite : la commande est encore
/// en cours de saisie, sans argument.
pub fn slash_query(text: &str) -> Option<&str> {
    let rest = text.trim_start().strip_prefix('/')?;
    if rest.chars().any(char::is_whitespace) {
        return None;
    }
    Some(rest)
}

/// Requête du menu de commandes slash affiché au-dessus du composer, si actif.
pub fn slash_menu_query(app: &App) -> Option<&str> {
    if app.focus != Focus::Composer || app.overlay != Overlay::None || app.queue_edit_run.is_some()
    {
        return None;
    }
    slash_query(&app.composer.text)
}

fn slash_match_rank(name: &str, needle: &str) -> Option<u8> {
    if needle.is_empty() {
        return Some(0);
    }
    let lower = name.to_lowercase();
    if lower == needle {
        Some(0)
    } else if lower.starts_with(needle) {
        Some(1)
    } else if lower.contains(needle) {
        Some(2)
    } else if fuzzy_match(&lower, needle) {
        Some(3)
    } else {
        None
    }
}

/// Commandes slash correspondant à la requête, triées par pertinence puis ordre du registre.
pub fn slash_suggestions(query: &str) -> Vec<&'static SlashCommand> {
    let needle = query.trim().trim_start_matches('/').to_lowercase();
    let mut matches: Vec<(u8, usize, &'static SlashCommand)> = SLASH_COMMANDS
        .iter()
        .enumerate()
        .filter_map(|(index, command)| {
            let mut best = slash_match_rank(command.name, &needle);
            for alias in command.aliases {
                if let Some(rank) = slash_match_rank(alias, &needle) {
                    best = Some(best.map_or(rank, |current| current.min(rank)));
                }
            }
            best.map(|rank| (rank, index, command))
        })
        .collect();
    matches.sort_by_key(|(rank, index, _)| (*rank, *index));
    matches.into_iter().map(|(_, _, command)| command).collect()
}

/// Retrouve une commande slash par son nom ou un alias (avec ou sans `/`).
pub fn find_slash_command(name: &str) -> Option<&'static SlashCommand> {
    let needle = name.trim().trim_start_matches('/').to_lowercase();
    SLASH_COMMANDS.iter().find(|command| {
        command.name == needle.as_str()
            || command
                .aliases
                .iter()
                .any(|alias| alias.to_lowercase() == needle)
    })
}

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
