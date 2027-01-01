//! Target-bound Git calls. Operations coordinate on the normalized common
//! directory of their checkout, and once admitted the blocking task owns that
//! admission until libgit2 returns, even if the HTTP/2 stream is reset.
pub(crate) mod admission;
pub(crate) mod receipts;
use crate::{ExecutionError, Executor, TargetPath, executor::ExecutorBackend};
pub use pl_git::{Failure, Operation};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize)]
pub(crate) struct Request {
    root: String,
    operation: Action,
}
type Reply = Result<Response, Failure>;
#[derive(Debug, Serialize, Deserialize)]
pub enum Action {
    Tool(Operation),
    Root,
    Admin,
    Common,
    Head,
    Site,
    Status,
    List,
    Create {
        target: String,
        base: String,
    },
    Remove {
        target: String,
        force: bool,
        expected_head: Option<String>,
        expected_site: Option<String>,
    },
    ListBranches,
    ResolveRef {
        base_ref: Option<String>,
    },
    CreateBranch {
        branch: String,
    },
    CaptureSnapshot {
        snapshot_ref: String,
    },
    RestoreSnapshot {
        target: String,
        snapshot_ref: String,
        preferred_branch: Option<String>,
    },
    DeleteSnapshot {
        snapshot_ref: String,
    },
    MoveWorktree {
        old_path: String,
        new_path: String,
    },
}
#[derive(Debug, Serialize, Deserialize)]
pub enum Response {
    Tool(serde_json::Value),
    Path(String),
    Head(Option<String>),
    Site { head: String, site_id: String },
    Status(pl_git::WorktreeStatus, String),
    List(Vec<pl_git::Registration>),
    Branches(pl_git::RepositoryBranchListing),
    Resolved(String),
    Branch(pl_git::BranchInfo),
    Snapshot(pl_git::WorktreeSnapshotInfo),
    Restored(pl_git::RestoredWorktreeInfo),
    Deleted(bool),
    Moved(pl_git::MovedWorktreeInfo),
    Done,
}

/// A repository may be replaced while an operation waits for its boundary.
/// Each attempt re-resolves the boundary once admitted, so a switched identity
/// never runs under the admission of the repository it replaced.
const BOUNDARY_ATTEMPTS: usize = 3;

enum Outcome {
    Finished(Reply),
    Switched(Request),
}

impl Executor {
    pub async fn git(&self, root: &TargetPath, operation: Action) -> Result<Reply, ExecutionError> {
        if root.executor != self.id() {
            return Err(ExecutionError::InvalidInput(
                "Git path belongs to another executor".into(),
            ));
        }
        let request = Request {
            root: root.value.clone(),
            operation,
        };
        match &self.inner.backend {
            ExecutorBackend::Local => self.native_git(request).await,
            ExecutorBackend::Remote(connection) => {
                use std::sync::atomic::{AtomicU64, Ordering};
                static NEXT: AtomicU64 = AtomicU64::new(1);
                let id = NEXT.fetch_add(1, Ordering::Relaxed);
                match connection.json("/git", &(id, request)).await {
                    Err(ExecutionError::Disconnected(_)) => {
                        connection.json("/git/result", &id).await
                    }
                    result => result,
                }
            }
        }
    }
    pub(crate) async fn native_git(&self, request: Request) -> Result<Reply, ExecutionError> {
        let path = self.path(&request.root)?;
        if path.as_str() != request.root {
            return Err(ExecutionError::InvalidInput(
                "Git requires an absolute target path".into(),
            ));
        }
        let access = request.operation.access();
        let mut request = request;
        for _ in 0..BOUNDARY_ATTEMPTS {
            let root = path.as_str().to_owned();
            let key = self
                .inner
                .tasks
                .spawn_blocking(move || admission::boundary(Path::new(&root)))
                .await
                .map_err(|_| ExecutionError::Disconnected("Git outcome unknown".into()))?;
            let admitted = tokio::select! {
                _=self.inner.closing.cancelled()=>return Err(ExecutionError::Cancelled),
                admitted=admission::admit(key.clone(), access)=>admitted,
            };
            let root = path.as_str().to_owned();
            let outcome = self
                .inner
                .tasks
                .spawn_blocking(move || {
                    let _admission = admitted;
                    if admission::boundary(Path::new(&root)) != key {
                        return Outcome::Switched(request);
                    }
                    Outcome::Finished(
                        request
                            .operation
                            .run(Path::new(&root))
                            .map_err(Failure::from),
                    )
                })
                .await
                .map_err(|_| ExecutionError::Disconnected("Git outcome unknown".into()))?;
            match outcome {
                Outcome::Finished(reply) => return Ok(reply),
                Outcome::Switched(returned) => request = returned,
            }
        }
        Ok(Err(Failure::Changed))
    }
}

use crate::path_safety::{
    is_link_or_reparse, remove_dir_all_no_follow, remove_dir_all_no_follow_force,
    validate_existing_path, validate_path_for_write,
};
use pl_git::{
    Checkout, Error, capture_worktree_snapshot, create_branch_here, delete_snapshot_ref,
    list_branches, move_worktree, resolve_ref_commit, restore_worktree_from_snapshot,
};

impl Action {
    /// Safe reads share the boundary of their repository; everything which can
    /// change a checkout, an index or a worktree registration excludes.
    fn access(&self) -> admission::Access {
        use admission::Access;
        match self {
            Self::Tool(Operation::Status(_) | Operation::Diff(_))
            | Self::Root
            | Self::Admin
            | Self::Common
            | Self::Head
            | Self::Site
            | Self::Status
            | Self::List
            | Self::ListBranches => Access::Shared,
            Self::ResolveRef { .. } => Access::Shared,
            Self::Tool(
                Operation::Init(_)
                | Operation::Add(_)
                | Operation::Reset(_)
                | Operation::Commit(_)
                | Operation::Merge(_),
            )
            | Self::Create { .. }
            | Self::Remove { .. }
            | Self::CreateBranch { .. }
            | Self::CaptureSnapshot { .. }
            | Self::RestoreSnapshot { .. }
            | Self::DeleteSnapshot { .. }
            | Self::MoveWorktree { .. } => Access::Exclusive,
        }
    }

    fn run(self, root: &Path) -> Result<Response, Error> {
        match self {
            Self::Tool(op) => op.run(root).map(Response::Tool),
            Self::Root => Checkout::discover_root(root).map(Response::Path),
            Self::Admin => Checkout::open(root)?.admin().map(Response::Path),
            Self::Common => Checkout::open(root)?.common().map(Response::Path),
            Self::Head => Ok(Response::Head(
                Checkout::open(root)?.head_id()?.map(|id| id.to_string()),
            )),
            Self::Site => {
                let site_id = site_identity(root)?;
                let head = Checkout::open(root)?
                    .head_id()?
                    .map(|id| id.to_string())
                    .unwrap_or_default();
                if site_id != site_identity(root)? {
                    return Err(Error::Changed);
                }
                Ok(Response::Site { head, site_id })
            }
            Self::Status => {
                let site = site_identity(root)?;
                let status = Checkout::open(root)?.inspect()?;
                if site != site_identity(root)? {
                    return Err(Error::Changed);
                }
                Ok(Response::Status(status, site))
            }
            Self::List => Checkout::open(root)?.list().map(Response::List),
            Self::Create { target, base } => {
                use sha2::{Digest, Sha256};
                let path = checked_target(root, &target)?;
                let name: String = Sha256::digest(target.as_bytes())
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                Checkout::open(root)?.create_at(&name, path, &base)?;
                Ok(Response::Done)
            }
            Self::Remove {
                target,
                force,
                expected_head,
                expected_site,
            } => {
                let repo = Checkout::open(root)?;
                let candidate = Path::new(&target);
                // An absent checkout protects nothing, so releasing its stale registration never
                // needs the retired pool directory above it: an earlier lease of the same pool may
                // already have removed that shell. Only the managed target shape is still proven,
                // and the registration is matched by Git itself.
                if force && expected_head.is_none() && !candidate.try_exists()? {
                    let anchor = managed_target_anchor(root, candidate)?;
                    repo.prune_absent_target(candidate)
                        .map_err(|e| Error::Partial(Box::new(e)))?;
                    prune_empty_pool_ancestors(&anchor, candidate);
                    return Ok(Response::Done);
                }
                let path = checked_target(root, &target)?;
                // A managed checkout is validated below the pool it belongs to, which is no
                // longer necessarily inside the repository.
                let anchor = managed_target_anchor(root, path)?;
                validate_existing_path(&anchor, path).map_err(|_| Error::Changed)?;
                check_worktree_git_file(path)?;
                let name = repo.removal_registration(path, force, expected_head.as_deref())?;
                if expected_site.as_deref() != Some(site_identity(path)?.as_str()) {
                    return Err(Error::Changed);
                }
                let removed = if force {
                    remove_dir_all_no_follow_force(&anchor, path)
                } else {
                    remove_dir_all_no_follow(&anchor, path)
                };
                removed.map_err(|_| Error::Partial(Box::new(Error::Changed)))?;
                repo.prune_missing(&name, path)
                    .map_err(|e| Error::Partial(Box::new(e)))?;
                prune_empty_pool_ancestors(&anchor, path);
                Ok(Response::Done)
            }
            Self::ListBranches => list_branches(root).map(Response::Branches),
            Self::ResolveRef { base_ref } => {
                resolve_ref_commit(root, base_ref.as_deref()).map(Response::Resolved)
            }
            Self::CreateBranch { branch } => {
                create_branch_here(root, &branch).map(Response::Branch)
            }
            Self::CaptureSnapshot { snapshot_ref } => {
                capture_worktree_snapshot(root, &snapshot_ref).map(Response::Snapshot)
            }
            Self::RestoreSnapshot {
                target,
                snapshot_ref,
                preferred_branch,
            } => {
                let path = restore_target(root, &target)?;
                restore_worktree_from_snapshot(
                    root,
                    path,
                    &snapshot_ref,
                    preferred_branch.as_deref(),
                )
                .map(Response::Restored)
            }
            Self::DeleteSnapshot { snapshot_ref } => {
                delete_snapshot_ref(root, &snapshot_ref).map(Response::Deleted)
            }
            Self::MoveWorktree { old_path, new_path } => move_targets(root, &old_path, &new_path)
                .and_then(|(old, new)| move_worktree(root, old, new).map(Response::Moved)),
        }
    }
}

fn site_identity(path: &Path) -> Result<String, Error> {
    use crate::fs::transfer::directory_identity;
    let checkout = Checkout::open(path)?;
    let admin = std::fs::canonicalize(checkout.admin()?)?;
    let common = std::fs::canonicalize(checkout.common()?)?;
    Ok(format!(
        "{}|{}|{}",
        directory_identity(path)?,
        directory_identity(&admin)?,
        directory_identity(&common)?
    ))
}

/// Accepts one existing managed worktree target owned by the caller-supplied repository.
fn checked_target<'a>(root: &Path, target: &'a str) -> Result<&'a Path, Error> {
    let path = Path::new(target);
    let anchor = managed_target_anchor(root, path)?;
    validate_existing_path(&anchor, path.parent().ok_or(Error::Changed)?)
        .map_err(|_| Error::Changed)?;
    Ok(path)
}

/// The directory a managed target's real-path validation starts from.
///
/// New worktrees live in a user-level pool chosen by the host (the Studio home locally, the
/// remote home on an SSH target), so the helper validates the managed leaf shape instead of
/// assuming a repository-internal location. The retired in-repository pool is still accepted so
/// an old checkout can be cleaned up in place; it is anchored on its repository root.
fn managed_target_anchor(root: &Path, path: &Path) -> Result<PathBuf, Error> {
    if is_reliable_storage_path(path) {
        return Err(Error::Invalid("managed worktree target"));
    }
    if let Ok(relative) = path.strip_prefix(root.join(".anywork/worktrees")) {
        if relative.components().count() != 2
            || !relative
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            return Err(Error::Invalid("managed worktree target"));
        }
        return Ok(root.to_path_buf());
    }
    let (pool, leaf) = split_managed_pool(path).ok_or(Error::Invalid("managed worktree target"))?;
    if !managed_pool_leaf(&leaf) {
        return Err(Error::Invalid("managed worktree target"));
    }
    Ok(pool)
}

fn check_worktree_git_file(root: &Path) -> Result<(), Error> {
    let dot_git = root.join(".git");
    let metadata = dot_git
        .symlink_metadata()
        .map_err(|_| Error::Unsupported("nested or redirected Git metadata"))?;
    if !metadata.is_file() || is_link_or_reparse(&metadata) {
        return Err(Error::Unsupported("nested or redirected Git metadata"));
    }
    Ok(())
}

/// Removes empty pool slot directories strictly below a user-level `worktrees` pool
/// after a managed checkout leaf is removed (e.g. `<pool>/<thread-slot>` or
/// `<pool>/<thread-slot>/children/<child-slot>`). Never touches the pool root itself
/// or any non-empty directory.
fn prune_empty_pool_ancestors(anchor: &Path, target: &Path) {
    if anchor.file_name() != Some(std::ffi::OsStr::new(WORKTREES_POOL_DIR)) {
        return;
    }
    let mut current = target.parent();
    while let Some(dir) = current {
        if dir == anchor || !dir.starts_with(anchor) {
            break;
        }
        if std::fs::remove_dir(dir).is_err() {
            break;
        }
        current = dir.parent();
    }
}

/// A restored checkout lives in the caller's user-level pool, which is no longer inside the
/// repository. The host owns the pool layout and passes one exact managed leaf, so the helper
/// validates its shape instead of assuming repository containment.
fn restore_target<'a>(root: &Path, target: &'a str) -> Result<&'a Path, Error> {
    let path = absolute_worktree_path(target)?;
    if path.try_exists()? {
        return Err(Error::Invalid("occupied worktree target"));
    }
    let anchor = managed_target_anchor(root, path)?;
    validate_path_for_write(&anchor, path).map_err(|_| Error::Changed)?;
    let parent = path
        .parent()
        .ok_or(Error::Invalid("worktree target parent"))?;
    match crate::path_safety::metadata_if_real(parent).map_err(|_| Error::Changed)? {
        Some(metadata) if metadata.is_dir() => Ok(path),
        _ => Err(Error::Invalid("worktree target parent")),
    }
}

/// Validates both sides of one controlled move with the same rules as every other managed
/// target: the retired checkout must exist below a managed pool, and the destination must be one
/// managed leaf whose real ancestors stay inside its own pool.
fn move_targets<'a>(
    root: &Path,
    old_path: &'a str,
    new_path: &'a str,
) -> Result<(&'a Path, &'a Path), Error> {
    let old = absolute_worktree_path(old_path)?;
    let new = absolute_worktree_path(new_path)?;
    let old_anchor = managed_target_anchor(root, old)?;
    validate_existing_path(&old_anchor, old).map_err(|_| Error::Changed)?;
    let new_anchor = managed_target_anchor(root, new)?;
    validate_path_for_write(&new_anchor, new).map_err(|_| Error::Changed)?;
    Ok((old, new))
}

/// Every managed worktree path is an absolute execution-side path chosen by the host.
fn absolute_worktree_path(path: &str) -> Result<&Path, Error> {
    let candidate = Path::new(path);
    if path.contains('\0') || !candidate.is_absolute() {
        return Err(Error::Invalid("absolute worktree path"));
    }
    Ok(candidate)
}

/// Directory name of a managed worktree pool: `<pool>/<thread-slot>/<repo-name>` for a
/// root session and `<pool>/<thread-slot>/children/<child-slot>/<repo-name>` for a child.
const WORKTREES_POOL_DIR: &str = "worktrees";

/// Reliable storage below `.anywork/data` is never a worktree target.
fn is_reliable_storage_path(path: &Path) -> bool {
    let components: Vec<_> = path
        .components()
        .filter_map(|component| component.as_os_str().to_str())
        .collect();
    components
        .windows(2)
        .any(|pair| pair[0] == ".anywork" && pair[1] == "data")
}

/// Splits one absolute managed target into its pool directory and the leaf below it.
///
/// The pool directory is the nearest ancestor named `worktrees`; anything below it must be
/// one of the two managed leaf shapes, so neither `..` nor an unrelated directory can be
/// named by a caller. The absolute prefix above the pool is the location the host chose — a
/// drive and root directory on Windows, `/` on POSIX, and the directories leading to a custom
/// Studio home — so it accepts every plain component and only rejects `.` and `..`.
fn split_managed_pool(path: &Path) -> Option<(PathBuf, PathBuf)> {
    use std::path::Component;
    let components: Vec<_> = path.components().collect();
    if components
        .iter()
        .any(|component| matches!(component, Component::ParentDir | Component::CurDir))
    {
        return None;
    }
    let pool = components
        .iter()
        .rposition(|component| component.as_os_str() == WORKTREES_POOL_DIR)?;
    // The pool is always selected below an absolute root, never by the first component alone.
    if !components[..pool]
        .iter()
        .any(|component| matches!(component, Component::RootDir))
    {
        return None;
    }
    let mut root = PathBuf::new();
    for component in &components[..=pool] {
        root.push(component.as_os_str());
    }
    let leaf: PathBuf = components[pool + 1..].iter().collect();
    Some((root, leaf))
}

/// Whether `leaf` is exactly one managed worktree leaf below its pool directory.
fn managed_pool_leaf(leaf: &Path) -> bool {
    let components: Vec<_> = leaf.components().collect();
    if components
        .iter()
        .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        return false;
    }
    let named = |index: usize, name: &str| {
        components
            .get(index)
            .and_then(|component| component.as_os_str().to_str())
            == Some(name)
    };
    // `<thread-slot>/<repo-name>` is a root session leaf whatever the repository is called;
    // only the four-component child shape carries the `children` container below its slot.
    match components.len() {
        2 => true,
        4 => named(1, "children"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use admission::Access;
    use pl_git::{Commit, Diff, Init, Merge, Paths, Status};
    use std::time::Duration;

    fn merge() -> Operation {
        Operation::Merge(Merge {
            commit: Some("base".into()),
            ff_only: false,
            no_ff: false,
            no_commit: false,
            no_edit: false,
            message: None,
            resume: false,
            abort: false,
        })
    }

    #[test]
    fn only_operations_which_cannot_change_a_repository_share_its_boundary() {
        let shared = [
            Action::Tool(Operation::Status(Status { ignored: false })),
            Action::Tool(Operation::Diff(Diff {
                staged: false,
                revisions: None,
                pathspec: Vec::new(),
            })),
            Action::Root,
            Action::Admin,
            Action::Common,
            Action::Head,
            Action::Site,
            Action::Status,
            Action::List,
            Action::ListBranches,
            Action::ResolveRef {
                base_ref: Some("main".into()),
            },
        ];
        let exclusive = [
            Action::Tool(Operation::Init(Init {
                initial_branch: None,
            })),
            Action::Tool(Operation::Add(Paths {
                pathspec: vec!["file".into()],
            })),
            Action::Tool(Operation::Reset(Paths {
                pathspec: vec!["file".into()],
            })),
            Action::Tool(Operation::Commit(Commit {
                message: "message".into(),
                allow_empty: false,
            })),
            Action::Tool(merge()),
            Action::Create {
                target: "target".into(),
                base: "base".into(),
            },
            Action::Remove {
                target: "target".into(),
                force: false,
                expected_head: None,
                expected_site: None,
            },
            Action::CreateBranch {
                branch: "feature".into(),
            },
            Action::CaptureSnapshot {
                snapshot_ref: "refs/anywork/snapshots/thread".into(),
            },
            Action::RestoreSnapshot {
                target: "target".into(),
                snapshot_ref: "refs/anywork/snapshots/thread".into(),
                preferred_branch: None,
            },
            Action::DeleteSnapshot {
                snapshot_ref: "refs/anywork/snapshots/thread".into(),
            },
            Action::MoveWorktree {
                old_path: "old".into(),
                new_path: "new".into(),
            },
        ];
        for action in shared {
            assert_eq!(action.access(), Access::Shared, "{action:?}");
        }
        for action in exclusive {
            assert_eq!(action.access(), Access::Exclusive, "{action:?}");
        }
    }

    #[tokio::test]
    async fn ordinary_remove_protects_populated_gitlinks_and_private_modules_only() {
        use std::fs;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        let source = dir.path().join("module-source");
        let (base, module_head) = repository_with_gitlink(&root, &source);

        let linked = root.join(".anywork/worktrees/session/child");
        fs::create_dir_all(linked.parent().unwrap()).unwrap();
        let executor = Executor::local().unwrap();
        let root = target(&executor, &root);
        let child = target(&executor, &linked);
        executor
            .git(
                &root,
                Action::Create {
                    target: target_text(&linked),
                    base: base.clone(),
                },
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            fixture_git(&linked, &["ls-files", "--stage", "--", "lib"]),
            format!("160000 {module_head} 0\tlib")
        );
        let Response::Site { site_id, .. } =
            executor.git(&child, Action::Site).await.unwrap().unwrap()
        else {
            panic!("expected site response");
        };
        let remove = || Action::Remove {
            target: target_text(&linked),
            force: false,
            expected_head: Some(base.clone()),
            expected_site: Some(site_id.clone()),
        };

        let module = linked.join("lib");
        fs::create_dir_all(&module).unwrap();
        fs::rename(source.join("file"), module.join("file")).unwrap();
        let dot_git = module.join(".git");
        fs::rename(source.join(".git"), &dot_git).unwrap();
        assert_submodule_removal_refused(&executor, &root, &linked, remove()).await;
        assert!(dot_git.is_dir());

        let module_gitdir = dir.path().join("separate-gitdir");
        fs::rename(&dot_git, &module_gitdir).unwrap();
        fs::write(&dot_git, format!("gitdir: {}\n", module_gitdir.display())).unwrap();
        assert_submodule_removal_refused(&executor, &root, &linked, remove()).await;
        assert!(dot_git.is_file());
        fs::remove_file(dot_git).unwrap();

        let checkout = Checkout::open(&linked).unwrap();
        let private_modules = PathBuf::from(checkout.admin().unwrap()).join("modules");
        let common_modules = PathBuf::from(checkout.common().unwrap()).join("modules");
        drop(checkout);
        fs::create_dir(&private_modules).unwrap();
        assert_submodule_removal_refused(&executor, &root, &linked, remove()).await;
        assert!(private_modules.is_dir());
        fs::remove_dir(&private_modules).unwrap();

        fs::write(&private_modules, "not a modules directory").unwrap();
        fs::create_dir(&common_modules).unwrap();
        fs::create_dir_all(module.join("nested/.git")).unwrap();
        fs::write(linked.join("ignored.txt"), "ignored data").unwrap();
        let Response::Status(status, _) =
            executor.git(&child, Action::Status).await.unwrap().unwrap()
        else {
            panic!("expected status response");
        };
        assert!(status.changed_files.is_empty());
        assert!(
            status
                .ignored_files
                .iter()
                .any(|path| path == "ignored.txt")
        );
        assert!(matches!(
            executor.git(&root, remove()).await.unwrap().unwrap(),
            Response::Done
        ));
        assert!(!linked.exists());
        assert!(!private_modules.exists());
        assert!(common_modules.is_dir());
        assert!(matches!(
            executor.git(&root, Action::List).await.unwrap().unwrap(),
            Response::List(list) if list.is_empty()
        ));
        executor.close().await.unwrap();
    }

    fn repository_with_gitlink(root: &Path, source: &Path) -> (String, String) {
        use std::fs;

        admission::repository(root);
        admission::repository(source);
        let module_head = Checkout::open(source)
            .unwrap()
            .head_id()
            .unwrap()
            .unwrap()
            .to_string();
        fs::write(
            root.join(".gitmodules"),
            "[submodule \"lib\"]\n path = lib\n url = ./lib\n ignore = all\n",
        )
        .unwrap();
        fs::write(root.join(".gitignore"), "/ignored.txt\n").unwrap();
        fixture_git(root, &["add", "--", ".gitmodules", ".gitignore"]);
        fixture_git(
            root,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{module_head},lib"),
            ],
        );
        let base = Checkout::open(root)
            .unwrap()
            .commit("declare submodule", false)
            .unwrap()
            .to_string();
        (base, module_head)
    }

    // Native Git is used only to assemble and verify the test index.
    fn fixture_git(dir: &Path, args: &[&str]) -> String {
        let result = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_DIR")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_WORK_TREE")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap().trim().into()
    }

    async fn assert_submodule_removal_refused(
        executor: &Executor,
        root: &TargetPath,
        linked: &Path,
        remove: Action,
    ) {
        assert!(matches!(
            executor.git(root, remove).await.unwrap(),
            Err(Failure::Unsupported(reason)) if reason == "submodule checkout"
        ));
        assert_eq!(
            std::fs::read_to_string(linked.join("lib/file")).unwrap(),
            "content"
        );
        assert!(matches!(
            executor.git(root, Action::List).await.unwrap().unwrap(),
            Response::List(list) if list.len() == 1 && Path::new(&list[0].path) == linked
        ));
    }

    fn target(executor: &Executor, path: &Path) -> TargetPath {
        executor.path(path.to_str().unwrap()).unwrap()
    }

    /// Renders one path with `/` so assertions read the same on both platforms.
    fn render(path: &Path) -> String {
        path.components()
            .map(|component| component.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/")
    }

    /// Pool directory and leaf of one absolute managed path.
    fn split(path: &Path) -> Option<(String, String)> {
        let (pool, leaf) = split_managed_pool(path)?;
        Some((render(&pool), render(&leaf)))
    }

    fn target_text(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn managed_pools_split_below_any_absolute_prefix() {
        let directory = tempfile::tempdir().unwrap();
        let home = directory.path().join("home");
        // The retired `.anywork/worktrees` spelling under a Studio home.
        let posix_pool = home.join(".anywork/worktrees");
        assert_eq!(
            split(&posix_pool.join("thread-1/repo")),
            Some((render(&posix_pool), "thread-1/repo".into()))
        );
        // A custom Studio home keeps `worktrees` directly below itself.
        let custom_pool = home.join("worktrees");
        assert_eq!(
            split(&custom_pool.join("thread-1/repo")),
            Some((render(&custom_pool), "thread-1/repo".into()))
        );
        // Child worktrees nest one `children/<child-slot>` container below their thread slot.
        assert_eq!(
            split(&custom_pool.join("thread-1/children/child-1/repo")),
            Some((
                render(&custom_pool),
                "thread-1/children/child-1/repo".into()
            ))
        );
        assert!(managed_pool_leaf(Path::new("thread-1/repo")));
        // A repository may be called `children`; only the child container is structural.
        assert!(managed_pool_leaf(Path::new("thread-1/children")));
        assert!(managed_pool_leaf(Path::new(
            "thread-1/children/child-1/repo"
        )));
        assert!(!managed_pool_leaf(Path::new("thread-1")));
        assert!(!managed_pool_leaf(Path::new("thread-1/other/child-1/repo")));
        assert!(!managed_pool_leaf(Path::new("thread-1/children/child-1")));
    }

    #[test]
    fn managed_targets_refuse_traversal_and_reliable_storage() {
        let directory = tempfile::tempdir().unwrap();
        let home = directory.path().join("home");
        let repository = home.join("repo");
        let pool = home.join("worktrees");
        assert_eq!(split(&pool.join("thread-1/../repo")), None);
        assert_eq!(
            split(&home.join("worktrees/../worktrees/thread-1/repo")),
            None
        );
        assert_eq!(split(&Path::new("worktrees").join("thread-1/repo")), None);
        assert_eq!(split(&pool), Some((render(&pool), String::new())));

        std::fs::create_dir_all(pool.join("thread-1")).unwrap();
        assert!(
            checked_target(&repository, &target_text(&pool.join("thread-1/repo"))).is_ok(),
            "a managed root leaf is accepted below its real slot"
        );
        assert!(
            checked_target(&repository, &target_text(&pool.join("thread-1"))).is_err(),
            "a missing leaf shape is rejected"
        );
        assert!(
            checked_target(
                &repository,
                &target_text(&home.join("worktrees/thread-2/repo"))
            )
            .is_err(),
            "a leaf whose slot does not exist is rejected"
        );
        assert!(matches!(
            checked_target(&repository, &target_text(&pool.join("thread-1/../repo"))),
            Err(Error::Invalid("managed worktree target"))
        ));

        // Nothing below Studio reliable storage is ever a worktree target.
        let data = home.join(".anywork/data/worktrees/thread-1");
        std::fs::create_dir_all(&data).unwrap();
        assert!(matches!(
            checked_target(&repository, &target_text(&data.join("repo"))),
            Err(Error::Invalid("managed worktree target"))
        ));

        // The retired in-repository pool stays accepted so an old checkout can be cleaned up.
        let legacy = repository.join(".anywork/worktrees/thread-1/session");
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        assert!(checked_target(&repository, &target_text(&legacy)).is_ok());
        assert!(
            checked_target(
                &repository,
                &target_text(&repository.join(".anywork/worktrees/thread-1"))
            )
            .is_err(),
            "the retired pool requires its own leaf depth"
        );
    }

    fn head(reply: Result<Reply, ExecutionError>) -> Response {
        match reply.unwrap().unwrap() {
            response @ Response::Head(Some(_)) => response,
            other => panic!("expected a head, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn an_unrelated_repository_does_not_wait_for_a_held_boundary() {
        let directory = tempfile::tempdir().unwrap();
        let held = directory.path().join("held");
        let free = directory.path().join("free");
        admission::repository(&held);
        admission::repository(&free);
        let executor = Executor::local().unwrap();
        let boundary =
            admission::admit(admission::boundary(&held), admission::Access::Exclusive).await;

        head(
            tokio::time::timeout(
                Duration::from_secs(10),
                executor.git(&target(&executor, &free), Action::Head),
            )
            .await
            .expect("an unrelated repository waited for a held boundary"),
        );

        let held_target = target(&executor, &held);
        let mut waiting = Box::pin(executor.git(&held_target, Action::Head));
        assert!(admission::is_pending(waiting.as_mut()));
        drop(boundary);
        head(
            tokio::time::timeout(Duration::from_secs(10), waiting)
                .await
                .expect("the held boundary was not released"),
        );
        executor.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_linked_worktree_waits_for_the_boundary_of_its_repository() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("repository");
        let other = directory.path().join("other");
        admission::repository(&root);
        admission::repository(&other);
        let base = Checkout::open(&root)
            .unwrap()
            .head_id()
            .unwrap()
            .unwrap()
            .to_string();
        let linked = root.join(".anywork/worktrees/session/child");
        std::fs::create_dir_all(linked.parent().unwrap()).unwrap();
        Checkout::open(&root)
            .unwrap()
            .create_at("child", &linked, &base)
            .unwrap();

        let executor = Executor::local().unwrap();
        let boundary =
            admission::admit(admission::boundary(&root), admission::Access::Exclusive).await;
        head(
            tokio::time::timeout(
                Duration::from_secs(10),
                executor.git(&target(&executor, &other), Action::Head),
            )
            .await
            .expect("an unrelated repository waited for a held boundary"),
        );
        let linked_target = target(&executor, &linked);
        let mut waiting = Box::pin(executor.git(&linked_target, Action::Head));
        assert!(
            admission::is_pending(waiting.as_mut()),
            "a linked worktree left the boundary of its repository"
        );
        drop(boundary);
        head(
            tokio::time::timeout(Duration::from_secs(10), waiting)
                .await
                .expect("the held boundary was not released"),
        );
        executor.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_replaced_checkout_runs_under_the_boundary_it_now_belongs_to() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("switching");
        let other = directory.path().join("other");
        admission::repository(&path);
        admission::repository(&other);
        let executor = Executor::local().unwrap();
        let target = target(&executor, &path);

        let replaced =
            admission::admit(admission::boundary(&path), admission::Access::Exclusive).await;
        let mut operation = Box::pin(executor.git(&target, Action::Head));
        assert!(admission::is_pending(operation.as_mut()));

        // The checkout becomes a worktree of another repository while the
        // operation still waits for the boundary it was admitted to.
        std::fs::remove_dir_all(&path).unwrap();
        let base = Checkout::open(&other)
            .unwrap()
            .head_id()
            .unwrap()
            .unwrap()
            .to_string();
        Checkout::open(&other)
            .unwrap()
            .create_at("switched", &path, &base)
            .unwrap();
        let current =
            admission::admit(admission::boundary(&path), admission::Access::Exclusive).await;

        drop(replaced);
        assert!(
            tokio::time::timeout(Duration::from_secs(2), operation.as_mut())
                .await
                .is_err(),
            "the operation ran under the boundary of the checkout it replaced"
        );
        drop(current);
        head(
            tokio::time::timeout(Duration::from_secs(10), operation)
                .await
                .expect("the operation never took the boundary of its new checkout"),
        );
        executor.close().await.unwrap();
    }
}
