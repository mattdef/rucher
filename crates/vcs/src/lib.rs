//! Source control : worktrees Git, diff, statut, commit, push, PR et checkpoints.
//!
//! Toutes les opérations passent par `git`/`gh` en shell-out (`Command` sans shell),
//! sérialisées par dépôt via un verrou asynchrone. Les refs de checkpoint vivent
//! sous `refs/rucher/checkpoints/...` et ne touchent jamais la branche utilisateur.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use rucher_protocol::{
    DiffSummary, FileDiff, FileStatus, Project, RestoreId, RucherError, RunId, ThreadCommitResult,
    ThreadId, ThreadPrResult, ThreadPushResult, WorktreeInfo,
};
use tokio::process::Command;
use tokio::sync::Mutex as AsyncMutex;

/// Erreurs des opérations Git/GitHub.
#[derive(Debug, thiserror::Error)]
pub enum VcsError {
    #[error("git failed ({command}): {message}")]
    Git { command: String, message: String },
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("not a git repository: {0}")]
    NotARepo(String),
    #[error("not a directory: {0}")]
    NotADirectory(String),
    #[error("worktree is dirty (use force to remove it)")]
    DirtyWorktree,
    #[error("nothing to commit")]
    NothingToCommit,
    #[error("gh CLI unavailable")]
    GhUnavailable,
    #[error("invalid vcs state: {0}")]
    InvalidState(String),
}

impl From<VcsError> for RucherError {
    fn from(err: VcsError) -> Self {
        Self::Message(err.to_string())
    }
}

/// Informations d'un checkpoint capturé.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointRef {
    pub commit: String,
    pub git_ref: String,
}

/// Projet résolu : racine Git si le répertoire est dans un dépôt, sinon le
/// répertoire canonique lui-même (`is_git = false`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedProject {
    pub path: PathBuf,
    pub is_git: bool,
}

struct CmdOutput {
    stdout: String,
}

/// Plafond commun (en caractères) des patchs renvoyés dans un diff.
const MAX_PATCH_CHARS: usize = 16_000;

/// Tronque un patch au plafond commun et signale la troncature.
fn truncate_patch(patch: String) -> (Option<String>, bool) {
    if patch.is_empty() {
        return (None, false);
    }
    if patch.chars().count() > MAX_PATCH_CHARS {
        (Some(patch.chars().take(MAX_PATCH_CHARS).collect()), true)
    } else {
        (Some(patch), false)
    }
}

/// Diff d'un fichier non suivi, généré manuellement (sans `git add`, donc
/// sans toucher au vrai index) : en-tête de nouveau fichier + lignes `+`.
/// Le contenu est lu en perte UTF-8 raisonnable ; un fichier binaire
/// (octet NUL dans les 8192 premiers octets) n'a ni patch ni additions.
/// Les fins de ligne CRLF sont normalisées par `lines()`, et l'absence de
/// saut de ligne final est signalée comme dans un vrai diff Git.
///
/// Lecture bornée/streaming : le fichier n'est jamais chargé en entier.
/// Une première passe compte les lignes (sémantique `lines()` : nombre de
/// `\n`, plus une dernière ligne sans terminateur) et détecte le binaire ;
/// une seconde passe construit le patch en ne conservant que le préfixe
/// jusqu'à `MAX_PATCH_CHARS` caractères (comme `truncate_patch`), la suite
/// du fichier n'étant pas relue. Résultat identique à l'ancienne lecture
/// complète pour les fichiers ordinaires.
fn untracked_file_diff(worktree: &Path, path: String) -> FileDiff {
    use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};

    let full_path = worktree.join(&path);
    let untracked =
        |additions: u32, binary: bool, patch: Option<String>, truncated: bool| FileDiff {
            path: path.clone(),
            old_path: None,
            status: FileStatus::Untracked,
            additions,
            deletions: 0,
            binary,
            patch,
            truncated,
        };
    if full_path.is_dir() {
        // Entrée de répertoire non suivi (statut Git sans
        // `--untracked-files=all`) : aucun contenu de fichier à présenter.
        return untracked(0, false, None, false);
    }
    let Ok(mut file) = std::fs::File::open(&full_path) else {
        // Illisible/absent : même résultat qu'un contenu vide auparavant
        // (en-têtes seuls, aucune addition).
        let mut patch = String::new();
        patch.push_str(&format!("diff --git a/{path} b/{path}\n"));
        patch.push_str("new file mode 100644\n--- /dev/null\n");
        patch.push_str(&format!("+++ b/{path}\n"));
        let (patch, truncated) = truncate_patch(patch);
        return untracked(0, false, patch, truncated);
    };

    // Passe 1 — streaming par chunks : NUL dans les 8192 premiers octets,
    // comptage des `\n` et dernier octet (équivalent octet de la sémantique
    // `lines()`/`ends_with('\n')` sur le texte décodé en perte : les octets
    // multi-octets UTF-8 ne contiennent jamais 0x0A).
    let mut saw_nul = false;
    let mut seen: usize = 0;
    let mut newline_count: u64 = 0;
    let mut last_byte: Option<u8> = None;
    let mut total_bytes: u64 = 0;
    let mut buffer = [0_u8; 8192];
    loop {
        let read = match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(_) => break,
        };
        total_bytes += read as u64;
        for (index, byte) in buffer[..read].iter().enumerate() {
            if seen + index < 8192 && *byte == 0 {
                saw_nul = true;
            }
            if *byte == b'\n' {
                newline_count += 1;
            }
        }
        seen += read;
        last_byte = Some(buffer[read - 1]);
    }
    if saw_nul {
        return untracked(0, true, None, false);
    }
    let additions_u64 = if total_bytes == 0 {
        0
    } else if last_byte == Some(b'\n') {
        newline_count
    } else {
        newline_count + 1
    };
    let additions = u32::try_from(additions_u64).unwrap_or(u32::MAX);
    let ends_with_newline = last_byte == Some(b'\n');

    // Passe 2 — patch limité au préfixe utile (`MAX_PATCH_CHARS` caractères
    // + de quoi détecter la troncature), lu ligne par ligne.
    let mut patch = String::new();
    let mut patch_chars: usize = 0;
    let push_capped = |patch: &mut String, patch_chars: &mut usize, text: &str| {
        let budget = (MAX_PATCH_CHARS + 1).saturating_sub(*patch_chars);
        if budget == 0 {
            return;
        }
        let taken: String = text.chars().take(budget).collect();
        *patch_chars += taken.chars().count();
        patch.push_str(&taken);
    };
    push_capped(
        &mut patch,
        &mut patch_chars,
        &format!("diff --git a/{path} b/{path}\n"),
    );
    push_capped(&mut patch, &mut patch_chars, "new file mode 100644\n");
    push_capped(&mut patch, &mut patch_chars, "--- /dev/null\n");
    push_capped(&mut patch, &mut patch_chars, &format!("+++ b/{path}\n"));
    if additions_u64 > 0 {
        push_capped(
            &mut patch,
            &mut patch_chars,
            &format!("@@ -0,0 +1,{additions_u64} @@\n"),
        );
        if file.seek(SeekFrom::Start(0)).is_err() {
            return untracked(additions, false, Some(patch), patch_chars > MAX_PATCH_CHARS);
        }
        let mut reader = BufReader::new(file);
        let mut completed = true;
        loop {
            if patch_chars > MAX_PATCH_CHARS {
                completed = false;
                break;
            }
            let mut raw_line: Vec<u8> = Vec::new();
            match reader.read_until(b'\n', &mut raw_line) {
                Ok(0) => break,
                Ok(_) => {}
                Err(_) => {
                    completed = false;
                    break;
                }
            }
            // `lines()` : terminateur `\n` retiré puis `\r` d'un `\r\n` ;
            // une dernière ligne sans `\n` gardée telle quelle.
            let terminated = raw_line.last() == Some(&b'\n');
            if terminated {
                raw_line.pop();
                if raw_line.last() == Some(&b'\r') {
                    raw_line.pop();
                }
            }
            let line = String::from_utf8_lossy(&raw_line).into_owned();
            push_capped(&mut patch, &mut patch_chars, "+");
            // N'ajouter que le préfixe de ligne utile au plafond.
            let budget = (MAX_PATCH_CHARS + 1).saturating_sub(patch_chars);
            let taken: String = line.chars().take(budget).collect();
            patch_chars += taken.chars().count();
            patch.push_str(&taken);
            if taken.chars().count() < line.chars().count() {
                completed = false;
                if patch_chars > MAX_PATCH_CHARS {
                    break;
                }
            } else {
                push_capped(&mut patch, &mut patch_chars, "\n");
            }
        }
        if completed && !ends_with_newline {
            push_capped(
                &mut patch,
                &mut patch_chars,
                "\\ No newline at end of file\n",
            );
        }
    }
    let truncated = patch_chars > MAX_PATCH_CHARS;
    let patch = if truncated {
        Some(patch.chars().take(MAX_PATCH_CHARS).collect())
    } else {
        Some(patch)
    };
    untracked(additions, false, patch, truncated)
}

/// Opérations VCS ; les worktrees sont créés sous `worktrees_root`.
pub struct Vcs {
    worktrees_root: PathBuf,
    locks: Mutex<HashMap<PathBuf, Arc<AsyncMutex<()>>>>,
    /// `cwd` normalisé (canonique si possible) → répertoire Git commun
    /// résolu. Évite un `git rev-parse --git-common-dir` par prise de verrou ;
    /// le repli canonique (hors dépôt) est mis en cache aussi. Les worktrees
    /// d'un même dépôt partagent la même valeur (le common dir), donc la
    /// même clé de verrou qu'avant.
    common_dirs: Mutex<HashMap<PathBuf, PathBuf>>,
}

impl Vcs {
    pub fn new(worktrees_root: impl Into<PathBuf>) -> Self {
        Self {
            worktrees_root: worktrees_root.into(),
            locks: Mutex::new(HashMap::new()),
            common_dirs: Mutex::new(HashMap::new()),
        }
    }

    fn lock_for_key(&self, key: PathBuf) -> Arc<AsyncMutex<()>> {
        let mut locks = self
            .locks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        locks
            .entry(key)
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    fn cached_common_dir(&self, normalized_cwd: &Path) -> Option<PathBuf> {
        self.common_dirs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(normalized_cwd)
            .cloned()
    }

    fn store_common_dir(&self, normalized_cwd: PathBuf, common_dir: PathBuf) {
        self.common_dirs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(normalized_cwd, common_dir);
    }

    async fn repo_lock(&self, cwd: &Path) -> Result<Arc<AsyncMutex<()>>, VcsError> {
        let normalized = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
        if let Some(common) = self.cached_common_dir(&normalized) {
            return Ok(self.lock_for_key(common));
        }
        let resolved = git_common_dir(cwd)
            .await
            .unwrap_or_else(|| normalized.clone());
        self.store_common_dir(normalized, resolved.clone());
        Ok(self.lock_for_key(resolved))
    }

    /// Valide un dépôt Git et retourne son chemin canonique (racine du worktree).
    pub async fn resolve_project_root(&self, path: &Path) -> Result<PathBuf, VcsError> {
        let canonical = path
            .canonicalize()
            .map_err(|_| VcsError::NotARepo(path.display().to_string()))?;
        let out = match run_git(&canonical, &["rev-parse", "--show-toplevel"], None).await {
            Ok(out) => out,
            Err(VcsError::Git { .. } | VcsError::Io(_)) => {
                return Err(VcsError::NotARepo(path.display().to_string()));
            }
            Err(err) => return Err(err),
        };
        if out.stdout.trim().is_empty() {
            return Err(VcsError::NotARepo(path.display().to_string()));
        }
        let root = PathBuf::from(out.stdout.trim());
        root.canonicalize().map_err(VcsError::Io)
    }

    /// Résout un chemin de projet : racine du dépôt Git s'il s'agit d'un dépôt,
    /// sinon répertoire local canonique (`is_git = false`). Refuse les fichiers
    /// et les chemins inexistants.
    pub async fn resolve_project(&self, path: &Path) -> Result<ResolvedProject, VcsError> {
        let canonical = path
            .canonicalize()
            .map_err(|_| VcsError::NotADirectory(path.display().to_string()))?;
        if !canonical.is_dir() {
            return Err(VcsError::NotADirectory(path.display().to_string()));
        }
        match self.resolve_project_root(&canonical).await {
            Ok(root) => Ok(ResolvedProject {
                path: root,
                is_git: true,
            }),
            Err(VcsError::NotARepo(_)) => Ok(ResolvedProject {
                path: canonical,
                is_git: false,
            }),
            Err(err) => Err(err),
        }
    }

    fn worktree_path(&self, project: &Project, thread_id: ThreadId) -> PathBuf {
        self.worktrees_root
            .join(project.id.to_string())
            .join(thread_id.to_string())
    }

    /// Nom de branche dédié au thread : `rucher/<thread-id>` complet.
    ///
    /// Pas de préfixe raccourci : les 8 premiers caractères d'un UUID v7 sont
    /// le préfixe temporel (même valeur pour tous les threads créés dans la même
    /// minute), ce qui faisait entrer en collision deux worktrees du même dépôt.
    fn branch_name(thread_id: ThreadId) -> String {
        format!("rucher/{thread_id}")
    }

    /// Crée un worktree dédié au thread sur la branche `rucher/<thread-id>`.
    pub async fn create_worktree(
        &self,
        project: &Project,
        thread_id: ThreadId,
    ) -> Result<WorktreeInfo, VcsError> {
        self.create_worktree_at(project, thread_id, None).await
    }

    /// Comme `create_worktree`, mais la nouvelle branche part du commit donné
    /// (checkpoint du point de coupure d'un fork) au lieu de `HEAD`.
    pub async fn create_worktree_at(
        &self,
        project: &Project,
        thread_id: ThreadId,
        start_commit: Option<&str>,
    ) -> Result<WorktreeInfo, VcsError> {
        let root = Path::new(&project.path);
        let _guard = self.repo_lock(root).await?.lock_owned().await;
        let path = self.worktree_path(project, thread_id);
        if path.exists() {
            return Err(VcsError::InvalidState(format!(
                "worktree path already exists: {}",
                path.display()
            )));
        }
        let branch = Self::branch_name(thread_id);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let path_str = path.to_string_lossy().into_owned();
        let branch_exists = run_git(
            root,
            &[
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ],
            None,
        )
        .await
        .is_ok();
        let start = start_commit
            .filter(|commit| !commit.trim().is_empty())
            .unwrap_or("HEAD");
        let status = if branch_exists {
            git_status(root, &["worktree", "add", &path_str, &branch]).await?
        } else {
            git_status(root, &["worktree", "add", "-b", &branch, &path_str, start]).await?
        };
        if !status.success() {
            return Err(git_failure("git worktree add", &status));
        }
        Ok(WorktreeInfo {
            path: path.to_string_lossy().into_owned(),
            branch,
        })
    }

    /// Supprime le worktree à l'archivage (refuse s'il est sale, sauf `force`).
    pub async fn remove_worktree(
        &self,
        project: &Project,
        thread_id: ThreadId,
        force: bool,
    ) -> Result<(), VcsError> {
        let root = Path::new(&project.path);
        let _guard = self.repo_lock(root).await?.lock_owned().await;
        let path = self.worktree_path(project, thread_id);
        if !path.exists() {
            return Ok(());
        }
        if !force && self.has_changes(&path).await? {
            return Err(VcsError::DirtyWorktree);
        }
        let mut args = vec!["worktree", "remove"];
        if force {
            args.push("--force");
        }
        let path_str = path.to_string_lossy().into_owned();
        args.push(&path_str);
        let status = git_status(root, &args).await?;
        if !status.success() {
            if force {
                // Certains fichiers non suivis/verrous empêchent `worktree remove --force` :
                // fallback suppression du répertoire puis prune des métadonnées Git.
                let _ = std::fs::remove_dir_all(&path);
                let _ = run_git(root, &["worktree", "prune"], None).await;
                return Ok(());
            }
            return Err(git_failure("git worktree remove", &status));
        }
        Ok(())
    }

    async fn has_changes(&self, worktree: &Path) -> Result<bool, VcsError> {
        let out = run_git(worktree, &["status", "--porcelain=v2", "-z"], None).await?;
        Ok(!out.stdout.is_empty())
    }

    /// Diff unifié + numstat du worktree par rapport à `HEAD`.
    pub async fn diff(&self, worktree: &Path) -> Result<DiffSummary, VcsError> {
        let _guard = self.repo_lock(worktree).await?.lock_owned().await;
        self.diff_locked(worktree).await
    }

    async fn diff_locked(&self, worktree: &Path) -> Result<DiffSummary, VcsError> {
        let status_out = run_git(worktree, &["status", "--porcelain=v2", "-z"], None).await?;
        let entries = parse_status_entries(&status_out.stdout);
        if entries.is_empty() {
            return Ok(DiffSummary::default());
        }
        let numstat_out = run_git(
            worktree,
            &["diff", "HEAD", "--numstat", "-z", "--no-color"],
            None,
        )
        .await?;
        let stats = parse_numstat(&numstat_out.stdout);

        // Un seul `git diff HEAD` groupé pour tous les fichiers suivis ;
        // repli par fichier si une section ne peut pas être rattachée.
        let tracked: Vec<(String, Option<String>)> = entries
            .iter()
            .filter(|entry| entry.status != FileStatus::Untracked)
            .map(|entry| (entry.path.clone(), entry.old_path.clone()))
            .collect();
        let grouped =
            grouped_diff_patches(worktree, &["diff", "HEAD", "--no-color"], &tracked).await;

        let mut files = Vec::new();
        for entry in entries {
            if entry.status == FileStatus::Untracked {
                files.push(untracked_file_diff(worktree, entry.path));
                continue;
            }
            let stat = stats.get(&entry.path);
            let binary = stat.is_some_and(|s| s.binary);
            let additions = stat.map(|s| s.additions).unwrap_or(0);
            let deletions = stat.map(|s| s.deletions).unwrap_or(0);
            let (patch, truncated) = if binary {
                (None, false)
            } else if let Some(section) = grouped.get(&entry.path) {
                truncate_patch(section.clone())
            } else {
                let diff = run_git(
                    worktree,
                    &["diff", "HEAD", "--no-color", "--", &entry.path],
                    None,
                )
                .await?;
                truncate_patch(diff.stdout)
            };
            files.push(FileDiff {
                path: entry.path,
                old_path: entry.old_path,
                status: entry.status,
                additions,
                deletions,
                binary,
                patch,
                truncated,
            });
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let total_additions = files.iter().map(|f| f.additions).sum();
        let total_deletions = files.iter().map(|f| f.deletions).sum();
        Ok(DiffSummary {
            files,
            total_additions,
            total_deletions,
        })
    }

    /// `git add -A` + `git commit -m` ; retourne le SHA et la branche courante.
    pub async fn commit_all(
        &self,
        worktree: &Path,
        message: &str,
    ) -> Result<ThreadCommitResult, VcsError> {
        let _guard = self.repo_lock(worktree).await?.lock_owned().await;
        if !self.has_changes(worktree).await? {
            return Err(VcsError::NothingToCommit);
        }
        run_git(worktree, &["add", "-A"], None).await?;
        run_git(worktree, &["commit", "-m", message], None).await?;
        let sha = run_git(worktree, &["rev-parse", "HEAD"], None).await?;
        let branch = run_git(worktree, &["rev-parse", "--abbrev-ref", "HEAD"], None).await?;
        Ok(ThreadCommitResult {
            commit: sha.stdout.trim().to_owned(),
            branch: branch.stdout.trim().to_owned(),
        })
    }

    /// `git push -u origin <branche courante>`.
    pub async fn push(&self, worktree: &Path) -> Result<ThreadPushResult, VcsError> {
        let _guard = self.repo_lock(worktree).await?.lock_owned().await;
        let branch_out = run_git(worktree, &["rev-parse", "--abbrev-ref", "HEAD"], None).await?;
        let branch = branch_out.stdout.trim().to_owned();
        run_git(worktree, &["push", "-u", "origin", &branch], None).await?;
        Ok(ThreadPushResult {
            branch,
            remote: "origin".to_owned(),
        })
    }

    /// `gh pr create` (titre/corps optionnels, sinon `--fill`).
    pub async fn create_pr(
        &self,
        worktree: &Path,
        title: Option<&str>,
        body: Option<&str>,
        draft: bool,
    ) -> Result<ThreadPrResult, VcsError> {
        let _guard = self.repo_lock(worktree).await?.lock_owned().await;
        let mut args: Vec<String> = vec!["pr".into(), "create".into()];
        match (title, body) {
            (None, None) => args.push("--fill".into()),
            (title, body) => {
                if let Some(title) = title {
                    args.push("--title".into());
                    args.push(title.to_owned());
                }
                if let Some(body) = body {
                    args.push("--body".into());
                    args.push(body.to_owned());
                }
            }
        }
        if draft {
            args.push("--draft".into());
        }
        let out = run_program(worktree, "gh", &args)
            .await
            .map_err(|err| match err {
                VcsError::Io(_) | VcsError::Git { .. } => VcsError::GhUnavailable,
                other => other,
            })?;
        let url = out
            .stdout
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .ok_or_else(|| {
                VcsError::InvalidState("gh pr create n'a pas retourné d'URL".to_owned())
            })?
            .to_owned();
        Ok(ThreadPrResult { url })
    }

    /// Nom de la ref baseline d'un thread (snapshot à la création du worktree).
    pub fn baseline_ref(thread_id: ThreadId) -> String {
        format!("refs/rucher/checkpoints/{thread_id}/baseline")
    }

    /// Nom de la ref de sécurité d'une restauration.
    pub fn safety_ref(thread_id: ThreadId, restore_id: RestoreId) -> String {
        format!("refs/rucher/safety/{thread_id}/{restore_id}")
    }

    /// Snapshot du worktree en fin de run via index temporaire + ref cachée.
    ///
    /// La branche utilisateur n'est jamais modifiée.
    pub async fn capture_checkpoint(
        &self,
        worktree: &Path,
        thread_id: ThreadId,
        run_id: RunId,
    ) -> Result<CheckpointRef, VcsError> {
        let _guard = self.repo_lock(worktree).await?.lock_owned().await;
        let git_ref = format!("refs/rucher/checkpoints/{thread_id}/{run_id}");
        let message = format!("rucher checkpoint {thread_id}/{run_id}");
        let key = format!("{thread_id}-{run_id}");
        self.capture_snapshot_locked(worktree, &git_ref, &message, &key)
            .await
    }

    /// Snapshot baseline capturé à la création du worktree (état initial).
    pub async fn capture_baseline(
        &self,
        worktree: &Path,
        thread_id: ThreadId,
    ) -> Result<CheckpointRef, VcsError> {
        let _guard = self.repo_lock(worktree).await?.lock_owned().await;
        let git_ref = Self::baseline_ref(thread_id);
        let message = format!("rucher baseline {thread_id}");
        let key = format!("{thread_id}-baseline");
        self.capture_snapshot_locked(worktree, &git_ref, &message, &key)
            .await
    }

    /// Snapshot de sécurité non destructif pris avant toute restauration,
    /// sous `refs/rucher/safety/<thread>/<restore_id>`.
    ///
    /// Idempotent par `restore_id` : une ref déjà présente est réutilisée
    /// telle quelle (un retry outbox ne doit jamais réécrire le snapshot
    /// pré-restauration avec l'arbre déjà restauré).
    pub async fn capture_safety(
        &self,
        worktree: &Path,
        thread_id: ThreadId,
        restore_id: RestoreId,
    ) -> Result<CheckpointRef, VcsError> {
        let _guard = self.repo_lock(worktree).await?.lock_owned().await;
        let git_ref = Self::safety_ref(thread_id, restore_id);
        if let Ok(Some(commit)) = self.resolve_ref(worktree, &git_ref).await {
            return Ok(CheckpointRef { commit, git_ref });
        }
        let message = format!("rucher safety {thread_id}/{restore_id}");
        let key = format!("{thread_id}-{restore_id}");
        self.capture_snapshot_locked(worktree, &git_ref, &message, &key)
            .await
    }

    /// Capture un snapshot du worktree (index temporaire + `write-tree`)
    /// sur `git_ref`. Le verrou du dépôt doit déjà être tenu.
    async fn capture_snapshot_locked(
        &self,
        worktree: &Path,
        git_ref: &str,
        message: &str,
        index_key: &str,
    ) -> Result<CheckpointRef, VcsError> {
        let index = std::env::temp_dir().join(format!("rucher-checkpoint-index-{index_key}.idx"));
        let _ = std::fs::remove_file(&index);
        let index_str = index.to_string_lossy().into_owned();
        let env = Some(("GIT_INDEX_FILE", index_str.as_str()));
        let result = async {
            // `rev-parse HEAD` est indépendant des opérations sur l'index
            // temporaire (aucune ref n'est touchée) : mené en parallèle.
            let (tree, parent) = tokio::try_join!(
                async {
                    run_git(worktree, &["read-tree", "HEAD"], env).await?;
                    run_git(worktree, &["add", "-A"], env).await?;
                    let tree = run_git(worktree, &["write-tree"], env).await?;
                    Ok::<String, VcsError>(tree.stdout.trim().to_owned())
                },
                async {
                    let parent = run_git(worktree, &["rev-parse", "HEAD"], None).await?;
                    Ok::<String, VcsError>(parent.stdout.trim().to_owned())
                },
            )?;
            let commit = run_git(
                worktree,
                &["commit-tree", &tree, "-p", &parent, "-m", message],
                None,
            )
            .await?;
            let commit = commit.stdout.trim().to_owned();
            run_git(worktree, &["update-ref", git_ref, &commit], None).await?;
            Ok::<_, VcsError>(CheckpointRef {
                commit,
                git_ref: git_ref.to_owned(),
            })
        }
        .await;
        let _ = std::fs::remove_file(&index);
        result
    }

    /// Résout une ref vers son commit (`None` si la ref n'existe pas).
    pub async fn resolve_ref(
        &self,
        worktree: &Path,
        git_ref: &str,
    ) -> Result<Option<String>, VcsError> {
        let spec = format!("{git_ref}^{{commit}}");
        match run_git(worktree, &["rev-parse", "--verify", "--quiet", &spec], None).await {
            Ok(out) => {
                let commit = out.stdout.trim().to_owned();
                Ok(if commit.is_empty() {
                    None
                } else {
                    Some(commit)
                })
            }
            Err(VcsError::Git { .. }) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// Borne les snapshots de sécurité d'un thread (les plus récents sont
    /// conservés). Les refs plus anciennes sont supprimées.
    ///
    /// Tri par `refname` décroissant plutôt que `creatordate` (précision
    /// seconde, égalités arbitraires pouvant supprimer la safety qui vient
    /// d'être créée) : les `restore_id` sont des UUID v7, dont l'ordre
    /// lexicographique suit l'ordre de création.
    pub async fn prune_safety_refs(
        &self,
        worktree: &Path,
        thread_id: ThreadId,
        keep: usize,
    ) -> Result<(), VcsError> {
        let _guard = self.repo_lock(worktree).await?.lock_owned().await;
        let prefix = format!("refs/rucher/safety/{thread_id}/");
        let out = run_git(
            worktree,
            &[
                "for-each-ref",
                "--sort=-refname",
                "--format=%(refname)",
                &prefix,
            ],
            None,
        )
        .await?;
        for git_ref in out.stdout.lines().skip(keep) {
            let git_ref = git_ref.trim();
            if !git_ref.is_empty() {
                let _ = run_git(worktree, &["update-ref", "-d", git_ref], None).await;
            }
        }
        Ok(())
    }

    /// Restaure les fichiers suivis du worktree depuis un commit de checkpoint.
    ///
    /// Les fichiers non suivis ne sont pas supprimés (sémantique historique,
    /// conservée pour les appelants legacy ; préférer
    /// `restore_checkpoint_exact` pour une restauration exacte).
    pub async fn restore_checkpoint(&self, worktree: &Path, commit: &str) -> Result<(), VcsError> {
        let _guard = self.repo_lock(worktree).await?.lock_owned().await;
        self.restore_source_locked(worktree, commit).await
    }

    /// Restauration exacte vers un checkpoint : restaure l'arbre du checkpoint
    /// (index + worktree, sans overlay), puis supprime les fichiers non
    /// ignorés présents dans le snapshot de sécurité mais absents du
    /// checkpoint. Les fichiers ignorés (`.env`, `target/`, …) ne sont jamais
    /// touchés : ils ne figurent pas dans le snapshot (`git add -A` les exclut).
    /// L'ignoré est évalué avec les règles en vigueur au moment de la
    /// restauration : un fichier présent dans la safety mais devenu ignoré
    /// depuis est donc préservé plutôt que supprimé.
    pub async fn restore_checkpoint_exact(
        &self,
        worktree: &Path,
        checkpoint_commit: &str,
        safety_commit: Option<&str>,
    ) -> Result<(), VcsError> {
        let _guard = self.repo_lock(worktree).await?.lock_owned().await;
        self.restore_source_locked(worktree, checkpoint_commit)
            .await?;
        let Some(safety_commit) = safety_commit else {
            return Ok(());
        };
        let out = run_git(
            worktree,
            &[
                "diff",
                "--name-only",
                "-z",
                "--diff-filter=A",
                checkpoint_commit,
                safety_commit,
            ],
            None,
        )
        .await?;
        for path in out.stdout.split('\0').filter(|path| !path.is_empty()) {
            if !is_safe_relative_path(path) {
                continue;
            }
            // Défense en profondeur : ne jamais toucher un fichier ignoré.
            let ignored = git_status(worktree, &["check-ignore", "-q", "--", path])
                .await
                .map(|status| status.success())
                .unwrap_or(false);
            if ignored {
                continue;
            }
            let _ = run_git(
                worktree,
                &["rm", "--cached", "-r", "--ignore-unmatch", "-q", "--", path],
                None,
            )
            .await;
            let target = worktree.join(path);
            if target.is_dir() && !target.is_symlink() {
                let _ = std::fs::remove_dir_all(&target);
            } else {
                let _ = std::fs::remove_file(&target);
            }
        }
        Ok(())
    }

    async fn restore_source_locked(&self, worktree: &Path, commit: &str) -> Result<(), VcsError> {
        let source = format!("--source={commit}");
        run_git(
            worktree,
            &[
                "restore",
                &source,
                "--staged",
                "--worktree",
                "--no-overlay",
                ".",
            ],
            None,
        )
        .await?;
        Ok(())
    }

    /// Supprime toutes les refs sous `prefix` (nettoyage à l'archivage :
    /// safety refs d'un thread, par exemple). Best-effort par ref.
    pub async fn delete_refs_prefix(&self, worktree: &Path, prefix: &str) -> Result<(), VcsError> {
        let _guard = self.repo_lock(worktree).await?.lock_owned().await;
        let out = run_git(
            worktree,
            &["for-each-ref", "--format=%(refname)", prefix],
            None,
        )
        .await?;
        for git_ref in out.stdout.lines() {
            let git_ref = git_ref.trim();
            if !git_ref.is_empty() {
                let _ = run_git(worktree, &["update-ref", "-d", git_ref], None).await;
            }
        }
        Ok(())
    }

    /// Supprime une ref de checkpoint (purge des plus anciens).
    pub async fn delete_checkpoint_ref(
        &self,
        worktree: &Path,
        git_ref: &str,
    ) -> Result<(), VcsError> {
        let _guard = self.repo_lock(worktree).await?.lock_owned().await;
        run_git(worktree, &["update-ref", "-d", git_ref], None).await?;
        Ok(())
    }

    /// Nom de la branche courante d'un worktree.
    pub async fn current_branch(&self, worktree: &Path) -> Result<String, VcsError> {
        let out = run_git(worktree, &["rev-parse", "--abbrev-ref", "HEAD"], None).await?;
        Ok(out.stdout.trim().to_owned())
    }

    /// Diff entre un checkpoint et l'arbre de travail courant.
    pub async fn diff_from_checkpoint(
        &self,
        worktree: &Path,
        commit: &str,
    ) -> Result<String, VcsError> {
        let _guard = self.repo_lock(worktree).await?.lock_owned().await;
        let out = run_git(worktree, &["diff", commit, "--no-color"], None).await?;
        Ok(out.stdout)
    }

    /// Diff entre deux révisions (`to = None` compare `from` à l'arbre de travail).
    pub async fn diff_revs(
        &self,
        worktree: &Path,
        from: &str,
        to: Option<&str>,
    ) -> Result<DiffSummary, VcsError> {
        let _guard = self.repo_lock(worktree).await?.lock_owned().await;
        self.diff_revs_locked(worktree, from, to).await
    }

    async fn diff_revs_locked(
        &self,
        worktree: &Path,
        from: &str,
        to: Option<&str>,
    ) -> Result<DiffSummary, VcsError> {
        let mut name_args: Vec<&str> = vec!["diff", "--name-status", "-z", "--no-color", from];
        if let Some(to) = to {
            name_args.push(to);
        }
        let name_out = run_git(worktree, &name_args, None).await?;
        let entries = parse_name_status(&name_out.stdout);
        let mut stat_args: Vec<&str> = vec!["diff", "--numstat", "-z", "--no-color", from];
        if let Some(to) = to {
            stat_args.push(to);
        }
        let stat_out = run_git(worktree, &stat_args, None).await?;
        let stats = parse_numstat(&stat_out.stdout);

        // Même diff groupé que `diff_locked` (repli par fichier si besoin).
        let tracked: Vec<(String, Option<String>)> = entries
            .iter()
            .map(|entry| (entry.path.clone(), entry.old_path.clone()))
            .collect();
        let mut group_args: Vec<&str> = vec!["diff", from];
        if let Some(to) = to {
            group_args.push(to);
        }
        group_args.push("--no-color");
        let grouped = grouped_diff_patches(worktree, &group_args, &tracked).await;

        let mut files = Vec::new();
        for entry in entries {
            let stat = stats.get(&entry.path);
            let binary = stat.is_some_and(|s| s.binary);
            let additions = stat.map(|s| s.additions).unwrap_or(0);
            let deletions = stat.map(|s| s.deletions).unwrap_or(0);
            let (patch, truncated) = if binary {
                (None, false)
            } else if let Some(section) = grouped.get(&entry.path) {
                truncate_patch(section.clone())
            } else {
                let mut args: Vec<&str> = vec!["diff", "--no-color", from];
                if let Some(to) = to {
                    args.push(to);
                }
                args.push("--");
                args.push(&entry.path);
                let diff = run_git(worktree, &args, None).await?;
                truncate_patch(diff.stdout)
            };
            files.push(FileDiff {
                path: entry.path,
                old_path: entry.old_path,
                status: entry.status,
                additions,
                deletions,
                binary,
                patch,
                truncated,
            });
        }
        if to.is_none() {
            let status_out = run_git(worktree, &["status", "--porcelain=v2", "-z"], None).await?;
            for entry in parse_status_entries(&status_out.stdout) {
                if entry.status != FileStatus::Untracked
                    || files.iter().any(|file| file.path == entry.path)
                {
                    continue;
                }
                files.push(untracked_file_diff(worktree, entry.path));
            }
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let total_additions = files.iter().map(|f| f.additions).sum();
        let total_deletions = files.iter().map(|f| f.deletions).sum();
        Ok(DiffSummary {
            files,
            total_additions,
            total_deletions,
        })
    }

    /// Détecte la branche de base du dépôt (`main`, `master` ou HEAD distant).
    pub async fn detect_base_branch(&self, worktree: &Path) -> Option<String> {
        for candidate in ["main", "master"] {
            if run_git(
                worktree,
                &[
                    "show-ref",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{candidate}"),
                ],
                None,
            )
            .await
            .is_ok()
            {
                return Some(candidate.to_owned());
            }
        }
        if let Ok(out) = run_git(
            worktree,
            &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
            None,
        )
        .await
        {
            let branch = out.stdout.trim();
            if !branch.is_empty() {
                return Some(branch.strip_prefix("origin/").unwrap_or(branch).to_owned());
            }
        }
        None
    }

    /// Diff de la branche courante (et du worktree) par rapport à une base.
    pub async fn diff_against_base(
        &self,
        worktree: &Path,
        base: Option<&str>,
    ) -> Result<DiffSummary, VcsError> {
        let _guard = self.repo_lock(worktree).await?.lock_owned().await;
        let base = match base {
            Some(base) if !base.trim().is_empty() => base.trim().to_owned(),
            _ => self
                .detect_base_branch_locked(worktree)
                .await
                .unwrap_or_else(|| "HEAD".to_owned()),
        };
        let merge_base = run_git(worktree, &["merge-base", &base, "HEAD"], None)
            .await
            .ok()
            .map(|out| out.stdout.trim().to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| base.clone());
        self.diff_revs_locked(worktree, &merge_base, None).await
    }

    async fn detect_base_branch_locked(&self, worktree: &Path) -> Option<String> {
        for candidate in ["main", "master"] {
            if run_git(
                worktree,
                &[
                    "show-ref",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{candidate}"),
                ],
                None,
            )
            .await
            .is_ok()
            {
                return Some(candidate.to_owned());
            }
        }
        None
    }

    /// Diff d'un commit précis (gère le commit racine via l'arbre vide Git).
    pub async fn diff_commit(
        &self,
        worktree: &Path,
        commit: &str,
    ) -> Result<DiffSummary, VcsError> {
        let _guard = self.repo_lock(worktree).await?.lock_owned().await;
        let parent = run_git(worktree, &["rev-parse", &format!("{commit}^")], None)
            .await
            .ok()
            .map(|out| out.stdout.trim().to_owned())
            .filter(|value| !value.is_empty());
        let to = commit.to_owned();
        match parent {
            Some(parent) => self.diff_revs_locked(worktree, &parent, Some(&to)).await,
            None => {
                const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
                self.diff_revs_locked(worktree, EMPTY_TREE, Some(&to)).await
            }
        }
    }

    /// Liste des N derniers commits locaux.
    pub async fn list_commits(
        &self,
        worktree: &Path,
        limit: u32,
    ) -> Result<Vec<rucher_protocol::CommitInfo>, VcsError> {
        let _guard = self.repo_lock(worktree).await?.lock_owned().await;
        let limit_arg = limit.clamp(1, 200).to_string();
        let out = run_git(
            worktree,
            &[
                "log",
                "-n",
                &limit_arg,
                "--pretty=format:%H%x1f%s%x1f%an%x1f%ct",
            ],
            None,
        )
        .await?;
        let mut commits = Vec::new();
        for line in out.stdout.lines() {
            let parts: Vec<&str> = line.split('\u{1f}').collect();
            if parts.len() < 4 {
                continue;
            }
            commits.push(rucher_protocol::CommitInfo {
                hash: parts[0].to_owned(),
                summary: parts[1].to_owned(),
                author: parts[2].to_owned(),
                timestamp: parts[3].parse::<i64>().unwrap_or(0),
            });
        }
        Ok(commits)
    }
}

/// Vrai si `path` est un chemin relatif sûr dans le worktree (aucun
/// composant parent, absolu ou préfixe de volume).
fn is_safe_relative_path(path: &str) -> bool {
    if path.is_empty() || path.contains('\\') && path.contains(':') {
        return false;
    }
    !Path::new(path).is_absolute()
        && Path::new(path).components().all(|component| {
            matches!(
                component,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        })
}

struct NameStatusEntry {
    status: FileStatus,
    path: String,
    old_path: Option<String>,
}

fn parse_name_status(output: &str) -> Vec<NameStatusEntry> {
    let mut entries = Vec::new();
    let mut tokens = output.split('\0');
    while let Some(token) = tokens.next() {
        if token.is_empty() {
            continue;
        }
        let status_token = token;
        let code = status_token.chars().next().unwrap_or('M');
        let status = match code {
            'A' => FileStatus::Added,
            'D' => FileStatus::Deleted,
            'R' => FileStatus::Renamed,
            'C' => FileStatus::Copied,
            'T' => FileStatus::Typechange,
            'U' => FileStatus::Conflicted,
            'M' => FileStatus::Modified,
            _ => FileStatus::Other,
        };
        if matches!(code, 'R' | 'C') {
            let old_path = tokens.next().map(str::to_owned);
            let new_path = tokens.next().unwrap_or_default().to_owned();
            entries.push(NameStatusEntry {
                status,
                path: new_path,
                old_path,
            });
        } else {
            let path = tokens.next().unwrap_or_default().to_owned();
            entries.push(NameStatusEntry {
                status,
                path,
                old_path: None,
            });
        }
    }
    entries
}

struct StatusEntry {
    status: FileStatus,
    path: String,
    old_path: Option<String>,
}

#[derive(Default, Clone, Copy)]
struct Numstat {
    additions: u32,
    deletions: u32,
    binary: bool,
}

fn status_from_xy(xy: &str, untracked_or_conflict: bool) -> FileStatus {
    if untracked_or_conflict {
        return FileStatus::Conflicted;
    }
    let mut chars = xy.chars();
    let x = chars.next().unwrap_or('.');
    let y = chars.next().unwrap_or('.');
    for c in [x, y] {
        match c {
            'R' => return FileStatus::Renamed,
            'C' => return FileStatus::Copied,
            'A' => return FileStatus::Added,
            'D' => return FileStatus::Deleted,
            'T' => return FileStatus::Typechange,
            _ => {}
        }
    }
    if x == '?' || y == '?' {
        return FileStatus::Untracked;
    }
    if x == 'U' || y == 'U' {
        return FileStatus::Conflicted;
    }
    if x == 'M' || y == 'M' {
        return FileStatus::Modified;
    }
    FileStatus::Other
}

fn parse_status_entries(output: &str) -> Vec<StatusEntry> {
    let mut entries = Vec::new();
    let mut records = output.split('\0');
    while let Some(record) = records.next() {
        if record.is_empty() {
            continue;
        }
        if let Some(path) = record.strip_prefix("? ") {
            entries.push(StatusEntry {
                status: FileStatus::Untracked,
                path: path.to_owned(),
                old_path: None,
            });
            continue;
        }
        if record.starts_with("! ") {
            continue;
        }
        let kind = record.as_bytes()[0] as char;
        let (fields, path_index) = match kind {
            '1' => (record.splitn(9, ' ').collect::<Vec<_>>(), 8),
            '2' => (record.splitn(10, ' ').collect::<Vec<_>>(), 9),
            'u' => (record.splitn(11, ' ').collect::<Vec<_>>(), 10),
            _ => continue,
        };
        if fields.len() <= path_index {
            continue;
        }
        let xy = fields[1];
        let path = fields[path_index].to_owned();
        if kind == 'u' {
            entries.push(StatusEntry {
                status: FileStatus::Conflicted,
                path,
                old_path: None,
            });
        } else if kind == '2' {
            let old_path = records.next().map(str::to_owned);
            entries.push(StatusEntry {
                status: status_from_xy(xy, false),
                path,
                old_path,
            });
        } else {
            entries.push(StatusEntry {
                status: status_from_xy(xy, false),
                path,
                old_path: None,
            });
        }
    }
    entries
}

fn parse_numstat(output: &str) -> HashMap<String, Numstat> {
    let mut map = HashMap::new();
    let tokens: Vec<&str> = output.split('\0').collect();
    let mut index = 0;
    while index < tokens.len() {
        let token = tokens[index];
        index += 1;
        if token.is_empty() {
            continue;
        }
        let parts: Vec<&str> = token.splitn(3, '\t').collect();
        if parts.len() < 3 {
            continue;
        }
        let binary = parts[0] == "-" || parts[1] == "-";
        let additions = parts[0].parse::<u32>().unwrap_or(0);
        let deletions = parts[1].parse::<u32>().unwrap_or(0);
        let mut path = parts[2].to_owned();
        if path.is_empty() {
            // Format rename avec -z : adds\tdels\t\0old\0new\0
            let old = tokens.get(index).copied().unwrap_or("");
            let new = tokens.get(index + 1).copied().unwrap_or("");
            index += 2;
            let _ = old;
            path = new.to_owned();
        }
        map.insert(
            path,
            Numstat {
                additions,
                deletions,
                binary,
            },
        );
    }
    map
}

/// Découpe la sortie d'un `git diff` groupé en sections par fichier.
/// Une section commence à chaque ligne `diff --git ` (en début de sortie ou
/// après un `\n`).
fn split_diff_sections(output: &str) -> Vec<&str> {
    let mut starts: Vec<usize> = Vec::new();
    if output.starts_with("diff --git ") {
        starts.push(0);
    }
    for (index, _) in output.match_indices("\ndiff --git ") {
        starts.push(index + 1);
    }
    let mut sections = Vec::with_capacity(starts.len());
    for (position, start) in starts.iter().enumerate() {
        let end = starts.get(position + 1).copied().unwrap_or(output.len());
        sections.push(&output[*start..end]);
    }
    sections
}

/// Assigne chaque section d'un diff groupé au fichier attendu, par
/// préfixe d'en-tête exact (`diff --git a/<ancien> b/<nouveau>\n`, les
/// chemins avec espaces inclus). Les sections illisibles (chemin cité par
/// Git, en-tête inattendu) sont ignorées : l'appelant retombe alors sur le
/// diff par fichier pour ce chemin. Les candidats sont essayés du plus long
/// chemin au plus court pour éviter les collisions de préfixes.
fn assign_diff_sections(
    output: &str,
    files: &[(String, Option<String>)],
) -> HashMap<String, String> {
    let mut candidates: Vec<(&String, Vec<String>)> = files
        .iter()
        .map(|(new_path, old_path)| {
            let mut headers = vec![format!("diff --git a/{new_path} b/{new_path}\n")];
            if let Some(old_path) = old_path
                && old_path != new_path
            {
                headers.push(format!("diff --git a/{old_path} b/{new_path}\n"));
            }
            (new_path, headers)
        })
        .collect();
    candidates.sort_by_key(|a| std::cmp::Reverse(a.0.len()));
    let mut patches: HashMap<String, String> = HashMap::new();
    for section in split_diff_sections(output) {
        for (new_path, headers) in &candidates {
            if headers
                .iter()
                .any(|header| section.starts_with(header.as_str()))
            {
                patches
                    .entry((*new_path).clone())
                    .or_insert_with(|| section.to_owned());
                break;
            }
        }
    }
    patches
}

/// Un seul `git diff` pour tous les fichiers (`files` : `(nouveau, ancien?)`),
/// au lieu d'un processus par fichier. En cas d'échec du processus groupé,
/// retourne une map vide : l'appelant retombe sur le diff par fichier, qui
/// reproduira l'erreur le cas échéant.
async fn grouped_diff_patches(
    worktree: &Path,
    diff_args: &[&str],
    files: &[(String, Option<String>)],
) -> HashMap<String, String> {
    if files.is_empty() {
        return HashMap::new();
    }
    match run_git(worktree, diff_args, None).await {
        Ok(out) => assign_diff_sections(&out.stdout, files),
        Err(_) => HashMap::new(),
    }
}

async fn git_common_dir(cwd: &Path) -> Option<PathBuf> {
    let out = run_git(
        cwd,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        None,
    )
    .await
    .ok()?;
    let path = PathBuf::from(out.stdout.trim());
    Some(path.canonicalize().unwrap_or(path))
}

async fn run_git(
    cwd: &Path,
    args: &[&str],
    env: Option<(&str, &str)>,
) -> Result<CmdOutput, VcsError> {
    let owned: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let out = run_program_env(cwd, "git", &owned, env).await?;
    if out.status_ok {
        Ok(CmdOutput { stdout: out.stdout })
    } else {
        Err(VcsError::Git {
            command: format!("git {}", args.join(" ")),
            message: out.stderr.trim().to_owned(),
        })
    }
}

async fn git_status(cwd: &Path, args: &[&str]) -> Result<std::process::ExitStatus, VcsError> {
    let owned: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let out = run_program_env(cwd, "git", &owned, None).await?;
    if out.spawn_error {
        return Err(VcsError::Io(std::io::Error::other(format!(
            "git spawn failed: {}",
            out.stderr
        ))));
    }
    Ok(out.exit_status)
}

fn git_failure(command: &str, status: &std::process::ExitStatus) -> VcsError {
    VcsError::Git {
        command: command.to_owned(),
        message: format!("exit status {status}"),
    }
}

struct ProgramOutput {
    status_ok: bool,
    exit_status: std::process::ExitStatus,
    spawn_error: bool,
    stdout: String,
    stderr: String,
}

#[cfg(windows)]
fn default_exit_status() -> std::process::ExitStatus {
    use std::os::windows::process::ExitStatusExt;
    std::process::ExitStatus::from_raw(0)
}

#[cfg(unix)]
fn default_exit_status() -> std::process::ExitStatus {
    use std::os::unix::process::ExitStatusExt;
    std::process::ExitStatus::from_raw(0)
}

async fn run_program(cwd: &Path, program: &str, args: &[String]) -> Result<CmdOutput, VcsError> {
    let out = run_program_env(cwd, program, args, None).await?;
    if out.spawn_error {
        return Err(VcsError::Git {
            command: format!("{program} {}", args.join(" ")),
            message: out.stderr,
        });
    }
    if !out.status_ok {
        return Err(VcsError::Git {
            command: format!("{program} {}", args.join(" ")),
            message: out.stderr.trim().to_owned(),
        });
    }
    Ok(CmdOutput { stdout: out.stdout })
}

async fn run_program_env(
    cwd: &Path,
    program: &str,
    args: &[String],
    env: Option<(&str, &str)>,
) -> Result<ProgramOutput, VcsError> {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some((key, value)) = env {
        command.env(OsStr::new(key), value);
    }
    let output = command.output().await;
    match output {
        Ok(output) => Ok(ProgramOutput {
            status_ok: output.status.success(),
            exit_status: output.status,
            spawn_error: false,
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }),
        Err(err) => Ok(ProgramOutput {
            status_ok: false,
            exit_status: default_exit_status(),
            spawn_error: true,
            stdout: String::new(),
            stderr: err.to_string(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_dir_cache_is_reused_and_shares_repo_lock() {
        let vcs = Vcs::new(PathBuf::from("worktrees"));
        let main_root = PathBuf::from("projet");
        let worktree_root = PathBuf::from("ailleurs/worktree");
        let common = PathBuf::from("projet/.git");
        vcs.store_common_dir(main_root.clone(), common.clone());
        vcs.store_common_dir(worktree_root.clone(), common.clone());
        // Lecture répétée : même valeur en cache (aucun nouveau `rev-parse`).
        assert_eq!(vcs.cached_common_dir(&main_root), Some(common.clone()));
        assert_eq!(vcs.cached_common_dir(&main_root), Some(common.clone()));
        assert_eq!(vcs.cached_common_dir(&worktree_root), Some(common.clone()));
        // Même dépôt (racine et worktree lié) ⇒ même verrou.
        let lock_a = vcs.lock_for_key(vcs.cached_common_dir(&main_root).unwrap());
        let lock_b = vcs.lock_for_key(vcs.cached_common_dir(&worktree_root).unwrap());
        assert!(Arc::ptr_eq(&lock_a, &lock_b));
    }

    #[test]
    fn assign_diff_sections_handles_renames_and_spaces() {
        let output = concat!(
            "diff --git a/modifie.txt b/modifie.txt\n",
            "--- a/modifie.txt\n",
            "+++ b/modifie.txt\n",
            "@@ -1 +1 @@\n",
            "-avant\n",
            "+apres\n",
            "diff --git a/ancien nom.txt b/nouveau nom.txt\n",
            "similarity index 90%\n",
            "rename from ancien nom.txt\n",
            "rename to nouveau nom.txt\n",
            "--- a/ancien nom.txt\n",
            "+++ b/nouveau nom.txt\n",
            "@@ -1 +1 @@\n",
            "-x\n",
            "+y\n",
            "diff --git \"a/caf\\303\\251.txt\" \"b/caf\\303\\251.txt\"\n",
            "--- \"a/caf\\303\\251.txt\"\n",
            "+++ \"b/caf\\303\\251.txt\"\n",
            "@@ -1 +1 @@\n",
            "-1\n",
            "+2\n",
        );
        let files = vec![
            ("modifie.txt".to_owned(), None),
            (
                "nouveau nom.txt".to_owned(),
                Some("ancien nom.txt".to_owned()),
            ),
            ("caf\u{e9}.txt".to_owned(), None),
        ];
        let patches = assign_diff_sections(output, &files);
        assert!(patches["modifie.txt"].contains("+apres\n"));
        let renamed = &patches["nouveau nom.txt"];
        assert!(renamed.starts_with("diff --git a/ancien nom.txt b/nouveau nom.txt\n"));
        assert!(renamed.contains("rename to nouveau nom.txt\n"));
        assert!(renamed.contains("+y\n"));
        assert!(!renamed.contains("+apres"), "section mélangée: {renamed}");
        // Chemin cité par Git : non rattaché (repli par fichier côté appelant).
        assert!(!patches.contains_key("caf\u{e9}.txt"));
    }

    fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn untracked_small_file_semantics_preserved() {
        let dir = tempfile::TempDir::new().unwrap();
        write_file(dir.path(), "petit.txt", b"un\r\ndeux\nsans-eol");
        let diff = untracked_file_diff(dir.path(), "petit.txt".to_owned());
        assert_eq!(diff.additions, 3);
        assert!(!diff.binary);
        assert!(!diff.truncated);
        let patch = diff.patch.expect("patch");
        assert!(patch.starts_with("diff --git a/petit.txt b/petit.txt\n"));
        assert!(patch.contains("@@ -0,0 +1,3 @@\n"));
        assert!(patch.contains("+un\n+deux\n+sans-eol\n"), "{patch:?}");
        assert!(!patch.contains('\r'), "CRLF normalisé: {patch:?}");
        assert!(patch.ends_with("\\ No newline at end of file\n"));
    }

    #[test]
    fn untracked_empty_and_binary_files() {
        let dir = tempfile::TempDir::new().unwrap();
        write_file(dir.path(), "vide.txt", b"");
        let empty = untracked_file_diff(dir.path(), "vide.txt".to_owned());
        assert_eq!(empty.additions, 0);
        assert!(!empty.binary);
        assert_eq!(
            empty.patch.as_deref(),
            Some(
                "diff --git a/vide.txt b/vide.txt\nnew file mode 100644\n--- /dev/null\n+++ b/vide.txt\n"
            )
        );

        let mut binary = vec![b'a'; 100];
        binary[50] = 0;
        write_file(dir.path(), "bin.dat", &binary);
        let diff = untracked_file_diff(dir.path(), "bin.dat".to_owned());
        assert!(diff.binary);
        assert_eq!(diff.additions, 0);
        assert_eq!(diff.patch, None);
    }

    #[test]
    fn untracked_large_file_is_bounded_and_truncated() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut content = String::new();
        for i in 0..200_000 {
            content.push_str(&format!("ligne {i} avec un peu de texte\n"));
        }
        assert!(content.len() > 1024 * 1024);
        write_file(dir.path(), "gros.txt", content.as_bytes());
        let diff = untracked_file_diff(dir.path(), "gros.txt".to_owned());
        assert_eq!(diff.additions, 200_000);
        assert!(!diff.binary);
        assert!(diff.truncated);
        let patch = diff.patch.expect("patch tronqué");
        assert_eq!(patch.chars().count(), MAX_PATCH_CHARS);
        assert!(patch.starts_with("diff --git a/gros.txt b/gros.txt\n"));
        assert!(patch.contains("@@ -0,0 +1,200000 @@\n"), "{patch:.200}");
        assert!(patch.contains("+ligne 0 avec un peu de texte\n"));
    }

    #[test]
    fn untracked_huge_single_line_is_capped() {
        let dir = tempfile::TempDir::new().unwrap();
        write_file(dir.path(), "une-ligne.txt", &vec![b'x'; 2 * 1024 * 1024]);
        let diff = untracked_file_diff(dir.path(), "une-ligne.txt".to_owned());
        assert_eq!(diff.additions, 1);
        assert!(diff.truncated);
        let patch = diff.patch.expect("patch");
        assert_eq!(patch.chars().count(), MAX_PATCH_CHARS);
    }

    fn git_ok(dir: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("spawn git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[tokio::test]
    async fn grouped_diff_matches_per_file_semantics() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path();
        git_ok(root, &["init", "-q"]);
        git_ok(root, &["config", "user.email", "test@rucher.local"]);
        git_ok(root, &["config", "user.name", "Test"]);
        git_ok(root, &["config", "commit.gpgsign", "false"]);
        let renamed_body: String = (0..20).map(|i| format!("ligne {i}\n")).collect();
        write_file(root, "modifie.txt", b"avant\n");
        write_file(root, "ancien nom.txt", renamed_body.as_bytes());
        write_file(root, "avec espace.txt", b"espace avant\n");
        write_file(root, "bin.dat", &[1_u8, 2, 3, 4]);
        git_ok(root, &["add", "-A"]);
        git_ok(root, &["commit", "-qm", "initial"]);

        write_file(root, "modifie.txt", b"apres\n");
        write_file(root, "avec espace.txt", b"espace apres\n");
        git_ok(root, &["mv", "ancien nom.txt", "nouveau nom.txt"]);
        let mut renamed_now = renamed_body.clone();
        renamed_now.push_str("ligne ajoutee\n");
        write_file(root, "nouveau nom.txt", renamed_now.as_bytes());
        write_file(root, "bin.dat", &[1_u8, 2, 3, 0, 9]);
        write_file(root, "non-suivi.txt", b"nouveau fichier\n");

        let vcs = Vcs::new(dir.path().join("worktrees"));
        let summary = vcs.diff(root).await.unwrap();
        let by_path: HashMap<&str, &FileDiff> =
            summary.files.iter().map(|f| (f.path.as_str(), f)).collect();

        let modified = by_path["modifie.txt"];
        assert_eq!(modified.additions, 1);
        assert_eq!(modified.deletions, 1);
        assert!(modified.patch.as_ref().unwrap().contains("+apres\n"));

        let spaced = by_path["avec espace.txt"];
        assert!(
            spaced
                .patch
                .as_ref()
                .expect("patch fichier avec espace")
                .contains("+espace apres\n")
        );

        let renamed = by_path["nouveau nom.txt"];
        assert_eq!(renamed.status, FileStatus::Renamed);
        assert_eq!(renamed.old_path.as_deref(), Some("ancien nom.txt"));
        let renamed_patch = renamed.patch.as_ref().expect("patch renommé");
        assert!(
            renamed_patch.starts_with("diff --git a/ancien nom.txt b/nouveau nom.txt\n"),
            "{renamed_patch}"
        );
        assert!(renamed_patch.contains("+ligne ajoutee\n"));

        let binary = by_path["bin.dat"];
        assert!(binary.binary);
        assert_eq!(binary.patch, None);

        let untracked = by_path["non-suivi.txt"];
        assert_eq!(untracked.status, FileStatus::Untracked);
        assert_eq!(untracked.additions, 1);

        let paths: Vec<&str> = summary.files.iter().map(|f| f.path.as_str()).collect();
        let mut sorted = paths.clone();
        sorted.sort();
        assert_eq!(paths, sorted);
    }
}
