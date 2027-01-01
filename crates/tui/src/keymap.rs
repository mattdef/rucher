use std::collections::HashMap;
use std::path::PathBuf;
use std::time::SystemTime;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    Quit,
    Help,
    Palette,
    Search,
    NewThread,
    AddProject,
    SwitchProject,
    TogglePanel,
    NextPanel,
    FocusSidebar,
    FocusTranscript,
    FocusComposer,
    FocusPanel,
    ThreadSettings,
    NextAgent,
    Queue,
    MessageActions,
    Fork,
    Rewind,
    Rollback,
    Stop,
    Refresh,
    Undo,
    Commit,
    Push,
    Pr,
    Diff,
    Files,
    Activity,
    Terminal,
    Checkpoints,
    Settings,
    Stash,
    Copy,
    CopyComposer,
    AttachFile,
    PasteImage,
    Rename,
    Pin,
    Settle,
    Archive,
    Unarchive,
    Snooze,
    Wake,
    MarkRead,
    SearchTranscript,
    ToggleTools,
    ToggleThinking,
    Send,
    Newline,
    Escape,
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
    Enter,
    Tab,
    BackTab,
}

impl Action {
    pub fn name(self) -> &'static str {
        match self {
            Self::Quit => "quit",
            Self::Help => "help",
            Self::Palette => "palette",
            Self::Search => "search",
            Self::NewThread => "newThread",
            Self::AddProject => "addProject",
            Self::SwitchProject => "switchProject",
            Self::TogglePanel => "togglePanel",
            Self::NextPanel => "nextPanel",
            Self::FocusSidebar => "focusSidebar",
            Self::FocusTranscript => "focusTranscript",
            Self::FocusComposer => "focusComposer",
            Self::FocusPanel => "focusPanel",
            Self::ThreadSettings => "threadSettings",
            Self::NextAgent => "nextAgent",
            Self::Queue => "queue",
            Self::MessageActions => "messageActions",
            Self::Fork => "fork",
            Self::Rewind => "rewind",
            Self::Rollback => "rollback",
            Self::Stop => "stop",
            Self::Refresh => "refresh",
            Self::Undo => "undo",
            Self::Commit => "commit",
            Self::Push => "push",
            Self::Pr => "pr",
            Self::Diff => "diff",
            Self::Files => "files",
            Self::Activity => "activity",
            Self::Terminal => "terminal",
            Self::Checkpoints => "checkpoints",
            Self::Settings => "settings",
            Self::Stash => "stash",
            Self::Copy => "copy",
            Self::CopyComposer => "copyComposer",
            Self::AttachFile => "attachFile",
            Self::PasteImage => "pasteImage",
            Self::Rename => "rename",
            Self::Pin => "pin",
            Self::Settle => "settle",
            Self::Archive => "archive",
            Self::Unarchive => "unarchive",
            Self::Snooze => "snooze",
            Self::Wake => "wake",
            Self::MarkRead => "markRead",
            Self::SearchTranscript => "searchTranscript",
            Self::ToggleTools => "toggleTools",
            Self::ToggleThinking => "toggleThinking",
            Self::Send => "send",
            Self::Newline => "newline",
            Self::Escape => "escape",
            Self::Up => "up",
            Self::Down => "down",
            Self::Left => "left",
            Self::Right => "right",
            Self::PageUp => "pageUp",
            Self::PageDown => "pageDown",
            Self::Home => "home",
            Self::End => "end",
            Self::Enter => "enter",
            Self::Tab => "tab",
            Self::BackTab => "backTab",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        ALL_ACTIONS
            .iter()
            .copied()
            .find(|action| action.name() == name)
    }
}

pub const ALL_ACTIONS: &[Action] = &[
    Action::Quit,
    Action::Help,
    Action::Palette,
    Action::Search,
    Action::NewThread,
    Action::AddProject,
    Action::SwitchProject,
    Action::TogglePanel,
    Action::NextPanel,
    Action::FocusSidebar,
    Action::FocusTranscript,
    Action::FocusComposer,
    Action::FocusPanel,
    Action::ThreadSettings,
    Action::NextAgent,
    Action::Queue,
    Action::MessageActions,
    Action::Fork,
    Action::Rewind,
    Action::Rollback,
    Action::Stop,
    Action::Refresh,
    Action::Undo,
    Action::Commit,
    Action::Push,
    Action::Pr,
    Action::Diff,
    Action::Files,
    Action::Activity,
    Action::Terminal,
    Action::Checkpoints,
    Action::Settings,
    Action::Stash,
    Action::Copy,
    Action::CopyComposer,
    Action::AttachFile,
    Action::PasteImage,
    Action::Rename,
    Action::Pin,
    Action::Settle,
    Action::Archive,
    Action::Unarchive,
    Action::Snooze,
    Action::Wake,
    Action::MarkRead,
    Action::SearchTranscript,
    Action::ToggleTools,
    Action::ToggleThinking,
    Action::Send,
    Action::Newline,
    Action::Escape,
    Action::Up,
    Action::Down,
    Action::Left,
    Action::Right,
    Action::PageUp,
    Action::PageDown,
    Action::Home,
    Action::End,
    Action::Enter,
    Action::Tab,
    Action::BackTab,
];

#[derive(Debug, Clone)]
pub struct Keymap {
    bindings: HashMap<Action, String>,
    pub load_error: Option<String>,
}

/// Raccourci de collage par défaut : Windows Terminal intercepte `Ctrl+V`
/// (`Terminal.PasteFromClipboard`), donc `Alt+V` sous Windows.
#[cfg(windows)]
const DEFAULT_PASTE_IMAGE_CHORD: &str = "alt+v";
#[cfg(not(windows))]
const DEFAULT_PASTE_IMAGE_CHORD: &str = "ctrl+v";

impl Keymap {
    pub fn load_default() -> Self {
        let mut bindings = HashMap::new();
        let defaults: &[(Action, &str)] = &[
            (Action::Help, "?"),
            (Action::Palette, "ctrl+k"),
            (Action::Search, "ctrl+f"),
            (Action::NewThread, "ctrl+n"),
            (Action::AddProject, "ctrl+p"),
            (Action::SwitchProject, "ctrl+e"),
            (Action::TogglePanel, "f2"),
            (Action::NextPanel, "f3"),
            (Action::FocusSidebar, "f4"),
            (Action::FocusTranscript, "f5"),
            (Action::FocusComposer, "f6"),
            (Action::FocusPanel, "f7"),
            (Action::ThreadSettings, "ctrl+m"),
            (Action::NextAgent, "backtab"),
            (Action::Queue, "ctrl+q"),
            (Action::MessageActions, "ctrl+o"),
            (Action::Fork, "ctrl+b"),
            (Action::Rewind, "ctrl+r"),
            (Action::Rollback, "ctrl+g"),
            (Action::Stop, "ctrl+x"),
            (Action::Refresh, "f8"),
            (Action::Undo, "ctrl+z"),
            (Action::Commit, "c"),
            (Action::Push, "p"),
            (Action::Pr, "P"),
            (Action::Diff, "d"),
            (Action::Files, "e"),
            (Action::Activity, "a"),
            (Action::Terminal, "t"),
            (Action::Checkpoints, "k"),
            (Action::Settings, "s"),
            (Action::Stash, "ctrl+s"),
            (Action::Copy, "ctrl+c"),
            (Action::CopyComposer, "ctrl+y"),
            (Action::AttachFile, "ctrl+a"),
            (Action::PasteImage, DEFAULT_PASTE_IMAGE_CHORD),
            (Action::Rename, "r"),
            (Action::Pin, "!"),
            (Action::Settle, "z"),
            (Action::Archive, "x"),
            (Action::Unarchive, "u"),
            (Action::Snooze, "n"),
            (Action::Wake, "w"),
            (Action::MarkRead, "m"),
            (Action::SearchTranscript, "/"),
            (Action::ToggleTools, "f9"),
            (Action::ToggleThinking, "f10"),
            (Action::Send, "enter"),
            (Action::Newline, "shift+enter"),
            (Action::Escape, "esc"),
            (Action::Up, "up"),
            (Action::Down, "down"),
            (Action::Left, "left"),
            (Action::Right, "right"),
            (Action::PageUp, "pageup"),
            (Action::PageDown, "pagedown"),
            (Action::Home, "home"),
            (Action::End, "end"),
            (Action::Enter, "enter"),
            (Action::Tab, "tab"),
            (Action::BackTab, "backtab"),
        ];
        for (action, key) in defaults {
            bindings.insert(*action, (*key).to_owned());
        }
        let mut keymap = Self {
            bindings,
            load_error: None,
        };
        keymap.apply_user_config();
        keymap
    }

    fn apply_user_config(&mut self) {
        let Some(path) = config_dir().map(|dir| dir.join("keybindings.toml")) else {
            return;
        };
        if !path.exists() {
            return;
        }
        let source = match std::fs::read_to_string(&path) {
            Ok(source) => source,
            Err(err) => {
                self.load_error = Some(format!("keybindings.toml illisible: {err}"));
                return;
            }
        };
        let value: toml::Value = match source.parse() {
            Ok(value) => value,
            Err(err) => {
                self.load_error = Some(format!("keybindings.toml invalide: {err}"));
                return;
            }
        };
        let Some(keys) = value.get("keys").and_then(toml::Value::as_table) else {
            return;
        };
        for (name, value) in keys {
            let Some(action) = Action::from_name(name) else {
                continue;
            };
            if let Some(chord) = value.as_str() {
                self.bindings.insert(action, normalize_chord(chord));
            }
        }
    }

    pub fn matches(&self, action: Action, key: KeyEvent) -> bool {
        self.bindings
            .get(&action)
            .is_some_and(|chord| chord == &key_chord(key))
    }

    pub fn chord(&self, action: Action) -> &str {
        self.bindings.get(&action).map(String::as_str).unwrap_or("")
    }

    pub fn describe(&self, action: Action) -> String {
        self.chord(action).to_owned()
    }
}

/// Vrai si les modificateurs autorisent la saisie d'un caractère.
///
/// Sous Windows, AltGr est rapporté par crossterm comme `CONTROL | ALT` :
/// sans ce cas particulier, les caractères AltGr (`@`, `\`, `{`, `[`, `|`,
/// `~`, `#`, `^`, `` ` ``, `]`, `€` sur AZERTY) seraient rejetés.
pub fn is_text_input(modifiers: KeyModifiers) -> bool {
    let ctrl = modifiers.contains(KeyModifiers::CONTROL);
    let alt = modifiers.contains(KeyModifiers::ALT);
    (!ctrl && !alt) || (ctrl && alt)
}

pub fn key_chord(key: KeyEvent) -> String {
    let mut parts = Vec::new();
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        parts.push("ctrl".to_owned());
    }
    if key.modifiers.contains(KeyModifiers::ALT) {
        parts.push("alt".to_owned());
    }
    // `BackTab` arrive souvent avec SHIFT (Maj+Tab réel) : ne pas ajouter le
    // préfixe, sinon le chord vaudrait "shift+backtab" et ne matcherait pas
    // le binding par défaut "backtab".
    if key.modifiers.contains(KeyModifiers::SHIFT)
        && !matches!(key.code, KeyCode::Char(_) | KeyCode::BackTab)
    {
        parts.push("shift".to_owned());
    }
    let code = match key.code {
        KeyCode::Char('\n' | '\r') => "enter".to_owned(),
        KeyCode::Char('\t') => "tab".to_owned(),
        KeyCode::Char(ch) => ch.to_lowercase().to_string(),
        KeyCode::Enter => "enter".to_owned(),
        KeyCode::Esc => "esc".to_owned(),
        KeyCode::Tab => "tab".to_owned(),
        KeyCode::BackTab => "backtab".to_owned(),
        KeyCode::Backspace => "backspace".to_owned(),
        KeyCode::Delete => "delete".to_owned(),
        KeyCode::Up => "up".to_owned(),
        KeyCode::Down => "down".to_owned(),
        KeyCode::Left => "left".to_owned(),
        KeyCode::Right => "right".to_owned(),
        KeyCode::Home => "home".to_owned(),
        KeyCode::End => "end".to_owned(),
        KeyCode::PageUp => "pageup".to_owned(),
        KeyCode::PageDown => "pagedown".to_owned(),
        KeyCode::F(n) => format!("f{n}"),
        other => format!("{other:?}").to_lowercase(),
    };
    parts.push(code);
    parts.join("+")
}

fn normalize_chord(chord: &str) -> String {
    let mut parts: Vec<String> = chord
        .split('+')
        .map(|part| part.trim().to_lowercase())
        .collect();
    // Maj+Tab peut s'écrire "shift+tab" ou "shift+backtab" dans
    // keybindings.toml : normaliser vers "backtab" (le chord produit par
    // `key_chord` pour `KeyCode::BackTab`, avec ou sans SHIFT).
    if parts.as_slice() == ["shift", "tab"] {
        return "backtab".to_owned();
    }
    if parts.last().is_some_and(|last| last == "backtab") {
        parts.retain(|part| part != "shift");
    }
    parts.join("+")
}

/// Formate un accord pour l'affichage (`ctrl+k` -> `Ctrl+K`, `shift+enter` -> `Maj+Entrée`).
pub fn display_chord(chord: &str) -> String {
    if chord.is_empty() {
        return "-".to_owned();
    }
    chord
        .split('+')
        .map(|part| match part {
            "ctrl" => "Ctrl".to_owned(),
            "alt" => "Alt".to_owned(),
            "shift" => "Maj".to_owned(),
            "enter" => "Entrée".to_owned(),
            "esc" => "Échap".to_owned(),
            "tab" => "Tab".to_owned(),
            "backtab" => "Maj+Tab".to_owned(),
            "backspace" => "Retour".to_owned(),
            "delete" => "Suppr".to_owned(),
            "up" => "↑".to_owned(),
            "down" => "↓".to_owned(),
            "left" => "←".to_owned(),
            "right" => "→".to_owned(),
            "pageup" => "PgHaut".to_owned(),
            "pagedown" => "PgBas".to_owned(),
            "home" => "Début".to_owned(),
            "end" => "Fin".to_owned(),
            single if single.chars().count() == 1 => single.to_uppercase(),
            fkey if fkey.starts_with('f') && fkey[1..].chars().all(|c| c.is_ascii_digit()) => {
                fkey.to_uppercase()
            }
            other => other.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("+")
}

/// Libellé lisible d'une action pour l'écran d'aide.
pub fn action_label(action: Action) -> &'static str {
    match action {
        Action::Quit => "Quitter l'application (commande /exit)",
        Action::Help => "Afficher l'aide",
        Action::Palette => "Palette de commandes",
        Action::Search => "Rechercher dans tous les projets",
        Action::NewThread => "Nouveau thread",
        Action::AddProject => "Ajouter un projet",
        Action::SwitchProject => "Changer de projet courant",
        Action::TogglePanel => "Afficher / masquer le panneau Diff",
        Action::NextPanel => "Panneau suivant",
        Action::FocusSidebar => "Focus sur la liste des threads",
        Action::FocusTranscript => "Focus sur le transcript",
        Action::FocusComposer => "Focus sur le composer",
        Action::FocusPanel => "Focus sur le panneau latéral",
        Action::ThreadSettings => "Paramètres du thread (modèle / mode)",
        Action::NextAgent => "Agent suivant (Maj+Tab)",
        Action::Queue => "File de messages",
        Action::MessageActions => "Actions sur les messages",
        Action::Fork => "Forker le thread",
        Action::Rewind => "Rewind conversation",
        Action::Rollback => "Rollback checkpoint",
        Action::Stop => "Arrêter le run en cours",
        Action::Refresh => "Recharger l'état",
        Action::Undo => "Annuler la dernière action",
        Action::Commit => "Committer (contexte diff)",
        Action::Push => "Push (contexte diff)",
        Action::Pr => "Créer une PR (contexte diff)",
        Action::Diff => "Panneau Diff",
        Action::Files => "Panneau Fichiers",
        Action::Activity => "Panneau Activité",
        Action::Terminal => "Panneau Terminal",
        Action::Checkpoints => "Panneau Checkpoints",
        Action::Settings => "Panneau Paramètres",
        Action::Stash => "Stasher / restaurer le brouillon",
        Action::Copy => "Copier la sélection ou le texte actif",
        Action::CopyComposer => "Copier le message du composer",
        Action::AttachFile => "Joindre un fichier",
        Action::PasteImage => "Coller (image du presse-papiers ou texte)",
        Action::Rename => "Renommer (contexte threads)",
        Action::Pin => "Épingler (contexte threads)",
        Action::Settle => "Terminer / rouvrir (contexte threads)",
        Action::Archive => "Archiver (contexte threads)",
        Action::Unarchive => "Désarchiver (contexte threads)",
        Action::Snooze => "Mettre en pause (contexte threads)",
        Action::Wake => "Réveiller (contexte threads)",
        Action::MarkRead => "Marquer comme lu (contexte threads)",
        Action::SearchTranscript => "Rechercher dans le transcript",
        Action::ToggleTools => "Afficher / masquer les appels d'outils",
        Action::ToggleThinking => "Afficher / masquer la réflexion",
        Action::Send => "Envoyer le message",
        Action::Newline => "Nouvelle ligne (Ctrl+Entrée et Alt+Entrée aussi)",
        Action::Escape => "Quitter le focus / fermer",
        Action::Up => "Monter",
        Action::Down => "Descendre",
        Action::Left => "Gauche",
        Action::Right => "Droite",
        Action::PageUp => "Page précédente",
        Action::PageDown => "Page suivante",
        Action::Home => "Début",
        Action::End => "Fin",
        Action::Enter => "Valider",
        Action::Tab => "Champ / focus suivant",
        Action::BackTab => "Champ précédent",
    }
}

pub fn config_dir() -> Option<PathBuf> {
    rucher_protocol::config::resolve_config_dir().ok()
}

/// Fichiers de configuration dont la modification est surveillee.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ConfigChanges {
    pub keybindings: bool,
    pub theme: bool,
}

/// Surveille les mtimes de `keybindings.toml` et `theme.toml`.
///
/// Le veilleur prend un instantane des mtimes a la creation ; `poll()` signale
/// les fichiers crees, supprimes ou modifies depuis l'appel precedent.
#[derive(Debug, Clone)]
pub struct ConfigWatch {
    dir: Option<PathBuf>,
    keybindings: Option<SystemTime>,
    theme: Option<SystemTime>,
}

impl ConfigWatch {
    pub fn new() -> Self {
        Self::with_dir(config_dir())
    }

    pub fn with_dir(dir: Option<PathBuf>) -> Self {
        let mut watch = Self {
            dir,
            keybindings: None,
            theme: None,
        };
        watch.keybindings = watch.mtime("keybindings.toml");
        watch.theme = watch.mtime("theme.toml");
        watch
    }

    fn mtime(&self, name: &str) -> Option<SystemTime> {
        let path = self.dir.as_ref()?.join(name);
        std::fs::metadata(path)
            .ok()
            .and_then(|metadata| metadata.modified().ok())
    }

    pub fn poll(&mut self) -> ConfigChanges {
        let keybindings = self.mtime("keybindings.toml");
        let theme = self.mtime("theme.toml");
        let changes = ConfigChanges {
            keybindings: keybindings != self.keybindings,
            theme: theme != self.theme,
        };
        self.keybindings = keybindings;
        self.theme = theme;
        changes
    }
}

impl Default for ConfigWatch {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newline_defaults_to_shift_enter_with_ctrl_enter_chord() {
        let keymap = Keymap::load_default();
        assert!(keymap.matches(
            Action::Newline,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)
        ));
        assert!(!keymap.matches(
            Action::Newline,
            KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL)
        ));
        assert_eq!(
            key_chord(KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL)),
            "ctrl+enter"
        );
        assert_eq!(display_chord("shift+enter"), "Maj+Entrée");
        assert_eq!(display_chord("ctrl+k"), "Ctrl+K");
    }

    #[test]
    fn copy_composer_is_bound_to_ctrl_y_and_configurable() {
        assert_eq!(Action::CopyComposer.name(), "copyComposer");
        assert_eq!(
            Action::from_name("copyComposer"),
            Some(Action::CopyComposer)
        );
        assert_eq!(
            ALL_ACTIONS
                .iter()
                .filter(|a| **a == Action::CopyComposer)
                .count(),
            1
        );
        assert!(Keymap::load_default().matches(
            Action::CopyComposer,
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL)
        ));
    }

    #[test]
    fn ctrl_c_copies_by_default_and_quit_has_no_default_binding() {
        assert_eq!(Action::Copy.name(), "copy");
        assert_eq!(Action::from_name("copy"), Some(Action::Copy));
        assert_eq!(
            ALL_ACTIONS.iter().filter(|a| **a == Action::Copy).count(),
            1
        );
        let keymap = Keymap::load_default();
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(keymap.matches(Action::Copy, ctrl_c));
        assert!(!keymap.matches(Action::Quit, ctrl_c));
        assert_eq!(keymap.chord(Action::Copy), "ctrl+c");
        assert_eq!(keymap.chord(Action::Quit), "");
    }

    #[test]
    fn paste_image_defaults_to_alt_v_on_windows_and_ctrl_v_elsewhere() {
        let keymap = Keymap::load_default();
        let (expected_chord, expected_modifiers, other_modifiers) = if cfg!(windows) {
            ("alt+v", KeyModifiers::ALT, KeyModifiers::CONTROL)
        } else {
            ("ctrl+v", KeyModifiers::CONTROL, KeyModifiers::ALT)
        };
        assert_eq!(keymap.chord(Action::PasteImage), expected_chord);
        assert!(keymap.matches(
            Action::PasteImage,
            KeyEvent::new(KeyCode::Char('v'), expected_modifiers)
        ));
        assert!(!keymap.matches(
            Action::PasteImage,
            KeyEvent::new(KeyCode::Char('v'), other_modifiers)
        ));
    }

    #[test]
    fn next_agent_defaults_to_backtab_with_or_without_shift() {
        assert_eq!(Action::NextAgent.name(), "nextAgent");
        assert_eq!(Action::from_name("nextAgent"), Some(Action::NextAgent));
        assert_eq!(
            ALL_ACTIONS
                .iter()
                .filter(|a| **a == Action::NextAgent)
                .count(),
            1
        );
        let keymap = Keymap::load_default();
        assert_eq!(keymap.chord(Action::NextAgent), "backtab");
        // Maj+Tab réel : BackTab avec SHIFT ; certains terminaux l'envoient sans.
        assert!(keymap.matches(
            Action::NextAgent,
            KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)
        ));
        assert!(keymap.matches(
            Action::NextAgent,
            KeyEvent::new(KeyCode::BackTab, KeyModifiers::NONE)
        ));
        assert_eq!(
            key_chord(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)),
            "backtab"
        );
        assert_eq!(
            key_chord(KeyEvent::new(KeyCode::BackTab, KeyModifiers::NONE)),
            "backtab"
        );
        // Remaps utilisateur "shift+tab" / "shift+backtab" normalisés.
        assert_eq!(normalize_chord("shift+tab"), "backtab");
        assert_eq!(normalize_chord("shift+backtab"), "backtab");
        assert_eq!(normalize_chord(" Shift + BackTab "), "backtab");
        assert_eq!(normalize_chord("ctrl+shift+backtab"), "ctrl+backtab");
        assert_eq!(display_chord("backtab"), "Maj+Tab");
    }

    #[test]
    fn config_watch_reports_created_modified_and_deleted_files() {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "rucher-tui-config-watch-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("creation du repertoire temporaire");

        let mut watch = ConfigWatch::with_dir(Some(dir.clone()));
        assert_eq!(watch.poll(), ConfigChanges::default());

        let keybindings = dir.join("keybindings.toml");
        let theme = dir.join("theme.toml");
        std::fs::write(&keybindings, "[keys]\n").expect("ecriture keybindings.toml");
        std::fs::write(&theme, "accent = \"#ffffff\"\n").expect("ecriture theme.toml");

        let created = watch.poll();
        assert!(created.keybindings);
        assert!(created.theme);
        assert_eq!(watch.poll(), ConfigChanges::default());

        std::fs::remove_file(&theme).expect("suppression theme.toml");
        let deleted = watch.poll();
        assert!(!deleted.keybindings);
        assert!(deleted.theme);
        assert_eq!(watch.poll(), ConfigChanges::default());

        std::fs::remove_file(&keybindings).expect("suppression keybindings.toml");
        let deleted = watch.poll();
        assert!(deleted.keybindings);
        assert!(!deleted.theme);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
