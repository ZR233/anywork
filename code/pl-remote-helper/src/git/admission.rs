//! Admission per normalized Git common directory. Linked worktrees resolve to
//! the boundary of the repository they belong to, safe reads share it and
//! mutations take it exclusively. An admitted operation keeps its boundary
//! until the blocking work actually ends, even when the caller stops waiting.
use pl_git::Checkout;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, PoisonError},
};
use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    Shared,
    Exclusive,
}

struct Shard {
    lock: Arc<RwLock<()>>,
    /// Waiters and holders registered on this boundary.
    users: usize,
}

static SHARDS: LazyLock<Mutex<HashMap<String, Shard>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn normalized(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

/// The coordination boundary of `path`. A checkout without a resolvable
/// common directory still coordinates on its own normalized location.
pub(crate) fn boundary(path: &Path) -> String {
    if let Ok(common) = Checkout::open(path).and_then(|checkout| checkout.common()) {
        return format!("common:{}", normalized(Path::new(&common)).display());
    }
    format!("path:{}", normalized(path).display())
}

struct Registration {
    key: String,
    lock: Arc<RwLock<()>>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        let mut shards = SHARDS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(shard) = shards.get_mut(&self.key) {
            shard.users -= 1;
            if shard.users == 0 {
                shards.remove(&self.key);
            }
        }
    }
}

enum Lock {
    Shared { _guard: OwnedRwLockReadGuard<()> },
    Exclusive { _guard: OwnedRwLockWriteGuard<()> },
}

/// Fields drop in declaration order: the boundary lock is released before the
/// registration which keeps the shard alive, so a shard is never removed while
/// its lock is still held.
pub(crate) struct Admission {
    _lock: Lock,
    _registration: Registration,
}

/// Registers on `key` and then waits for it. Dropping the returned future
/// before admission releases the registration and never holds the boundary.
pub(crate) async fn admit(key: String, access: Access) -> Admission {
    let registration = {
        let mut shards = SHARDS.lock().unwrap_or_else(PoisonError::into_inner);
        let shard = shards.entry(key.clone()).or_insert_with(|| Shard {
            lock: Arc::new(RwLock::new(())),
            users: 0,
        });
        shard.users += 1;
        Registration {
            key,
            lock: shard.lock.clone(),
        }
    };
    let lock = match access {
        Access::Shared => Lock::Shared {
            _guard: registration.lock.clone().read_owned().await,
        },
        Access::Exclusive => Lock::Exclusive {
            _guard: registration.lock.clone().write_owned().await,
        },
    };
    Admission {
        _lock: lock,
        _registration: registration,
    }
}

/// A repository with one commit, ready for worktree and head assertions.
#[cfg(test)]
pub(crate) fn repository(path: &Path) {
    use pl_git::{Commit, Init, Operation, Paths};
    use std::io::Write;
    std::fs::create_dir_all(path).unwrap();
    Operation::Init(Init {
        initial_branch: Some("main".into()),
    })
    .run(path)
    .unwrap();
    let mut config = std::fs::OpenOptions::new()
        .append(true)
        .open(path.join(".git/config"))
        .unwrap();
    config
        .write_all(b"\n[user]\n name = Test\n email = test@example.org\n")
        .unwrap();
    std::fs::write(path.join("file"), "content").unwrap();
    Operation::Add(Paths {
        pathspec: vec!["file".into()],
    })
    .run(path)
    .unwrap();
    Operation::Commit(Commit {
        message: "base".into(),
        allow_empty: false,
    })
    .run(path)
    .unwrap();
}

/// Whether one poll leaves `future` waiting, without driving it further.
#[cfg(test)]
pub(crate) fn is_pending<F: std::future::Future>(future: std::pin::Pin<&mut F>) -> bool {
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    matches!(future.poll(&mut context), std::task::Poll::Pending)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn users(key: &str) -> usize {
        SHARDS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .map_or(0, |shard| shard.users)
    }

    #[tokio::test]
    async fn unrelated_boundaries_do_not_wait_for_each_other() {
        let first = admit("common:first".into(), Access::Exclusive).await;
        let second = tokio::time::timeout(
            Duration::from_secs(10),
            admit("common:second".into(), Access::Exclusive),
        )
        .await
        .expect("an unrelated repository waited for another boundary");
        drop(second);
        drop(first);
        assert_eq!(users("common:first"), 0);
        assert_eq!(users("common:second"), 0);
    }

    #[tokio::test]
    async fn readers_share_a_boundary_and_exclude_a_mutation() {
        let key = "common:readers".to_owned();
        let first = admit(key.clone(), Access::Shared).await;
        let second = admit(key.clone(), Access::Shared).await;
        let mut mutation = Box::pin(admit(key.clone(), Access::Exclusive));
        assert!(is_pending(mutation.as_mut()));
        drop(first);
        assert!(is_pending(mutation.as_mut()), "one reader still excludes");
        drop(second);
        let mutation = tokio::time::timeout(Duration::from_secs(10), mutation)
            .await
            .expect("the mutation was not admitted after the last reader");
        drop(mutation);
        assert_eq!(users(&key), 0);
    }

    #[tokio::test]
    async fn a_waiter_that_stops_waiting_leaves_no_registration() {
        let key = "common:abandoned".to_owned();
        let held = admit(key.clone(), Access::Exclusive).await;
        let mut waiting = Box::pin(admit(key.clone(), Access::Exclusive));
        assert!(is_pending(waiting.as_mut()));
        assert_eq!(users(&key), 2);
        drop(waiting);
        assert_eq!(users(&key), 1);
        drop(held);
        assert_eq!(users(&key), 0);
    }

    #[tokio::test]
    async fn an_admitted_operation_keeps_its_boundary_after_the_caller_stops_waiting() {
        let key = "common:started".to_owned();
        let admitted = admit(key.clone(), Access::Exclusive).await;
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let operation = std::thread::spawn(move || {
            let _admission = admitted;
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        });
        started_rx.recv().unwrap();
        let mut waiting = Box::pin(admit(key.clone(), Access::Exclusive));
        assert!(is_pending(waiting.as_mut()));
        drop(waiting);
        release_tx.send(()).unwrap();
        operation.join().unwrap();
        let next = tokio::time::timeout(
            Duration::from_secs(10),
            admit(key.clone(), Access::Exclusive),
        )
        .await
        .expect("the boundary was not released when the operation ended");
        drop(next);
        assert_eq!(users(&key), 0);
    }

    #[test]
    fn linked_worktrees_share_the_normalized_common_directory() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("repository");
        repository(&root);
        let base = Checkout::open(&root)
            .unwrap()
            .head_id()
            .unwrap()
            .unwrap()
            .to_string();
        let target = root.join(".anywork/worktrees/session/child");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        Checkout::open(&root)
            .unwrap()
            .create_at("child", &target, &base)
            .unwrap();

        let main = boundary(&root);
        assert!(main.starts_with("common:"), "{main}");
        assert_eq!(
            main,
            boundary(&target),
            "a linked worktree left its boundary"
        );

        let other = directory.path().join("other");
        repository(&other);
        assert_ne!(main, boundary(&other));

        let plain = directory.path().join("plain");
        std::fs::create_dir(&plain).unwrap();
        assert!(boundary(&plain).starts_with("path:"));
    }
}
