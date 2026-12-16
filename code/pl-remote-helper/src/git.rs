//! Target-bound Git calls. Operations coordinate on the normalized common
//! directory of their checkout, and once admitted the blocking task owns that
//! admission until libgit2 returns, even if the HTTP/2 stream is reset.
pub(crate) mod admission;
pub(crate) mod receipts;
use crate::{ExecutionError, Executor, TargetPath, executor::ExecutorBackend};
pub use pl_git::{Failure, Operation};
use serde::{Deserialize, Serialize};
use std::path::Path;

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
    Contains {
        ancestor: String,
        descendant: String,
    },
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
}
#[derive(Debug, Serialize, Deserialize)]
pub enum Response {
    Tool(serde_json::Value),
    Path(String),
    Head(Option<String>),
    Site { head: String, site_id: String },
    Status(pl_git::WorktreeStatus, String),
    List(Vec<pl_git::Registration>),
    Contains(bool),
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

use crate::path_safety::{is_link_or_reparse, remove_dir_all_no_follow, validate_existing_path};
use pl_git::{Checkout, Error};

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

fn checked_target<'a>(root: &Path, target: &'a str) -> Result<&'a Path, Error> {
    let path = Path::new(target);
    let relative = path
        .strip_prefix(root.join(".anywork/worktrees"))
        .map_err(|_| Error::Changed)?;
    if relative.components().count() != 2
        || !relative
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return Err(Error::Invalid("managed worktree target"));
    }
    validate_existing_path(root, path.parent().ok_or(Error::Changed)?)
        .map_err(|_| Error::Changed)?;
    Ok(path)
}

fn check_nested(root: &Path) -> Result<(), Error> {
    let mut dirs = vec![root.to_owned()];
    while let Some(dir) = dirs.pop() {
        for item in std::fs::read_dir(&dir)? {
            let path = item?.path();
            let metadata = path.symlink_metadata()?;
            if path
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case(".git"))
            {
                if dir != root || !metadata.is_file() || is_link_or_reparse(&metadata) {
                    return Err(Error::Unsupported("nested or redirected Git metadata"));
                }
            } else if metadata.is_dir() && !is_link_or_reparse(&metadata) {
                if path.join("HEAD").try_exists()? && path.join("objects").try_exists()? {
                    return Err(Error::Unsupported("nested bare repository"));
                }
                dirs.push(path);
            }
        }
    }
    Ok(())
}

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
            | Self::Contains { .. } => Access::Shared,
            Self::Tool(
                Operation::Init(_)
                | Operation::Add(_)
                | Operation::Reset(_)
                | Operation::Commit(_)
                | Operation::Merge(_),
            )
            | Self::Create { .. }
            | Self::Remove { .. } => Access::Exclusive,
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
                    .ok_or(Error::Changed)?
                    .to_string();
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
            Self::Contains {
                ancestor,
                descendant,
            } => Checkout::open(root)?
                .contains(&ancestor, &descendant)
                .map(Response::Contains),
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
                let path = checked_target(root, &target)?;
                let repo = Checkout::open(root)?;
                if !path.try_exists()? && force && expected_head.is_none() {
                    repo.prune_absent_target(path)
                        .map_err(|e| Error::Partial(Box::new(e)))?;
                    return Ok(Response::Done);
                }
                validate_existing_path(root, path).map_err(|_| Error::Changed)?;
                check_nested(path)?;
                let name = repo.removal_registration(path, force, expected_head.as_deref())?;
                if expected_site.as_deref() != Some(site_identity(path)?.as_str()) {
                    return Err(Error::Changed);
                }
                remove_dir_all_no_follow(root, path)
                    .map_err(|_| Error::Partial(Box::new(Error::Changed)))?;
                repo.prune_missing(&name, path)
                    .map_err(|e| Error::Partial(Box::new(e)))?;
                Ok(Response::Done)
            }
        }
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
            Action::Contains {
                ancestor: "a".into(),
                descendant: "b".into(),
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
        ];
        for action in shared {
            assert_eq!(action.access(), Access::Shared, "{action:?}");
        }
        for action in exclusive {
            assert_eq!(action.access(), Access::Exclusive, "{action:?}");
        }
    }

    fn target(executor: &Executor, path: &Path) -> TargetPath {
        executor.path(path.to_str().unwrap()).unwrap()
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
