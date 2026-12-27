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
    DiffSummary, FileDiff, FileStatus, Project, RunId, ThreadCommitResult, ThreadId,
    ThreadPrResult, ThreadPushResult, WorktreeInfo,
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

/// Opérations VCS ; les worktrees sont créés sous `worktrees_root`.
pub struct Vcs {
    worktrees_root: PathBuf,
    locks: Mutex<HashMap<PathBuf, Arc<AsyncMutex<()>>>>,
}

impl Vcs {
    pub fn new(worktrees_root: impl Into<PathBuf>) -> Self {
        Self {
            worktrees_root: worktrees_root.into(),
            locks: Mutex::new(HashMap::new()),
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

    async fn repo_lock(&self, cwd: &Path) -> Result<Arc<AsyncMutex<()>>, VcsError> {
        let key = git_common_dir(cwd)
            .await
            .unwrap_or_else(|| cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf()));
        Ok(self.lock_for_key(key))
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
        let status = if branch_exists {
            git_status(root, &["worktree", "add", &path_str, &branch]).await?
        } else {
            git_status(root, &["worktree", "add", "-b", &branch, &path_str, "HEAD"]).await?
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

        let mut files = Vec::new();
        for entry in entries {
            let stat = stats.get(&entry.path);
            let binary = stat.is_some_and(|s| s.binary);
            let additions = stat.map(|s| s.additions).unwrap_or(0);
            let deletions = stat.map(|s| s.deletions).unwrap_or(0);
            let mut patch = None;
            let mut truncated = false;
            if !binary && entry.status != FileStatus::Untracked {
                let diff = run_git(
                    worktree,
                    &["diff", "HEAD", "--no-color", "--", &entry.path],
                    None,
                )
                .await?;
                if !diff.stdout.is_empty() {
                    let max_chars = 16_000usize;
                    if diff.stdout.chars().count() > max_chars {
                        truncated = true;
                        patch = Some(diff.stdout.chars().take(max_chars).collect());
                    } else {
                        patch = Some(diff.stdout);
                    }
                }
            }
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
        let index = std::env::temp_dir().join(format!(
            "rucher-checkpoint-index-{}-{}.idx",
            thread_id, run_id
        ));
        let _ = std::fs::remove_file(&index);
        let index_str = index.to_string_lossy().into_owned();
        let env = Some(("GIT_INDEX_FILE", index_str.as_str()));
        let result = async {
            run_git(worktree, &["read-tree", "HEAD"], env).await?;
            run_git(worktree, &["add", "-A"], env).await?;
            let tree = run_git(worktree, &["write-tree"], env).await?;
            let tree = tree.stdout.trim().to_owned();
            let parent = run_git(worktree, &["rev-parse", "HEAD"], None).await?;
            let parent = parent.stdout.trim().to_owned();
            let message = format!("rucher checkpoint {thread_id}/{run_id}");
            let commit = run_git(
                worktree,
                &["commit-tree", &tree, "-p", &parent, "-m", &message],
                None,
            )
            .await?;
            let commit = commit.stdout.trim().to_owned();
            let git_ref = format!("refs/rucher/checkpoints/{thread_id}/{run_id}");
            run_git(worktree, &["update-ref", &git_ref, &commit], None).await?;
            Ok::<_, VcsError>(CheckpointRef { commit, git_ref })
        }
        .await;
        let _ = std::fs::remove_file(&index);
        result
    }

    /// Restaure les fichiers suivis du worktree depuis un commit de checkpoint.
    ///
    /// Les fichiers non suivis ne sont pas supprimés (sémantique documentée).
    pub async fn restore_checkpoint(&self, worktree: &Path, commit: &str) -> Result<(), VcsError> {
        let _guard = self.repo_lock(worktree).await?.lock_owned().await;
        let source = format!("--source={commit}");
        run_git(
            worktree,
            &["restore", &source, "--staged", "--worktree", "."],
            None,
        )
        .await?;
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

        let mut files = Vec::new();
        for entry in entries {
            let stat = stats.get(&entry.path);
            let binary = stat.is_some_and(|s| s.binary);
            let additions = stat.map(|s| s.additions).unwrap_or(0);
            let deletions = stat.map(|s| s.deletions).unwrap_or(0);
            let mut patch = None;
            let mut truncated = false;
            if !binary {
                let mut args: Vec<&str> = vec!["diff", "--no-color", from];
                if let Some(to) = to {
                    args.push(to);
                }
                args.push("--");
                args.push(&entry.path);
                let diff = run_git(worktree, &args, None).await?;
                if !diff.stdout.is_empty() {
                    let max_chars = 16_000usize;
                    if diff.stdout.chars().count() > max_chars {
                        truncated = true;
                        patch = Some(diff.stdout.chars().take(max_chars).collect());
                    } else {
                        patch = Some(diff.stdout);
                    }
                }
            }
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
                let path = worktree.join(&entry.path);
                let bytes = std::fs::read(&path).unwrap_or_default();
                let binary = bytes.iter().take(8192).any(|byte| *byte == 0);
                let additions = if binary {
                    0
                } else {
                    String::from_utf8_lossy(&bytes).lines().count() as u32
                };
                files.push(FileDiff {
                    path: entry.path,
                    old_path: None,
                    status: FileStatus::Untracked,
                    additions,
                    deletions: 0,
                    binary,
                    patch: None,
                    truncated: false,
                });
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
