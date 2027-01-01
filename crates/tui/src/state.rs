use std::collections::{HashMap, HashSet};
use std::time::Instant;

use ratatui::layout::Rect;
use ratatui::text::Line;
use rucher_protocol::{
    ActivityEntry, ActivityKind, AgentInfo, CheckpointId, ConfigSnapshot, DeltaKind, DiffScope,
    DiffSummary, FileContent, FileDiff, FileEntry, FileSearchMatch, MessageAttachment, ModelInfo,
    ModelVariant, PermissionRequest, PlanEntry, Project, ProjectId, ProviderCommand, ProviderInfo,
    QueuedTurn, RunId, RuntimeMode, SettingsResult, SubagentInfo, TerminalInfo, ThreadDetail,
    ThreadId, ThreadSearchResult, ThreadSummary,
};

use crate::keymap::Keymap;
use crate::markdown::FileLinkSpan;
use crate::notify::NotificationPrefs;
use crate::selection::{RenderedTextArea, SelectionArea, TextSelection, selection_text};
use crate::theme::Theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overlay {
    None,
    Help,
    NewThread,
    Permission,
    Commit,
    AddProject,
    Projects,
    Palette,
    Queue,
    ThreadSettings,
    MessageActions,
    Rename,
    Confirm,
    ReviewComment,
    DiffFind,
    TranscriptSearch,
    FilePrompt,
    Setup,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    None,
    Diff,
    Files,
    Activity,
    Terminal,
    Subagents,
    Checkpoints,
    Settings,
}

impl Panel {
    pub const ALL: [Panel; 8] = [
        Panel::None,
        Panel::Diff,
        Panel::Files,
        Panel::Activity,
        Panel::Terminal,
        Panel::Subagents,
        Panel::Checkpoints,
        Panel::Settings,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Panel::None => "Aucun",
            Panel::Diff => "Diff",
            Panel::Files => "Fichiers",
            Panel::Activity => "Activité",
            Panel::Terminal => "Terminal",
            Panel::Subagents => "Sous-agents",
            Panel::Checkpoints => "Checkpoints",
            Panel::Settings => "Paramètres",
        }
    }

    pub fn next(self) -> Panel {
        let index = Self::ALL
            .iter()
            .position(|panel| *panel == self)
            .unwrap_or(0);
        Self::ALL[(index + 1) % Self::ALL.len()]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Sidebar,
    Transcript,
    Composer,
    Panel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteMode {
    Commands,
    Search,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteItemKind {
    Command(&'static str),
    Project(ProjectId),
    Thread(ThreadId),
    SearchHit(ThreadId, Option<rucher_protocol::MessageId>),
    SearchAll(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteItem {
    pub label: String,
    pub detail: String,
    pub kind: PaletteItemKind,
}

#[derive(Debug, Clone)]
pub struct PaletteState {
    pub mode: PaletteMode,
    pub query: String,
    pub selected: usize,
}

impl Default for PaletteState {
    fn default() -> Self {
        Self {
            mode: PaletteMode::Commands,
            query: String::new(),
            selected: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Error,
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub kind: ToastKind,
    pub message: String,
    pub created: Instant,
}

#[derive(Debug, Clone)]
pub enum UndoAction {
    Archive(ThreadId),
    QueueRemove {
        thread_id: ThreadId,
        content: String,
    },
    ArchiveMany(Vec<ThreadId>),
}

#[derive(Debug, Clone)]
pub enum ConfirmAction {
    Archive {
        thread_id: ThreadId,
        force: bool,
    },
    ArchiveMany {
        thread_ids: Vec<ThreadId>,
    },
    Rollback {
        thread_id: ThreadId,
        checkpoint_id: CheckpointId,
    },
    Rewind {
        thread_id: ThreadId,
        message_id: rucher_protocol::MessageId,
        restore_files: bool,
    },
    CloseTerminal {
        thread_id: ThreadId,
        terminal_id: String,
    },
    DeleteFile {
        thread_id: ThreadId,
        path: String,
        recursive: bool,
    },
}

#[derive(Debug, Clone)]
pub struct ConfirmState {
    pub title: String,
    pub message: String,
    pub action: ConfirmAction,
}

#[derive(Debug, Clone)]
pub struct ReviewCommentState {
    pub field: usize,
    pub path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub snippet: String,
    pub comment: String,
}

/// Diff affiché dans le panneau Diff : périmètre courant, commit ou checkpoint
/// affiché, sélection parmi les fichiers visibles et défilement du patch.
#[derive(Debug, Clone, Default)]
pub struct DiffState {
    pub summary: Option<DiffSummary>,
    pub scope: DiffScope,
    /// Hash du commit affiché lorsque `scope == DiffScope::Commit`.
    pub commit: Option<String>,
    /// Checkpoint affiché (diff de checkpoint) : prioritaire sur le périmètre.
    pub checkpoint: Option<CheckpointId>,
    /// Index (dans `summary.files`) du fichier sélectionné.
    pub selected_file: usize,
    /// Décalage de la fenêtre de liste, en fichiers visibles.
    pub file_scroll: usize,
    /// Décalage vertical du patch du fichier sélectionné.
    pub scroll: u16,
    /// Filtre de fichiers (chemin ou contenu de patch), insensible à la casse.
    pub find: Option<String>,
}

/// Cible de rechargement du diff affiché (`r` dans le panneau Diff).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffReload {
    /// Diff du checkpoint affiché.
    Checkpoint(CheckpointId),
    /// Diff du commit mémorisé.
    Commit(String),
    /// Recharge la liste des commits locaux (aucun commit mémorisé).
    Commits,
    /// Diff du périmètre courant.
    Scope(DiffScope),
}

/// Étape du cycle de périmètres (`s` ou clic sur l'en-tête du panneau Diff).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiffScopeStep {
    pub scope: DiffScope,
    /// Périmètre sauté faute de checkpoint disponible.
    pub skipped: Option<DiffScope>,
}

/// Prochain périmètre du cycle `non commité → dernier tour → branche → commit`,
/// en sautant `dernier tour` quand le thread n'a aucun checkpoint (le serveur ne
/// pourrait pas le servir) : le cycle reste ainsi toujours utilisable au clavier.
pub fn next_diff_scope(current: DiffScope, has_checkpoint: bool) -> DiffScopeStep {
    let mut scope = match current {
        DiffScope::Uncommitted => DiffScope::Turn,
        DiffScope::Turn => DiffScope::Branch,
        DiffScope::Branch => DiffScope::Commit,
        DiffScope::Commit => DiffScope::Uncommitted,
    };
    let mut skipped = None;
    if scope == DiffScope::Turn && !has_checkpoint {
        skipped = Some(DiffScope::Turn);
        scope = DiffScope::Branch;
    }
    DiffScopeStep { scope, skipped }
}

impl DiffState {
    /// Nombre total de fichiers du diff chargé.
    pub fn file_count(&self) -> usize {
        self.summary
            .as_ref()
            .map(|diff| diff.files.len())
            .unwrap_or(0)
    }

    /// Vrai si un filtre de fichiers est actif.
    pub fn is_filtered(&self) -> bool {
        self.find.as_deref().is_some_and(|find| !find.is_empty())
    }

    /// Vrai si `file` passe le filtre courant (chemin ou contenu du patch).
    pub fn matches(&self, file: &FileDiff) -> bool {
        let Some(find) = self.find.as_deref().filter(|find| !find.is_empty()) else {
            return true;
        };
        let needle = find.to_lowercase();
        file.path.to_lowercase().contains(&needle)
            || file
                .patch
                .as_deref()
                .is_some_and(|patch| patch.to_lowercase().contains(&needle))
    }

    /// Index globaux des fichiers visibles avec le filtre courant.
    pub fn visible_indices(&self) -> Vec<usize> {
        let Some(diff) = &self.summary else {
            return Vec::new();
        };
        diff.files
            .iter()
            .enumerate()
            .filter(|(_, file)| self.matches(file))
            .map(|(index, _)| index)
            .collect()
    }

    /// Fichier sélectionné, uniquement s'il est visible avec le filtre courant.
    pub fn selected_file_entry(&self) -> Option<&FileDiff> {
        let file = self.summary.as_ref()?.files.get(self.selected_file)?;
        self.matches(file).then_some(file)
    }

    /// Ramène la sélection sur un fichier visible : le premier si la sélection
    /// courante est masquée par le filtre ou hors bornes, `0` si aucun fichier
    /// n'est visible.
    pub fn normalize_selection(&mut self) {
        if self.selected_file_entry().is_some() {
            return;
        }
        self.selected_file = self.visible_indices().first().copied().unwrap_or(0);
        self.scroll = 0;
    }

    /// Déplace la sélection parmi les fichiers visibles du filtre courant.
    /// Retourne `true` si la sélection a changé.
    pub fn move_selection(&mut self, forward: bool) -> bool {
        let visible = self.visible_indices();
        let Some(last) = visible.last().copied() else {
            return false;
        };
        let next = match visible
            .iter()
            .position(|index| *index == self.selected_file)
        {
            Some(position) if forward => visible[(position + 1).min(visible.len() - 1)],
            Some(position) => visible[position.saturating_sub(1)],
            // Sélection hors filtre : on se rabat sur une extrémité de la liste.
            None if forward => visible[0],
            None => last,
        };
        self.set_selected(next)
    }

    /// Sélectionne le fichier d'index global `index` s'il est visible avec le
    /// filtre courant. Retourne `true` si la sélection a changé.
    pub fn select_file(&mut self, index: usize) -> bool {
        if !self.visible_indices().contains(&index) {
            return false;
        }
        self.set_selected(index)
    }

    fn set_selected(&mut self, index: usize) -> bool {
        if self.selected_file == index {
            return false;
        }
        self.selected_file = index;
        // Le patch affiché change : son défilement repart du début.
        self.scroll = 0;
        true
    }

    /// Remplace le filtre courant (un filtre vide est effacé) et recale la
    /// sélection sur un fichier visible.
    pub fn set_find(&mut self, find: Option<String>) {
        self.find = find.filter(|query| !query.is_empty());
        self.file_scroll = 0;
        self.normalize_selection();
    }

    /// Remplace le diff chargé en conservant le fichier sélectionné s'il existe
    /// encore, puis recale la sélection sur un fichier visible.
    pub fn set_summary(&mut self, summary: DiffSummary) {
        let previous = self
            .selected_file_entry()
            .map(|file| file.path.clone())
            .and_then(|path| summary.files.iter().position(|file| file.path == path));
        self.summary = Some(summary);
        self.selected_file = previous.unwrap_or(0);
        self.file_scroll = 0;
        self.scroll = 0;
        self.normalize_selection();
    }

    /// Cible de rechargement du diff affiché (périmètre, commit ou checkpoint).
    pub fn reload_target(&self) -> DiffReload {
        if let Some(checkpoint) = self.checkpoint {
            return DiffReload::Checkpoint(checkpoint);
        }
        if self.scope == DiffScope::Commit {
            return match self.commit.clone().filter(|hash| !hash.is_empty()) {
                Some(hash) => DiffReload::Commit(hash),
                None => DiffReload::Commits,
            };
        }
        DiffReload::Scope(self.scope)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActivityFilter {
    #[default]
    All,
    Tools,
    Errors,
}

impl ActivityFilter {
    pub fn next(self) -> Self {
        match self {
            Self::All => Self::Tools,
            Self::Tools => Self::Errors,
            Self::Errors => Self::All,
        }
    }

    /// Vrai si une entrée de ce type est visible avec ce filtre.
    pub fn matches(self, kind: ActivityKind) -> bool {
        match self {
            Self::All => true,
            Self::Tools => kind == ActivityKind::Tool,
            // Les sorties d'erreur du provider sont des erreurs comme les autres.
            Self::Errors => matches!(kind, ActivityKind::Error | ActivityKind::ProviderStderr),
        }
    }

    /// Nombre d'entrées visibles avec ce filtre.
    pub fn count(self, entries: &[ActivityEntry]) -> usize {
        entries
            .iter()
            .filter(|entry| self.matches(entry.kind))
            .count()
    }
}

/// Plafond d'entrées d'activité conservées côté TUI (aligné sur `ClientState`).
pub const MAX_ACTIVITY_ENTRIES: usize = 500;

#[derive(Debug, Clone, Default)]
pub struct ActivityState {
    pub entries: Vec<ActivityEntry>,
    pub filter: ActivityFilter,
    /// Index (dans `entries`) de l'entrée sélectionnée.
    pub selected: usize,
    /// Décalage vertical du viewport, en lignes visuelles. Recalculé à chaque
    /// rendu pour que l'entrée sélectionnée reste visible.
    pub scroll: u16,
}

impl ActivityState {
    /// Index des entrées visibles avec le filtre courant, dans l'ordre
    /// chronologique (les plus récentes en dernier).
    pub fn visible_indices(&self) -> Vec<usize> {
        self.entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| self.filter.matches(entry.kind))
            .map(|(index, _)| index)
            .collect()
    }

    /// Entrée sélectionnée, uniquement si elle est visible avec le filtre courant.
    pub fn selected_entry(&self) -> Option<&ActivityEntry> {
        self.entries
            .get(self.selected)
            .filter(|entry| self.filter.matches(entry.kind))
    }

    /// Ramène la sélection sur une entrée visible : la première si la sélection
    /// courante est masquée par le filtre, `0` si aucune entrée n'est visible.
    pub fn normalize_selection(&mut self) {
        if self.selected_entry().is_some() {
            return;
        }
        self.selected = self
            .entries
            .iter()
            .position(|entry| self.filter.matches(entry.kind))
            .unwrap_or(0);
    }

    /// Déplace la sélection parmi les entrées visibles du filtre courant.
    pub fn move_selection(&mut self, forward: bool) {
        let visible = self.visible_indices();
        let Some(last) = visible.last().copied() else {
            return;
        };
        let next = match visible.iter().position(|index| *index == self.selected) {
            Some(position) if forward => visible[(position + 1).min(visible.len() - 1)],
            Some(position) => visible[position.saturating_sub(1)],
            // Sélection hors filtre : on se rabat sur une extrémité de la liste.
            None if forward => visible[0],
            None => last,
        };
        self.selected = next;
    }

    /// Ajoute une entrée et conserve au plus `MAX_ACTIVITY_ENTRIES`.
    ///
    /// La sélection suit la queue de liste (l'entrée la plus récente) si elle y
    /// était déjà ; sinon elle reste sur l'entrée courante.
    pub fn push(&mut self, entry: ActivityEntry) {
        let was_at_tail = self.is_at_tail();
        self.entries.push(entry);
        if self.entries.len() > MAX_ACTIVITY_ENTRIES {
            let excess = self.entries.len() - MAX_ACTIVITY_ENTRIES;
            self.entries.drain(..excess);
            self.selected = self.selected.saturating_sub(excess);
        }
        if was_at_tail {
            self.selected = self.visible_indices().last().copied().unwrap_or(0);
        } else {
            self.normalize_selection();
        }
    }

    /// Remplace les entrées (en gardant les plus récentes) et recale la sélection.
    ///
    /// L'entrée précédemment sélectionnée est conservée si elle existe encore et
    /// reste visible ; sinon la plus récente entrée visible est sélectionnée.
    pub fn set_entries(&mut self, mut entries: Vec<ActivityEntry>) {
        let previous_id = self.entries.get(self.selected).map(|entry| entry.id);
        if entries.len() > MAX_ACTIVITY_ENTRIES {
            let excess = entries.len() - MAX_ACTIVITY_ENTRIES;
            entries.drain(..excess);
        }
        self.entries = entries;
        let visible = self.visible_indices();
        self.selected = previous_id
            .and_then(|id| self.entries.iter().position(|entry| entry.id == id))
            .filter(|index| visible.contains(index))
            .or_else(|| visible.last().copied())
            .unwrap_or(0);
    }

    /// Vide les entrées (changement de thread) en conservant le filtre courant.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.selected = 0;
        self.scroll = 0;
    }

    /// Vrai si la sélection est sur l'entrée visible la plus récente.
    fn is_at_tail(&self) -> bool {
        match self.visible_indices().last() {
            Some(last) => *last == self.selected,
            None => true,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct TranscriptState {
    pub follow: bool,
    pub scroll: u16,
    pub max_scroll: u16,
    pub search: Option<String>,
    pub search_index: usize,
}

/// Cache des fichiers proposés pour les mentions `@` du composer : les chemins
/// relatifs du workspace du thread chargé (ou liste vide après un échec, le
/// thread restant marqué comme chargé pour ne pas boucler les retries).
#[derive(Debug, Clone, Default)]
pub struct MentionFilesState {
    pub thread_id: Option<ThreadId>,
    pub files: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ComposerState {
    pub text: String,
    /// Position du curseur en offset d'octets (toujours sur une frontière UTF-8).
    pub cursor: usize,
    pub focused: bool,
    pub history_index: Option<usize>,
    pub stash: Vec<String>,
    pub chips: Vec<MessageAttachment>,
    pub scroll: u16,
    /// Index sélectionné dans le menu de suggestions de commandes slash.
    pub slash_selected: usize,
    /// Index sélectionné dans le menu de mentions `@fichier`.
    pub mention_selected: usize,
    /// Début (offset d'octets) du token `@` masqué par `Échap` : le menu de
    /// mentions reste fermé tant que ce même token est sous le curseur.
    pub mention_dismissed_at: Option<usize>,
}

impl Default for ComposerState {
    fn default() -> Self {
        Self {
            text: String::new(),
            cursor: 0,
            focused: true,
            history_index: None,
            stash: Vec::new(),
            chips: Vec::new(),
            scroll: 0,
            slash_selected: 0,
            mention_selected: 0,
            mention_dismissed_at: None,
        }
    }
}

impl ComposerState {
    pub fn clamp_cursor(&mut self) {
        self.cursor = self.cursor.min(self.text.len());
        while self.cursor > 0 && !self.text.is_char_boundary(self.cursor) {
            self.cursor -= 1;
        }
    }

    /// Oublie le masquage d'un token `@` par `Échap` quand l'édition courante
    /// l'a fait disparaître (plus de `@` à cette position) : retaper un `@` au
    /// même endroit rouvre alors le menu des mentions.
    fn prune_mention_dismissal(&mut self) {
        if let Some(start) = self.mention_dismissed_at
            && self.text.as_bytes().get(start) != Some(&b'@')
        {
            self.mention_dismissed_at = None;
        }
    }

    pub fn set_text(&mut self, text: impl Into<String>) {
        self.text = text.into();
        self.cursor = self.text.len();
        self.history_index = None;
        self.scroll = 0;
        self.slash_selected = 0;
        self.mention_selected = 0;
        self.mention_dismissed_at = None;
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.history_index = None;
        self.scroll = 0;
        self.slash_selected = 0;
        self.mention_selected = 0;
        self.mention_dismissed_at = None;
    }

    pub fn insert_char(&mut self, ch: char) {
        self.clamp_cursor();
        self.text.insert(self.cursor, ch);
        self.cursor += ch.len_utf8();
        self.history_index = None;
        self.slash_selected = 0;
        self.mention_selected = 0;
        self.prune_mention_dismissal();
    }

    pub fn insert_newline(&mut self) {
        self.insert_char('\n');
    }

    /// Insère `text` au curseur (collage) et avance le curseur après le texte inséré.
    pub fn insert_text(&mut self, text: &str) {
        self.clamp_cursor();
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
        self.history_index = None;
        self.slash_selected = 0;
        self.mention_selected = 0;
        self.prune_mention_dismissal();
    }

    pub fn backspace(&mut self) {
        self.clamp_cursor();
        if self.cursor == 0 {
            return;
        }
        let prev = self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(index, _)| index)
            .unwrap_or(0);
        self.text.drain(prev..self.cursor);
        self.cursor = prev;
        self.history_index = None;
        self.slash_selected = 0;
        self.mention_selected = 0;
        self.prune_mention_dismissal();
    }

    pub fn delete_forward(&mut self) {
        self.clamp_cursor();
        if self.cursor >= self.text.len() {
            return;
        }
        let len = self.text[self.cursor..]
            .chars()
            .next()
            .map(char::len_utf8)
            .unwrap_or(0);
        self.text.drain(self.cursor..self.cursor + len);
        self.history_index = None;
        self.slash_selected = 0;
        self.mention_selected = 0;
        self.prune_mention_dismissal();
    }

    pub fn move_left(&mut self) {
        self.clamp_cursor();
        if self.cursor > 0
            && let Some((index, _)) = self.text[..self.cursor].char_indices().next_back()
        {
            self.cursor = index;
        }
    }

    pub fn move_right(&mut self) {
        self.clamp_cursor();
        if self.cursor < self.text.len() {
            let len = self.text[self.cursor..]
                .chars()
                .next()
                .map(char::len_utf8)
                .unwrap_or(0);
            self.cursor += len;
        }
    }

    pub fn move_word_left(&mut self) {
        self.clamp_cursor();
        let mut pos = self.cursor;
        while pos > 0 {
            let (index, ch) = self.text[..pos]
                .char_indices()
                .next_back()
                .unwrap_or((0, ' '));
            if ch.is_whitespace() {
                pos = index;
            } else {
                break;
            }
        }
        while pos > 0 {
            let (index, ch) = self.text[..pos]
                .char_indices()
                .next_back()
                .unwrap_or((0, ' '));
            if !ch.is_whitespace() {
                pos = index;
            } else {
                break;
            }
        }
        self.cursor = pos;
    }

    pub fn move_word_right(&mut self) {
        self.clamp_cursor();
        let mut advanced = 0;
        for (offset, ch) in self.text[self.cursor..].char_indices() {
            advanced = offset + ch.len_utf8();
            if ch.is_whitespace() {
                break;
            }
        }
        self.cursor += advanced;
        while self.cursor < self.text.len() {
            let ch = self.text[self.cursor..].chars().next().unwrap_or(' ');
            if !ch.is_whitespace() {
                break;
            }
            self.cursor += ch.len_utf8();
        }
    }

    fn line_bounds(&self) -> (usize, usize) {
        let pos = self.cursor.min(self.text.len());
        let start = self.text[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let end = self.text[pos..]
            .find('\n')
            .map(|i| pos + i)
            .unwrap_or(self.text.len());
        (start, end)
    }

    pub fn move_home(&mut self) {
        let (start, _) = self.line_bounds();
        self.cursor = start;
    }

    pub fn move_end(&mut self) {
        let (_, end) = self.line_bounds();
        self.cursor = end;
    }

    /// Déplace le curseur d'une ligne vers le haut. Retourne `false` si déjà sur la première ligne.
    pub fn move_up(&mut self) -> bool {
        self.clamp_cursor();
        let (start, _) = self.line_bounds();
        if start == 0 {
            return false;
        }
        let col_chars = self.text[start..self.cursor].chars().count();
        let prev_end = start - 1; // index du '\n' précédent
        let prev_start = self.text[..prev_end]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        self.cursor = byte_offset_at_char(&self.text, prev_start, prev_end, col_chars);
        true
    }

    /// Déplace le curseur d'une ligne vers le bas. Retourne `false` si déjà sur la dernière ligne.
    pub fn move_down(&mut self) -> bool {
        self.clamp_cursor();
        let (start, end) = self.line_bounds();
        if end >= self.text.len() {
            return false;
        }
        let col_chars = self.text[start..self.cursor].chars().count();
        let next_start = end + 1;
        let next_end = self.text[next_start..]
            .find('\n')
            .map(|i| next_start + i)
            .unwrap_or(self.text.len());
        self.cursor = byte_offset_at_char(&self.text, next_start, next_end, col_chars);
        true
    }

    pub fn delete_word_back(&mut self) {
        self.clamp_cursor();
        let end = self.cursor;
        let mut pos = end;
        while pos > 0 {
            let (index, ch) = self.text[..pos]
                .char_indices()
                .next_back()
                .unwrap_or((0, ' '));
            if ch.is_whitespace() {
                pos = index;
            } else {
                break;
            }
        }
        while pos > 0 {
            let (index, ch) = self.text[..pos]
                .char_indices()
                .next_back()
                .unwrap_or((0, ' '));
            if !ch.is_whitespace() {
                pos = index;
            } else {
                break;
            }
        }
        self.text.drain(pos..end);
        self.cursor = pos;
        self.history_index = None;
        self.slash_selected = 0;
        self.mention_selected = 0;
        self.prune_mention_dismissal();
    }

    pub fn delete_to_line_start(&mut self) {
        self.clamp_cursor();
        let (start, _) = self.line_bounds();
        self.text.drain(start..self.cursor);
        self.cursor = start;
        self.history_index = None;
        self.slash_selected = 0;
        self.mention_selected = 0;
        self.prune_mention_dismissal();
    }
}

fn byte_offset_at_char(text: &str, start: usize, end: usize, col_chars: usize) -> usize {
    text[start..end]
        .char_indices()
        .nth(col_chars)
        .map(|(offset, _)| start + offset)
        .unwrap_or(end)
}

/// Entrée virtuelle de navigation affichée en tête de la liste Fichiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileNav {
    Root,
    Parent,
}

impl FileNav {
    pub fn label(self) -> &'static str {
        match self {
            FileNav::Root => "Répertoire racine",
            FileNav::Parent => "Répertoire précédent",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct FileState {
    pub entries: Vec<FileEntry>,
    /// Index de ligne combiné (lignes de navigation incluses, entrées réelles
    /// décalées de `nav_count()`).
    pub selected: usize,
    pub path: Option<String>,
    pub content: Option<FileContent>,
    pub edit: Option<String>,
    pub dirty: bool,
    pub editing: bool,
    /// Décalage vertical du contenu affiché dans le panneau Fichiers.
    pub scroll: u16,
    /// Répertoire courant affiché (mis à jour par `load_files`, utilisé pour recharger).
    pub dir: Option<String>,
    /// Requête de recherche de code (`/` dans le panneau Fichiers).
    pub search_input: String,
    /// La vue de recherche est affichée dans le panneau Fichiers.
    pub search_active: bool,
    /// La requête de recherche est en cours de saisie.
    pub search_editing: bool,
    /// Résultats de la dernière recherche (`fs.search`).
    pub search_results: Vec<FileSearchMatch>,
    /// Résultat sélectionné dans la vue de recherche.
    pub search_selected: usize,
    /// Dernière recherche tronquée par le serveur.
    pub search_truncated: bool,
    /// Nombre de fichiers scannés par la dernière recherche.
    pub search_files_scanned: u32,
}

impl FileState {
    /// Dossier parent relatif du répertoire courant (`None` à la racine,
    /// `Some("")` pour un répertoire de premier niveau).
    pub fn parent_dir(&self) -> Option<String> {
        let dir = self.dir.as_deref()?;
        if dir.is_empty() {
            return None;
        }
        let trimmed = dir.trim_end_matches('/');
        if trimmed.is_empty() {
            return None;
        }
        Some(match trimmed.rfind('/') {
            Some(index) => trimmed[..index].to_owned(),
            None => String::new(),
        })
    }

    pub fn has_parent(&self) -> bool {
        self.parent_dir().is_some()
    }

    /// Nombre de lignes de navigation virtuelles en tête de liste (toujours
    /// `Root`, plus `Parent` hors racine).
    pub fn nav_count(&self) -> usize {
        1 + usize::from(self.has_parent())
    }

    pub fn nav_entry(&self, row: usize) -> Option<FileNav> {
        match row {
            0 => Some(FileNav::Root),
            1 if self.has_parent() => Some(FileNav::Parent),
            _ => None,
        }
    }

    pub fn total_rows(&self) -> usize {
        self.nav_count() + self.entries.len()
    }

    pub fn entry_at(&self, row: usize) -> Option<&FileEntry> {
        self.entries.get(row.checked_sub(self.nav_count())?)
    }

    pub fn selected_entry(&self) -> Option<&FileEntry> {
        self.entry_at(self.selected)
    }
}

#[derive(Default)]
pub struct TerminalState {
    pub terminals: Vec<TerminalInfo>,
    pub parsers: HashMap<String, vt100::Parser>,
    pub active: Option<String>,
    pub selected: usize,
    pub input_focus: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SettingsState {
    pub result: Option<SettingsResult>,
    pub selected: usize,
    pub dirty: bool,
}

#[derive(Debug, Clone, Default)]
pub struct CheckpointState {
    pub selected: usize,
}

#[derive(Debug, Clone, Default)]
pub struct MessageActionsState {
    pub selected: usize,
}

#[derive(Debug, Clone, Default)]
pub struct RenameState {
    pub input: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilePromptAction {
    NewFolder,
    Rename { from: String },
    Move { from: String },
}

#[derive(Debug, Clone)]
pub struct FilePromptState {
    pub action: FilePromptAction,
    pub input: String,
}

#[derive(Debug, Clone, Default)]
pub struct ThreadSettingsState {
    pub field: usize,
    pub agent: usize,
    pub provider: usize,
    pub model: usize,
    pub variant: usize,
    pub runtime_mode: RuntimeMode,
    pub models: Vec<ModelInfo>,
    pub loading: bool,
    pub request_id: u64,
    pub catalog_error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NewThreadState {
    pub project: usize,
    pub agent: usize,
    pub provider: usize,
    pub model: usize,
    pub variant: usize,
    pub runtime_mode: RuntimeMode,
    pub worktree: bool,
    pub reuse_worktree: bool,
    pub field: usize,
    pub request_id: u64,
    pub catalog_error: Option<String>,
}

impl Default for NewThreadState {
    fn default() -> Self {
        Self {
            project: 0,
            agent: 0,
            provider: 0,
            model: 0,
            variant: 0,
            runtime_mode: RuntimeMode::Auto,
            worktree: false,
            reuse_worktree: false,
            field: 0,
            request_id: 0,
            catalog_error: None,
        }
    }
}

/// Onglet de l'overlay de configuration (`/setup`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SetupTab {
    #[default]
    Providers,
    Agents,
}

/// Sous-éditeur ouvert dans l'overlay de configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupEditor {
    /// Édition de la CLI d'un provider du snapshot (champs 0 = Command, 1 = Args).
    ProviderCli {
        provider: usize,
        field: usize,
        input: Option<String>,
    },
    /// Édition provider/modèle/variant d'un agent (champs 0..=3, 3 = Valider).
    Agent {
        agent: usize,
        field: usize,
        input: Option<String>,
    },
}

/// État de l'overlay de configuration : le snapshot chargé est modifié en
/// mémoire (brouillon) jusqu'à l'enregistrement `config.update`.
#[derive(Debug, Clone, Default)]
pub struct SetupState {
    pub snapshot: Option<ConfigSnapshot>,
    pub tab: SetupTab,
    pub selected: usize,
    pub editor: Option<SetupEditor>,
    pub dirty: bool,
    pub first_run: bool,
    pub saving: bool,
    pub error: Option<String>,
    pub message: Option<String>,
    pub catalog_request_id: u64,
    pub catalog_loading_provider: Option<String>,
    pub catalog_error: Option<String>,
    pub models: HashMap<String, Vec<ModelInfo>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogTarget {
    NewThread,
    ThreadSettings,
    Setup { provider_id: String },
}

#[derive(Debug, Clone)]
pub struct CatalogFetch {
    pub target: CatalogTarget,
    pub request_id: u64,
    pub result: Result<Vec<ModelInfo>, String>,
}

/// Élément cliquable d'un panneau (calculé au dernier rendu).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelTarget {
    DiffFile(usize),
    DiffScope,
    FilesEntry(usize),
    ActivityTab(ActivityFilter),
    ActivityEntry(usize),
}

/// Zones cliquables calculées au dernier rendu (pour la souris).
#[derive(Debug, Clone, Default)]
pub struct LayoutState {
    pub sidebar: Rect,
    pub sidebar_inner: Rect,
    pub sidebar_offset: usize,
    /// Index de thread (dans `App::threads`) par ligne de la liste, `None` pour un en-tête de section.
    pub sidebar_rows: Vec<Option<usize>>,
    pub transcript: Rect,
    pub composer: Rect,
    pub panel: Option<Rect>,
    /// Contenu intérieur du panneau affiché (hors bordures).
    pub panel_inner: Option<Rect>,
    /// Cibles cliquables du panneau affiché, en coordonnées écran.
    pub panel_targets: Vec<(Rect, PanelTarget)>,
    /// Contenu affiché du transcript, utilisé pour la sélection et la copie.
    pub transcript_text: RenderedTextArea,
    /// Références de fichiers cliquables (`Ctrl+clic`) du transcript visible,
    /// en coordonnées écran comme `panel_targets`.
    pub transcript_file_links: Vec<(Rect, crate::markdown::FileLinkTarget)>,
    /// Contenu affiché du composer, utilisé pour la sélection et la copie.
    pub composer_text: RenderedTextArea,
}

impl LayoutState {
    pub fn rect_contains(rect: Rect, column: u16, row: u16) -> bool {
        column >= rect.x
            && column < rect.right()
            && row >= rect.y
            && row < rect.bottom()
            && rect.width > 0
            && rect.height > 0
    }

    /// Thread affiché à la position écran `(column, row)` dans la liste, s'il y en a un.
    pub fn thread_at(&self, column: u16, row: u16) -> Option<usize> {
        if !Self::rect_contains(self.sidebar_inner, column, row) {
            return None;
        }
        let relative = (row - self.sidebar_inner.y) as usize + self.sidebar_offset;
        self.sidebar_rows.get(relative).copied().flatten()
    }

    /// Cible cliquable du panneau sous `(column, row)`, s'il y en a une.
    pub fn panel_target_at(&self, column: u16, row: u16) -> Option<PanelTarget> {
        if let Some(inner) = self.panel_inner
            && !Self::rect_contains(inner, column, row)
        {
            return None;
        }
        self.panel_targets
            .iter()
            .find(|(rect, _)| Self::rect_contains(*rect, column, row))
            .map(|(_, target)| *target)
    }

    /// Référence de fichier du transcript sous `(column, row)`, s'il y en a une.
    pub fn transcript_file_link_at(
        &self,
        column: u16,
        row: u16,
    ) -> Option<crate::markdown::FileLinkTarget> {
        self.transcript_file_links
            .iter()
            .find(|(rect, _)| Self::rect_contains(*rect, column, row))
            .map(|(_, target)| target.clone())
    }
}

/// État de l'application TUI (sans I/O pour le rendu).
pub struct App {
    pub providers: Vec<ProviderInfo>,
    pub agents: Vec<AgentInfo>,
    pub projects: Vec<Project>,
    /// Projet dont les threads sont affichés dans la TUI.
    pub current_project_id: Option<ProjectId>,
    /// Ligne sélectionnée dans le sélecteur de projet (`Overlay::Projects`).
    pub project_selection: usize,
    pub threads: Vec<ThreadSummary>,
    pub detail: Option<ThreadDetail>,
    /// Dernier plan annoncé par le provider du thread courant.
    pub plan: Vec<PlanEntry>,
    /// Dernières commandes annoncées par le provider du thread courant.
    pub provider_commands: Vec<ProviderCommand>,
    /// Commandes slash personnalisées (gabarits Markdown locaux).
    pub templates: Vec<crate::templates::PromptTemplate>,
    pub selected: usize,
    pub marked: HashSet<ThreadId>,
    pub streaming: HashMap<RunId, String>,
    pub thinking: HashMap<RunId, String>,
    /// Deltas reçus entre deux ticks : bufferisés pour éviter un re-rendu par delta.
    pub pending_streaming: HashMap<RunId, String>,
    pub pending_thinking: HashMap<RunId, String>,
    /// Cache de rendu Markdown du message en cours par run
    /// (longueur, lignes, références de fichiers).
    pub stream_render_cache: HashMap<RunId, (usize, Vec<Line<'static>>, Vec<FileLinkSpan>)>,
    pub pending_permission: Option<PermissionRequest>,
    pub overlay: Overlay,
    pub overlay_scroll: u16,
    pub panel: Panel,
    pub focus: Focus,
    pub new_thread: NewThreadState,
    pub new_thread_models: Vec<ModelInfo>,
    /// Catalogues de modèles récupérés à la demande (par provider), pour la capacité images.
    pub model_catalogs: HashMap<String, Vec<ModelInfo>>,
    pub catalog_loading: bool,
    pub catalog_request_id: u64,
    pub catalog_tx: Option<tokio::sync::mpsc::UnboundedSender<CatalogFetch>>,
    pub commit_message: String,
    pub composer: ComposerState,
    /// Fichiers du workspace du thread courant, chargés pour les mentions `@`.
    pub mention_files: MentionFilesState,
    pub new_project_path: String,
    pub open_new_thread_after_project: bool,
    pub transcript: TranscriptState,
    pub diff: DiffState,
    pub activity: ActivityState,
    pub files: FileState,
    pub terminals: TerminalState,
    pub terminal_desired: (u16, u16),
    pub terminal_sent: Option<(String, u16, u16)>,
    pub settings: SettingsState,
    pub checkpoints: CheckpointState,
    pub queue: Vec<QueuedTurn>,
    pub queue_selected: usize,
    pub queue_edit_run: Option<RunId>,
    pub transcript_search_input: String,
    pub palette: PaletteState,
    pub search_result: Option<ThreadSearchResult>,
    pub thread_settings: ThreadSettingsState,
    pub setup: SetupState,
    pub message_actions: MessageActionsState,
    pub rename: RenameState,
    pub file_prompt: Option<FilePromptState>,
    pub confirm: Option<ConfirmState>,
    pub review_comment: Option<ReviewCommentState>,
    pub toasts: Vec<Toast>,
    pub undo: Option<UndoAction>,
    pub status: String,
    pub connected: bool,
    pub quit: bool,
    pub keymap: Keymap,
    pub theme: Theme,
    pub notifications: NotificationPrefs,
    pub zen_mode: bool,
    pub show_tool_calls: bool,
    pub show_thinking: bool,
    pub spinner_tick: usize,
    pub render_cache:
        HashMap<rucher_protocol::MessageId, (usize, Vec<Line<'static>>, Vec<FileLinkSpan>)>,
    pub selection: Option<TextSelection>,
    pub layout: LayoutState,
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    pub fn new() -> Self {
        Self {
            providers: Vec::new(),
            agents: Vec::new(),
            projects: Vec::new(),
            current_project_id: None,
            project_selection: 0,
            threads: Vec::new(),
            detail: None,
            plan: Vec::new(),
            provider_commands: Vec::new(),
            templates: Vec::new(),
            selected: 0,
            marked: HashSet::new(),
            streaming: HashMap::new(),
            thinking: HashMap::new(),
            pending_streaming: HashMap::new(),
            pending_thinking: HashMap::new(),
            stream_render_cache: HashMap::new(),
            pending_permission: None,
            overlay: Overlay::None,
            overlay_scroll: 0,
            panel: Panel::None,
            focus: Focus::Composer,
            new_thread: NewThreadState::default(),
            new_thread_models: Vec::new(),
            model_catalogs: HashMap::new(),
            catalog_loading: false,
            catalog_request_id: 0,
            catalog_tx: None,
            commit_message: String::new(),
            composer: ComposerState::default(),
            mention_files: MentionFilesState::default(),
            new_project_path: String::new(),
            open_new_thread_after_project: false,
            transcript: TranscriptState {
                follow: true,
                ..Default::default()
            },
            diff: DiffState::default(),
            activity: ActivityState::default(),
            files: FileState::default(),
            terminals: TerminalState::default(),
            terminal_desired: (0, 0),
            terminal_sent: None,
            settings: SettingsState::default(),
            checkpoints: CheckpointState::default(),
            queue: Vec::new(),
            queue_selected: 0,
            queue_edit_run: None,
            transcript_search_input: String::new(),
            palette: PaletteState::default(),
            search_result: None,
            thread_settings: ThreadSettingsState::default(),
            setup: SetupState::default(),
            message_actions: MessageActionsState::default(),
            rename: RenameState::default(),
            file_prompt: None,
            confirm: None,
            review_comment: None,
            toasts: Vec::new(),
            undo: None,
            status: "Prêt".to_owned(),
            connected: true,
            quit: false,
            keymap: Keymap::load_default(),
            theme: Theme::load_default(),
            // Bureau désactivé par défaut : les tests unitaires ne doivent
            // lancer aucune commande système (`run_attach` charge les vraies
            // préférences via `notify::load()`).
            notifications: NotificationPrefs {
                desktop: false,
                ..Default::default()
            },
            zen_mode: false,
            show_tool_calls: false,
            show_thinking: false,
            spinner_tick: 0,
            render_cache: HashMap::new(),
            selection: None,
            layout: LayoutState::default(),
        }
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
    }

    pub fn selection_area(&self, area: SelectionArea) -> &RenderedTextArea {
        match area {
            SelectionArea::Transcript => &self.layout.transcript_text,
            SelectionArea::Composer => &self.layout.composer_text,
        }
    }

    /// Texte de la sélection courante, s'il y en a un.
    pub fn selected_text(&self) -> Option<String> {
        let selection = self.selection?;
        let text = selection_text(self.selection_area(selection.area), &selection);
        (!text.is_empty()).then_some(text)
    }

    pub fn current_project(&self) -> Option<&Project> {
        let id = self.current_project_id?;
        self.projects.iter().find(|project| project.id == id)
    }

    pub fn current_project_index(&self) -> Option<usize> {
        let id = self.current_project_id?;
        self.projects.iter().position(|project| project.id == id)
    }

    pub fn selected_thread(&self) -> Option<ThreadSummary> {
        self.threads.get(self.selected).cloned()
    }

    /// Vrai si le projet du thread sélectionné est un dépôt Git. Un projet
    /// introuvable est considéré comme Git : le serveur reste seul juge.
    pub fn selected_project_is_git(&self) -> bool {
        let project_id = self
            .selected_thread()
            .map(|thread| thread.project_id)
            .or_else(|| self.detail.as_ref().map(|detail| detail.summary.project_id));
        project_id
            .and_then(|id| self.projects.iter().find(|project| project.id == id))
            .is_none_or(|project| project.is_git)
    }

    /// Réinitialise l'état lié au projet/thread courant lors d'un changement de projet.
    pub fn reset_project_context(&mut self) {
        self.selected = 0;
        self.marked.clear();
        self.search_result = None;
        self.pending_permission = None;
        self.detail = None;
        self.plan.clear();
        self.provider_commands.clear();
        self.queue.clear();
        self.queue_selected = 0;
        self.queue_edit_run = None;
        self.composer.clear();
        self.composer.chips.clear();
        self.mention_files = MentionFilesState::default();
        self.transcript.follow = true;
        self.transcript.scroll = 0;
        self.transcript.max_scroll = 0;
        self.transcript.search = None;
        self.transcript.search_index = 0;
        self.activity.clear();
        self.files = Default::default();
        self.diff = Default::default();
        self.terminals = Default::default();
        self.terminals.parsers.clear();
        self.message_actions = MessageActionsState::default();
        self.file_prompt = None;
        self.checkpoints.selected = 0;
        self.streaming.clear();
        self.thinking.clear();
        self.pending_streaming.clear();
        self.pending_thinking.clear();
        self.stream_render_cache.clear();
        self.render_cache.clear();
        self.model_catalogs.clear();
        self.selection = None;
        self.undo = None;
        self.panel = Panel::None;
        if self.focus == Focus::Panel {
            self.focus = Focus::Composer;
        }
    }

    /// Bufferise un delta de streaming (appliqué au prochain tick).
    pub fn push_delta(&mut self, run_id: RunId, kind: DeltaKind, delta: &str) {
        if delta.is_empty() {
            return;
        }
        let target = match kind {
            DeltaKind::Text => &mut self.pending_streaming,
            DeltaKind::Thinking => &mut self.pending_thinking,
        };
        target.entry(run_id).or_default().push_str(delta);
    }

    /// Applique les deltas bufferisés toutes les 120 ms (tick TUI).
    pub fn flush_pending_deltas(&mut self) {
        for (run_id, text) in self.pending_streaming.drain() {
            if !text.is_empty() {
                self.streaming.entry(run_id).or_default().push_str(&text);
            }
        }
        for (run_id, text) in self.pending_thinking.drain() {
            if !text.is_empty() {
                self.thinking.entry(run_id).or_default().push_str(&text);
            }
        }
    }

    pub fn models_for_provider(&self) -> Vec<ModelInfo> {
        if !self.new_thread_models.is_empty() {
            return self.new_thread_models.clone();
        }
        self.providers
            .get(self.new_thread.provider)
            .map(|provider| provider.capabilities.models.clone())
            .unwrap_or_default()
    }

    pub fn variant_choices(&self) -> Vec<(Option<String>, String)> {
        let mut choices = vec![(None, "défaut".to_owned())];
        if let Some(model) = self.models_for_provider().get(self.new_thread.model) {
            for ModelVariant { id, name } in &model.variants {
                choices.push((Some(id.clone()), name.clone()));
            }
        }
        choices
    }

    pub fn selected_model_variant(&self) -> Option<String> {
        let choices = self.variant_choices();
        let index = self.new_thread.variant.min(choices.len().saturating_sub(1));
        choices.get(index).and_then(|(id, _)| id.clone())
    }

    pub fn settings_models(&self) -> Vec<ModelInfo> {
        if !self.thread_settings.models.is_empty() {
            return self.thread_settings.models.clone();
        }
        self.providers
            .get(self.thread_settings.provider)
            .map(|provider| provider.capabilities.models.clone())
            .unwrap_or_default()
    }

    pub fn settings_variant_choices(&self) -> Vec<(Option<String>, String)> {
        let mut choices = vec![(None, "défaut".to_owned())];
        if let Some(model) = self.settings_models().get(self.thread_settings.model) {
            for ModelVariant { id, name } in &model.variants {
                choices.push((Some(id.clone()), name.clone()));
            }
        }
        choices
    }

    pub fn provider_modes(&self, provider_index: usize) -> Vec<RuntimeMode> {
        self.providers
            .get(provider_index)
            .map(|provider| provider.capabilities.permission_modes.clone())
            .filter(|modes| !modes.is_empty())
            .unwrap_or_else(|| RuntimeMode::ALL.to_vec())
    }

    pub fn new_thread_project_is_git(&self) -> bool {
        self.projects
            .get(self.new_thread.project)
            .is_some_and(|project| project.is_git)
    }

    pub fn normalize_new_thread_worktree(&mut self) {
        if !self.new_thread_project_is_git() {
            self.new_thread.worktree = false;
            self.new_thread.reuse_worktree = false;
        }
    }

    pub fn project_kind(project: &Project) -> &'static str {
        if project.is_git {
            "dépôt Git"
        } else {
            "répertoire local"
        }
    }

    pub fn toast(&mut self, kind: ToastKind, message: impl Into<String>) {
        let message = message.into();
        self.status = message.clone();
        self.toasts.push(Toast {
            kind,
            message,
            created: Instant::now(),
        });
        if self.toasts.len() > 6 {
            self.toasts.remove(0);
        }
    }

    pub fn info(&mut self, message: impl Into<String>) {
        self.toast(ToastKind::Info, message);
    }

    pub fn success(&mut self, message: impl Into<String>) {
        self.toast(ToastKind::Success, message);
    }

    pub fn error(&mut self, message: impl Into<String>) {
        self.toast(ToastKind::Error, message);
    }

    pub fn expire_toasts(&mut self) {
        let now = Instant::now();
        self.toasts
            .retain(|toast| now.duration_since(toast.created).as_secs() < 6);
    }

    pub fn subagents(&self) -> &[SubagentInfo] {
        self.detail
            .as_ref()
            .map(|detail| detail.subagents.as_slice())
            .unwrap_or(&[])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_text_inserts_at_cursor_and_advances() {
        let mut composer = ComposerState::default();
        composer.set_text("bonjour monde");
        // Curseur après « bonjour ».
        composer.cursor = 7;
        composer.history_index = Some(2);
        composer.slash_selected = 3;
        composer.mention_selected = 2;
        composer.insert_text(" beau");
        assert_eq!(composer.text, "bonjour beau monde");
        assert_eq!(composer.cursor, 12);
        assert_eq!(composer.history_index, None);
        assert_eq!(composer.slash_selected, 0);
        assert_eq!(composer.mention_selected, 0);

        composer.insert_text(" !");
        assert_eq!(composer.text, "bonjour beau ! monde");
        assert_eq!(composer.cursor, 14);
    }
}
