//! Reads deferred file displays through their original Thread and SSH workspace.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use pl_tool::{
    file_display::{
        DeferredWorkspaceFile, FileDisplayResult, TOOL_SHOW_FILES, saved_file_display_receipt,
    },
    workspace_file::ExecutorWorkspaceFileBackend,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::{history, studio::StudioRuntime};

mod desktop;
pub use desktop::{DesktopAction, DesktopFileRequest, DesktopFileResult};

pub struct DisplayDownloadRequest {
    pub thread_id: String,
    pub item_id: String,
    pub index: usize,
    pub destination: PathBuf,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DisplayDownloadOutcome {
    Saved,
    Stopped,
}

const PROGRAM_DISPLAY_PREFIX: &str = "program-";

pub(super) fn program_display_id(call_id: &str) -> String {
    use base64::Engine as _;
    format!(
        "{PROGRAM_DISPLAY_PREFIX}{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(call_id)
    )
}

/// Borrow the original workspace and its read lease for one file operation.
/// A display request cannot activate a session or acquire a new connection.
struct DisplayFiles<'a> {
    reads: &'a super::SessionReadOwner,
    factory: &'a crate::studio::StudioThreadFactory,
    mounts: &'a pl_remote_mount::Mounts,
}

#[derive(Clone, Copy)]
pub struct StudioFilesHandle<'a> {
    pub(super) runtime: &'a StudioRuntime,
}

impl StudioRuntime {
    pub fn files(&self) -> StudioFilesHandle<'_> {
        StudioFilesHandle { runtime: self }
    }

    fn display_files(&self) -> DisplayFiles<'_> {
        DisplayFiles {
            reads: &self.session_commands.reads,
            factory: &self.session_commands.thread_factory,
            mounts: &self.workspaces.remote_mounts,
        }
    }
}

impl StudioFilesHandle<'_> {
    /// Reads an authoritative host-persisted ACP file display receipt as JSON.
    pub async fn read_acp_display(
        self,
        thread_id: String,
        display_id: String,
    ) -> Result<Option<String>> {
        self.runtime
            .display_files()
            .read_acp_file_display(thread_id, display_id)
            .await
    }

    /// Saves one published item to an already confirmed device-local destination.
    /// The observer receives cumulative staged bytes and the acknowledged pause state.
    pub async fn download_display(
        self,
        request: DisplayDownloadRequest,
        pause: watch::Receiver<bool>,
        cancel: CancellationToken,
        progress: impl FnMut(u64, bool) + Send,
    ) -> Result<DisplayDownloadOutcome> {
        self.runtime
            .display_files()
            .download_display_file(request, pause, cancel, progress)
            .await
    }
}

impl DisplayFiles<'_> {
    fn ensure_acp_display_read_access(&self, thread_id: &str) -> Result<()> {
        let member = match self.reads.domain.published_member(thread_id)? {
            Some(member) => Some(member),
            None => self.reads.store.directory_member(thread_id)?,
        }
        .ok_or_else(|| crate::StudioError::not_found("session"))?;
        ensure!(
            matches!(member.agent.backend, crate::AgentBackend::Acp { .. }),
            "Session is not an ACP thread"
        );
        self.reads
            .ensure_member_read_access(thread_id, &member.session.workspace_id)?;
        Ok(())
    }

    /// Reads an authoritative host-persisted ACP file display receipt as JSON.
    async fn read_acp_file_display(
        &self,
        thread_id: String,
        display_id: String,
    ) -> Result<Option<String>> {
        self.ensure_acp_display_read_access(&thread_id)?;
        self.acp_display_receipt(&thread_id, &display_id)
            .await?
            .map(|receipt| serde_json::to_string(&receipt).map_err(Into::into))
            .transpose()
    }

    async fn acp_display_receipt(
        &self,
        thread_id: &str,
        display_id: &str,
    ) -> Result<Option<pl_tool::file_display::FileDisplayReceipt>> {
        use base64::Engine as _;
        let Some(encoded) = display_id.strip_prefix(PROGRAM_DISPLAY_PREFIX) else {
            return self
                .reads
                .store
                .acp_file_displays()
                .load_receipt(thread_id, display_id)
                .await;
        };
        ensure!(
            encoded.len() <= 384,
            "Invalid Program file display identity"
        );
        let call_id =
            String::from_utf8(base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(encoded)?)?;
        if let Some(session) = self.reads.session_of(thread_id)
            && let Some(resources) = session.resident_acp(thread_id)?
            && let Some(owner) = resources.program_owner.get()
            && let Some(delivery) =
                owner.snapshot().deliveries.iter().find(|delivery| {
                    delivery.call_id == call_id && delivery.tool_id == TOOL_SHOW_FILES
                })
        {
            return saved_file_display_receipt(delivery.output.details()).map_err(Into::into);
        }
        let reader = self.reads.store.open_history_reader(thread_id).await?;
        let delivery = pl_studio_storage::thread_writer::tool_task::read_by_call(
            &reader,
            &self.reads.store.product().session_resources(thread_id)?,
            &call_id,
        )
        .await?
        .and_then(|task| task.delivery)
        .filter(|delivery| delivery.tool_id == TOOL_SHOW_FILES);
        match delivery {
            Some(delivery) => Ok(saved_file_display_receipt(delivery.output.details())?),
            None => Ok(None),
        }
    }

    /// Saves one published item to an already confirmed device-local destination.
    /// The observer receives cumulative staged bytes and the acknowledged pause state.
    async fn download_display_file(
        &self,
        request: DisplayDownloadRequest,
        pause: watch::Receiver<bool>,
        cancel: CancellationToken,
        progress: impl FnMut(u64, bool) + Send,
    ) -> Result<DisplayDownloadOutcome> {
        let prepare = async {
            let target = self
                .display_download_target(&request.thread_id, &request.item_id, request.index)
                .await?;
            let binding = self.display_file_binding(&request.thread_id)?;
            Ok::<_, anyhow::Error>((target, binding))
        };
        let (target, binding) = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(DisplayDownloadOutcome::Stopped),
            prepared = prepare => prepared?,
        };
        let control = TransferControl {
            pause,
            user_cancel: &cancel,
            binding_cancel: &binding.cancel,
        };
        let mut destination = StagedDestination::open(request.destination).await?;
        let copied = binding
            .copy(&target, &mut destination.writer, control, progress)
            .await;
        // Tokio File may still own a blocking write after write_all accepts its bytes.
        // Settle it before dropping the staging path, including on cancellation.
        let flushed = destination
            .writer
            .flush()
            .await
            .context("Flush temporary download file");
        let Some(written) = copied? else {
            flushed?;
            return Ok(DisplayDownloadOutcome::Stopped);
        };
        flushed?;
        debug_assert_eq!(target.size, written);
        destination
            .writer
            .sync_all()
            .await
            .context("Flush downloaded file")?;
        if cancel.is_cancelled() {
            return Ok(DisplayDownloadOutcome::Stopped);
        }
        ensure!(
            !binding.cancel.is_cancelled(),
            "Original SSH workspace is unavailable"
        );
        destination.commit().await?;
        Ok(DisplayDownloadOutcome::Saved)
    }

    async fn display_download_target(
        &self,
        thread_id: &str,
        item_id: &str,
        index: usize,
    ) -> Result<DeferredWorkspaceFile> {
        use pl_studio_session::thread_projection::order;
        if let Some(display_id) = item_id.strip_prefix("acp-display:") {
            self.ensure_acp_display_read_access(thread_id)?;
            let receipt = self
                .acp_display_receipt(thread_id, display_id)
                .await?
                .context("File display receipt is missing")?;
            let Some(FileDisplayResult::Deferred { target, .. }) =
                receipt.files.into_iter().nth(index)
            else {
                anyhow::bail!("File display item does not have a deferred source");
            };
            return Ok(target);
        }
        // Work-group rows use a call key while a standalone atom uses its entity key.
        let call_id = order::business_id("tool", item_id)
            .or_else(|| item_id.strip_prefix("call:").filter(|id| !id.is_empty()))
            .context("Invalid file display identity")?;
        let thread = self.reads.read_protocol_thread(thread_id).await?;
        self.reads
            .ensure_member_read_access(&thread.id, &thread.workspace_id)?;
        // Inspect live and pending deliveries before History. The reliable writer commits
        // each original before releasing its pending effect.
        if let Some(handle) = self
            .reads
            .session_of(thread_id)
            .and_then(|session| session.observed_thread(thread_id))
        {
            let snapshot = handle.snapshot();
            let effects = handle.effects().await?;
            if let Some(delivery) = snapshot
                .deliveries
                .iter()
                .chain(effects.iter().flat_map(|effect| effect.deliveries.iter()))
                .find(|delivery| delivery.tool_id == TOOL_SHOW_FILES && delivery.call_id == call_id)
            {
                return deferred_target(delivery.output.details(), index);
            }
        }
        let reader = self.reads.store.open_history_reader(thread_id).await?;
        let result = async {
            if let Some(event) = reader
                .original_for_entity(
                    order::tool_id(call_id),
                    None,
                    history::HistoryDemand {
                        max_rows: 1,
                        max_bytes: 1024 * 1024,
                    },
                )
                .await?
            {
                ensure!(
                    event.kind == history::HistoryEventKind::ToolCompleted
                        && event.call_id.as_deref() == Some(call_id)
                        && event.tool_name.as_deref() == Some(TOOL_SHOW_FILES),
                    "Item is not a completed file display"
                );
                let resources = self.reads.store.product().session_resources(thread_id)?;
                let details = if let Some(task) =
                    pl_studio_storage::thread_writer::tool_task::read_by_call(
                        &reader, &resources, call_id,
                    )
                    .await?
                    && let Some(delivery) = task.delivery
                {
                    delivery
                        .output
                        .details()
                        .cloned()
                        .context("File display receipt is missing")?
                } else {
                    let envelope = history::decode_event_envelope(&event)?;
                    let files = envelope
                        .fields
                        .get("files")
                        .context("File display receipt is missing")?;
                    // A deferred download carries no resource; only its frozen target is needed.
                    let file = files
                        .get(index)
                        .context("File display item is not available")?;
                    let target = file
                        .get("target")
                        .context("File display item does not have a deferred source")?;
                    return Ok(serde_json::from_value(target.clone())?);
                };
                return deferred_target(Some(&details), index);
            }
            anyhow::bail!("File display is not available")
        }
        .await;
        reader.close().await;
        result
    }

    fn display_file_binding(&self, thread_id: &str) -> Result<DisplayFileBinding> {
        let binding = self.workspace_file_binding(thread_id)?;
        ensure!(
            !binding.files.executor().is_local(),
            "Original SSH workspace is unavailable"
        );
        Ok(binding)
    }

    fn workspace_file_binding(&self, thread_id: &str) -> Result<DisplayFileBinding> {
        if let Some((session, agent)) = self.reads.domain.published_facts(thread_id)
            && matches!(agent.backend, crate::AgentBackend::Acp { .. })
        {
            let session_id = crate::SessionId::new(session.session_id)
                .map_err(|_| anyhow::anyhow!("Original SSH workspace is unavailable"))?;
            let owner = self
                .reads
                .domain
                .resident_session(&session_id)
                .context("Original SSH workspace is unavailable")?;
            let resources = owner
                .resident_acp(thread_id)?
                .context("Original SSH workspace is unavailable")?;
            let tools = resources
                .workspace_tools
                .get()
                .context("Original SSH workspace is unavailable")?;
            ensure!(
                !tools.closed.is_cancelled(),
                "Original SSH workspace is unavailable"
            );
            self.ensure_acp_display_read_access(thread_id)?;
            let files = tools.binding.execution.files();
            let closed = tools.closed.clone();
            return Ok(DisplayFileBinding {
                full_root: tools
                    .binding
                    .workspace
                    .workspace()
                    .boundary()
                    .allows_host_paths(),
                active: std::sync::Arc::new(move || !closed.is_cancelled()),
                files: files.with_workspace(tools.binding.workspace.clone()),
                cancel: tools.closed.clone(),
                _usage: None,
            });
        }
        let binding = self
            .factory
            .binding_snapshot(thread_id)
            .context("Original SSH workspace is unavailable")?;
        let _guard = binding.lifetime.qualification_guard();
        ensure!(
            binding.authorization.is_active() && !binding.lifetime.cancellation.is_cancelled(),
            "Original SSH workspace is unavailable"
        );
        let usage = binding
            .workspace_usage
            .upgrade()
            .context("Original workspace lease expired")?;
        if binding.workspace_unavailable && binding.ssh_profile.is_some() {
            return Err(crate::StudioError::new(
                crate::StudioErrorCode::Unavailable,
                "SSH workspace unavailable. Check Settings → SSH and reopen the document.",
                true,
            )
            .into());
        }
        ensure!(
            !binding.workspace_unavailable && binding.workspace_authorization.is_active(),
            "Workspace unavailable"
        );
        let files = if let Some(remote) = &binding.remote {
            remote.files()
        } else {
            ensure!(binding.ssh_profile.is_none(), "SSH disconnected");
            ExecutorWorkspaceFileBackend::new(
                self.factory.local_executor(),
                binding
                    .workspace
                    .root()
                    .to_str()
                    .context("Invalid workspace root")?,
            )?
        };
        let cancelled = binding.lifetime.cancellation.clone();
        let workspace = binding.workspace_authorization.clone();
        let authority = binding.authorization.clone();
        let lease = binding.workspace_usage.clone();
        Ok(DisplayFileBinding {
            full_root: binding.workspace.workspace().boundary().allows_host_paths(),
            active: std::sync::Arc::new(move || {
                !cancelled.is_cancelled()
                    && authority.is_active()
                    && workspace.is_active()
                    && lease.upgrade().is_some()
            }),
            files: files.with_workspace(binding.workspace),
            cancel: binding.lifetime.cancellation.clone(),
            _usage: Some(usage),
        })
    }
}

fn deferred_target(
    details: Option<&serde_json::Value>,
    index: usize,
) -> Result<DeferredWorkspaceFile> {
    let receipt =
        saved_file_display_receipt(details)?.context("File display receipt is missing")?;
    let Some(FileDisplayResult::Deferred { target, .. }) = receipt.files.into_iter().nth(index)
    else {
        anyhow::bail!("File display item does not have a deferred source");
    };
    Ok(target)
}

struct DisplayFileBinding {
    active: pl_remote_mount::Authority,
    full_root: bool,
    files: ExecutorWorkspaceFileBackend,
    cancel: CancellationToken,
    _usage: Option<crate::studio::worktree::worktree_lease::WorkspaceUsageLease>,
}

impl DisplayFileBinding {
    async fn copy(
        &self,
        target: &DeferredWorkspaceFile,
        writer: &mut (impl AsyncWrite + Unpin + Send),
        mut control: TransferControl<'_>,
        mut progress: impl FnMut(u64, bool) + Send,
    ) -> Result<Option<u64>> {
        if !control.ready(0, &mut progress).await? {
            return Ok(None);
        }
        let opened = tokio::select! {
            biased;
            _ = control.user_cancel.cancelled() => return Ok(None),
            _ = control.binding_cancel.cancelled() => anyhow::bail!("Original SSH workspace is unavailable"),
            opened = self.files.open_deferred_file(target) => opened,
        };
        let mut reader = opened.context("Open original SSH file")?;
        let Some(written) = copy_body(
            &mut reader,
            writer,
            target.size,
            &mut control,
            &mut progress,
        )
        .await?
        else {
            return Ok(None);
        };
        drop(reader);
        tokio::select! {
            biased;
            _ = control.user_cancel.cancelled() => return Ok(None),
            _ = control.binding_cancel.cancelled() => anyhow::bail!("Original SSH workspace is unavailable"),
            checked = self.files.validate_deferred_file(target) => checked.context("Original SSH file changed during download")?,
        }
        Ok(control
            .ready(written, &mut progress)
            .await?
            .then_some(written))
    }
}

async fn copy_body(
    reader: &mut (impl AsyncRead + Unpin + Send),
    writer: &mut (impl AsyncWrite + Unpin + Send),
    size: u64,
    control: &mut TransferControl<'_>,
    progress: &mut (impl FnMut(u64, bool) + Send),
) -> Result<Option<u64>> {
    let mut bytes = vec![0; 64 * 1024];
    let mut written = 0_u64;
    loop {
        if !control.ready(written, progress).await? {
            return Ok(None);
        }
        let count = tokio::select! {
            biased;
            _ = control.user_cancel.cancelled() => return Ok(None),
            _ = control.binding_cancel.cancelled() => anyhow::bail!("Original SSH workspace is unavailable"),
            changed = control.pause.changed() => {
                changed.context("Download controls closed")?;
                continue;
            }
            read = reader.read(&mut bytes) => read.context("Read original SSH file")?,
        };
        if count == 0 {
            ensure!(
                written == size,
                "Original SSH file ended before its recorded size"
            );
            return Ok(Some(written));
        }
        ensure!(
            count as u64 <= size.saturating_sub(written),
            "Original SSH file grew during download"
        );
        if !control.ready(written, progress).await? {
            return Ok(None);
        }
        writer
            .write_all(&bytes[..count])
            .await
            .context("Write downloaded file")?;
        written += count as u64;
        progress(written, false);
    }
}

struct TransferControl<'a> {
    pause: watch::Receiver<bool>,
    user_cancel: &'a CancellationToken,
    binding_cancel: &'a CancellationToken,
}

impl TransferControl<'_> {
    async fn ready(
        &mut self,
        written: u64,
        report: &mut (impl FnMut(u64, bool) + Send),
    ) -> Result<bool> {
        let mut acknowledged = false;
        loop {
            if self.user_cancel.is_cancelled() {
                return Ok(false);
            }
            ensure!(
                !self.binding_cancel.is_cancelled(),
                "Original SSH workspace is unavailable"
            );
            if !*self.pause.borrow_and_update() {
                if acknowledged {
                    report(written, false);
                }
                return Ok(true);
            }
            if !acknowledged {
                report(written, true);
                acknowledged = true;
            }
            tokio::select! {
                biased;
                _ = self.user_cancel.cancelled() => return Ok(false),
                _ = self.binding_cancel.cancelled() => anyhow::bail!("Original SSH workspace is unavailable"),
                changed = self.pause.changed() => changed.context("Download controls closed")?,
            }
        }
    }
}

struct StagedDestination {
    destination: PathBuf,
    writer: tokio::fs::File,
    temporary: tempfile::NamedTempFile,
    replace: bool,
}

impl StagedDestination {
    async fn open(destination: PathBuf) -> Result<Self> {
        ensure!(
            destination.is_absolute() && destination.file_name().is_some(),
            "Save destination must be an absolute file path"
        );
        tokio::task::spawn_blocking(move || {
            let replace = match std::fs::symlink_metadata(&destination) {
                Ok(metadata) => {
                    ensure!(metadata.is_file(), "Save destination is not a regular file");
                    true
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                Err(error) => return Err(error).context("Check save destination"),
            };
            let parent: &Path = destination
                .parent()
                .context("Save destination has no parent")?;
            let temporary = tempfile::Builder::new()
                .prefix(".anywork-download-")
                .tempfile_in(parent)
                .context("Create temporary download file")?;
            let writer = tokio::fs::File::from_std(
                temporary
                    .as_file()
                    .try_clone()
                    .context("Open temporary download file")?,
            );
            Ok(Self {
                destination,
                temporary,
                writer,
                replace,
            })
        })
        .await?
    }

    async fn commit(self) -> Result<()> {
        let Self {
            destination,
            temporary,
            writer,
            replace,
        } = self;
        drop(writer);
        tokio::task::spawn_blocking(move || {
            if replace {
                temporary.persist(destination)
            } else {
                temporary.persist_noclobber(destination)
            }
            .map(|_| ())
            .context("Commit downloaded file")
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pausing_continues_the_same_reader_and_stop_drops_staging() -> Result<()> {
        for stop in [false, true] {
            let directory = tempfile::tempdir()?;
            let destination = directory.path().join("selected.bin");
            if stop {
                std::fs::write(&destination, b"previous file")?;
            }
            let mut staging = StagedDestination::open(destination.clone()).await?;
            let temporary = staging.temporary.path().to_owned();
            let (mut source, mut reader) = tokio::io::duplex(8);
            let (pause, receiver) = watch::channel(false);
            let user = CancellationToken::new();
            let binding = CancellationToken::new();
            let mut control = TransferControl {
                pause: receiver,
                user_cancel: &user,
                binding_cancel: &binding,
            };
            let (report, mut progress) = tokio::sync::mpsc::unbounded_channel();
            let mut publish = |size, paused| {
                let _ = report.send((size, paused));
            };
            let completion = copy_body(
                &mut reader,
                &mut staging.writer,
                8,
                &mut control,
                &mut publish,
            );
            let scenario = async {
                source.write_all(b"head").await?;
                assert_eq!(progress.recv().await, Some((4, false)));
                pause.send(true)?;
                assert_eq!(progress.recv().await, Some((4, true)));
                source.write_all(b"tail").await?;
                if stop {
                    assert_eq!(std::fs::read(&destination)?, b"previous file");
                } else {
                    assert!(!destination.exists());
                }
                assert!(progress.try_recv().is_err());
                if stop {
                    user.cancel();
                } else {
                    pause.send(false)?;
                    assert_eq!(progress.recv().await, Some((4, false)));
                    assert_eq!(progress.recv().await, Some((8, false)));
                }
                source.shutdown().await?;
                Ok::<_, anyhow::Error>(())
            };
            let (result, observed) =
                tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    tokio::join!(completion, scenario)
                })
                .await?;
            observed?;
            if stop {
                assert_eq!(result?, None);
                drop(staging);
                assert_eq!(std::fs::read(destination)?, b"previous file");
            } else {
                assert_eq!(result?, Some(8));
                staging.writer.sync_all().await?;
                staging.commit().await?;
                assert_eq!(std::fs::read(destination)?, b"headtail");
            }
            assert!(!temporary.exists());
        }
        Ok(())
    }

    #[tokio::test]
    async fn staging_never_clobbers_a_file_created_during_transfer() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("selected.bin");
        let mut staging = StagedDestination::open(path.clone()).await?;
        let temporary = staging.temporary.path().to_owned();
        staging.writer.write_all(b"downloaded").await?;
        staging.writer.sync_all().await?;
        std::fs::write(&path, b"another writer")?;
        assert!(staging.commit().await.is_err());
        assert_eq!(std::fs::read(path)?, b"another writer");
        assert!(!temporary.exists());
        Ok(())
    }
}
