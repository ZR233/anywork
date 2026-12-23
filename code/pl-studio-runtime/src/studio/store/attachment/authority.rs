use std::{
    fs::Metadata,
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

use anyhow::{Context, Result, ensure};
use futures::future::BoxFuture;
use pl_model::{
    attachment_delivery::{FileFacts, MethodFailure},
    files::{LocationAvailability, LocationResolver},
};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::{AttachmentDomain, AttachmentStorage, StudioStore};

/// Private product metadata. An ID only grants access in the session and Thread that issued it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostAttachmentAuthorization {
    pub authorization_id: String,
    pub session_id: String,
    pub thread_id: String,
    pub attachment_id: String,
    pub path: PathBuf,
    pub filename: String,
    pub byte_size: u64,
    pub modified: SystemTime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file_identity: Option<FileIdentity>,
}

/// 目录完整性校验只读取授权条目的归属事实；签发与原件校验仍在宿主。
impl pl_studio_storage::attachments::AttachmentAuthorization for HostAttachmentAuthorization {
    fn thread_id(&self) -> &str {
        &self.thread_id
    }

    fn session_id(&self) -> &str {
        &self.session_id
    }

    fn attachment_id(&self) -> &str {
        &self.attachment_id
    }

    fn authorization_id(&self) -> &str {
        &self.authorization_id
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum FileIdentity {
    Unix((u64, u64)),
    Windows {
        #[serde(rename = "volumeSerialNumber")]
        volume_serial_number: String,
        #[serde(rename = "fileId")]
        file_id: [u8; 16],
    },
}

/// A version sampled from the same open file that will supply the bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::studio) struct FileVersion {
    pub(in crate::studio) byte_size: u64,
    modified: SystemTime,
    identity: FileIdentity,
}

impl FileVersion {
    pub(in crate::studio) async fn read(file: &tokio::fs::File) -> Result<Self> {
        let metadata = file.metadata().await?;
        ensure!(regular_file(&metadata), "attachment must be a regular file");
        #[cfg(unix)]
        let identity = unix_identity(&metadata);
        #[cfg(windows)]
        let identity = {
            let file = file.try_clone().await?.into_std().await;
            tokio::task::spawn_blocking(move || windows_identity(&file)).await??
        };
        Ok(Self {
            byte_size: metadata.len(),
            modified: metadata.modified()?,
            identity,
        })
    }

    pub(in crate::studio) fn matches_path_metadata(&self, metadata: &Metadata) -> io::Result<bool> {
        let matches = regular_file(metadata)
            && metadata.len() == self.byte_size
            && metadata.modified()? == self.modified;
        #[cfg(unix)]
        let matches = matches && unix_identity(metadata) == self.identity;
        Ok(matches)
    }

    pub(in crate::studio) async fn verify(&self, file: &tokio::fs::File) -> Result<()> {
        ensure!(
            Self::read(file).await? == *self,
            "attachment source version changed"
        );
        Ok(())
    }

    pub(in crate::studio) fn same_file(&self, other: &Self) -> bool {
        self.identity == other.identity
    }
}

fn regular_file(metadata: &Metadata) -> bool {
    metadata.is_file() && !pl_tool::workspace::path_safety::is_link_or_reparse(metadata)
}

#[cfg(unix)]
fn unix_identity(metadata: &Metadata) -> FileIdentity {
    use std::os::unix::fs::MetadataExt;
    FileIdentity::Unix((metadata.dev(), metadata.ino()))
}

#[cfg(windows)]
fn windows_identity(file: &std::fs::File) -> io::Result<FileIdentity> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandleEx,
    };

    let mut info = FILE_ID_INFO::default();
    // SAFETY: `file` owns the live handle for the duration of the call. `info` is writable,
    // properly aligned and has the exact layout and size required by FileIdInfo.
    let success = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&raw mut info).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if success == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(FileIdentity::Windows {
        volume_serial_number: format!("{:016x}", info.VolumeSerialNumber),
        file_id: info.FileId.Identifier,
    })
}

impl HostAttachmentAuthorization {
    /// Checks the version sampled from the executor's actual range-read handle.
    pub(in crate::studio) fn matches_transfer_version(
        &self,
        version: &pl_remote_helper::fs::transfer::FileVersion,
    ) -> bool {
        let identity = match &self.file_identity {
            Some(FileIdentity::Unix((device, inode))) => format!("{device}:{inode}"),
            Some(FileIdentity::Windows {
                volume_serial_number,
                file_id,
            }) => {
                let Ok(volume) = u64::from_str_radix(volume_serial_number, 16) else {
                    return false;
                };
                format!("{volume}:{file_id:02x?}")
            }
            None => return false,
        };
        identity == version.identity
            && self.byte_size == version.size
            && self
                .modified
                .duration_since(SystemTime::UNIX_EPOCH)
                .is_ok_and(|time| time.as_nanos() == version.modified_nanos)
    }

    pub(in crate::studio) fn new(
        session_id: &str,
        thread_id: &str,
        attachment_id: &str,
        path: PathBuf,
        filename: String,
        version: &FileVersion,
    ) -> Result<Self> {
        ensure!(path.is_absolute(), "invalid Host attachment file");
        Ok(Self {
            authorization_id: uuid::Uuid::new_v4().to_string(),
            session_id: session_id.into(),
            thread_id: thread_id.into(),
            attachment_id: attachment_id.into(),
            path,
            filename,
            byte_size: version.byte_size,
            modified: version.modified,
            file_identity: Some(version.identity.clone()),
        })
    }

    pub(in crate::studio) async fn validate_source(&self) -> Result<()> {
        let identity = self
            .file_identity
            .clone()
            .context("Host attachment authorization has no file identity; attach the file again")?;
        let version = FileVersion {
            byte_size: self.byte_size,
            modified: self.modified,
            identity,
        };
        let current_path = tokio::fs::canonicalize(&self.path).await?;
        ensure!(current_path == self.path, "Host attachment target changed");
        let current = tokio::fs::symlink_metadata(&current_path).await?;
        ensure!(
            version.matches_path_metadata(&current)?,
            "Host attachment source version changed"
        );
        // Verify actual read access in addition to metadata access.
        let file = tokio::fs::File::open(&current_path).await?;
        version
            .verify(&file)
            .await
            .context("Host attachment source version changed")
    }
}

pub(in crate::studio) struct ComposerDestination {
    pub(in crate::studio) session_id: String,
    pub(in crate::studio) resources: PathBuf,
    pub(in crate::studio) resource_store: pl_studio_storage::resource_store::FileResourceStore,
    pub(in crate::studio) uploads: PathBuf,
    pub(in crate::studio) uploads_domain: AttachmentDomain,
    pub(in crate::studio) remote: bool,
    pub(in crate::studio) execution_root: PathBuf,
    pub(in crate::studio) upload_anchor: PathBuf,
}

impl StudioStore {
    /// Revalidates a previously issued Host source. Transfer owners must still validate/lease
    /// the resulting source version through the executor before starting or resuming a copy.
    pub async fn validate_host_attachment_authorization(
        &self,
        session_id: &str,
        thread_id: &str,
        authorization_id: &str,
    ) -> Result<HostAttachmentAuthorization> {
        let agent = self
            .product()
            .catalog()
            .agent_by_thread(thread_id)
            .context("unknown Thread")?;
        ensure!(
            agent.session_id == session_id && !agent.explicitly_closed,
            "Host attachment authority is outside the active session"
        );
        let session = self
            .product()
            .catalog()
            .get_session(session_id)
            .context("unknown session")?;
        ensure!(!session.archived, "Host attachment authority is archived");
        let authorization = self
            .attachment_authorizations(thread_id)
            .await?
            .into_iter()
            .find(|entry| {
                entry.authorization_id == authorization_id
                    && entry.session_id == session_id
                    && entry.thread_id == thread_id
            })
            .context("Host attachment authorization does not belong to this Thread")?;
        authorization.validate_source().await?;
        Ok(authorization)
    }

    /// Private transfer staging, outside both execution domains.
    pub fn session_transfer_staging_dir(&self, thread_id: &str) -> Result<PathBuf> {
        Ok(self
            .product()
            .registered_session_paths(thread_id)?
            .temp_dir()
            .join("transfers"))
    }

    /// Execution-side upload directory visible in the local Host domain.
    pub fn session_attachment_uploads_dir(&self, thread_id: &str) -> Result<PathBuf> {
        Ok(self.composer_destination(thread_id)?.uploads)
    }

    pub(in crate::studio) fn composer_destination(
        &self,
        thread_id: &str,
    ) -> Result<ComposerDestination> {
        let agent = self
            .product()
            .catalog()
            .agent_by_thread(thread_id)
            .context("unknown Thread")?;
        let session = self
            .product()
            .catalog()
            .get_session(&agent.session_id)
            .context("unknown session")?;
        let project = self
            .product()
            .workspaces()
            .get(&session.workspace_id)
            .context("unknown workspace")?;
        let remote = project.ssh_alias.is_some();
        let root = if remote {
            self.product()
                .paths()
                .host_execution_workspace(&session.workspace_id, thread_id)?
        } else {
            PathBuf::from(&session.workspace_path)
        };
        let files = if remote {
            pl_tool::workspace::SessionFiles::flat(thread_id)
        } else {
            pl_tool::workspace::SessionFiles::new(thread_id)
        };
        Ok(ComposerDestination {
            session_id: agent.session_id,
            resources: self.product().session_resources_dir(thread_id)?,
            resource_store: self.product().session_resources(thread_id)?,
            uploads: root.join(files.uploads()),
            uploads_domain: if remote {
                AttachmentDomain::Host
            } else {
                AttachmentDomain::Workspace
            },
            remote,
            upload_anchor: if remote {
                self.product().paths().home().to_owned()
            } else {
                root.clone()
            },
            execution_root: root,
        })
    }

    pub(in crate::studio) fn location_resolver(
        &self,
        thread_id: &str,
    ) -> Arc<dyn LocationResolver> {
        Arc::new(ThreadLocations {
            store: self.clone(),
            thread_id: thread_id.into(),
        })
    }
}

struct ThreadLocations {
    store: StudioStore,
    thread_id: String,
}

impl std::fmt::Debug for ThreadLocations {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThreadLocations")
            .field("thread_id", &self.thread_id)
            .finish_non_exhaustive()
    }
}

impl LocationResolver for ThreadLocations {
    fn availability(&self, source_id: &str) -> LocationAvailability {
        // ThreadModel supplies only source identities from the accepted Core media facts.
        // The actual catalog ownership and readability are checked before any path is disclosed.
        let eligible = source_id.starts_with("attachment-")
            || pl_studio_storage::resource_store::resource_key(source_id).is_ok();
        LocationAvailability {
            may_disclose: eligible,
            readable: eligible,
        }
    }

    fn resolve<'a>(
        &'a self,
        file: &'a FileFacts,
        cancellation: CancellationToken,
    ) -> BoxFuture<'a, Result<String, MethodFailure>> {
        Box::pin(async move {
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => Err(MethodFailure::Cancelled),
                result = self.location(file, cancellation.clone()) =>
                    result.map_err(|error| MethodFailure::UnavailableBeforeSend(error.into_boxed_dyn_error())),
            }
        })
    }
}

impl ThreadLocations {
    async fn location(&self, file: &FileFacts, cancellation: CancellationToken) -> Result<String> {
        let destination = self.store.composer_destination(&self.thread_id)?;
        let source_id = file.source_id.as_ref();
        let catalog = self.store.load_attachment_catalog(&self.thread_id).await?;
        let record = catalog
            .records
            .iter()
            .find(|record| match &record.storage {
                AttachmentStorage::Retained {
                    original,
                    normalized,
                    ..
                } => {
                    record.id == source_id
                        || normalized.as_ref().unwrap_or(original).id() == source_id
                }
                AttachmentStorage::Location { .. } => record.id == source_id,
                AttachmentStorage::Snapshot { resource_id, .. } => resource_id == source_id,
            })
            .context("attachment location does not belong to this Thread")?;
        match &record.storage {
            AttachmentStorage::Location {
                domain, locator_id, ..
            } => {
                self.legacy_location(file, &destination, *domain, locator_id)
                    .await
            }
            _ if destination.remote => {
                let authority = catalog
                    .host_authorizations
                    .iter()
                    .find(|entry| {
                        entry.attachment_id == record.id
                            && entry.path.starts_with(&destination.resources)
                    })
                    .context("missing SSH attachment authority")?;
                let checked = self
                    .store
                    .validate_host_attachment_authorization(
                        &destination.session_id,
                        &self.thread_id,
                        &authority.authorization_id,
                    )
                    .await?;
                location_note(
                    AttachmentDomain::Host,
                    Path::new(&checked.filename),
                    &checked.filename,
                    Some(&checked.authorization_id),
                )
            }
            _ => {
                let copy = destination.working_copy(record, &cancellation).await?;
                let note = copy.note(false)?;
                copy.accept();
                Ok(note)
            }
        }
    }

    async fn legacy_location(
        &self,
        file: &FileFacts,
        destination: &ComposerDestination,
        domain: AttachmentDomain,
        locator_id: &str,
    ) -> Result<String> {
        let source = match self
            .store
            .validate_host_attachment_authorization(
                &destination.session_id,
                &self.thread_id,
                locator_id,
            )
            .await
        {
            Ok(source) => source,
            Err(_) if file.phase == pl_model::attachment_delivery::Phase::Replay => {
                return Ok("(historical attachment unavailable)".into());
            }
            Err(error) => return Err(error),
        };
        location_note(
            domain,
            &source.path,
            &source.filename,
            (destination.remote && domain == AttachmentDomain::Host)
                .then_some(source.authorization_id.as_str()),
        )
    }
}

pub(in crate::studio) fn location_note(
    domain: AttachmentDomain,
    path: &Path,
    filename: &str,
    authorization_id: Option<&str>,
) -> Result<String> {
    let domain = match domain {
        AttachmentDomain::Host => "host",
        AttachmentDomain::Workspace => "workspace",
    };
    let location = serde_json::json!({
        "path": path.to_str().context("attachment path is not valid Unicode")?,
        "filename": filename,
        "authorization_id": authorization_id,
    });
    let mut message = format!("Attachment location (domain={domain}): {location}");
    if authorization_id.is_some() {
        message.push_str("\nUse transfer_file / anywork_transfer_file with source.kind=attached_source and this authorization_id to transfer it into the workspace.");
    }
    ensure!(
        message.len() <= 3072,
        "attachment location exceeds the disclosure budget"
    );
    Ok(message)
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn host_authority_rejects_replacement_with_the_same_size_and_mtime() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("chosen.txt");
        tokio::fs::write(&path, b"chosen").await?;
        let path = tokio::fs::canonicalize(path).await?;
        let chosen = tokio::fs::File::open(&path).await?;
        let version = FileVersion::read(&chosen).await?;
        let authorization = HostAttachmentAuthorization::new(
            "session",
            "thread",
            "file",
            path.clone(),
            "chosen.txt".into(),
            &version,
        )?;
        // The exact filesystem identity survives the persisted authorization.
        let authorization: HostAttachmentAuthorization =
            toml::from_str(&toml::to_string(&authorization)?)?;
        authorization.validate_source().await?;

        // Keep the original object alive so the filesystem cannot reuse its ID.
        tokio::fs::rename(&path, path.with_file_name("previous.txt")).await?;
        {
            use std::io::Write;
            let mut file = std::fs::File::create(&path)?;
            file.write_all(b"second")?;
            file.set_modified(version.modified)?;
        }
        let replacement = tokio::fs::File::open(&path).await?;
        let replacement_version = FileVersion::read(&replacement).await?;
        assert_eq!(replacement_version.byte_size, version.byte_size);
        assert_eq!(replacement_version.modified, version.modified);
        assert_ne!(replacement_version.identity, version.identity);
        let error = authorization.validate_source().await.unwrap_err();
        assert!(
            error.to_string().contains("source version changed"),
            "{error:#}"
        );
        Ok(())
    }
}
