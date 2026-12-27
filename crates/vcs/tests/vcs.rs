use std::path::Path;
use std::process::Command;

use rucher_protocol::{FileStatus, Project, ProjectId, RunId, ThreadId};
use rucher_vcs::{Vcs, VcsError};
use tempfile::TempDir;

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git spawn");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn init_repo() -> TempDir {
    let dir = TempDir::new().unwrap();
    git(dir.path(), &["init", "-q"]);
    git(dir.path(), &["config", "user.email", "rucher@example.test"]);
    git(dir.path(), &["config", "user.name", "Rucher Test"]);
    git(dir.path(), &["config", "commit.gpgsign", "false"]);
    git(dir.path(), &["config", "core.autocrlf", "false"]);
    std::fs::write(dir.path().join("README.md"), "hello\n").unwrap();
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-q", "-m", "init"]);
    dir
}

async fn project_for(vcs: &Vcs, dir: &TempDir) -> Project {
    let root = vcs.resolve_project_root(dir.path()).await.unwrap();
    Project {
        id: ProjectId::new(),
        name: "demo".to_owned(),
        path: root.to_string_lossy().into_owned(),
        created_at: 1_000,
        is_git: true,
    }
}

#[tokio::test]
async fn project_worktree_diff_commit_and_archive() {
    let repo = init_repo();
    let worktrees = TempDir::new().unwrap();
    let vcs = Vcs::new(worktrees.path());
    let project = project_for(&vcs, &repo).await;
    let thread_id = ThreadId::new();

    let worktree = vcs.create_worktree(&project, thread_id).await.unwrap();
    assert_eq!(worktree.branch, format!("rucher/{thread_id}"));
    let wt = Path::new(&worktree.path);
    assert!(wt.join("README.md").exists());
    assert_eq!(
        git(wt, &["rev-parse", "--abbrev-ref", "HEAD"]),
        worktree.branch
    );

    std::fs::write(wt.join("README.md"), "hello\nworld\n").unwrap();
    std::fs::write(wt.join("nouveau.txt"), "contenu\n").unwrap();
    let diff = vcs.diff(wt).await.unwrap();
    assert_eq!(diff.files.len(), 2);
    let readme = diff.files.iter().find(|f| f.path == "README.md").unwrap();
    assert_eq!(readme.status, FileStatus::Modified);
    assert_eq!(readme.additions, 1);
    assert!(readme.patch.as_deref().unwrap().contains("+world"));
    let new_file = diff.files.iter().find(|f| f.path == "nouveau.txt").unwrap();
    assert_eq!(new_file.status, FileStatus::Untracked);
    assert_eq!(new_file.patch, None);
    assert!(diff.total_additions >= 1);

    // Worktree sale : archivage refusé sans force.
    assert!(matches!(
        vcs.remove_worktree(&project, thread_id, false).await,
        Err(VcsError::DirtyWorktree)
    ));

    let committed = vcs.commit_all(wt, "feat: premier jet").await.unwrap();
    assert_eq!(committed.branch, worktree.branch);
    assert_eq!(committed.commit.len(), 40);
    assert!(vcs.diff(wt).await.unwrap().files.is_empty());
    assert!(matches!(
        vcs.commit_all(wt, "vide").await,
        Err(VcsError::NothingToCommit)
    ));

    // Archivage propre.
    vcs.remove_worktree(&project, thread_id, false)
        .await
        .unwrap();
    assert!(!wt.exists());
}

#[tokio::test]
async fn checkpoint_is_captured_on_hidden_ref_and_restores_tracked_files() {
    let repo = init_repo();
    let worktrees = TempDir::new().unwrap();
    let vcs = Vcs::new(worktrees.path());
    let project = project_for(&vcs, &repo).await;
    let thread_id = ThreadId::new();
    let run_id = RunId::new();
    let worktree = vcs.create_worktree(&project, thread_id).await.unwrap();
    let wt = Path::new(&worktree.path);
    let branch_head_before = git(wt, &["rev-parse", "HEAD"]);

    // Modifications non commitées (fichier suivi + nouveau fichier).
    std::fs::write(wt.join("README.md"), "version 2\n").unwrap();
    std::fs::write(wt.join("ajout.txt"), "ajout\n").unwrap();
    let checkpoint = vcs.capture_checkpoint(wt, thread_id, run_id).await.unwrap();
    assert_eq!(
        checkpoint.git_ref,
        format!("refs/rucher/checkpoints/{thread_id}/{run_id}")
    );
    // La branche utilisateur n'a pas bougé.
    assert_eq!(git(wt, &["rev-parse", "HEAD"]), branch_head_before);
    assert_eq!(
        git(wt, &["rev-parse", &checkpoint.git_ref]),
        checkpoint.commit
    );
    assert_eq!(git(wt, &["cat-file", "-t", &checkpoint.commit]), "commit");

    // On continue de modifier, puis on restaure le checkpoint.
    std::fs::write(wt.join("README.md"), "version 3\n").unwrap();
    std::fs::write(wt.join("hors-checkpoint.txt"), "garde-moi\n").unwrap();
    vcs.restore_checkpoint(wt, &checkpoint.commit)
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(wt.join("README.md")).unwrap(),
        "version 2\n"
    );
    // Les fichiers non suivis ne sont pas supprimés par le rollback.
    assert!(wt.join("hors-checkpoint.txt").exists());
    assert_eq!(git(wt, &["rev-parse", "HEAD"]), branch_head_before);
    assert!(
        vcs.diff_from_checkpoint(wt, &checkpoint.commit)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn threads_sharing_uuidv7_timestamp_prefix_get_distinct_worktrees() {
    let repo = init_repo();
    let worktrees = TempDir::new().unwrap();
    let vcs = Vcs::new(worktrees.path());
    let project = project_for(&vcs, &repo).await;
    // Deux UUID v7 de la même fenêtre temporelle partagent leurs 8 premiers
    // caractères : les branches de worktree doivent malgré tout être uniques.
    let first: ThreadId = "0190a5c0-0000-7000-8000-000000000001".parse().unwrap();
    let second: ThreadId = "0190a5c0-0000-7000-8000-000000000002".parse().unwrap();
    assert_eq!(&first.to_string()[..8], &second.to_string()[..8]);

    let first_tree = vcs
        .create_worktree(&project, first)
        .await
        .expect("worktree du premier thread");
    let second_tree = vcs
        .create_worktree(&project, second)
        .await
        .expect("worktree du second thread");
    assert_ne!(first_tree.branch, second_tree.branch);
    assert_eq!(first_tree.branch, format!("rucher/{first}"));
    assert_eq!(second_tree.branch, format!("rucher/{second}"));
    assert_ne!(first_tree.path, second_tree.path);
    assert_eq!(
        git(
            Path::new(&first_tree.path),
            &["rev-parse", "--abbrev-ref", "HEAD"]
        ),
        first_tree.branch
    );
    assert_eq!(
        git(
            Path::new(&second_tree.path),
            &["rev-parse", "--abbrev-ref", "HEAD"]
        ),
        second_tree.branch
    );
}

#[tokio::test]
async fn non_git_directory_is_rejected() {
    let dir = TempDir::new().unwrap();
    let vcs = Vcs::new(dir.path().join("worktrees"));
    let err = vcs.resolve_project_root(dir.path()).await.unwrap_err();
    assert!(matches!(err, VcsError::NotARepo(_)));
}

#[tokio::test]
async fn resolve_project_accepts_local_directory_and_rejects_file() {
    let dir = TempDir::new().unwrap();
    let vcs = Vcs::new(dir.path().join("worktrees"));
    let resolved = vcs.resolve_project(dir.path()).await.unwrap();
    assert!(!resolved.is_git);
    assert_eq!(resolved.path, dir.path().canonicalize().unwrap());

    let file = dir.path().join("note.txt");
    std::fs::write(&file, "hello\n").unwrap();
    let err = vcs.resolve_project(&file).await.unwrap_err();
    assert!(matches!(err, VcsError::NotADirectory(_)));
    let err = vcs
        .resolve_project(&dir.path().join("missing"))
        .await
        .unwrap_err();
    assert!(matches!(err, VcsError::NotADirectory(_)));
}

#[tokio::test]
async fn diff_revs_commits_and_branch_base_cover_turn_and_commit_scopes() {
    let repo = init_repo();
    let worktrees = TempDir::new().unwrap();
    let vcs = Vcs::new(worktrees.path());
    let project = project_for(&vcs, &repo).await;
    let thread_id = ThreadId::new();
    let worktree = vcs.create_worktree(&project, thread_id).await.unwrap();
    let wt = Path::new(&worktree.path);

    std::fs::write(wt.join("README.md"), "hello\nturn1\n").unwrap();
    std::fs::write(wt.join("untracked.txt"), "one\ntwo\n").unwrap();
    let c1 = vcs
        .capture_checkpoint(wt, thread_id, RunId::new())
        .await
        .unwrap();
    std::fs::write(wt.join("README.md"), "hello\nturn1\nturn2\n").unwrap();
    let c2 = vcs
        .capture_checkpoint(wt, thread_id, RunId::new())
        .await
        .unwrap();
    let turn2 = vcs
        .diff_revs(wt, &c1.commit, Some(&c2.commit))
        .await
        .unwrap();
    assert!(
        turn2
            .files
            .iter()
            .any(|file| file.path == "README.md" && file.additions >= 1)
    );
    let branch = vcs.diff_against_base(wt, Some("HEAD")).await.unwrap();
    assert!(branch.files.iter().any(|file| file.path == "README.md"));
    assert!(branch.files.iter().any(|file| file.path == "untracked.txt"));
    let commits = vcs.list_commits(wt, 5).await.unwrap();
    assert_eq!(commits.len(), 1);
    let head_diff = vcs.diff_commit(wt, &commits[0].hash).await.unwrap();
    assert!(head_diff.files.iter().any(|file| file.path == "README.md"));
    assert_eq!(vcs.current_branch(wt).await.unwrap(), worktree.branch);
}
