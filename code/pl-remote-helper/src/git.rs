//! Target-bound Git calls. Once admitted the blocking task owns its permit
//! until libgit2 returns, even if the HTTP/2 stream is reset.
pub(crate) mod receipts;
use crate::{ExecutionError, Executor, TargetPath, executor::ExecutorBackend};
pub use pl_git::{Failure, Operation};
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    sync::{Arc, LazyLock},
};
use tokio::sync::Semaphore;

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

// A conservative single writer across executor instances (including linked
// worktrees sharing a common directory). Control traffic never takes this gate.
static ADMISSION: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(1)));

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
        let permit = tokio::select! {
            _=self.inner.closing.cancelled()=>return Err(ExecutionError::Cancelled),
            permit=ADMISSION.clone().acquire_owned()=>permit.map_err(|_|ExecutionError::Cancelled)?,
        };
        self.inner
            .tasks
            .spawn_blocking(move || {
                let _permit = permit;
                request
                    .operation
                    .run(Path::new(path.as_str()))
                    .map_err(Failure::from)
            })
            .await
            .map_err(|_| ExecutionError::Disconnected("Git outcome unknown".into()))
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
