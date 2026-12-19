//! Shared owner of the three revisioned Studio TOML documents.
//!
//! Each document has one in-process owner ([`RevisionedTomlStore`]): the
//! canonical path plus an RCU-published immutable `Arc<D>` snapshot via
//! [`tokio::sync::watch::Sender`]. Readers take a lock-free `Arc<D>` snapshot
//! without ever blocking on disk fsync; writers serialize through an async
//! `write_lock`, mutate a private clone, bump `revision`, persist atomically in
//! `spawn_blocking`, and publish via `send_replace` only after durable write.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use serde::Serialize;
use tokio::sync::{Mutex as AsyncMutex, watch};
use version_migrate::Versioned;

use pl_studio_config::toml_schema::LoadedDocument;

pub async fn write_file_atomically_async(path: PathBuf, contents: String) -> Result<()> {
    tokio::task::spawn_blocking(move || {
        pl_tool::workspace::write_file_atomically(&path, contents.as_bytes())
    })
    .await??;
    Ok(())
}

/// A document persisted through the blocking write boundary, so it must be
/// owned and sendable across it.
pub trait RevisionedDocument: Clone + Serialize + Versioned + Send + Sync + 'static {
    const KIND: &'static str;
    const VERSION_KEY: &'static str;

    fn revision_mut(&mut self) -> &mut u64;
}

fn encode<D: RevisionedDocument>(document: &D) -> Result<String> {
    // `Versioned` also declares `VERSION_KEY` (library default "version"); the
    // Studio documents name the project-level schema key explicitly.
    pl_studio_config::toml_schema::encode(document, <D as RevisionedDocument>::VERSION_KEY)
        .with_context(|| format!("failed to serialize {}", D::KIND))
}

/// Reads the document at `path` through `load` when the file exists. A missing
/// file is a fresh installation and yields `fresh` instead of an error; every
/// other read failure propagates before any document is published.
pub async fn load_document<D, Load, Fut>(
    path: PathBuf,
    fresh: impl FnOnce() -> D,
    load: Load,
) -> Result<D>
where
    Load: FnOnce(PathBuf, String) -> Fut,
    Fut: Future<Output = Result<D>>,
{
    let content = match tokio::fs::read_to_string(&path).await {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(fresh()),
        Err(error) => return Err(error.into()),
    };
    load(path, content).await
}

/// Returns the loaded document, persisting the upgraded bytes exactly once when
/// the typed chain migrated an older source. Re-opening it is then a pure read.
pub async fn persist_migrated<D: RevisionedDocument>(
    path: &Path,
    loaded: LoadedDocument<D>,
) -> Result<D> {
    if loaded.migrated {
        write_file_atomically_async(path.to_path_buf(), encode(&loaded.document)?).await?;
    }
    Ok(loaded.document)
}

/// One revisioned TOML document: the canonical file plus an RCU-published immutable snapshot.
#[derive(Clone)]
pub struct RevisionedTomlStore<D> {
    path: PathBuf,
    published: Arc<watch::Sender<Arc<D>>>,
    write_lock: Arc<AsyncMutex<()>>,
}

impl<D> RevisionedTomlStore<D> {
    pub fn new(path: PathBuf, document: D) -> Self {
        let (published, _rx) = watch::channel(Arc::new(document));
        Self {
            path,
            published: Arc::new(published),
            write_lock: Arc::new(AsyncMutex::new(())),
        }
    }

    /// Returns a cloned `Arc<D>` of the latest published document; never blocks on disk I/O.
    pub fn snapshot(&self) -> Arc<D> {
        Arc::clone(&*self.published.borrow())
    }

    /// Synchronous read access to the published cache; never touches the file or blocks on fsync.
    pub fn lock(&self) -> Arc<D> {
        self.snapshot()
    }

    #[cfg(feature = "test-support")]
    pub fn test_with_write_locked(&self, barrier: impl FnOnce()) {
        let _guard = self.write_lock.blocking_lock();
        barrier();
    }
}

impl<D: RevisionedDocument> RevisionedTomlStore<D> {
    /// Writes the current cache to the canonical file; an existing file is never
    /// overwritten. Only a fresh installation uses it, so that a later loss of
    /// the file is detected instead of silently recreating an empty document.
    pub async fn persist_if_absent(&self) -> Result<()> {
        let _writer = self.write_lock.lock().await;
        let snapshot = self.snapshot();
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            if path.exists() {
                return Ok(());
            }
            let contents = encode(&*snapshot)?;
            pl_tool::workspace::write_file_atomically(&path, contents.as_bytes())
                .map_err(Into::into)
        })
        .await?
    }

    /// Applies `change` to a candidate clone under `write_lock`. `Ok(false)` is an idempotent
    /// no-op. The candidate is persisted before it atomically replaces the published RCU snapshot,
    /// so readers never block on fsync and failed writes keep the previous revision.
    pub async fn mutate(
        &self,
        change: impl FnOnce(&mut D) -> Result<bool> + Send + 'static,
    ) -> Result<()> {
        let _writer = self.write_lock.lock().await;
        let current = self.snapshot();
        let path = self.path.clone();
        let updated = tokio::task::spawn_blocking(move || -> Result<Option<D>> {
            let mut candidate = (*current).clone();
            if !change(&mut candidate)? {
                return Ok(None);
            }
            let revision = candidate.revision_mut();
            *revision = revision.saturating_add(1);
            let contents = encode(&candidate)?;
            pl_tool::workspace::write_file_atomically(&path, contents.as_bytes())?;
            Ok(Some(candidate))
        })
        .await??;
        if let Some(candidate) = updated {
            self.published.send_replace(Arc::new(candidate));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
    struct TestDoc {
        revision: u64,
        value: String,
    }

    impl Versioned for TestDoc {
        const VERSION: &'static str = "1.0.0";
    }

    impl RevisionedDocument for TestDoc {
        const KIND: &'static str = "test";
        const VERSION_KEY: &'static str = "schemaVersion";

        fn revision_mut(&mut self) -> &mut u64 {
            &mut self.revision
        }
    }

    #[tokio::test]
    async fn snapshot_reads_never_block_while_writer_is_persisting() {
        let dir = tempfile::tempdir().unwrap();
        let store = RevisionedTomlStore::new(
            dir.path().join("doc.toml"),
            TestDoc {
                revision: 1,
                value: "before".into(),
            },
        );
        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let writer = {
            let store = store.clone();
            let entered = Arc::clone(&entered);
            let release = Arc::clone(&release);
            tokio::spawn(async move {
                store
                    .mutate(move |doc| {
                        entered.wait();
                        release.wait();
                        doc.value = "after".into();
                        Ok(true)
                    })
                    .await
                    .unwrap();
            })
        };

        tokio::task::spawn_blocking({
            let entered = Arc::clone(&entered);
            move || entered.wait()
        })
        .await
        .unwrap();

        let snap = store.snapshot();
        assert_eq!(snap.revision, 1);
        assert_eq!(snap.value, "before");

        tokio::task::spawn_blocking(move || release.wait())
            .await
            .unwrap();
        writer.await.unwrap();

        let snap = store.snapshot();
        assert_eq!(snap.revision, 2);
        assert_eq!(snap.value, "after");
    }
}
