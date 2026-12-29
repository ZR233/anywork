//! Durable staging reservations. Those who admit, resume, and reap a transaction use the
//! same owner-wide ledger and per-transaction lease. The helper arbitrates actual publication.
use std::{
    collections::BTreeMap,
    fs::File,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, ensure};
use pl_remote_helper::{
    Executor,
    fs::transfer::{AbortRequest, StatusRequest, TransferLocator, TransferState},
};
use pl_tool_transfer::{BoundTransfer, Domain};
use serde::{Deserialize, Serialize};
use tokio_util::task::TaskTracker;

use super::{Port, WorkspaceEndpoint, directories, records};

const GIB: u64 = 1024 * 1024 * 1024;
const MAX_ENDPOINT: u64 = 64 * GIB;
const MAX_GLOBAL: u64 = 128 * GIB;
const MAX_ENDPOINT_TRANSACTIONS: usize = 32;
const MAX_GLOBAL_TRANSACTIONS: usize = 128;
const RETAIN_SECONDS: i64 = 24 * 60 * 60;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Target {
    // Count reconnects against the same stable endpoint, including inactive resumable data.
    endpoint: WorkspaceEndpoint,
    connection: WorkspaceEndpoint,
    root: String,
}

#[derive(Serialize, Deserialize)]
struct Allocation {
    token: uuid::Uuid,
    target: Target,
    id: Option<String>,
    bytes: u64,
    updated_at: i64,
    published: bool,
}

#[derive(Serialize, Deserialize)]
struct Inventory {
    target: Target,
    bytes: u64,
    count: usize,
}

#[derive(Default, Serialize, Deserialize)]
struct Index {
    reservations: Vec<Allocation>,
    unregistered: Vec<Inventory>,
}

impl Index {
    fn admit(&self, target: &Target, bytes: u64, add: usize) -> Result<()> {
        let mut global_bytes = 0u64;
        let mut endpoint_bytes = 0u64;
        let mut global_count = 0usize;
        let mut endpoint_count = 0usize;
        for (root, bytes, count) in self
            .reservations
            .iter()
            // Retained publication proofs consume disk, not staging slots.
            .map(|a| (&a.target, a.bytes, usize::from(!a.published)))
            .chain(
                self.unregistered
                    .iter()
                    .map(|i| (&i.target, i.bytes, i.count)),
            )
        {
            global_bytes = global_bytes.saturating_add(bytes);
            global_count = global_count.saturating_add(count);
            if root.connection == target.connection {
                endpoint_bytes = endpoint_bytes.saturating_add(bytes);
                endpoint_count = endpoint_count.saturating_add(count);
            }
        }
        ensure!(
            endpoint_count.saturating_add(add) <= MAX_ENDPOINT_TRANSACTIONS
                && global_count.saturating_add(add) <= MAX_GLOBAL_TRANSACTIONS,
            "transfer staging transaction limit reached"
        );
        ensure!(
            endpoint_bytes.saturating_add(bytes) <= MAX_ENDPOINT
                && global_bytes.saturating_add(bytes) <= MAX_GLOBAL,
            "transfer staging disk quota exceeded"
        );
        Ok(())
    }

    fn observe(&mut self, target: &Target, mut observed: BTreeMap<String, u64>) {
        for allocation in &mut self.reservations {
            if allocation.target == *target
                && let Some(id) = &allocation.id
                && let Some(bytes) = observed.remove(id)
            {
                allocation.bytes = allocation.bytes.max(bytes);
            }
        }
        self.unregistered.retain(|saved| saved.target != *target);
        if !observed.is_empty() {
            self.unregistered.push(Inventory {
                target: target.clone(),
                bytes: observed
                    .values()
                    .fold(0u64, |sum, bytes| sum.saturating_add(*bytes)),
                count: observed.len(),
            });
        }
    }
}

struct Ledger {
    root: PathBuf,
    lock: Arc<File>,
    index: Index,
    storage: TaskTracker,
}

impl Ledger {
    fn open(anchor: &Path, root: PathBuf, storage: TaskTracker) -> Result<Self> {
        directories::prepare_host(anchor, &root, directories::Mode::Private)?;
        let lock = records::open_lock(&root.join("quota.lock"))?;
        lock.lock()?;
        let index = match records::read_bounded(&root.join("quota.json"), 8 * 1024 * 1024) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).context("invalid transfer staging quota ledger")?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Index::default(),
            Err(error) => return Err(error.into()),
        };
        Ok(Self {
            root,
            lock: Arc::new(lock),
            index,
            storage,
        })
    }

    async fn save(&self) -> Result<()> {
        let bytes = serde_json::to_vec(&self.index)?;
        ensure!(
            bytes.len() <= 8 * 1024 * 1024,
            "transfer staging quota ledger is full"
        );
        let path = self.root.join("quota.json");
        let lock = self.lock.clone();
        self.storage
            .spawn_blocking(move || {
                let _lock = lock;
                pl_tool::workspace::write_file_atomically_in_existing_directory(&path, &bytes)
                    .map_err(anyhow::Error::from)
            })
            .await?
    }

    fn lease(&self, token: uuid::Uuid) -> Result<File> {
        let lease = records::open_lock(&self.root.join(format!("{token}.lease")))?;
        lease
            .try_lock()
            .context("transfer staging allocation is already active")?;
        Ok(lease)
    }

    async fn reap(
        &mut self,
        endpoint: &WorkspaceEndpoint,
        executor: &Executor,
        now: i64,
        resuming: Option<(&Target, &str)>,
    ) -> Result<()> {
        let mut removed = Vec::new();
        for row in &self.index.reservations {
            // A start without an ID cannot resume. Once its lease is free,
            // reclaim the reservation without touching any helper files.
            if row.id.is_some()
                && (row.target.endpoint != *endpoint
                    || !expired(row.updated_at, now)
                    || resuming.is_some_and(|(target, id)| {
                        row.target == *target && row.id.as_deref() == Some(id)
                    }))
            {
                continue;
            }
            let Ok(_lease) = self.lease(row.token) else {
                continue;
            };
            match reap_allocation(executor, row).await {
                Ok(()) => removed.push(row.token),
                Err(error) => tracing::warn!(%error, "expired transfer staging was retained"),
            }
        }
        if !removed.is_empty() {
            self.index
                .reservations
                .retain(|row| !removed.contains(&row.token));
            self.save().await?;
        }
        Ok(())
    }
}

fn expired(updated: i64, now: i64) -> bool {
    now.saturating_sub(updated) >= RETAIN_SECONDS
}

async fn reap_allocation(executor: &Executor, row: &Allocation) -> Result<()> {
    let Some(id) = &row.id else { return Ok(()) };
    let fs = executor.fs();
    let root = executor.path(&row.target.root)?;
    let transaction = executor.join_path(&root, id)?;
    let part = executor.join_path(&transaction, "data.part")?;
    let proof = executor.join_path(&transaction, "proof")?;
    let has_part = fs.symlink_metadata(&part).await?.is_some();
    let has_proof = fs.symlink_metadata(&proof).await?.is_some();
    if !has_part && !has_proof {
        return Ok(());
    }
    let locator = TransferLocator {
        staging_root: row.target.root.clone(),
        transfer_id: id.clone(),
    };
    // The helper validates the original target evidence and synchronizes the real writer.
    if !row.published || has_part {
        let status = fs
            .transfer_status(StatusRequest {
                locator: locator.clone(),
                acquire_writer: false,
            })
            .await?;
        if status.state != TransferState::Published {
            let receipt = fs
                .transfer_abort(AbortRequest {
                    locator,
                    writer_epoch: status.writer_epoch,
                })
                .await?;
            if receipt.state == TransferState::Aborted {
                return Ok(());
            }
            ensure!(
                receipt.state == TransferState::Published,
                "unknown expired transfer state"
            );
        }
    }
    directories::remove_published_proof(executor, &transaction).await
}

async fn inventory(executor: &Executor, root: &str) -> Result<BTreeMap<String, u64>> {
    let fs = executor.fs();
    let root = executor.path(root)?;
    let mut entries = fs.read_dir(&root).await?;
    let mut observed = BTreeMap::new();
    while let Some(entry) = entries.next().await? {
        if !entry.is_dir || entry.is_symlink || !records::valid_transfer_id(&entry.name) {
            continue;
        }
        let path = executor.join_path(&root, &entry.name)?;
        let mut bytes = 0u64;
        let mut occupied = false;
        for leaf in ["data.part", "proof"] {
            if let Some(metadata) = fs
                .symlink_metadata(&executor.join_path(&path, leaf)?)
                .await?
            {
                ensure!(
                    metadata.is_file && !metadata.is_symlink,
                    "invalid transfer staging entry"
                );
                bytes = bytes.saturating_add(metadata.len);
                occupied = true;
            }
        }
        // Aborted receipts and already-collected published receipts need no disk quota.
        if occupied {
            observed.insert(entry.name, bytes);
        }
        ensure!(
            observed.len() <= MAX_GLOBAL_TRANSACTIONS * 8,
            "too many existing transfer staging entries"
        );
    }
    Ok(observed)
}

pub(super) struct Lease {
    token: uuid::Uuid,
    _lock: File,
}

impl Port {
    async fn quota_ledger(&self) -> Result<Ledger> {
        let paths = self.binding.store.product().paths();
        let anchor = paths.home().to_owned();
        let root = paths.data_dir().join("transfer-quota");
        let storage = self.storage.clone();
        self.storage
            .spawn_blocking(move || Ledger::open(&anchor, root, storage))
            .await?
    }

    pub(super) async fn admit_staging(&self, transfer: &BoundTransfer) -> Result<Lease> {
        let destination = &transfer.endpoints.destination;
        let target = Target {
            endpoint: match destination.domain {
                Domain::Host => WorkspaceEndpoint::Local,
                Domain::Workspace => self.binding.identity.endpoint.clone(),
            },
            connection: self.binding.identity.endpoint.clone(),
            root: destination.staging_root.as_str().into(),
        };
        let id = &transfer.target.locator.transfer_id;
        let id = (!id.is_empty()).then_some(id.as_str());
        let mut ledger = self.quota_ledger().await?;
        let now = crate::studio::unix_seconds();
        ledger
            .reap(
                &target.endpoint,
                &destination.executor,
                now,
                id.map(|id| (&target, id)),
            )
            .await?;
        let mut actual = inventory(&destination.executor, &target.root).await?;
        let existing = id.and_then(|id| {
            ledger
                .index
                .reservations
                .iter()
                .position(|row| row.target == target && row.id.as_deref() == Some(id))
        });
        let bytes = transfer.target.source_version.size;
        let (token, bytes, add) = if let Some(index) = existing {
            let row = &ledger.index.reservations[index];
            (row.token, 0, 0)
        } else {
            let bytes = id.and_then(|id| actual.remove(id)).unwrap_or(0).max(bytes);
            (uuid::Uuid::new_v4(), bytes, 1)
        };
        ledger.index.observe(&target, actual);
        let admission = ledger.index.admit(&target, bytes, add);
        // Persist known disk occupancy even when it stopped admission.
        ledger.save().await?;
        admission?;
        let lock = ledger.lease(token)?;
        if let Some(index) = existing {
            ledger.index.reservations[index].updated_at = now;
        } else {
            ledger.index.reservations.push(Allocation {
                token,
                target,
                id: id.map(str::to_owned),
                bytes,
                updated_at: now,
                published: transfer.target.state == TransferState::Published,
            });
        }
        ledger.save().await?;
        Ok(Lease { token, _lock: lock })
    }

    pub(super) async fn update_staging(
        &self,
        token: uuid::Uuid,
        id: Option<&str>,
        published: bool,
        aborted: bool,
    ) -> Result<()> {
        let mut ledger = self.quota_ledger().await?;
        let row = ledger
            .index
            .reservations
            .iter_mut()
            .find(|row| row.token == token)
            .context("transfer staging reservation is unavailable")?;
        if let Some(id) = id {
            ensure!(
                row.id.as_deref().is_none_or(|previous| previous == id)
                    && records::valid_transfer_id(id),
                "transfer staging identity changed"
            );
            row.id = Some(id.into());
        }
        row.updated_at = crate::studio::unix_seconds();
        row.published |= published;
        if aborted {
            ledger.index.reservations.retain(|row| row.token != token);
        }
        ledger.save().await
    }
}

impl Lease {
    pub(super) fn token(&self) -> uuid::Uuid {
        self.token
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_publications_reserve_disk_but_not_transfer_slots() -> Result<()> {
        let target = Target {
            endpoint: WorkspaceEndpoint::Local,
            connection: WorkspaceEndpoint::Local,
            root: "/staging".into(),
        };
        let mut index = Index::default();
        for n in 0..MAX_GLOBAL_TRANSACTIONS {
            index.reservations.push(Allocation {
                token: uuid::Uuid::new_v4(),
                target: target.clone(),
                id: Some(n.to_string()),
                bytes: 1,
                updated_at: 0,
                published: true,
            });
        }
        // A new Studio process must also accept existing quota ledgers.
        let mut saved: Index = serde_json::from_slice(&serde_json::to_vec(&index)?)?;
        saved.admit(&target, 12 * 1024 * 1024, 1)?;
        assert!(saved.admit(&target, MAX_ENDPOINT, 1).is_err());
        for row in &mut saved.reservations[..MAX_ENDPOINT_TRANSACTIONS] {
            row.published = false;
        }
        assert!(saved.admit(&target, 1, 1).is_err());
        saved.admit(&target, 0, 0)?;
        Ok(())
    }

    #[tokio::test]
    async fn failed_starts_release_only_unbound_idle_reservations() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let anchor = directory.path().canonicalize()?;
        let mut ledger = Ledger::open(&anchor, anchor.join("quota"), TaskTracker::new())?;
        let executor = Executor::local()?;
        for id in [None, None, Some("resumable".into())] {
            ledger.index.reservations.push(Allocation {
                token: uuid::Uuid::new_v4(),
                target: Target {
                    endpoint: WorkspaceEndpoint::Local,
                    connection: WorkspaceEndpoint::Local,
                    root: "/staging".into(),
                },
                id,
                bytes: 42,
                updated_at: 0,
                published: false,
            });
        }
        let live = ledger.index.reservations[0].token;
        let _lease = ledger.lease(live)?;
        ledger
            .reap(&WorkspaceEndpoint::Local, &executor, 1, None)
            .await?;
        assert_eq!(ledger.index.reservations.len(), 2);
        assert_eq!(ledger.index.reservations[0].token, live);
        assert_eq!(
            ledger.index.reservations[1].id.as_deref(),
            Some("resumable")
        );
        executor.close().await?;
        Ok(())
    }

    #[test]
    fn staging_quota_counts_existing_bytes_reservations_and_each_stable_endpoint() {
        let local = Target {
            endpoint: WorkspaceEndpoint::Local,
            connection: WorkspaceEndpoint::Local,
            root: "/staging/one".into(),
        };
        let peer = WorkspaceEndpoint::Ssh {
            host: "peer".into(),
            port: 22,
            username: "me".into(),
        };
        let remote = Target {
            endpoint: peer.clone(),
            connection: peer,
            root: "/staging/two".into(),
        };
        let mut index = Index::default();
        index.observe(&local, BTreeMap::from([("previous".into(), MAX_ENDPOINT)]));
        assert!(index.admit(&local, 1, 1).is_err());
        assert!(index.admit(&remote, MAX_ENDPOINT, 1).is_ok());
        index.reservations.push(Allocation {
            token: uuid::Uuid::nil(),
            target: remote.clone(),
            id: None,
            bytes: MAX_ENDPOINT,
            updated_at: 0,
            published: false,
        });
        assert!(index.admit(&remote, 1, 1).is_err());
        index.observe(&local, BTreeMap::new());
        assert!(index.admit(&local, MAX_ENDPOINT, 1).is_ok());
        index.unregistered.push(Inventory {
            target: local.clone(),
            bytes: 0,
            count: MAX_ENDPOINT_TRANSACTIONS,
        });
        assert!(index.admit(&local, 0, 1).is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn expiry_aborts_interrupted_parts_and_reaps_only_confirmed_old_proofs() -> Result<()> {
        use pl_remote_helper::fs::transfer::{
            Collision, CommitRequest, ReadRange, TransferBegin, WriteChunk,
        };
        use sha2::{Digest, Sha256};
        let directory = tempfile::tempdir()?;
        let anchor = directory.path().canonicalize()?;
        let stage =
            directories::prepare_host(&anchor, &anchor.join("stage"), directories::Mode::Private)?;
        let quota_dir = anchor.join("quota");
        let mut ledger = Ledger::open(&anchor, quota_dir, TaskTracker::new())?;
        let executor = Executor::local()?;
        let fs = executor.fs();
        let source = anchor.join("source");
        let bytes = b"preserve published bytes";
        std::fs::write(&source, bytes)?;
        let version = fs
            .read_range(ReadRange {
                path: source.to_str().context("source")?.into(),
                expected_version: None,
                offset: 0,
                length: 0,
            })
            .await?
            .version;
        let root = stage.to_str().context("staging root")?;
        let target = Target {
            endpoint: WorkspaceEndpoint::Local,
            connection: WorkspaceEndpoint::Local,
            root: root.into(),
        };
        let mut locators = Vec::new();
        for (name, publish, stamp) in [
            ("interrupted", false, 0),
            ("old-publication", true, 0),
            ("fresh-publication", true, RETAIN_SECONDS),
        ] {
            let status = fs
                .transfer_begin(TransferBegin {
                    staging_root: root.into(),
                    destination: anchor.join(name).to_str().context("target")?.into(),
                    source_version: version.clone(),
                    collision: Collision::CreateNew,
                })
                .await?;
            let locator = status.locator;
            let status = fs
                .transfer_write_chunk(
                    WriteChunk {
                        locator: locator.clone(),
                        writer_epoch: status.writer_epoch,
                        expected_offset: 0,
                        length: bytes.len() as u64,
                        checkpoint: true,
                    },
                    bytes.as_slice(),
                )
                .await?;
            if publish {
                let published = fs
                    .transfer_commit(CommitRequest {
                        locator: locator.clone(),
                        writer_epoch: status.writer_epoch,
                        total_length: bytes.len() as u64,
                        source_sha256: Sha256::digest(bytes).into(),
                    })
                    .await?;
                assert_eq!(published.state, TransferState::Published);
            }
            ledger.index.reservations.push(Allocation {
                token: uuid::Uuid::new_v4(),
                target: target.clone(),
                id: Some(locator.transfer_id.clone()),
                bytes: version.size,
                updated_at: stamp,
                published: publish,
            });
            locators.push(locator);
        }
        let observed = inventory(&executor, root).await?;
        assert_eq!(observed.len(), 3);
        assert_eq!(observed.values().sum::<u64>(), 3 * version.size);
        // Even an old transaction with a live original lease is left alone.
        let held = ledger.lease(ledger.index.reservations[0].token)?;
        ledger
            .reap(&WorkspaceEndpoint::Local, &executor, RETAIN_SECONDS, None)
            .await?;
        assert!(
            stage
                .join(&locators[0].transfer_id)
                .join("data.part")
                .is_file()
        );
        assert!(!stage.join(&locators[1].transfer_id).join("proof").exists());
        assert!(stage.join(&locators[2].transfer_id).join("proof").is_file());
        assert_eq!(std::fs::read(anchor.join("old-publication"))?, bytes);
        drop(held);
        ledger
            .reap(&WorkspaceEndpoint::Local, &executor, RETAIN_SECONDS, None)
            .await?;
        let interrupted = fs
            .transfer_status(StatusRequest {
                locator: locators[0].clone(),
                acquire_writer: false,
            })
            .await?;
        assert_eq!(interrupted.state, TransferState::Aborted);
        assert!(
            !stage
                .join(&locators[0].transfer_id)
                .join("data.part")
                .exists()
        );
        assert!(!anchor.join("interrupted").exists());
        assert_eq!(ledger.index.reservations.len(), 1);
        executor.close().await?;
        Ok(())
    }
}
