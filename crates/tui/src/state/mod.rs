mod cache;
mod composer;
mod overlay;
mod panels;
mod setup;
mod thread;

pub use cache::{
    BackgroundFetch, CachedMarkdown, CachedStreamMarkdown, CatalogFetch, CatalogTarget, LruCache,
    MAX_RENDER_CACHE_ENTRIES, MAX_STREAM_CACHE_ENTRIES, MAX_TRANSCRIPT_HEIGHT_CACHE_ENTRIES,
    content_fingerprint, fingerprint_bytes, fingerprint_u64, theme_fingerprint,
};
pub use composer::{ComposerState, MentionFilesState, TranscriptState};
pub use overlay::{
    ConfirmAction, ConfirmState, FilePromptAction, FilePromptState, MessageActionsState, Overlay,
    PaletteCache, PaletteItem, PaletteItemKind, PaletteMode, PaletteState, RenameState,
    ReviewCommentState, Toast, ToastKind, UndoAction,
};
#[allow(unused_imports)]
pub use panels::{
    ActivityFilter, ActivityState, CheckpointState, DiffReload, DiffScopeStep, DiffState, FileNav,
    FileState, LayoutState, MAX_ACTIVITY_ENTRIES, Panel, PanelTarget, SettingsState, TerminalState,
    next_diff_scope,
};
pub use setup::{SetupEditor, SetupState, SetupTab};
pub use thread::{NewThreadState, PendingNewThread, QueueState, ThreadSettingsState};

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use rucher_protocol::{
    ActivityEntry, AgentInfo, DeltaKind, ModelInfo, ModelVariant, PermissionRequest, PlanEntry,
    Project, ProjectId, ProviderCommand, ProviderInfo, QueuedTurn, RucherError, RunId, RuntimeMode,
    SubagentInfo, ThreadDetail, ThreadId, ThreadSearchResult, ThreadSummary,
};

use crate::keymap::Keymap;
use crate::notify::NotificationPrefs;
use crate::selection::{RenderedTextArea, SelectionArea, TextSelection, selection_text};
use crate::theme::Theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Sidebar,
    Transcript,
    Composer,
    Panel,
}

/// État de l'application TUI (sans I/O pour le rendu).
pub struct App {
    pub(crate) providers: Vec<ProviderInfo>,
    pub(crate) agents: Vec<AgentInfo>,
    pub(crate) projects: Vec<Project>,
    /// Projet dont les threads sont affichés dans la TUI.
    pub(crate) current_project_id: Option<ProjectId>,
    /// Ligne sélectionnée dans le sélecteur de projet (`Overlay::Projects`).
    pub(crate) project_selection: usize,
    pub(crate) threads: Vec<ThreadSummary>,
    pub(crate) detail: Option<ThreadDetail>,
    /// Dernier plan annoncé par le provider du thread courant.
    pub(crate) plan: Vec<PlanEntry>,
    /// Dernières commandes annoncées par le provider du thread courant.
    pub(crate) provider_commands: Vec<ProviderCommand>,
    /// Commandes slash personnalisées (gabarits Markdown locaux).
    pub(crate) templates: Vec<crate::templates::PromptTemplate>,
    pub(crate) selected: usize,
    pub(crate) marked: HashSet<ThreadId>,
    pub(crate) streaming: HashMap<RunId, String>,
    pub(crate) thinking: HashMap<RunId, String>,
    /// Deltas reçus entre deux ticks : bufferisés pour éviter un re-rendu par delta.
    pub(crate) pending_streaming: HashMap<RunId, String>,
    pub(crate) pending_thinking: HashMap<RunId, String>,
    /// Cache de rendu Markdown du message en cours par run (rendu
    /// incrémental, clé par empreinte du contenu et du thème).
    pub(crate) stream_render_cache: LruCache<RunId, CachedStreamMarkdown>,
    pub(crate) pending_permission: Option<PermissionRequest>,
    pub(crate) overlay: Overlay,
    pub(crate) overlay_scroll: u16,
    pub(crate) panel: Panel,
    pub(crate) focus: Focus,
    pub(crate) new_thread: NewThreadState,
    pub(crate) new_thread_models: Vec<ModelInfo>,
    /// Catalogues de modèles récupérés à la demande (par provider), pour la capacité images.
    pub(crate) model_catalogs: HashMap<String, Vec<ModelInfo>>,
    pub(crate) catalog_loading: bool,
    pub(crate) catalog_request_id: u64,
    pub(crate) catalog_tx: Option<tokio::sync::mpsc::UnboundedSender<CatalogFetch>>,
    /// Canal des chargements asynchrones de thread/activité, appliqués par
    /// la boucle principale dès réception (séquences anti-périmées ci-dessous).
    pub(crate) background_tx: Option<tokio::sync::mpsc::UnboundedSender<BackgroundFetch>>,
    pub(crate) thread_fetch_seq: u64,
    pub(crate) activity_fetch_seq: u64,
    pub(crate) commit_message: String,
    pub(crate) composer: ComposerState,
    /// Fichiers du workspace du thread courant, chargés pour les mentions `@`.
    pub(crate) mention_files: MentionFilesState,
    pub(crate) new_project_path: String,
    /// Nouveau thread demandé alors qu'aucun projet n'existe encore : à
    /// reprendre (création directe ou formulaire) après l'ajout du projet.
    pub(crate) pending_new_thread: Option<PendingNewThread>,
    pub(crate) transcript: TranscriptState,
    pub(crate) diff: DiffState,
    pub(crate) activity: ActivityState,
    pub(crate) files: FileState,
    pub(crate) terminals: TerminalState,
    pub(crate) settings: SettingsState,
    pub(crate) checkpoints: CheckpointState,
    pub(crate) queue_state: QueueState,
    pub(crate) palette: PaletteState,
    pub(crate) search_result: Option<ThreadSearchResult>,
    pub(crate) thread_settings: ThreadSettingsState,
    pub(crate) setup: SetupState,
    pub(crate) message_actions: MessageActionsState,
    pub(crate) rename: RenameState,
    pub(crate) file_prompt: Option<FilePromptState>,
    pub(crate) confirm: Option<ConfirmState>,
    pub(crate) review_comment: Option<ReviewCommentState>,
    pub(crate) toasts: Vec<Toast>,
    pub(crate) undo: Option<UndoAction>,
    pub(crate) status: String,
    pub(crate) connected: bool,
    pub(crate) quit: bool,
    pub(crate) keymap: Keymap,
    pub(crate) theme: Theme,
    pub(crate) notifications: NotificationPrefs,
    pub(crate) zen_mode: bool,
    pub(crate) show_tool_calls: bool,
    pub(crate) show_thinking: bool,
    pub(crate) spinner_tick: usize,
    pub(crate) render_cache: LruCache<rucher_protocol::MessageId, CachedMarkdown>,
    /// Hauteurs (visuelle, logique) des blocs du transcript par empreinte
    /// contenu/thème/largeur : le fenêtrage n'a pas à tout re-mesurer.
    pub(crate) transcript_heights: LruCache<u64, (usize, usize)>,
    pub(crate) selection: Option<TextSelection>,
    pub(crate) layout: LayoutState,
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
            stream_render_cache: LruCache::with_capacity(MAX_STREAM_CACHE_ENTRIES),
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
            background_tx: None,
            thread_fetch_seq: 0,
            activity_fetch_seq: 0,
            commit_message: String::new(),
            composer: ComposerState::default(),
            mention_files: MentionFilesState::default(),
            new_project_path: String::new(),
            pending_new_thread: None,
            transcript: TranscriptState {
                follow: true,
                ..Default::default()
            },
            diff: DiffState::default(),
            activity: ActivityState::default(),
            files: FileState::default(),
            terminals: TerminalState::default(),
            settings: SettingsState::default(),
            checkpoints: CheckpointState::default(),
            queue_state: QueueState::default(),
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
            render_cache: LruCache::with_capacity(MAX_RENDER_CACHE_ENTRIES),
            transcript_heights: LruCache::with_capacity(MAX_TRANSCRIPT_HEIGHT_CACHE_ENTRIES),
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

    pub fn selected_thread(&self) -> Option<&ThreadSummary> {
        self.threads.get(self.selected)
    }

    /// Vide tous les caches de rendu du transcript (rechargement de thème…) :
    /// les clés intègrent déjà l'empreinte du thème, ce vidage évite en plus
    /// de conserver des entrées devenues inutilisables.
    pub fn clear_render_caches(&mut self) {
        self.render_cache.clear();
        self.stream_render_cache.clear();
        self.transcript_heights.clear();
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
        self.queue_state.clear();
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
        self.transcript_heights.clear();
        self.model_catalogs.clear();
        self.selection = None;
        self.undo = None;
        self.set_panel(Panel::None);
        if self.focus == Focus::Panel {
            self.focus = Focus::Composer;
        }
    }

    /// Ouvre (ou remplace) l'overlay courant.
    pub(crate) fn set_overlay(&mut self, overlay: Overlay) {
        self.overlay = overlay;
    }

    /// Ferme l'overlay courant.
    pub(crate) fn close_overlay(&mut self) {
        self.overlay = Overlay::None;
    }

    /// Affiche le panneau latéral `panel` (`Panel::None` le masque).
    pub(crate) fn set_panel(&mut self, panel: Panel) {
        self.panel = panel;
    }

    /// Sélectionne le thread d'index `index` dans la liste du projet courant
    /// (borne incluse) et invalide la sélection de texte. Retourne `false`
    /// sans rien changer si l'index est hors bornes.
    pub(crate) fn select_thread_index(&mut self, index: usize) -> bool {
        if index >= self.threads.len() {
            return false;
        }
        self.clear_selection();
        self.selected = index;
        true
    }

    /// Insère ou remplace le résumé d'un thread du projet courant (ignore les
    /// threads d'un autre projet, comme avant).
    pub(crate) fn upsert_thread(&mut self, summary: ThreadSummary) {
        if self.current_project_id != Some(summary.project_id) {
            return;
        }
        if let Some(existing) = self
            .threads
            .iter_mut()
            .find(|thread| thread.id == summary.id)
        {
            *existing = summary;
        } else {
            self.threads.push(summary);
        }
    }

    /// Remplace la file d'attente du thread courant (sélection recalée).
    pub(crate) fn apply_queue_turns(&mut self, turns: Vec<QueuedTurn>) {
        self.queue_state.set_turns(turns);
    }

    /// Ajoute une entrée d'activité (plafonnée par `ActivityState::push`).
    pub(crate) fn push_activity(&mut self, entry: ActivityEntry) {
        self.activity.push(entry);
    }

    /// Libère tout l'état de streaming d'un run terminé (texte, pensée,
    /// deltas en attente et cache de rendu).
    pub(crate) fn clear_streaming_run(&mut self, run_id: RunId) {
        self.streaming.remove(&run_id);
        self.thinking.remove(&run_id);
        self.pending_streaming.remove(&run_id);
        self.pending_thinking.remove(&run_id);
        self.stream_render_cache.remove(&run_id);
    }

    /// Applique un détail de thread fraîchement chargé (branche commune aux
    /// chargements synchrones et asynchrones) : remplace le détail courant et,
    /// pour un changement de thread, réinitialise les états liés puis applique
    /// l'activité chargée si elle est encore la plus récente (`activity_current`).
    pub(crate) fn apply_fetched_thread_detail(
        &mut self,
        detail: ThreadDetail,
        activity: Option<Result<Vec<ActivityEntry>, RucherError>>,
        activity_current: bool,
    ) {
        let same_thread = self
            .detail
            .as_ref()
            .is_some_and(|current| current.summary.id == detail.summary.id);
        if !same_thread {
            self.clear_selection();
        }
        self.pending_permission = detail.pending_permissions.first().cloned();
        self.apply_queue_turns(detail.queue.clone());
        self.checkpoints.selected = self
            .checkpoints
            .selected
            .min(detail.checkpoints.len().saturating_sub(1));
        self.plan = detail.plan.clone();
        self.provider_commands = detail.available_commands.clone();
        self.detail = Some(detail);
        if !same_thread {
            self.transcript.follow = true;
            self.transcript.scroll = 0;
            self.activity.clear();
            self.files = Default::default();
            self.diff = Default::default();
            self.terminals = Default::default();
            self.message_actions = MessageActionsState::default();
            if activity_current && let Some(entries) = activity {
                match entries {
                    Ok(entries) => self.activity.set_entries(entries),
                    Err(err) => self.error(err.to_string()),
                }
            }
        }
        if self.pending_permission.is_some()
            && matches!(self.overlay, Overlay::None | Overlay::Permission)
        {
            self.set_overlay(Overlay::Permission);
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

    pub fn models_for_provider(&self) -> &[ModelInfo] {
        if !self.new_thread_models.is_empty() {
            return &self.new_thread_models;
        }
        self.providers
            .get(self.new_thread.provider)
            .map(|provider| provider.capabilities.models.as_slice())
            .unwrap_or(&[])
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
        let model = self.models_for_provider().get(self.new_thread.model)?;
        let index = self.new_thread.variant.min(model.variants.len());
        if index == 0 {
            None
        } else {
            model
                .variants
                .get(index - 1)
                .map(|variant| variant.id.clone())
        }
    }

    pub fn settings_models(&self) -> &[ModelInfo] {
        if !self.thread_settings.models.is_empty() {
            return &self.thread_settings.models;
        }
        self.providers
            .get(self.thread_settings.provider)
            .map(|provider| provider.capabilities.models.as_slice())
            .unwrap_or(&[])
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
