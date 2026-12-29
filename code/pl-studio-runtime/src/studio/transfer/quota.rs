//! Durable staging reservations. Those who admit, resume, and reap a transaction use the
//! same owner-wide ledger and per-transaction lease. The helper arbitrates actual publication.
use std::{
    fs::File,
    future::Future,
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

const RETAIN_SECONDS: i64 = 24 * 60 * 60;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Target {
    endpoint: WorkspaceEndpoint,
    connection: WorkspaceEndpoint,
    root: String,
}

#[derive(Serialize, Deserialize)]
struct Allocation {
    token: uuid::Uuid,
    target: Target,
    id: Option<String>,
    updated_at: i64,
    published: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Index {
    reservations: Vec<Allocation>,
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
        let path = root.join("quota.json");
        records::verify_regular(&path)?;
        let index = match File::open(path) {
            Ok(file) => serde_json::from_reader(std::io::BufReader::new(file))
                .context("invalid transfer staging quota ledger")?,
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

pub(super) async fn check_target_space(transfer: &BoundTransfer) -> Result<()> {
    let available = available_space(
        transfer.endpoints.destination.domain,
        &transfer.endpoints.destination.executor,
        transfer.endpoints.destination.staging_root.as_str(),
    );
    check_transfer_space(transfer, available).await
}

async fn available_space(domain: Domain, executor: &Executor, root: &str) -> Result<u64> {
    if matches!(domain, Domain::Host) {
        let root = root.to_owned();
        return tokio::task::spawn_blocking(move || fs4::available_space(root))
            .await?
            .context("could not query Host transfer staging space");
    }
    let output = executor
        .command("/usr/bin/python3")
        .args([
            "-I",
            "-S",
            "-c",
            include_str!("directories.py"),
            "available-space",
            root,
        ])
        .output()
        .await?;
    ensure!(
        output.status.success(),
        "could not query Workspace transfer staging space ({:?})",
        output.status
    );
    std::str::from_utf8(&output.stdout)?
        .trim()
        .parse()
        .context("Workspace returned an invalid available-space value")
}

async fn check_transfer_space(
    transfer: &BoundTransfer,
    available: impl Future<Output = Result<u64>>,
) -> Result<()> {
    if transfer.target.state != TransferState::InProgress {
        return Ok(());
    }
    let remaining = transfer
        .target
        .source_version
        .size
        .checked_sub(transfer.target.durable_offset)
        .context("helper durable offset exceeds transfer size")?;
    let available = available.await?;
    ensure!(
        available >= remaining,
        "insufficient transfer staging space: need {remaining} bytes, have {available}"
    );
    Ok(())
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
        let existing = id.and_then(|id| {
            ledger
                .index
                .reservations
                .iter()
                .position(|row| row.target == target && row.id.as_deref() == Some(id))
        });
        let token = if let Some(index) = existing {
            let row = &ledger.index.reservations[index];
            row.token
        } else {
            uuid::Uuid::new_v4()
        };
        let lock = ledger.lease(token)?;
        if let Some(index) = existing {
            ledger.index.reservations[index].updated_at = now;
        } else {
            ledger.index.reservations.push(Allocation {
                token,
                target,
                id: id.map(str::to_owned),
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

    #[cfg(unix)]
    #[tokio::test]
    async fn production_space_check_uses_helper_latest_offset_and_skips_published() -> Result<()> {
        use pl_remote_helper::fs::transfer::{
            Collision, CommitRequest, ReadRange, StatusRequest, TransferBegin, WriteChunk,
        };
        use pl_tool_transfer::{DestinationEndpoint, ResolvedTransfer, SourceEndpoint};
        use sha2::{Digest, Sha256};

        let directory = tempfile::tempdir()?;
        let anchor = directory.path().canonicalize()?;
        let stage =
            directories::prepare_host(&anchor, &anchor.join("stage"), directories::Mode::Private)?;
        let executor = Executor::local()?;
        let source = anchor.join("source");
        let destination = anchor.join("destination");
        let bytes = b"12345678";
        std::fs::write(&source, bytes)?;
        let fs = executor.fs();
        let version = fs
            .read_range(ReadRange {
                path: source.to_str().context("source")?.into(),
                expected_version: None,
                offset: 0,
                length: 0,
            })
            .await?
            .version;
        let stage_text = stage.to_str().context("stage")?.to_owned();
        let destination_text = destination.to_str().context("destination")?.to_owned();
        let begun = fs
            .transfer_begin(TransferBegin {
                staging_root: stage_text.clone(),
                destination: destination_text,
                source_version: version.clone(),
                collision: Collision::CreateNew,
            })
            .await?;
        let endpoints = ResolvedTransfer {
            source: SourceEndpoint {
                domain: Domain::Host,
                executor: executor.clone(),
                path: executor.path(source.to_str().context("source")?)?,
                filename: "source".into(),
            },
            destination: DestinationEndpoint {
                domain: Domain::Host,
                executor: executor.clone(),
                path: Some(executor.path(destination.to_str().context("destination")?)?),
                uploads: executor.path(anchor.to_str().context("anchor")?)?,
                staging_root: executor.path(&stage_text)?,
            },
        };
        let initial = BoundTransfer {
            endpoints: endpoints.clone(),
            target: begun.clone(),
        };
        assert!(
            check_transfer_space(&initial, std::future::ready(Ok(7)))
                .await
                .is_err()
        );
        let mut large = initial.clone();
        large.target.source_version.size = 129 * 1024 * 1024 * 1024;
        check_transfer_space(&large, std::future::ready(Ok(129 * 1024 * 1024 * 1024))).await?;

        let written = fs
            .transfer_write_chunk(
                WriteChunk {
                    locator: begun.locator.clone(),
                    writer_epoch: begun.writer_epoch,
                    expected_offset: 0,
                    length: 4,
                    checkpoint: true,
                },
                &bytes[..4],
            )
            .await?;
        let latest = fs
            .transfer_status(StatusRequest {
                locator: begun.locator.clone(),
                acquire_writer: true,
            })
            .await?;
        assert_eq!(latest.durable_offset, written.durable_offset);
        let latest = BoundTransfer {
            endpoints: endpoints.clone(),
            target: latest,
        };
        assert!(
            check_transfer_space(&initial, std::future::ready(Ok(4)))
                .await
                .is_err()
        );
        check_transfer_space(&latest, std::future::ready(Ok(4))).await?;

        let completed = fs
            .transfer_write_chunk(
                WriteChunk {
                    locator: latest.target.locator.clone(),
                    writer_epoch: latest.target.writer_epoch,
                    expected_offset: latest.target.durable_offset,
                    length: 4,
                    checkpoint: true,
                },
                &bytes[4..],
            )
            .await?;
        let published = fs
            .transfer_commit(CommitRequest {
                locator: begun.locator,
                writer_epoch: completed.writer_epoch,
                total_length: bytes.len() as u64,
                source_sha256: Sha256::digest(bytes).into(),
            })
            .await?;
        assert_eq!(published.state, TransferState::Published);
        assert_eq!(std::fs::read(destination)?, bytes);
        check_transfer_space(
            &BoundTransfer {
                endpoints,
                target: published,
            },
            std::future::ready(Err(anyhow::anyhow!("published result queried disk space"))),
        )
        .await?;
        executor.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn legacy_ledger_over_old_size_limit_and_count_remains_readable_and_savable() -> Result<()>
    {
        let directory = tempfile::tempdir()?;
        let anchor = directory.path().canonicalize()?;
        let ledger_dir = anchor.join("quota");
        directories::prepare_host(&anchor, &ledger_dir, directories::Mode::Private)?;
        let path = ledger_dir.join("quota.json");
        let target = Target {
            endpoint: WorkspaceEndpoint::Local,
            connection: WorkspaceEndpoint::Local,
            root: "/staging".into(),
        };
        let index = Index {
            reservations: (0..129)
                .map(|_| Allocation {
                    token: uuid::Uuid::new_v4(),
                    target: target.clone(),
                    id: Some("0123456789abcdef0123456789abcdef0123456789abcdef".into()),
                    updated_at: 0,
                    published: false,
                })
                .collect(),
        };
        let mut legacy = serde_json::to_value(index)?;
        let object = legacy.as_object_mut().context("legacy ledger object")?;
        object.insert("unregistered".into(), serde_json::json!([]));
        object.insert(
            "legacy_extra".into(),
            serde_json::Value::String("x".repeat(9 * 1024 * 1024)),
        );
        let reservations = object
            .get_mut("reservations")
            .and_then(serde_json::Value::as_array_mut)
            .context("legacy reservations")?;
        for reservation in reservations {
            reservation
                .as_object_mut()
                .context("legacy reservation")?
                .insert(
                    "bytes".into(),
                    serde_json::json!(129_u64 * 1024 * 1024 * 1024),
                );
        }
        std::fs::write(&path, serde_json::to_vec(&legacy)?)?;
        let ledger = Ledger::open(&anchor, ledger_dir.clone(), TaskTracker::new())?;
        assert_eq!(ledger.index.reservations.len(), 129);
        ledger.save().await?;
        drop(ledger);
        let saved = Ledger::open(&anchor, ledger_dir, TaskTracker::new())?;
        assert_eq!(saved.index.reservations.len(), 129);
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
                updated_at: stamp,
                published: publish,
            });
            locators.push(locator);
        }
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
