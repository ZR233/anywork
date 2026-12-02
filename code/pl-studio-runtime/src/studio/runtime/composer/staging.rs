use std::{
    collections::{HashMap, hash_map::Entry},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use tempfile::TempPath;
use tokio::io::AsyncWriteExt;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{ComposerAttachmentSource, StagedAttachmentRef, StudioError, StudioRuntime};

const TTL: Duration = Duration::from_secs(15 * 60);
const MAX_STAGED_OPERATIONS: usize = 64;
const MAX_STAGED_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const UPLOAD_PREFIX: &str = "upload-";
pub const MAX_COMPOSER_ATTACHMENTS: usize = 256;

#[derive(Clone, Default)]
pub(in crate::studio::runtime) struct AttachmentStaging {
    operations: Arc<Mutex<HashMap<String, Stage>>>,
    publications: TaskTracker,
}

#[derive(Default)]
struct Stage {
    lease: Option<Arc<()>>,
    submitting: bool,
    cancellation: CancellationToken,
    acp_admission: Option<pl_acp::session::UserPromptAdmission>,
    slots: HashMap<usize, Slot>,
    bytes: u64,
}

impl Stage {
    fn is_active(&self) -> bool {
        self.lease.is_some()
    }

    fn cancel(&self) -> bool {
        if let Some(admission) = &self.acp_admission {
            return admission.cancel();
        }
        self.cancellation.cancel();
        true
    }
}

enum Slot {
    Receiving(u64),
    Ready(StagedFile),
}

pub(in crate::studio::runtime) struct StagedFile {
    pub(in crate::studio::runtime) filename: String,
    pub(in crate::studio::runtime) path: Arc<TempPath>,
    token: String,
}

pub(in crate::studio::runtime) struct Operation {
    staging: AttachmentStaging,
    id: String,
    lease: Arc<()>,
    pub(in crate::studio::runtime) cancellation: CancellationToken,
}

impl Operation {
    fn owns(&self, stage: &Stage) -> bool {
        stage
            .lease
            .as_ref()
            .is_some_and(|lease| Arc::ptr_eq(lease, &self.lease))
    }

    pub(in crate::studio::runtime) fn start(
        &self,
        inputs: &[ComposerAttachmentSource],
    ) -> Result<()> {
        let mut stages = self.staging.operations.lock().unwrap();
        ensure!(
            !self.cancellation.is_cancelled(),
            any_agent::thread::ThreadError::Cancelled
        );
        let stage = stages
            .get_mut(&self.id)
            .filter(|stage| self.owns(stage))
            .context("ACP Composer reservation is no longer active")?;
        validate_sources(Some(stage), inputs)?;
        stage.submitting = true;
        Ok(())
    }

    pub(in crate::studio::runtime) fn source(
        &self,
        slot: usize,
        token: &str,
    ) -> Result<(String, Arc<TempPath>)> {
        let stages = self.staging.operations.lock().unwrap();
        let file = stages
            .get(&self.id)
            .filter(|stage| self.owns(stage) && !stage.cancellation.is_cancelled())
            .and_then(|stage| stage.slots.get(&slot))
            .and_then(|slot| match slot {
                Slot::Ready(file) if file.token == token => Some(file),
                _ => None,
            })
            .context(StudioError::invalid_argument(
                "附件引用无效、已过期或不属于该操作槽位。",
            ))?;
        Ok((file.filename.clone(), file.path.clone()))
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        self.cancellation.cancel();
        let mut stages = self.staging.operations.lock().unwrap();
        let removed = if stages.get(&self.id).is_some_and(|stage| self.owns(stage)) {
            stages.remove(&self.id)
        } else {
            None
        };
        drop(stages);
        drop(removed);
    }
}

impl AttachmentStaging {
    pub(in crate::studio::runtime) fn begin(
        &self,
        id: &str,
        inputs: &[ComposerAttachmentSource],
    ) -> Result<Operation> {
        self.begin_operation(id, Some(inputs), |_| ())
            .map(|(operation, ())| operation)
    }

    pub(in crate::studio::runtime) fn begin_acp(
        &self,
        id: &str,
        inputs: Option<&[ComposerAttachmentSource]>,
    ) -> Result<(Operation, pl_acp::session::UserPromptAdmission)> {
        self.begin_operation(id, inputs, |stage| {
            let admission = pl_acp::session::UserPromptAdmission::new(stage.cancellation.clone());
            stage.acp_admission = Some(admission.clone());
            admission
        })
    }

    fn begin_operation<T>(
        &self,
        id: &str,
        inputs: Option<&[ComposerAttachmentSource]>,
        attach: impl FnOnce(&mut Stage) -> T,
    ) -> Result<(Operation, T)> {
        validate_operation_id(id)?;
        let mut stages = self.operations.lock().unwrap();
        ensure!(!self.publications.is_closed(), "Studio is shutting down");
        let candidate = stages.get(id);
        ensure!(
            candidate.is_some() || stages.len() < MAX_STAGED_OPERATIONS,
            StudioError::invalid_argument("暂存操作已达到上限。")
        );
        if let Some(inputs) = inputs {
            validate_sources(candidate, inputs)?;
        }
        let stage = stages.entry(id.to_owned()).or_default();
        ensure!(
            !stage.is_active()
                && stage
                    .slots
                    .values()
                    .all(|slot| matches!(slot, Slot::Ready(_))),
            StudioError::invalid_argument("该附件操作正在上传或提交。")
        );
        let lease = Arc::new(());
        stage.lease = Some(lease.clone());
        stage.submitting = inputs.is_some();
        let admission = attach(stage);
        Ok((
            Operation {
                staging: self.clone(),
                id: id.to_owned(),
                lease,
                cancellation: stage.cancellation.clone(),
            },
            admission,
        ))
    }

    fn reserve(&self, id: String, slot: usize) -> Result<UploadReservation> {
        validate_operation_id(&id)?;
        ensure!(
            slot < MAX_COMPOSER_ATTACHMENTS,
            StudioError::invalid_argument("附件槽位超出限制。")
        );
        let mut stages = self.operations.lock().unwrap();
        ensure!(!self.publications.is_closed(), "Studio is shutting down");
        let count = stages.len();
        let stage = match stages.entry(id.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                ensure!(
                    count < MAX_STAGED_OPERATIONS,
                    StudioError::invalid_argument("暂存操作已达到上限。")
                );
                let stage = entry.insert(Stage::default());
                let cancellation = stage.cancellation.clone();
                let operations = Arc::downgrade(&self.operations);
                let expiring_id = id.clone();
                tokio::spawn(async move {
                    tokio::select! {
                        _ = cancellation.cancelled() => {}
                        _ = tokio::time::sleep(TTL) => {
                            if let Some(operations) = operations.upgrade() {
                                let removed = {
                                    let mut stages = operations.lock().unwrap();
                                    if !cancellation.is_cancelled() && stages.get(&expiring_id).is_some_and(|stage| !stage.is_active()) {
                                        cancellation.cancel();
                                        stages.remove(&expiring_id)
                                    } else {
                                        None
                                    }
                                };
                                drop(removed);
                            }
                        }
                    }
                });
                stage
            }
        };
        ensure!(
            !stage.is_active() && !stage.slots.contains_key(&slot),
            StudioError::invalid_argument("该附件操作槽位已登记。")
        );
        stage.slots.insert(slot, Slot::Receiving(0));
        Ok(UploadReservation {
            staging: self.clone(),
            cancellation: stage.cancellation.clone(),
            id,
            slot,
            committed: false,
        })
    }

    fn cancel(&self, id: &str, source_ref: Option<&str>) -> bool {
        if validate_operation_id(id).is_err() {
            return false;
        }
        let mut stages = self.operations.lock().unwrap();
        let Some(stage) = stages.get(id) else {
            return false;
        };
        if source_ref.is_some_and(|token| {
            !stage
                .slots
                .values()
                .any(|slot| matches!(slot, Slot::Ready(file) if file.token == token))
        }) {
            return false;
        }
        if !stage.cancel() {
            return false;
        }
        let confirmed = source_ref.is_some() || stage.is_active();
        let removed = if stage.submitting {
            None
        } else {
            stages.remove(id)
        };
        drop(stages);
        drop(removed);
        confirmed
    }

    pub(in crate::studio::runtime) fn close(&self) {
        let mut stages = self.operations.lock().unwrap();
        self.publications.close();
        for stage in stages.values() {
            stage.cancel();
        }
        // Active owners retain their upload leases until they finish preparation or an
        // already-started commit. Incomplete uploads observe cancellation in the body reader.
        let idle: Vec<_> = stages
            .iter()
            .filter(|(_, stage)| !stage.submitting)
            .map(|(id, _)| id.clone())
            .collect();
        let removed: Vec<_> = idle.iter().filter_map(|id| stages.remove(id)).collect();
        drop(stages);
        drop(removed);
    }

    /// Once registered, publication owns the catalog write, the actor receipt and any rollback.
    /// Dropping the RPC waiter cannot strand a catalog transaction halfway through.
    pub(in crate::studio::runtime) fn spawn_publication<T: Send + 'static>(
        &self,
        operation: impl Future<Output = Result<T>> + Send + 'static,
    ) -> Result<tokio::task::JoinHandle<Result<T>>> {
        let _admission = self.operations.lock().unwrap();
        ensure!(!self.publications.is_closed(), "Studio is shutting down");
        Ok(self.publications.spawn(operation))
    }

    pub(in crate::studio::runtime) async fn close_and_wait_for_publications(&self) {
        self.close();
        self.publications.wait().await;
    }
}

fn validate_sources(stage: Option<&Stage>, inputs: &[ComposerAttachmentSource]) -> Result<()> {
    ensure!(
        inputs.len() <= MAX_COMPOSER_ATTACHMENTS,
        StudioError::invalid_argument("该操作的附件数超出限制。")
    );
    let mut referenced = inputs
        .iter()
        .enumerate()
        .filter_map(|(slot, source)| match source {
            ComposerAttachmentSource::SourceRef { source_ref } => Some((slot, source_ref)),
            _ => None,
        })
        .peekable();
    ensure!(
        (stage.is_none_or(|stage| stage.slots.is_empty()) || referenced.peek().is_some())
            && referenced.all(|(index, token)| matches!(stage.and_then(|stage| stage.slots.get(&index)), Some(Slot::Ready(file)) if &file.token == token)),
        StudioError::invalid_argument("附件引用无效、已过期或不属于该操作槽位。")
    );
    Ok(())
}

struct UploadReservation {
    staging: AttachmentStaging,
    id: String,
    slot: usize,
    cancellation: CancellationToken,
    committed: bool,
}

impl UploadReservation {
    fn reserve_bytes(&self, bytes: u64) -> Result<()> {
        let mut stages = self.staging.operations.lock().unwrap();
        ensure!(
            !self.cancellation.is_cancelled(),
            "attachment upload cancelled"
        );
        let used: u64 = stages.values().map(|stage| stage.bytes).sum();
        ensure!(
            used.saturating_add(bytes) <= MAX_STAGED_BYTES,
            StudioError::invalid_argument("附件暂存空间已达到上限。")
        );
        let stage = stages
            .get_mut(&self.id)
            .filter(|stage| !stage.cancellation.is_cancelled())
            .context("attachment upload cancelled")?;
        let Some(Slot::Receiving(written)) = stage.slots.get_mut(&self.slot) else {
            anyhow::bail!("attachment upload no longer owns its slot");
        };
        *written += bytes;
        stage.bytes += bytes;
        Ok(())
    }
}

impl Drop for UploadReservation {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let mut stages = self.staging.operations.lock().unwrap();
        if self.cancellation.is_cancelled() {
            return;
        }
        if let Some(stage) = stages.get_mut(&self.id) {
            if let Some(Slot::Receiving(written)) = stage.slots.remove(&self.slot) {
                stage.bytes -= written;
            }
            if stage.slots.is_empty() {
                stage.cancellation.cancel();
                stages.remove(&self.id);
            }
        }
    }
}

/// A single streamed upload. Dropping it aborts the partial slot and deletes its private file.
pub struct ComposerAttachmentUpload {
    reservation: UploadReservation,
    file: tokio::fs::File,
    path: TempPath,
}

impl ComposerAttachmentUpload {
    pub fn cancellation(&self) -> CancellationToken {
        self.reservation.cancellation.clone()
    }

    pub async fn write(&mut self, chunk: &[u8]) -> Result<()> {
        self.reservation.reserve_bytes(chunk.len() as u64)?;
        self.file.write_all(chunk).await?;
        Ok(())
    }

    pub async fn finish(self, filename: String) -> Result<StagedAttachmentRef> {
        let Self {
            mut reservation,
            mut file,
            path,
        } = self;
        file.flush().await?;
        drop(file);
        let token = uuid::Uuid::new_v4().to_string();
        let mut stages = reservation.staging.operations.lock().unwrap();
        ensure!(
            !reservation.cancellation.is_cancelled(),
            StudioError::invalid_argument("附件上传已取消或过期。")
        );
        let slot = stages
            .get_mut(&reservation.id)
            .filter(|stage| !stage.cancellation.is_cancelled() && !stage.is_active())
            .and_then(|stage| stage.slots.get_mut(&reservation.slot))
            .context(StudioError::invalid_argument("附件上传已取消或过期。"))?;
        *slot = Slot::Ready(StagedFile {
            filename: super::source::safe_filename(&filename),
            path: Arc::new(path),
            token: token.clone(),
        });
        reservation.committed = true;
        Ok(StagedAttachmentRef { source_ref: token })
    }
}

impl StudioRuntime {
    /// Reserves the `(operation_id, slot)` used by a subsequent Composer submission.
    pub async fn begin_composer_attachment_upload(
        &self,
        operation_id: String,
        slot: usize,
    ) -> Result<ComposerAttachmentUpload> {
        ensure!(!self.shutdown_committed(), "Studio is shutting down");
        let reservation = self.composer_staging.reserve(operation_id, slot)?;
        let root = self.store.paths().composer_staging_dir();
        crate::studio::store::session_layout::safe_path(self.store.paths(), &root).await?;
        let (file, path) = tokio::task::spawn_blocking(move || temporary_upload(&root)).await??;
        Ok(ComposerAttachmentUpload {
            reservation,
            file: tokio::fs::File::from_std(file),
            path,
        })
    }

    /// Cancels a Composer operation already registered by this runtime.
    pub fn cancel_composer_operation(&self, operation_id: &str) -> bool {
        self.composer_staging.cancel(operation_id, None)
    }

    /// Remote control requires proof of possession of a source reference for the operation.
    pub fn cancel_composer_upload(&self, operation_id: &str, source_ref: &str) -> bool {
        self.composer_staging.cancel(operation_id, Some(source_ref))
    }
}

fn temporary_upload(root: &Path) -> Result<(std::fs::File, TempPath)> {
    std::fs::create_dir_all(root)?;
    Ok(tempfile::Builder::new()
        .prefix(UPLOAD_PREFIX)
        .tempfile_in(root)?
        .into_parts())
}

/// The runtime holds the instance lease before assembly. Entries from an earlier
/// owner have no live capabilities and cannot be reclaimed by a later request.
pub(in crate::studio::runtime) async fn reap_previous_uploads(
    store: &crate::StudioStore,
) -> Result<()> {
    let root = store.paths().composer_staging_dir();
    crate::studio::store::session_layout::safe_path(store.paths(), &root).await?;
    let mut entries = match tokio::fs::read_dir(root).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    while let Some(entry) = entries.next_entry().await? {
        if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(UPLOAD_PREFIX))
            && entry.file_type().await?.is_file()
        {
            tokio::fs::remove_file(entry.path()).await?;
        }
    }
    Ok(())
}

pub(in crate::studio::runtime) fn validate_operation_id(id: &str) -> Result<()> {
    ensure!(
        !id.trim().is_empty() && id.len() <= 256 && !id.chars().any(char::is_control),
        StudioError::invalid_argument("附件操作标识无效。")
    );
    Ok(())
}

pub(in crate::studio::runtime) fn staged_path(path: &TempPath) -> PathBuf {
    Path::new(path).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage(
        registry: &AttachmentStaging,
        root: &Path,
        id: &str,
        slot: usize,
    ) -> Result<(StagedAttachmentRef, PathBuf)> {
        use std::io::Write;
        let (mut file, path) = temporary_upload(root)?;
        let disk_path = staged_path(&path);
        file.write_all(b"stage payload")?;
        let mut reservation = registry.reserve(id.into(), slot)?;
        let token = uuid::Uuid::new_v4().to_string();
        let mut stages = registry.operations.lock().unwrap();
        stages.get_mut(id).unwrap().slots.insert(
            slot,
            Slot::Ready(StagedFile {
                filename: "sample.txt".into(),
                path: Arc::new(path),
                token: token.clone(),
            }),
        );
        reservation.committed = true;
        Ok((StagedAttachmentRef { source_ref: token }, disk_path))
    }

    #[tokio::test(start_paused = true)]
    async fn staged_sources_require_the_original_operation_and_slot_and_expire() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let registry = AttachmentStaging::default();
        let (reference, path) = stage(&registry, temp.path(), "owned-operation", 0)?;
        let source = ComposerAttachmentSource::SourceRef {
            source_ref: reference.source_ref.clone(),
        };
        assert!(
            registry
                .begin("other-operation", std::slice::from_ref(&source))
                .is_err()
        );
        assert!(
            registry
                .begin("owned-operation", &[source.clone(), source.clone()])
                .is_err()
        );
        assert!(!registry.cancel("owned-operation", Some("wrong-ref")));
        assert!(path.exists());
        let operation = registry.begin("owned-operation", &[source])?;
        let (_, lease) = operation.source(0, &reference.source_ref)?;
        assert!(registry.cancel("owned-operation", Some(&reference.source_ref)));
        assert!(operation.cancellation.is_cancelled());
        assert!(operation.source(0, &reference.source_ref).is_err());
        drop(operation);
        assert!(path.exists(), "existing preparer still owns the lease");
        drop(lease);
        assert!(!path.exists());

        let (reference, path) = stage(&registry, temp.path(), "expire-operation", 0)?;
        tokio::task::yield_now().await;
        tokio::time::advance(TTL).await;
        tokio::task::yield_now().await;
        assert!(!path.exists());
        assert!(
            registry
                .begin(
                    "expire-operation",
                    &[ComposerAttachmentSource::SourceRef {
                        source_ref: reference.source_ref
                    }]
                )
                .is_err()
        );
        let previous = registry.reserve("reused-operation".into(), 0)?;
        assert!(!registry.cancel("reused-operation", None));
        let current = registry.reserve("reused-operation".into(), 0)?;
        assert!(previous.reserve_bytes(1).is_err());
        drop(previous);
        current.reserve_bytes(1)?;
        Ok(())
    }
}
