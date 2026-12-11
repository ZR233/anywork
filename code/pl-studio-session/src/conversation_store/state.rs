use any_agent::thread::current::{RuntimeEpoch, ThreadCurrent};
use anyhow::{Context, Result};
use pl_studio_storage::{
    ClosePurpose,
    coordinator::ThreadPersistenceCoordinator,
    current_file::{CurrentFile, CurrentRead, LegacyCurrentCodec},
    current_writer::{CurrentSaveReceipt, CurrentSaveState, CurrentSource, CurrentWriter},
};
use std::{path::PathBuf, sync::Arc};

#[derive(Clone)]
pub struct StateStore {
    directory: PathBuf,
    thread_id: String,
    current: Option<CurrentRegistration>,
    legacy: LegacyCurrentCodec,
    normalize: fn(&mut ThreadCurrent) -> Result<()>,
}

impl StateStore {
    pub fn new(
        directory: PathBuf,
        thread_id: &str,
        legacy: LegacyCurrentCodec,
        normalize: fn(&mut ThreadCurrent) -> Result<()>,
    ) -> Self {
        Self {
            directory,
            thread_id: thread_id.to_owned(),
            current: None,
            legacy,
            normalize,
        }
    }
}
#[derive(Clone)]
struct CurrentRegistration {
    coordinator: ThreadPersistenceCoordinator,
    writer: Arc<CurrentWriter>,
    /// The epoch this Core asked to register. Recorded before writer admission, so it names
    /// the registration itself even when the writer refused the epoch.
    epoch: RuntimeEpoch,
}

impl StateStore {
    /// Reads only this session's current-format file, without migration or consulting history.
    /// `None` means the file does not exist, not that it is unreadable or needs maintenance.
    pub async fn load_current(&self) -> Result<Option<ThreadCurrent>> {
        let mut current =
            CurrentFile::new(self.directory.clone(), self.thread_id.clone(), self.legacy)
                .read(CurrentRead::Strict)
                .await?;
        if let Some(current) = current.as_mut() {
            (self.normalize)(current)?;
        }
        Ok(current)
    }

    /// Registers the independent current writer for the live Thread owner.
    ///
    /// The expected predecessor is checked by the stable writer after all old I/O has ended.
    pub async fn attach_current(
        &mut self,
        coordinator: ThreadPersistenceCoordinator,
        previous_epoch: Option<RuntimeEpoch>,
        epoch: RuntimeEpoch,
        source: CurrentSource,
    ) -> Result<()> {
        let writer = coordinator
            .current_writer(&self.thread_id, self.directory.clone())
            .await?;
        // Keep subsequent loads/resources bound to the same resolved directory as the writer,
        // rather than following the caller's original alias again after activation.
        self.directory = writer.directory().to_owned();
        self.current = Some(CurrentRegistration {
            coordinator,
            writer: writer.clone(),
            epoch,
        });
        // Store the registration before await. Cancellation or failed admission leaves a handle
        // with which the caller can resume or explicitly close/join the registered writer.
        writer.activate(previous_epoch, epoch, source).await?;
        Ok(())
    }

    pub async fn flush_current(&self, epoch: RuntimeEpoch) -> Result<CurrentSaveReceipt> {
        self.current
            .as_ref()
            .context("current source is not registered")?
            .writer
            .flush(epoch)
            .await
    }

    pub fn current_save_state(&self) -> Result<CurrentSaveState> {
        Ok(self
            .current
            .as_ref()
            .context("current source is not registered")?
            .writer
            .snapshot())
    }

    pub fn registered_current_writer(&self) -> Option<Arc<CurrentWriter>> {
        self.current.as_ref().map(|current| current.writer.clone())
    }

    /// The writer this owner registered for `epoch`, whether or not the writer admitted it.
    pub fn registered_current_writer_for(&self, epoch: RuntimeEpoch) -> Option<Arc<CurrentWriter>> {
        self.current
            .as_ref()
            .filter(|current| current.epoch == epoch)
            .map(|current| current.writer.clone())
    }

    pub async fn close_current(&self, epoch: RuntimeEpoch, purpose: ClosePurpose) -> Result<()> {
        let Some(current) = self.current.as_ref() else {
            // Preparation can be sealed before a Current source was ever admitted. Such an
            // owner has no writer to join; this does not acknowledge a save or invent data.
            return Ok(());
        };
        if current.epoch != epoch {
            // This attempt never registered that writer. An old registration can remain
            // cached after retirement, but a live coordinator owner cannot be closed here.
            return current
                .coordinator
                .require_current_writer_retired(&self.thread_id);
        }
        let result = current.writer.close(epoch, purpose).await;
        // A failed final write keeps its lease and retained data for an explicit close retry.
        // Deletion releases it only after the actual worker join; stale closes release nothing.
        if !current.writer.is_joined()
            || current
                .writer
                .snapshot()
                .runtime_epoch
                .is_some_and(|owner| owner != epoch)
        {
            return result;
        }
        let deleting = purpose == ClosePurpose::Delete;
        if result.is_ok() || deleting || current.writer.joined_without_source() {
            current
                .coordinator
                .release_current_writer(&self.thread_id, &current.writer);
        }
        if deleting {
            // Explicit deletion needs the original worker and every capture/observer joined, but
            // does not promise to repair or save data that the user has asked to remove.
            return Ok(());
        }
        result
    }
}
