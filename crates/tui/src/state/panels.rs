use std::collections::HashMap;

use ratatui::layout::Rect;
use rucher_protocol::{
    ActivityEntry, ActivityKind, CheckpointId, DiffScope, DiffSummary, FileContent, FileDiff,
    FileEntry, FileSearchMatch, SettingsResult, TerminalInfo,
};

use super::cache::{fingerprint_bytes, fingerprint_u64};
use crate::selection::RenderedTextArea;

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

/// Diff affiché dans le panneau Diff : périmètre courant, commit ou checkpoint
/// affiché, sélection parmi les fichiers visibles et défilement du patch.
#[derive(Debug, Clone, Default)]
pub struct DiffState {
    pub(crate) summary: Option<DiffSummary>,
    pub(crate) scope: DiffScope,
    /// Hash du commit affiché lorsque `scope == DiffScope::Commit`.
    pub(crate) commit: Option<String>,
    /// Checkpoint affiché (diff de checkpoint) : prioritaire sur le périmètre.
    pub(crate) checkpoint: Option<CheckpointId>,
    /// Index (dans `summary.files`) du fichier sélectionné.
    pub(crate) selected_file: usize,
    /// Décalage de la fenêtre de liste, en fichiers visibles.
    pub(crate) file_scroll: usize,
    /// Décalage vertical du patch du fichier sélectionné.
    pub(crate) scroll: u16,
    /// Filtre de fichiers (chemin ou contenu de patch), insensible à la casse.
    pub(crate) find: Option<String>,
    /// Cache du filtre normalisé et des résultats par fichier, invalidé dès
    /// que le filtre ou le résumé de diff change (empreintes comparées).
    match_cache: std::cell::RefCell<DiffMatchCache>,
}

#[derive(Debug, Clone, Default)]
struct DiffMatchCache {
    needle_source: Option<String>,
    needle_lower: String,
    fingerprint: u64,
    results: Vec<bool>,
}

fn diff_files_fingerprint(files: &[FileDiff]) -> u64 {
    let mut seed = 0xcbf2_9ce4_8422_2325u64;
    seed = fingerprint_u64(seed, files.len() as u64);
    for file in files {
        seed = fingerprint_bytes(seed, file.path.as_bytes());
        seed = fingerprint_u64(seed, 0xff);
        match &file.patch {
            Some(patch) => {
                seed = fingerprint_u64(seed, 1);
                seed = fingerprint_bytes(seed, patch.as_bytes());
            }
            None => {
                seed = fingerprint_u64(seed, 0);
            }
        }
    }
    seed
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
    pub(crate) scope: DiffScope,
    /// Périmètre sauté faute de checkpoint disponible.
    pub(crate) skipped: Option<DiffScope>,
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

    /// Aiguille normalisée (minuscules), mise en cache et invalidée quand le
    /// filtre change. Chaîne vide = aucun filtre.
    fn cached_needle_lower(&self) -> String {
        let source = self.find.clone().filter(|find| !find.is_empty());
        let mut cache = self.match_cache.borrow_mut();
        if cache.needle_source != source {
            cache.needle_source = source.clone();
            cache.needle_lower = source.map(|find| find.to_lowercase()).unwrap_or_default();
            cache.results.clear();
            cache.fingerprint = 0;
        }
        cache.needle_lower.clone()
    }

    /// Résultats de filtre par fichier du résumé courant, calculés une seule
    /// fois par (filtre, résumé) puis réutilisés à chaque frame.
    fn cached_match_results(&self) -> Vec<bool> {
        let Some(diff) = &self.summary else {
            return Vec::new();
        };
        let needle = self.cached_needle_lower();
        if needle.is_empty() {
            return vec![true; diff.files.len()];
        }
        let fingerprint = diff_files_fingerprint(&diff.files);
        {
            let cache = self.match_cache.borrow();
            if cache.fingerprint == fingerprint
                && cache.needle_source == self.find
                && cache.results.len() == diff.files.len()
            {
                return cache.results.clone();
            }
        }
        let results: Vec<bool> = diff
            .files
            .iter()
            .map(|file| {
                file.path.to_lowercase().contains(&needle)
                    || file
                        .patch
                        .as_deref()
                        .is_some_and(|patch| patch.to_lowercase().contains(&needle))
            })
            .collect();
        let mut cache = self.match_cache.borrow_mut();
        cache.needle_source = self.find.clone().filter(|find| !find.is_empty());
        cache.needle_lower = needle;
        cache.fingerprint = fingerprint;
        cache.results = results.clone();
        results
    }

    /// Vrai si `file` passe le filtre courant (chemin ou contenu du patch).
    pub fn matches(&self, file: &FileDiff) -> bool {
        if !self.is_filtered() {
            return true;
        }
        if let Some(diff) = &self.summary
            && let Some(index) = diff
                .files
                .iter()
                .position(|candidate| std::ptr::eq(candidate, file))
        {
            return self.cached_match_results()[index];
        }
        let needle = self.cached_needle_lower();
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
        self.cached_match_results()
            .into_iter()
            .enumerate()
            .filter(|(_, visible)| *visible)
            .map(|(index, _)| index)
            .take(diff.files.len())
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
        *self.match_cache.borrow_mut() = DiffMatchCache::default();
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
        *self.match_cache.borrow_mut() = DiffMatchCache::default();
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

/// Plafond d'entrées d'activité conservées côté TUI.
pub const MAX_ACTIVITY_ENTRIES: usize = 500;

#[derive(Debug, Clone, Default)]
pub struct ActivityState {
    pub(crate) entries: Vec<ActivityEntry>,
    pub(crate) filter: ActivityFilter,
    /// Index (dans `entries`) de l'entrée sélectionnée.
    pub(crate) selected: usize,
    /// Décalage vertical du viewport, en lignes visuelles. Recalculé à chaque
    /// rendu pour que l'entrée sélectionnée reste visible.
    pub(crate) scroll: u16,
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
    pub(crate) entries: Vec<FileEntry>,
    /// Index de ligne combiné (lignes de navigation incluses, entrées réelles
    /// décalées de `nav_count()`).
    pub(crate) selected: usize,
    pub(crate) path: Option<String>,
    pub(crate) content: Option<FileContent>,
    pub(crate) edit: Option<String>,
    pub(crate) dirty: bool,
    pub(crate) editing: bool,
    /// Décalage vertical du contenu affiché dans le panneau Fichiers.
    pub(crate) scroll: u16,
    /// Répertoire courant affiché (mis à jour par `load_files`, utilisé pour recharger).
    pub(crate) dir: Option<String>,
    /// Requête de recherche de code (`/` dans le panneau Fichiers).
    pub(crate) search_input: String,
    /// La vue de recherche est affichée dans le panneau Fichiers.
    pub(crate) search_active: bool,
    /// La requête de recherche est en cours de saisie.
    pub(crate) search_editing: bool,
    /// Résultats de la dernière recherche (`fs.search`).
    pub(crate) search_results: Vec<FileSearchMatch>,
    /// Résultat sélectionné dans la vue de recherche.
    pub(crate) search_selected: usize,
    /// Dernière recherche tronquée par le serveur.
    pub(crate) search_truncated: bool,
    /// Nombre de fichiers scannés par la dernière recherche.
    pub(crate) search_files_scanned: u32,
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
    pub(crate) terminals: Vec<TerminalInfo>,
    pub(crate) parsers: HashMap<String, vt100::Parser>,
    pub(crate) active: Option<String>,
    pub(crate) selected: usize,
    pub(crate) input_focus: bool,
    /// Taille (colonnes, lignes) souhaitée pour le terminal actif, calculée
    /// au dernier rendu du panneau Terminal.
    pub(crate) desired: (u16, u16),
    /// Dernière taille effectivement envoyée au serveur pour chaque terminal.
    pub(crate) sent: Option<(String, u16, u16)>,
}

#[derive(Debug, Clone, Default)]
pub struct SettingsState {
    pub(crate) result: Option<SettingsResult>,
    pub(crate) selected: usize,
    pub(crate) dirty: bool,
}

#[derive(Debug, Clone, Default)]
pub struct CheckpointState {
    pub(crate) selected: usize,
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
    pub(crate) sidebar: Rect,
    pub(crate) sidebar_inner: Rect,
    pub(crate) sidebar_offset: usize,
    /// Index de thread (dans `App::threads`) par ligne de la liste, `None` pour un en-tête de section.
    pub(crate) sidebar_rows: Vec<Option<usize>>,
    pub(crate) transcript: Rect,
    pub(crate) composer: Rect,
    pub(crate) panel: Option<Rect>,
    /// Contenu intérieur du panneau affiché (hors bordures).
    pub(crate) panel_inner: Option<Rect>,
    /// Cibles cliquables du panneau affiché, en coordonnées écran.
    pub(crate) panel_targets: Vec<(Rect, PanelTarget)>,
    /// Contenu affiché du transcript, utilisé pour la sélection et la copie.
    pub(crate) transcript_text: RenderedTextArea,
    /// Références de fichiers cliquables (`Ctrl+clic`) du transcript visible,
    /// en coordonnées écran comme `panel_targets`.
    pub(crate) transcript_file_links: Vec<(Rect, crate::markdown::FileLinkTarget)>,
    /// Contenu affiché du composer, utilisé pour la sélection et la copie.
    pub(crate) composer_text: RenderedTextArea,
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
