//! A desktop download lives in the bridge's managed scope until its writer exits.

use std::path::PathBuf;

use pl_lifecycle::{Managed, ManagedResource};
use pl_studio_runtime::{DisplayDownloadOutcome, DisplayDownloadRequest, StudioRuntime};
use tokio::{
    sync::{Mutex, watch},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

use crate::api::studio::{
    bridge_runtime::active_bridge,
    subscription::error::{close_error, open_error},
    types::BridgeError,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BridgeFileDownloadPhase {
    Downloading,
    Paused,
    Saved,
    Stopped,
    Failed,
}

impl BridgeFileDownloadPhase {
    fn is_terminal(self) -> bool {
        matches!(self, Self::Saved | Self::Stopped | Self::Failed)
    }
}

#[derive(Clone)]
pub struct BridgeFileDownloadStatus {
    pub revision: u64,
    pub written: u64,
    pub phase: BridgeFileDownloadPhase,
    pub error: Option<BridgeError>,
}

pub struct BridgeFileDownload {
    managed: Managed<DownloadResource>,
}

struct DownloadResource {
    pause: watch::Sender<bool>,
    cancel: CancellationToken,
    status: watch::Receiver<BridgeFileDownloadStatus>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl DownloadResource {
    fn start(
        studio: StudioRuntime,
        request: DisplayDownloadRequest,
        cancel: CancellationToken,
    ) -> Self {
        let (pause, control) = watch::channel(false);
        let (publish, status) = watch::channel(BridgeFileDownloadStatus {
            revision: 1,
            written: 0,
            phase: BridgeFileDownloadPhase::Downloading,
            error: None,
        });
        let task_cancel = cancel.clone();
        let task = tokio::spawn(async move {
            let result = studio
                .files()
                .download_display(request, control, task_cancel, |written, paused| {
                    let phase = if paused {
                        BridgeFileDownloadPhase::Paused
                    } else {
                        BridgeFileDownloadPhase::Downloading
                    };
                    publish.send_modify(|status| {
                        status.written = written;
                        status.phase = phase;
                        status.revision += 1;
                    });
                })
                .await;
            publish.send_modify(|status| {
                status.revision += 1;
                status.phase = match result {
                    Ok(DisplayDownloadOutcome::Saved) => BridgeFileDownloadPhase::Saved,
                    Ok(DisplayDownloadOutcome::Stopped) => BridgeFileDownloadPhase::Stopped,
                    Err(error) => {
                        status.error = Some(error.into());
                        BridgeFileDownloadPhase::Failed
                    }
                };
            });
        });
        Self {
            pause,
            cancel,
            status,
            task: Mutex::new(Some(task)),
        }
    }
}

impl ManagedResource for DownloadResource {
    type Error = BridgeError;

    fn request_close(&self) {
        self.cancel.cancel();
    }

    async fn close(&self) -> Result<(), BridgeError> {
        self.request_close();
        let mut task = self.task.lock().await;
        if let Some(handle) = task.as_mut() {
            let result = handle.await;
            *task = None;
            result.map_err(anyhow::Error::from)?;
        }
        Ok(())
    }
}

impl BridgeFileDownload {
    pub async fn next_status(
        &self,
        after_revision: u64,
    ) -> Result<BridgeFileDownloadStatus, BridgeError> {
        let mut status = self.managed.get().status.clone();
        let latest = status
            .wait_for(|status| status.revision > after_revision || status.phase.is_terminal())
            .await
            .map_err(|_| {
                BridgeError::from(anyhow::anyhow!("Download owner ended without a result"))
            })?;
        Ok(latest.clone())
    }

    pub async fn set_paused(&self, paused: bool) -> Result<(), BridgeError> {
        let resource = self.managed.get();
        resource.pause.send_if_modified(|value| {
            let changed = *value != paused;
            *value = paused;
            changed
        });
        let mut status = resource.status.clone();
        status
            .wait_for(|status| {
                status.phase.is_terminal()
                    || (status.phase == BridgeFileDownloadPhase::Paused) == paused
            })
            .await
            .map_err(|_| {
                BridgeError::from(anyhow::anyhow!("Download owner ended without a result"))
            })?;
        Ok(())
    }

    pub async fn close(&self) -> Result<(), BridgeError> {
        self.managed.close().await.map_err(close_error)
    }
}

pub async fn start_file_download(
    thread_id: String,
    item_id: String,
    index: u32,
    destination: String,
) -> Result<BridgeFileDownload, BridgeError> {
    let bridge = active_bridge().await?;
    let studio = bridge.studio.clone();
    let request = DisplayDownloadRequest {
        thread_id,
        item_id,
        index: index as usize,
        destination: PathBuf::from(destination),
    };
    let managed = bridge
        .observation_scope
        .handle()
        .open("file-download", move |cancel| async move {
            Ok(DownloadResource::start(studio, request, cancel))
        })
        .await
        .map_err(open_error)?;
    Ok(BridgeFileDownload { managed })
}

/// Same-machine operations only. The HTTP adapter never receives local paths.
#[derive(Clone, Copy)]
pub enum BridgeDesktopAction {
    Status,
    Mount,
    Unmount,
    Text,
    Image,
    Open,
    Copy,
    Reveal,
}

pub struct BridgeDesktopRequest {
    pub thread_id: String,
    pub action: BridgeDesktopAction,
    pub path: String,
    pub document: Option<String>,
    pub connection: Option<String>,
    pub item_id: Option<String>,
    pub index: Option<u32>,
}

pub struct BridgeDesktopFile {
    pub connection: String,
    pub source: String,
    pub path: Option<String>,
    pub bytes: Vec<u8>,
    pub copy_reason: Option<String>,
    pub remote: bool,
    pub enabled: bool,
}

pub async fn desktop_file(request: BridgeDesktopRequest) -> Result<BridgeDesktopFile, BridgeError> {
    use pl_studio_runtime::{DesktopAction as Action, DesktopFileRequest};
    let bridge = active_bridge().await?;
    let receipt = match (request.item_id, request.index) {
        (Some(item), Some(index)) => Some((item, index as usize)),
        (None, None) => None,
        _ => {
            return Err(BridgeError::invalid_argument(
                "Incomplete file display reference",
            ));
        }
    };
    let file = bridge
        .studio
        .files()
        .desktop_file(DesktopFileRequest {
            thread_id: request.thread_id,
            path: request.path,
            document: request.document,
            connection: request.connection,
            receipt,
            action: match request.action {
                BridgeDesktopAction::Status => Action::Status,
                BridgeDesktopAction::Mount => Action::Mount,
                BridgeDesktopAction::Unmount => Action::Unmount,
                BridgeDesktopAction::Text => Action::Text,
                BridgeDesktopAction::Image => Action::Image,
                BridgeDesktopAction::Open => Action::Open,
                BridgeDesktopAction::Copy => Action::Copy,
                BridgeDesktopAction::Reveal => Action::Reveal,
            },
        })
        .await?;
    Ok(BridgeDesktopFile {
        connection: file.connection,
        source: file.source,
        bytes: file.bytes,
        path: file
            .path
            .map(|path| {
                path.into_os_string()
                    .into_string()
                    .map_err(|_| BridgeError::invalid_argument("Unsupported local path"))
            })
            .transpose()?,
        copy_reason: file.copy_reason,
        remote: file.remote,
        enabled: file.enabled,
    })
}

pub async fn desktop_mount_enabled() -> Result<bool, BridgeError> {
    Ok(active_bridge()
        .await?
        .studio
        .files()
        .desktop_mount_enabled()?)
}
pub async fn set_desktop_mount_enabled(enabled: bool) -> Result<(), BridgeError> {
    Ok(active_bridge()
        .await?
        .studio
        .files()
        .set_desktop_mount_enabled(enabled)?)
}
