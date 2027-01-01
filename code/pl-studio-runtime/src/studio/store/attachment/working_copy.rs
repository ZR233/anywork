//! Materialize a disposable execution-side copy without exposing the resource store to tools.
use std::{io::ErrorKind, path::Path};

use anyhow::{Context, Result, ensure};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use super::authority::{
    ComposerDestination, FileVersion, HostAttachmentAuthorization, location_note,
};
use crate::{AttachmentDomain, AttachmentRecord, AttachmentStorage};

pub(in crate::studio) struct WorkingCopy {
    pub domain: AttachmentDomain,
    pub authorization: HostAttachmentAuthorization,
    pub temporary: Option<tempfile::TempDir>,
}

impl WorkingCopy {
    pub fn note(&self, remote: bool) -> Result<String> {
        location_note(
            self.domain,
            &self.authorization.path,
            &self.authorization.filename,
            remote.then_some(self.authorization.authorization_id.as_str()),
        )
    }

    pub fn accept(self) -> HostAttachmentAuthorization {
        if let Some(directory) = self.temporary {
            let _ = directory.keep();
        }
        self.authorization
    }
}

impl ComposerDestination {
    /// SSH transfers read from the retained original even after cleanup of the execution pool.
    pub async fn archive_authority(
        &self,
        record: &AttachmentRecord,
        cancel: &CancellationToken,
    ) -> Result<HostAttachmentAuthorization> {
        let AttachmentStorage::Retained { original, .. } = &record.storage else {
            anyhow::bail!("expected retained attachment")
        };
        let key = pl_studio_storage::resource_store::resource_key(original.id())?;
        let file = self
            .resource_store
            .open_file(original.clone(), cancel.clone())
            .await?;
        let version = FileVersion::read(&tokio::fs::File::from_std(file)).await?;
        HostAttachmentAuthorization::new(
            &self.session_id,
            &record.thread_id,
            &record.id,
            self.resources.join(key),
            filename(record)?.to_owned(),
            &version,
        )
    }

    pub async fn working_copy(
        &self,
        record: &AttachmentRecord,
        cancel: &CancellationToken,
    ) -> Result<WorkingCopy> {
        let original = match &record.storage {
            AttachmentStorage::Retained { original, .. } => original.clone(),
            AttachmentStorage::Snapshot {
                resource_id,
                byte_size,
            } => any_agent::context::ResourceReference::new(
                resource_id.clone(),
                *byte_size,
                record.media_type.clone(),
            )?,
            AttachmentStorage::Location { .. } => {
                anyhow::bail!("external locations have no retained original")
            }
        };
        let name = filename(record)?;
        let key = pl_studio_storage::resource_store::resource_key(original.id())?;
        let path = self.uploads.join(key).join(name);
        pl_tool::workspace::path_safety::validate_path_for_write_async(&self.upload_anchor, &path)
            .await?;
        let mut temporary = None;
        let mut published = None;
        if !tokio::fs::try_exists(&path).await? {
            let file = self
                .resource_store
                .open_file(original.clone(), cancel.clone())
                .await?;
            tokio::fs::create_dir_all(&self.uploads).await?;
            match tempfile::Builder::new()
                .prefix(key)
                .rand_bytes(0)
                .tempdir_in(&self.uploads)
            {
                Ok(directory) => temporary = Some(directory),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
            pl_tool::workspace::path_safety::validate_path_for_write_async(
                &self.upload_anchor,
                &path,
            )
            .await?;
            let publish_parent = path.parent().context("missing uploads directory")?;
            #[cfg(windows)]
            // tempfile's Windows persist_noclobber uses MoveFileExW; canonical paths avoid its
            // failure on long ordinary paths when the parent itself is valid. Keep OS
            // canonicalization here: it resolves filesystem identity, while the shared
            // windows_path contract only covers lexical spellings (design/30-local-paths.md).
            let publish_parent = tokio::fs::canonicalize(publish_parent).await?;
            let target = publish_parent.join(name);
            let mut source =
                tokio::fs::File::from_std(file).take(original.byte_len().saturating_add(1));
            let (file, pending) = tempfile::NamedTempFile::new_in(publish_parent)?.into_parts();
            let mut output = tokio::fs::File::from_std(file);
            let copied = tokio::select! {
                biased;
                _ = cancel.cancelled() => anyhow::bail!("attachment preparation cancelled"),
                result = tokio::io::copy(&mut source, &mut output) => result?,
            };
            ensure!(
                copied == original.byte_len(),
                "attachment changed while copying"
            );
            output.flush().await?;
            let staged = FileVersion::read(&output).await?;
            drop(output);
            match tokio::task::spawn_blocking(move || pending.persist_noclobber(target)).await? {
                Ok(()) => published = Some(staged),
                Err(error) if error.error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        pl_tool::workspace::path_safety::validate_path_for_write_async(&self.upload_anchor, &path)
            .await?;
        let metadata = tokio::fs::symlink_metadata(&path).await?;
        ensure!(metadata.is_file(), "invalid attachment working copy");
        let version = FileVersion::read(&tokio::fs::File::open(&path).await?).await?;
        ensure!(
            version.matches_path_metadata(&metadata)?
                && published
                    .is_none_or(|staged| version.same_file(&staged)
                        && version.byte_size == original.byte_len()),
            "attachment changed while opening"
        );
        let authorization = HostAttachmentAuthorization::new(
            &self.session_id,
            &record.thread_id,
            &record.id,
            tokio::fs::canonicalize(&path).await?,
            name.to_owned(),
            &version,
        )?;
        Ok(WorkingCopy {
            domain: self.uploads_domain,
            authorization,
            temporary,
        })
    }
}

fn filename(record: &AttachmentRecord) -> Result<&str> {
    let name = record.filename.as_deref().unwrap_or("attachment");
    ensure!(
        Path::new(name).file_name() == Some(name.as_ref()) && !name.contains(['/', '\\', ':']),
        "invalid attachment filename"
    );
    Ok(name)
}
