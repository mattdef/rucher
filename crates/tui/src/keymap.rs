use std::collections::HashMap;
use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    Quit,
    Help,
    Palette,
    Search,
    NewThread,
    AddProject,
    TogglePanel,
    NextPanel,
    FocusSidebar,
    FocusTranscript,
    FocusComposer,
    FocusPanel,
    ThreadSettings,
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
    AttachFile,
    Rename,
    Pin,
    Settle,
    Archive,
    Unarchive,
    Snooze,
    Wake,
    MarkRead,
    SearchTranscript,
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
            Self::TogglePanel => "togglePanel",
            Self::NextPanel => "nextPanel",
            Self::FocusSidebar => "focusSidebar",
            Self::FocusTranscript => "focusTranscript",
            Self::FocusComposer => "focusComposer",
            Self::FocusPanel => "focusPanel",
            Self::ThreadSettings => "threadSettings",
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
            Self::AttachFile => "attachFile",
            Self::Rename => "rename",
            Self::Pin => "pin",
            Self::Settle => "settle",
            Self::Archive => "archive",
            Self::Unarchive => "unarchive",
            Self::Snooze => "snooze",
            Self::Wake => "wake",
            Self::MarkRead => "markRead",
            Self::SearchTranscript => "searchTranscript",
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
    Action::TogglePanel,
    Action::NextPanel,
    Action::FocusSidebar,
    Action::FocusTranscript,
    Action::FocusComposer,
    Action::FocusPanel,
    Action::ThreadSettings,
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
    Action::AttachFile,
    Action::Rename,
    Action::Pin,
    Action::Settle,
    Action::Archive,
    Action::Unarchive,
    Action::Snooze,
    Action::Wake,
    Action::MarkRead,
    Action::SearchTranscript,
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

impl Keymap {
    pub fn load_default() -> Self {
        let mut bindings = HashMap::new();
        let defaults: &[(Action, &str)] = &[
            (Action::Quit, "ctrl+c"),
            (Action::Help, "?"),
            (Action::Palette, "ctrl+k"),
            (Action::Search, "ctrl+f"),
            (Action::NewThread, "ctrl+n"),
            (Action::AddProject, "ctrl+p"),
            (Action::TogglePanel, "f2"),
            (Action::NextPanel, "f3"),
            (Action::FocusSidebar, "f4"),
            (Action::FocusTranscript, "f5"),
            (Action::FocusComposer, "f6"),
            (Action::FocusPanel, "f7"),
            (Action::ThreadSettings, "ctrl+m"),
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
            (Action::AttachFile, "ctrl+a"),
            (Action::Rename, "r"),
            (Action::Pin, "!"),
            (Action::Settle, "z"),
            (Action::Archive, "x"),
            (Action::Unarchive, "u"),
            (Action::Snooze, "n"),
            (Action::Wake, "w"),
            (Action::MarkRead, "m"),
            (Action::SearchTranscript, "/"),
            (Action::Send, "enter"),
            (Action::Newline, "ctrl+j"),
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
    if key.modifiers.contains(KeyModifiers::SHIFT) && !matches!(key.code, KeyCode::Char(_)) {
        parts.push("shift".to_owned());
    }
    let code = match key.code {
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
    chord
        .split('+')
        .map(|part| part.trim().to_lowercase())
        .collect::<Vec<_>>()
        .join("+")
}

pub fn config_dir() -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("RUCHER_CONFIG_DIR")
        && !value.is_empty()
    {
        return Some(PathBuf::from(value));
    }
    directories::BaseDirs::new().map(|dirs| dirs.config_dir().join("rucher"))
}
