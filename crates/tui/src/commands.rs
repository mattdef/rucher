use std::hash::{Hash, Hasher};

use rucher_protocol::ProviderCommand;

use crate::state::{App, Focus, Overlay, PaletteCache, PaletteItem, PaletteItemKind, PaletteMode};

/// Registre central des commandes (source de vérité pour la palette et l'aide).
pub const COMMANDS: &[(&str, &str)] = &[
    ("new-thread", "Nouveau thread"),
    (
        "new-thread-form",
        "Nouveau thread (choisir agent / modèle / worktree)",
    ),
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
    ("setup", "Configurer providers, CLI et agents"),
    ("restart-session", "Redémarrer la session agent du thread"),
    ("commit", "Committer les modifications"),
    ("push", "Push de la branche"),
    ("pr", "Créer une pull request"),
    ("export", "Exporter le thread (Markdown/JSON)"),
    ("refresh", "Recharger projets / providers / threads"),
    (
        "search",
        "Rechercher dans tous les projets (threads & messages)",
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
    ("quit", "Quitter l'application (/exit)"),
];

/// Cible d'exécution d'une commande slash du composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlashAction {
    /// Commande du registre `COMMANDS` (même exécution que la palette).
    Command(&'static str),
    /// Panneau Diff, avec le périmètre passé en argument.
    Diff,
    /// Recherche dans tous les projets, avec la requête passée en argument.
    Search,
    /// Export du thread courant, format passé en argument (`json` ou Markdown).
    Export,
    /// Nouveau thread : création directe, ou formulaire selon l'argument
    /// (`[agent]`, `--choisir`, les deux ou aucun).
    NewThread,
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
        Some("[agent] | --choisir"),
        "Nouveau thread",
        SlashAction::NewThread,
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
        "setup",
        &["config"],
        None,
        "Configurer providers, CLI et agents",
        SlashAction::Command("setup"),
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
        "Rechercher dans tous les projets",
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
    slash(
        "export",
        &[],
        Some("[md|json]"),
        "Exporter le thread (Markdown/JSON)",
        SlashAction::Export,
    ),
    slash(
        "exit",
        &["quit"],
        None,
        "Quitter l'application",
        SlashAction::Command("quit"),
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
    if app.focus != Focus::Composer
        || app.overlay != Overlay::None
        || app.queue_state.edit_run.is_some()
    {
        return None;
    }
    slash_query(&app.composer.text)
}

/// Mention `@fichier` en cours de saisie dans le composer : le token délimité
/// par des blancs qui contient le curseur et commence par `@`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MentionQuery<'a> {
    /// Texte déjà tapé entre le `@` et le curseur (sans le `@`).
    pub query: &'a str,
    /// Offset d'octets du `@` dans le texte du composer.
    pub token_start: usize,
    /// Fin (exclusive) du token, au prochain blanc ou à la fin du texte.
    pub token_end: usize,
}

/// Détecte la mention active sous le curseur dans `text`.
///
/// Le token est celui délimité par des blancs contenant le curseur : il doit
/// commencer par `@` (début de texte ou juste après un blanc, donc `foo@bar`
/// ne déclenche rien). Le curseur peut être au milieu du token ; `query` ne
/// couvre alors que le texte entre le `@` et le curseur.
pub fn mention_query_at(text: &str, cursor: usize) -> Option<MentionQuery<'_>> {
    let mut cursor = cursor.min(text.len());
    while cursor > 0 && !text.is_char_boundary(cursor) {
        cursor -= 1;
    }
    // Début du token : juste après le dernier blanc avant le curseur.
    let mut token_start = 0;
    for (index, ch) in text[..cursor].char_indices().rev() {
        if ch.is_whitespace() {
            token_start = index + ch.len_utf8();
            break;
        }
    }
    if !text[token_start..cursor].starts_with('@') {
        return None;
    }
    // Fin du token : au prochain blanc à partir du curseur (ou fin de texte).
    let mut token_end = cursor;
    for (offset, ch) in text[cursor..].char_indices() {
        if ch.is_whitespace() {
            break;
        }
        token_end = cursor + offset + ch.len_utf8();
    }
    Some(MentionQuery {
        query: &text[token_start + 1..cursor],
        token_start,
        token_end,
    })
}

/// Requête du menu de mentions `@fichier` affiché au-dessus du composer, si actif.
///
/// Mêmes conditions que le menu slash (focus composer, aucun overlay, pas
/// d'édition de file), plus : un thread doit être sélectionné (son workspace
/// fournit les fichiers) et le token courant ne doit pas avoir été fermé par
/// `Échap` (`mention_dismissed_at`).
pub fn mention_menu_query(app: &App) -> Option<MentionQuery<'_>> {
    if app.focus != Focus::Composer
        || app.overlay != Overlay::None
        || app.queue_state.edit_run.is_some()
    {
        return None;
    }
    app.selected_thread()?;
    let query = mention_query_at(&app.composer.text, app.composer.cursor)?;
    if app.composer.mention_dismissed_at == Some(query.token_start) {
        return None;
    }
    Some(query)
}

/// Rang de pertinence d'un chemin pour la requête (minuscules), du meilleur au
/// moins bon : exact > nom préfixe > chemin préfixe > nom contient >
/// chemin contient > fuzzy sur le chemin.
fn mention_match_rank(path: &str, needle: &str) -> Option<u8> {
    if needle.is_empty() {
        return Some(0);
    }
    let lower_path = path.to_lowercase();
    let name = lower_path.rsplit('/').next().unwrap_or(&lower_path);
    if lower_path == needle || name == needle {
        Some(0)
    } else if name.starts_with(needle) {
        Some(1)
    } else if lower_path.starts_with(needle) {
        Some(2)
    } else if name.contains(needle) {
        Some(3)
    } else if lower_path.contains(needle) {
        Some(4)
    } else if fuzzy_match(&lower_path, needle) {
        Some(5)
    } else {
        None
    }
}

/// Fichiers proposés pour la requête de mention : filtrés et triés par
/// pertinence (voir `mention_match_rank`), à rang égal dans l'ordre d'origine.
/// Requête vide = tous les fichiers, dans l'ordre reçu.
pub fn mention_suggestions<'a>(files: &'a [String], query: &str) -> Vec<&'a str> {
    let needle = query.to_lowercase();
    let mut candidates: Vec<(u8, usize, &'a str)> = files
        .iter()
        .enumerate()
        .filter_map(|(index, path)| {
            mention_match_rank(path, &needle).map(|rank| (rank, index, path.as_str()))
        })
        .collect();
    candidates.sort_by_key(|(rank, index, _)| (*rank, *index));
    candidates.into_iter().map(|(_, _, path)| path).collect()
}

/// Origine d'une suggestion du menu slash (priorité décroissante dans cet ordre).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlashSource {
    Builtin,
    Template,
    Provider,
}

impl SlashSource {
    fn order(self) -> u8 {
        match self {
            Self::Builtin => 0,
            Self::Template => 1,
            Self::Provider => 2,
        }
    }
}

/// Suggestion présentée dans le menu slash du composer (type possédé, toutes sources).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashSuggestion {
    pub name: String,
    pub aliases: Vec<String>,
    pub args: Option<String>,
    pub description: String,
    pub source: SlashSource,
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

/// Normalise un nom de commande slash : trim, `/` initial toléré, minuscules.
fn normalize_slash_name(name: &str) -> String {
    name.trim().trim_start_matches('/').trim().to_lowercase()
}

/// Suggestions du menu slash pour la requête : commandes intégrées, gabarits
/// locaux et commandes du provider, filtrées/triées par pertinence
/// (exact/préfixe/contient/fuzzy), dédupliquées par nom avec priorité
/// Builtin > Template > Provider, puis triées par (rang, ordre source, index).
pub fn slash_suggestions(app: &App, query: &str) -> Vec<SlashSuggestion> {
    let needle = query.trim().trim_start_matches('/').to_lowercase();
    // (rang, ordre source, index, suggestion) ; collectés dans l'ordre de priorité.
    let mut candidates: Vec<(u8, u8, usize, SlashSuggestion)> = Vec::new();
    for (index, command) in SLASH_COMMANDS.iter().enumerate() {
        let mut best = slash_match_rank(command.name, &needle);
        for alias in command.aliases {
            if let Some(rank) = slash_match_rank(alias, &needle) {
                best = Some(best.map_or(rank, |current| current.min(rank)));
            }
        }
        if let Some(rank) = best {
            candidates.push((
                rank,
                SlashSource::Builtin.order(),
                index,
                SlashSuggestion {
                    name: command.name.to_owned(),
                    aliases: command
                        .aliases
                        .iter()
                        .map(|alias| alias.to_string())
                        .collect(),
                    args: command.args.map(str::to_owned),
                    description: command.description.to_owned(),
                    source: SlashSource::Builtin,
                },
            ));
        }
    }
    for (index, template) in app.templates.iter().enumerate() {
        if let Some(rank) = slash_match_rank(&template.name, &needle) {
            candidates.push((
                rank,
                SlashSource::Template.order(),
                index,
                SlashSuggestion {
                    name: template.name.clone(),
                    aliases: Vec::new(),
                    args: template.argument_hint.clone(),
                    description: template.description.clone(),
                    source: SlashSource::Template,
                },
            ));
        }
    }
    for (index, command) in app.provider_commands.iter().enumerate() {
        let name = command
            .name
            .trim()
            .trim_start_matches('/')
            .trim()
            .to_owned();
        if let Some(rank) = slash_match_rank(&name, &needle) {
            candidates.push((
                rank,
                SlashSource::Provider.order(),
                index,
                SlashSuggestion {
                    name,
                    aliases: Vec::new(),
                    args: command.input_hint.clone(),
                    description: command.description.clone(),
                    source: SlashSource::Provider,
                },
            ));
        }
    }
    // Déduplication par nom (insensible à la casse) : la collecte suit déjà
    // l'ordre de priorité, le premier candidat retenu gagne.
    let mut seen = std::collections::HashSet::new();
    let mut retained: Vec<(u8, u8, usize, SlashSuggestion)> = candidates
        .into_iter()
        .filter(|(_, _, _, suggestion)| seen.insert(suggestion.name.to_lowercase()))
        .collect();
    retained.sort_by_key(|(rank, order, index, _)| (*rank, *order, *index));
    retained
        .into_iter()
        .map(|(_, _, _, suggestion)| suggestion)
        .collect()
}

/// Retrouve un gabarit par son nom (insensible à la casse, `/` initial toléré).
pub fn find_template<'a>(app: &'a App, name: &str) -> Option<&'a crate::templates::PromptTemplate> {
    let needle = normalize_slash_name(name);
    app.templates
        .iter()
        .find(|template| normalize_slash_name(&template.name) == needle)
}

/// Retrouve une commande du provider par son nom (insensible à la casse,
/// `/` initial toléré, dans la requête comme dans le nom annoncé).
pub fn find_provider_command<'a>(app: &'a App, name: &str) -> Option<&'a ProviderCommand> {
    let needle = normalize_slash_name(name);
    app.provider_commands
        .iter()
        .find(|command| normalize_slash_name(&command.name) == needle)
}

/// Argument analysé de `/new` : agent éventuel et ouverture du formulaire.
/// L'agent n'est pas validé ici (fonction pure) : l'appelant vérifie son
/// existence dans `app.agents` en mode direct.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewThreadArgs {
    pub agent: Option<String>,
    pub form: bool,
}

/// Analyse l'argument de `/new` : `[agent]`, `--choisir`, les deux (dans un
/// ordre quelconque) ou aucun. Le premier jeton hors `--choisir` est l'agent,
/// les jetons supplémentaires sont ignorés.
pub fn parse_new_thread_args(argument: &str) -> NewThreadArgs {
    let mut args = NewThreadArgs::default();
    for token in argument.split_whitespace() {
        if token == "--choisir" {
            args.form = true;
        } else if args.agent.is_none() {
            args.agent = Some(token.to_owned());
        }
    }
    args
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

/// Empreinte du contexte déterminant les éléments de la palette (mode,
/// requête, projets, threads affichés, résultats de recherche globale).
fn palette_cache_key(app: &App) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    match app.palette.mode {
        PaletteMode::Commands => 0u8.hash(&mut hasher),
        PaletteMode::Search => 1u8.hash(&mut hasher),
    }
    app.palette.query.hash(&mut hasher);
    app.current_project_id.hash(&mut hasher);
    app.projects.len().hash(&mut hasher);
    for project in &app.projects {
        project.id.hash(&mut hasher);
        project.name.hash(&mut hasher);
        project.path.hash(&mut hasher);
        project.is_git.hash(&mut hasher);
    }
    app.threads.len().hash(&mut hasher);
    for thread in &app.threads {
        thread.id.hash(&mut hasher);
        thread.title.hash(&mut hasher);
        thread.provider_id.hash(&mut hasher);
        thread.project_id.hash(&mut hasher);
    }
    if app.palette.mode == PaletteMode::Search {
        match &app.search_result {
            Some(result) => {
                1u8.hash(&mut hasher);
                for thread in &result.threads {
                    thread.id.hash(&mut hasher);
                    thread.title.hash(&mut hasher);
                    thread.provider_id.hash(&mut hasher);
                    thread.project_id.hash(&mut hasher);
                }
                result.hits.len().hash(&mut hasher);
                for hit in &result.hits {
                    hit.thread_id.hash(&mut hasher);
                    hit.message_id.hash(&mut hasher);
                    format!("{:?}", hit.kind).hash(&mut hasher);
                    hit.snippet.hash(&mut hasher);
                }
            }
            None => 0u8.hash(&mut hasher),
        }
    }
    hasher.finish()
}

/// Éléments de la palette, mis en cache dans l'état de la palette : les
/// appels répétés par frame ne reconstruisent la liste que si le contexte
/// (mode, requête, projets, threads, recherche) a changé.
pub fn palette_items(app: &mut App) -> &[PaletteItem] {
    let key = palette_cache_key(app);
    if app
        .palette
        .cache
        .as_ref()
        .is_some_and(|cache| cache.key == key)
    {
        return &app.palette.cache.as_ref().expect("cache palette").items;
    }
    let items = build_palette_items(app);
    app.palette.cache = Some(PaletteCache { key, items });
    &app.palette.cache.as_ref().expect("cache palette").items
}

fn build_palette_items(app: &App) -> Vec<PaletteItem> {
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
                        "Rechercher dans tous les projets : « {} »",
                        app.palette.query.trim()
                    ),
                    detail: "recherche globale".to_owned(),
                    kind: PaletteItemKind::SearchAll(app.palette.query.trim().to_owned()),
                });
            }
        }
        PaletteMode::Search => {
            if let Some(result) = &app.search_result {
                // Résumé d'un thread de résultat : d'abord ceux de la recherche
                // (tous projets), puis ceux du projet courant.
                let summary_for = |thread_id: rucher_protocol::ThreadId| {
                    result
                        .threads
                        .iter()
                        .find(|thread| thread.id == thread_id)
                        .or_else(|| app.threads.iter().find(|thread| thread.id == thread_id))
                };
                let project_label = |project_id: rucher_protocol::ProjectId| {
                    app.projects
                        .iter()
                        .find(|project| project.id == project_id)
                        .map(|project| project.name.clone())
                };
                for hit in &result.hits {
                    let summary = summary_for(hit.thread_id);
                    let title = summary
                        .map(|thread| thread.title.clone())
                        .unwrap_or_else(|| hit.thread_id.to_string());
                    let detail = match summary.and_then(|thread| project_label(thread.project_id)) {
                        Some(project) => format!("{:?} · {project}", hit.kind),
                        None => format!("{:?}", hit.kind),
                    };
                    items.push(PaletteItem {
                        label: format!("{title} — {}", hit.snippet),
                        detail,
                        kind: PaletteItemKind::SearchHit(hit.thread_id, hit.message_id),
                    });
                }
                for thread in &result.threads {
                    if !items.iter().any(|item| {
                        matches!(item.kind, PaletteItemKind::SearchHit(id, _) if id == thread.id)
                    }) {
                        let detail = match project_label(thread.project_id) {
                            Some(project) => format!("thread · {project}"),
                            None => "thread".to_owned(),
                        };
                        items.push(PaletteItem {
                            label: thread.title.clone(),
                            detail,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_thread_args_parsing_covers_all_forms() {
        assert_eq!(
            parse_new_thread_args(""),
            NewThreadArgs {
                agent: None,
                form: false
            },
            "vide : création directe avec l'agent par défaut"
        );
        assert_eq!(
            parse_new_thread_args("  explorer  "),
            NewThreadArgs {
                agent: Some("explorer".to_owned()),
                form: false
            },
            "agent seul : création directe avec cet agent"
        );
        assert_eq!(
            parse_new_thread_args("--choisir"),
            NewThreadArgs {
                agent: None,
                form: true
            },
            "--choisir seul : formulaire"
        );
        assert_eq!(
            parse_new_thread_args("explorer --choisir"),
            NewThreadArgs {
                agent: Some("explorer".to_owned()),
                form: true
            },
            "agent + --choisir"
        );
        assert_eq!(
            parse_new_thread_args("--choisir explorer"),
            NewThreadArgs {
                agent: Some("explorer".to_owned()),
                form: true
            },
            "--choisir avant l'agent"
        );
        // L'agent inconnu est analysé tel quel : c'est la validation contre
        // `app.agents` (mode direct) qui le rejette, pas le parsing.
        assert_eq!(
            parse_new_thread_args("inconnu"),
            NewThreadArgs {
                agent: Some("inconnu".to_owned()),
                form: false
            }
        );
    }
}
