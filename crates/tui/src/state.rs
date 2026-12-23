use std::collections::{HashMap, HashSet};
use std::time::Instant;

use ratatui::text::Line;
use rucher_protocol::{
    ActivityEntry, CheckpointId, DiffScope, DiffSummary, FileContent, FileEntry, MessageAttachment,
    ModelInfo, ModelVariant, PermissionRequest, Project, ProviderInfo, QueuedTurn, RunId,
    RuntimeMode, SettingsResult, SubagentInfo, TerminalInfo, ThreadDetail, ThreadId,
    ThreadSearchResult, ThreadSummary,
};

use crate::keymap::Keymap;
use crate::theme::Theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overlay {
    None,
    Help,
    NewThread,
    Permission,
    Commit,
    AddProject,
    Palette,
    Queue,
    ThreadSettings,
    MessageActions,
    Rename,
    Confirm,
    ReviewComment,
    DiffFind,
    TranscriptSearch,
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

#[derive(Debug, Clone, Default)]
pub struct DiffState {
    pub summary: Option<DiffSummary>,
    pub scope: DiffScope,
    pub selected_file: usize,
    pub scroll: u16,
    pub find: Option<String>,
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

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "tout",
            Self::Tools => "outils",
            Self::Errors => "erreurs",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ActivityState {
    pub entries: Vec<ActivityEntry>,
    pub filter: ActivityFilter,
    pub selected: usize,
}

#[derive(Debug, Clone, Default)]
pub struct TranscriptState {
    pub follow: bool,
    pub scroll: u16,
    pub max_scroll: u16,
    pub search: Option<String>,
    pub search_index: usize,
}

#[derive(Debug, Clone)]
pub struct ComposerState {
    pub text: String,
    pub focused: bool,
    pub history_index: Option<usize>,
    pub stash: Vec<String>,
    pub chips: Vec<MessageAttachment>,
}

impl Default for ComposerState {
    fn default() -> Self {
        Self {
            text: String::new(),
            focused: true,
            history_index: None,
            stash: Vec::new(),
            chips: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct FileState {
    pub entries: Vec<FileEntry>,
    pub selected: usize,
    pub path: Option<String>,
    pub content: Option<FileContent>,
    pub edit: Option<String>,
    pub dirty: bool,
    pub editing: bool,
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

#[derive(Debug, Clone, Default)]
pub struct ThreadSettingsState {
    pub field: usize,
    pub provider: usize,
    pub model: usize,
    pub variant: usize,
    pub runtime_mode: RuntimeMode,
    pub models: Vec<ModelInfo>,
    pub loading: bool,
    pub request_id: u64,
}

#[derive(Debug, Clone)]
pub struct NewThreadState {
    pub project: usize,
    pub provider: usize,
    pub model: usize,
    pub variant: usize,
    pub runtime_mode: RuntimeMode,
    pub worktree: bool,
    pub reuse_worktree: bool,
    pub field: usize,
    pub request_id: u64,
}

impl Default for NewThreadState {
    fn default() -> Self {
        Self {
            project: 0,
            provider: 0,
            model: 0,
            variant: 0,
            runtime_mode: RuntimeMode::Auto,
            worktree: false,
            reuse_worktree: false,
            field: 1,
            request_id: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogTarget {
    NewThread,
    ThreadSettings,
}

#[derive(Debug, Clone)]
pub struct CatalogFetch {
    pub target: CatalogTarget,
    pub request_id: u64,
    pub result: Result<Vec<ModelInfo>, String>,
}

/// État de l'application TUI (sans I/O pour le rendu).
pub struct App {
    pub providers: Vec<ProviderInfo>,
    pub projects: Vec<Project>,
    pub threads: Vec<ThreadSummary>,
    pub detail: Option<ThreadDetail>,
    pub selected: usize,
    pub marked: HashSet<ThreadId>,
    pub streaming: HashMap<RunId, String>,
    pub thinking: HashMap<RunId, String>,
    pub pending_permission: Option<PermissionRequest>,
    pub overlay: Overlay,
    pub overlay_scroll: u16,
    pub panel: Panel,
    pub focus: Focus,
    pub new_thread: NewThreadState,
    pub new_thread_models: Vec<ModelInfo>,
    pub catalog_loading: bool,
    pub catalog_request_id: u64,
    pub catalog_tx: Option<tokio::sync::mpsc::UnboundedSender<CatalogFetch>>,
    pub commit_message: String,
    pub composer: ComposerState,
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
    pub message_actions: MessageActionsState,
    pub rename: RenameState,
    pub confirm: Option<ConfirmState>,
    pub review_comment: Option<ReviewCommentState>,
    pub toasts: Vec<Toast>,
    pub undo: Option<UndoAction>,
    pub status: String,
    pub connected: bool,
    pub quit: bool,
    pub keymap: Keymap,
    pub theme: Theme,
    pub zen_mode: bool,
    pub show_tool_calls: bool,
    pub render_cache: HashMap<rucher_protocol::MessageId, (usize, Vec<Line<'static>>)>,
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
            projects: Vec::new(),
            threads: Vec::new(),
            detail: None,
            selected: 0,
            marked: HashSet::new(),
            streaming: HashMap::new(),
            thinking: HashMap::new(),
            pending_permission: None,
            overlay: Overlay::None,
            overlay_scroll: 0,
            panel: Panel::None,
            focus: Focus::Composer,
            new_thread: NewThreadState::default(),
            new_thread_models: Vec::new(),
            catalog_loading: false,
            catalog_request_id: 0,
            catalog_tx: None,
            commit_message: String::new(),
            composer: ComposerState::default(),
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
            message_actions: MessageActionsState::default(),
            rename: RenameState::default(),
            confirm: None,
            review_comment: None,
            toasts: Vec::new(),
            undo: None,
            status: "Prêt".to_owned(),
            connected: true,
            quit: false,
            keymap: Keymap::load_default(),
            theme: Theme::load_default(),
            zen_mode: false,
            show_tool_calls: true,
            render_cache: HashMap::new(),
        }
    }

    pub fn selected_thread(&self) -> Option<ThreadSummary> {
        self.threads.get(self.selected).cloned()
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
