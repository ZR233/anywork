use anyhow::{Context, Result, ensure};
use pl_studio_runtime::agent::worktree::{
    ExecutorWorktreeBackend, WorktreeCleanupPolicy, WorktreeCreateSpec, WorktreeError,
    WorktreeManager, WorktreeOwnership,
};
use std::{path::Path, process::Command, sync::Arc};

fn git(path: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .args(["-c", "core.fsync=none", "-c", "gc.auto=0", "-C"])
        .arg(path)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()?;
    ensure!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

#[tokio::test]
async fn managed_worktrees_are_detached_and_keep_every_branch() -> Result<()> {
    both(managed_worktrees_are_detached_and_keep_every_branch_on).await
}

async fn managed_worktrees_are_detached_and_keep_every_branch_on(
    executor: pl_remote_helper::Executor,
) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let repo = temp.path().join("repo");
    std::fs::create_dir(&repo)?;
    git(&repo, &["init", "-b", "main"])?;
    let backend = Arc::new(ExecutorWorktreeBackend::new(executor.clone()));
    let repo = WorktreeManager::resolve_repository_root(backend.as_ref(), &repo).await?;
    let manager = WorktreeManager::new(
        temp.path().join("home/.anywork/worktrees"),
        repo.clone(),
        backend,
    );
    assert!(
        matches!(
            manager.resolve_head(&repo).await,
            Err(WorktreeError::MissingHead)
        ),
        "an unborn repository requires an initial commit before worktree creation"
    );
    assert!(!repo.join(".anywork/worktrees").exists());
    assert!(
        matches!(
            manager.resolve_head(&temp.path().join("missing")).await,
            Err(WorktreeError::Embedded(_))
        ),
        "real execution failures must not be mislabeled as a missing initial commit"
    );
    git(&repo, &["config", "user.name", "Worktree Test"])?;
    git(&repo, &["config", "user.email", "worktree@example.invalid"])?;
    std::fs::write(repo.join("file.txt"), "initial\n")?;
    git(&repo, &["add", "."])?;
    git(&repo, &["commit", "-m", "initial"])?;
    let base = git(&repo, &["rev-parse", "HEAD"])?;
    std::fs::write(
        repo.join("file.txt"),
        "project HEAD moved after admission\n",
    )?;
    git(
        &repo,
        &["commit", "-am", "advance project after fixed base"],
    )?;
    assert_ne!(git(&repo, &["rev-parse", "HEAD"])?, base);
    for ownership in [
        WorktreeOwnership::Session {
            thread_id: "root".into(),
        },
        WorktreeOwnership::Child {
            child_id: "child".into(),
        },
    ] {
        let relative_creation = matches!(&ownership, WorktreeOwnership::Child { .. });
        git(
            &repo,
            &[
                "config",
                "worktree.useRelativePaths",
                if relative_creation { "true" } else { "false" },
            ],
        )?;
        let handle = manager
            .create(WorktreeCreateSpec {
                repo_root: repo.clone(),
                root_thread_id: "root".into(),
                ownership,
                base_commit: base.clone(),
            })
            .await?;
        manager.verify(&handle).await.context(
            "new worktree links must retain identity with absolute or configured relative paths",
        )?;
        git(
            &repo,
            &[
                "worktree",
                "repair",
                "--relative-paths",
                handle.path.to_str().context("UTF-8 path")?,
            ],
        )?;
        manager.verify(&handle).await.context(
            "Git repair to relative links must not change the managed checkout identity",
        )?;
        let created = manager.preview(&handle).await?;
        assert_eq!(
            created.head, base,
            "creation must consume the caller's fixed commit, not the current Project HEAD"
        );
        assert_eq!(
            created.branch, None,
            "new managed checkout must be detached"
        );
        git(&handle.path, &["switch", "-c", "business"])?;
        std::fs::write(handle.path.join("file.txt"), "advanced\n")?;
        git(&handle.path, &["commit", "-am", "advance"])?;
        let advanced = manager.preview(&handle).await?;
        assert_ne!(advanced.head, base);
        assert_eq!(advanced.branch.as_deref(), Some("business"));
        git(&handle.path, &["branch", "-m", "renamed"])?;
        git(&handle.path, &["switch", "--detach"])?;
        git(&repo, &["branch", "-D", "renamed"])?;
        git(&repo, &["branch", "pure-agent-legacy"])?;
        let branches = git(
            &repo,
            &["for-each-ref", "refs/heads", "--format=%(refname)"],
        )?;
        manager
            .cleanup(&handle, WorktreeCleanupPolicy::Discard)
            .await?;
        assert!(!handle.path.exists());
        assert!(
            !git(&repo, &["worktree", "list", "--porcelain"])?
                .contains(handle.path.to_str().context("UTF-8 path")?)
        );
        assert_eq!(
            git(
                &repo,
                &["for-each-ref", "refs/heads", "--format=%(refname)"]
            )?,
            branches
        );
        git(&repo, &["branch", "-D", "pure-agent-legacy"])?;
    }
    Ok(())
}

struct Repository {
    _temp: tempfile::TempDir,
    path: std::path::PathBuf,
    manager: WorktreeManager,
    base: String,
}

#[tokio::test]
async fn session_worktrees_live_in_the_user_pool_without_a_repository_shell() -> Result<()> {
    let repo = Repository::new(pl_remote_helper::Executor::local()?).await?;
    let handle = repo
        .manager
        .create(WorktreeCreateSpec {
            repo_root: repo.path.clone(),
            root_thread_id: "root".into(),
            ownership: WorktreeOwnership::Session {
                thread_id: "root".into(),
            },
            base_commit: repo.base.clone(),
        })
        .await?;
    let pool = repo._temp.path().join("home/.anywork/worktrees");
    assert_eq!(
        handle.path,
        pool.join("root").join("repo"),
        "a root session checkout lives at <home>/worktrees/<thread-slot>/<repo-name>"
    );
    assert!(handle.path.is_dir());
    repo.manager.verify(&handle).await?;
    assert!(
        !repo.path.join(".anywork").exists(),
        "creating a managed worktree writes no legacy in-repository pool or ignore file"
    );
    Ok(())
}

impl Repository {
    async fn new(executor: pl_remote_helper::Executor) -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("repo");
        std::fs::create_dir(&path)?;
        git(&path, &["init", "-b", "main"])?;
        git(&path, &["config", "user.name", "Worktree Test"])?;
        git(&path, &["config", "user.email", "worktree@example.invalid"])?;
        std::fs::write(path.join("file.txt"), "initial\n")?;
        std::fs::write(path.join(".gitignore"), "ignored.txt\n.anywork/\n")?;
        git(&path, &["add", "."])?;
        git(&path, &["commit", "-m", "initial"])?;
        let base = git(&path, &["rev-parse", "HEAD"])?;
        let backend = Arc::new(ExecutorWorktreeBackend::new(executor));
        let path = WorktreeManager::resolve_repository_root(backend.as_ref(), &path).await?;
        let manager = WorktreeManager::new(
            temp.path().join("home/.anywork/worktrees"),
            path.clone(),
            backend,
        );
        Ok(Self {
            _temp: temp,
            path,
            manager,
            base,
        })
    }

    async fn create(
        &self,
        child: &str,
    ) -> Result<pl_studio_runtime::agent::worktree::WorktreeHandle> {
        Ok(self
            .manager
            .create(WorktreeCreateSpec {
                repo_root: self.path.clone(),
                root_thread_id: "root".into(),
                ownership: WorktreeOwnership::Child {
                    child_id: child.into(),
                },
                base_commit: self.base.clone(),
            })
            .await?)
    }
}

#[tokio::test]
async fn cleanup_preserves_dirty_content_and_git_locks_until_explicit_discard() -> Result<()> {
    both(cleanup_preserves_dirty_content_and_git_locks_until_explicit_discard_on).await
}

async fn cleanup_preserves_dirty_content_and_git_locks_until_explicit_discard_on(
    executor: pl_remote_helper::Executor,
) -> Result<()> {
    let repo = Repository::new(executor).await?;
    let handle = repo.create("dirty").await?;
    std::fs::write(handle.path.join("file.txt"), "dirty\n")?;
    std::fs::write(handle.path.join("untracked.txt"), "untracked\n")?;
    std::fs::write(handle.path.join("ignored.txt"), "ignored\n")?;
    let status = repo.manager.preview(&handle).await?;
    assert_eq!(
        status.changed_files.len(),
        2,
        "spawn-relevant changes include tracked and untracked content"
    );
    assert_eq!(
        status.ignored_files.len(),
        1,
        "ignored content remains visible independently"
    );
    assert!(
        repo.manager
            .cleanup(&handle, WorktreeCleanupPolicy::Safe)
            .await
            .is_err()
    );
    for file in ["file.txt", "untracked.txt", "ignored.txt"] {
        assert!(handle.path.join(file).exists());
    }
    git(&handle.path, &["restore", "--", "file.txt"])?;
    std::fs::remove_file(handle.path.join("untracked.txt"))?;
    let ignored_only = repo.manager.preview(&handle).await?;
    assert!(ignored_only.changed_files.is_empty());
    assert_eq!(ignored_only.ignored_files.len(), 1);
    assert!(
        repo.manager
            .cleanup(&handle, WorktreeCleanupPolicy::Safe)
            .await
            .is_err(),
        "Recovery Safe protects ignored content even with no ordinary changes"
    );
    git(
        &repo.path,
        &["worktree", "lock", handle.path.to_str().context("path")?],
    )?;
    assert!(matches!(
        repo.manager
            .cleanup(&handle, WorktreeCleanupPolicy::Discard)
            .await,
        Err(WorktreeError::Embedded(pl_git::Failure::Invalid(reason))) if reason.contains("locked")
    ));
    assert!(
        handle.path.join("ignored.txt").exists(),
        "never bypass a Git lock with recursive deletion"
    );
    git(
        &repo.path,
        &["worktree", "unlock", handle.path.to_str().context("path")?],
    )?;
    repo.manager
        .cleanup(&handle, WorktreeCleanupPolicy::Discard)
        .await?;
    repo.manager
        .cleanup(&handle, WorktreeCleanupPolicy::Discard)
        .await?;
    assert!(!handle.path.exists());
    assert_eq!(
        git(&repo.path, &["branch", "--format=%(refname:short)"])?,
        "main"
    );
    Ok(())
}

#[tokio::test]
async fn missing_and_foreign_sites_keep_distinct_identity_and_retry_semantics() -> Result<()> {
    both(missing_and_foreign_sites_keep_distinct_identity_and_retry_semantics_on).await
}

async fn missing_and_foreign_sites_keep_distinct_identity_and_retry_semantics_on(
    executor: pl_remote_helper::Executor,
) -> Result<()> {
    let repo = Repository::new(executor).await?;
    let first = repo.create("backlink-first").await?;
    let second = repo.create("backlink-second").await?;
    for relative_links in [false, true] {
        if relative_links {
            git(&repo.path, &["worktree", "repair", "--relative-paths"])?;
        }
        let first_gitfile = std::fs::read(first.path.join(".git"))?;
        std::fs::write(
            first.path.join(".git"),
            std::fs::read(second.path.join(".git"))?,
        )?;
        let redirected = repo.manager.verify(&first).await;
        std::fs::write(first.path.join(".git"), first_gitfile)?;
        assert!(
            matches!(redirected, Err(WorktreeError::IdentityMismatch(_))),
            "a same-repository sibling admin redirect must not pass identity: {redirected:?}"
        );
        repo.manager.verify(&first).await?;
        repo.manager.verify(&second).await?;
    }
    let handle = repo.create("missing").await?;
    assert!(
        repo.create("missing").await.is_err(),
        "Git adjudicates duplicate creation"
    );
    repo.manager.verify(&handle).await?;
    std::fs::remove_dir_all(&handle.path)?;
    assert!(matches!(
        repo.manager.verify(&handle).await,
        Err(WorktreeError::Missing)
    ));
    assert!(matches!(
        repo.manager
            .cleanup(&handle, WorktreeCleanupPolicy::Safe)
            .await,
        Err(WorktreeError::Missing)
    ));
    assert!(git(&repo.path, &["worktree", "list", "--porcelain"])?.contains("missing"));
    repo.manager
        .cleanup(&handle, WorktreeCleanupPolicy::Discard)
        .await?;
    assert!(!git(&repo.path, &["worktree", "list", "--porcelain"])?.contains("missing"));

    let foreign = repo.create("foreign").await?;
    std::fs::remove_dir_all(&foreign.path)?;
    std::fs::create_dir(&foreign.path)?;
    git(&foreign.path, &["init", "-b", "foreign-main"])?;
    std::fs::write(foreign.path.join("keep.txt"), "foreign\n")?;
    assert!(matches!(
        repo.manager.verify(&foreign).await,
        Err(WorktreeError::IdentityMismatch(_))
    ));
    assert!(
        repo.manager
            .cleanup(&foreign, WorktreeCleanupPolicy::Discard)
            .await
            .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(foreign.path.join("keep.txt"))?,
        "foreign\n"
    );

    let unregistered = repo.create("unregistered").await?;
    git(
        &repo.path,
        &[
            "worktree",
            "remove",
            "--force",
            unregistered.path.to_str().context("path")?,
        ],
    )?;
    std::fs::create_dir(&unregistered.path)?;
    std::fs::write(unregistered.path.join("keep.txt"), "unregistered\n")?;
    assert!(matches!(
        repo.manager
            .cleanup(&unregistered, WorktreeCleanupPolicy::Discard)
            .await,
        Err(WorktreeError::IdentityMismatch(_))
    ));
    assert!(unregistered.path.join("keep.txt").exists());
    assert!(
        foreign.path.join("keep.txt").exists(),
        "no repository-wide prune or deletion"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "external SSH; requires PURE_SSH_TEST_SERVER and PURE_SSH_TEST_HELPER"]
async fn ssh_managed_worktrees_use_target_path_separators() -> Result<()> {
    let server = std::env::var("PURE_SSH_TEST_SERVER").context("PURE_SSH_TEST_SERVER")?;
    let helper = std::env::var("PURE_SSH_TEST_HELPER").context("PURE_SSH_TEST_HELPER")?;
    let mut ssh = tokio::process::Command::new("ssh")
        .args(["-x", "-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10"])
        .arg(server)
        .arg(format!("exec '{}' --stdio", helper.replace('\'', "'\\''")))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .kill_on_drop(true)
        .spawn()?;
    let input = ssh.stdin.take().context("SSH stdin")?;
    let output = ssh.stdout.take().context("SSH stdout")?;
    let opening = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        pl_remote_helper::Executor::remote(tokio::io::join(output, input)),
    )
    .await
    .context("SSH helper handshake timed out")
    .and_then(|result| result.map_err(anyhow::Error::from));
    let executor = match opening {
        Ok(executor) => executor,
        Err(error) => {
            ssh.kill().await?;
            ssh.wait().await?;
            return Err(error);
        }
    };
    let result = ssh_worktree_lifecycle(&executor).await;
    let closed = executor.close().await;
    drop(executor);
    let exited = tokio::time::timeout(std::time::Duration::from_secs(10), ssh.wait()).await;
    if exited.is_err() {
        ssh.kill().await?;
        ssh.wait().await?;
    }
    if let Err(error) = result {
        return Err(error.context(format!(
            "SSH cleanup: executor={closed:?}; process={exited:?}"
        )));
    }
    closed?;
    ensure!(exited??.success(), "SSH helper did not exit successfully");
    Ok(())
}

async fn ssh_worktree_lifecycle(executor: &pl_remote_helper::Executor) -> Result<()> {
    ensure!(
        executor.target_info().os == "linux",
        "requires Linux SSH target"
    );
    let directory = executor
        .command("mktemp")
        .args(["-d", "-t", "anywork-worktree-XXXXXXXX"])
        .output()
        .await?;
    ensure!(
        directory.status.success(),
        "create isolated SSH test directory"
    );
    let directory = String::from_utf8(directory.stdout)?.trim().to_owned();
    ensure!(
        directory.starts_with('/')
            && directory
                .rsplit('/')
                .next()
                .is_some_and(|leaf| leaf.starts_with("anywork-worktree-")),
        "mktemp returned an unexpected directory"
    );
    let target = executor.path(&directory)?;
    let result = async {
        executor_git(executor, &directory, &["init", "-b", "main"]).await?;
        executor_git(
            executor,
            &directory,
            &[
                "-c",
                "user.name=Worktree Test",
                "-c",
                "user.email=worktree@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "initial",
            ],
        )
        .await?;
        let backend = Arc::new(ExecutorWorktreeBackend::new(executor.clone()));
        let repo =
            WorktreeManager::resolve_repository_root(backend.as_ref(), Path::new(&directory))
                .await?;
        let manager = WorktreeManager::new(
            Path::new(&directory).join(".anywork/worktrees"),
            repo.clone(),
            backend,
        );
        let base = manager.resolve_head(&repo).await?;
        for ownership in [
            WorktreeOwnership::Session {
                thread_id: "root".into(),
            },
            WorktreeOwnership::Child {
                child_id: "child".into(),
            },
        ] {
            let handle = manager
                .create(WorktreeCreateSpec {
                    repo_root: repo.clone(),
                    root_thread_id: "root".into(),
                    ownership,
                    base_commit: base.clone(),
                })
                .await?;
            manager.verify(&handle).await?;
            let status = manager.preview(&handle).await?;
            ensure!(status.head == base, "worktree changed its pinned commit");
            ensure!(status.branch.is_none(), "worktree was not detached");
            ensure!(status.changed_files.is_empty(), "new worktree is dirty");
            manager
                .cleanup(&handle, WorktreeCleanupPolicy::Safe)
                .await?;
            ensure!(
                matches!(manager.verify(&handle).await, Err(WorktreeError::Missing)),
                "cleaned worktree still exists"
            );
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let removed = executor.fs().remove(&target, true).await;
    if let Err(error) = result {
        return Err(error.context(format!("isolated SSH directory cleanup: {removed:?}")));
    }
    removed?;
    Ok(())
}

async fn executor_git(
    executor: &pl_remote_helper::Executor,
    directory: &str,
    args: &[&str],
) -> Result<String> {
    let output = executor
        .command("git")
        .args(args.iter().copied())
        .current_dir(directory)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .await?;
    ensure!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

// Run the same ownership, backlink, cleanup and side-effect scenarios through
// native calls and the production h2 transport; no worktree algorithm substitute.
async fn both<F, Fut>(case: F) -> Result<()>
where
    F: Fn(pl_remote_helper::Executor) -> Fut,
    Fut: std::future::Future<Output = Result<()>>,
{
    case(pl_remote_helper::Executor::local()?).await?;
    let (client, server) = tokio::io::duplex(1024 * 1024);
    let owner = tokio::spawn(pl_remote_helper::serve_connection(server));
    let executor = pl_remote_helper::Executor::remote(client).await?;
    let result = case(executor.clone()).await;
    let closed = executor.close().await;
    let server = tokio::time::timeout(std::time::Duration::from_secs(5), owner).await?;
    result?;
    closed?;
    server??;
    Ok(())
}
