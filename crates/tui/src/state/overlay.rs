use std::time::Instant;

use rucher_protocol::{CheckpointId, ProjectId, ThreadId};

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
    pub(crate) label: String,
    pub(crate) detail: String,
    pub(crate) kind: PaletteItemKind,
}

/// Cache des éléments de la palette, invalidé par empreinte du contexte
/// (mode, requête, projets, threads, résultats de recherche).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteCache {
    pub(crate) key: u64,
    pub(crate) items: Vec<PaletteItem>,
}

#[derive(Debug, Clone)]
pub struct PaletteState {
    pub(crate) mode: PaletteMode,
    pub(crate) query: String,
    pub(crate) selected: usize,
    pub(crate) cache: Option<PaletteCache>,
}

impl Default for PaletteState {
    fn default() -> Self {
        Self {
            mode: PaletteMode::Commands,
            query: String::new(),
            selected: 0,
            cache: None,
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
    pub(crate) kind: ToastKind,
    pub(crate) message: String,
    pub(crate) created: Instant,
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
    pub(crate) title: String,
    pub(crate) message: String,
    pub(crate) action: ConfirmAction,
}

#[derive(Debug, Clone)]
pub struct ReviewCommentState {
    pub(crate) field: usize,
    pub(crate) path: String,
    pub(crate) start_line: u32,
    pub(crate) end_line: u32,
    pub(crate) snippet: String,
    pub(crate) comment: String,
}

#[derive(Debug, Clone, Default)]
pub struct MessageActionsState {
    pub(crate) selected: usize,
}

#[derive(Debug, Clone, Default)]
pub struct RenameState {
    pub(crate) input: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilePromptAction {
    NewFolder,
    Rename { from: String },
    Move { from: String },
}

#[derive(Debug, Clone)]
pub struct FilePromptState {
    pub(crate) action: FilePromptAction,
    pub(crate) input: String,
}
