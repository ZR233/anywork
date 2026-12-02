use std::{
    io::Cursor,
    path::{Path, PathBuf},
    sync::Arc,
};

use any_agent::context::ResourceReference;
use anyhow::{Context, Result, ensure};
use image::ImageReader;
use pl_model::attachment_delivery::{FileFacts, Phase};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    sync::Mutex,
};
use tokio_util::sync::CancellationToken;

use crate::{
    AttachmentDomain, AttachmentLocationLifetime, AttachmentOriginKind, AttachmentRecord,
    AttachmentStorage, ComposerAttachmentSource, HostAttachmentAuthorization,
    StudioAttachmentModality,
    resource_store::FileResourceStore,
    studio::{
        new_id,
        store::attachment::{
            authority::{ComposerDestination, FileVersion, location_note},
            normalize_image_attachment,
        },
    },
};

use super::{
    remote,
    staging::{MAX_COMPOSER_ATTACHMENTS, Operation, staged_path},
};

const SNIFF_BYTES: u64 = 8 * 1024;
const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;
const MAX_DECODE_PIXELS: u64 = 24_000_000;

pub(in crate::studio::runtime) struct PreparedSource {
    pub(in crate::studio::runtime) id: String,
    pub(in crate::studio::runtime) filename: String,
    pub(in crate::studio::runtime) facts: FileFacts,
    original: Source,
    normalized: Option<Arc<[u8]>>,
    original_len: u64,
    origin: AttachmentOriginKind,
    pub(in crate::studio::runtime) original_media_type: &'static str,
}

enum Source {
    File {
        lease: Box<Mutex<tokio::fs::File>>,
        version: FileVersion,
        host_path: Option<PathBuf>,
        _staged_path: Option<Arc<tempfile::TempPath>>,
    },
    Bytes(Arc<[u8]>),
}

impl Source {
    async fn open(
        path: &Path,
        host: bool,
        staged: Option<Arc<tempfile::TempPath>>,
    ) -> Result<Self> {
        ensure!(path.is_absolute(), "attachment path must be absolute");
        let canonical = tokio::fs::canonicalize(path).await?;
        let metadata = tokio::fs::symlink_metadata(&canonical).await?;
        ensure!(metadata.is_file(), "attachment must be a regular file");
        let lease = tokio::fs::File::open(&canonical).await?;
        let version = FileVersion::read(&lease).await?;
        ensure!(
            version.matches_path_metadata(&metadata)?,
            "attachment changed while opening"
        );
        Ok(Self::File {
            lease: Box::new(Mutex::new(lease)),
            version,
            host_path: host.then_some(canonical),
            _staged_path: staged,
        })
    }

    async fn prefix(&self) -> Result<(u64, Vec<u8>)> {
        match self {
            Self::Bytes(bytes) => Ok((
                bytes.len() as u64,
                bytes[..bytes.len().min(SNIFF_BYTES as usize)].to_vec(),
            )),
            Self::File { lease, version, .. } => {
                let mut lease = lease.lock().await;
                version.verify(&lease).await?;
                let mut prefix = Vec::new();
                (&mut *lease)
                    .take(SNIFF_BYTES)
                    .read_to_end(&mut prefix)
                    .await?;
                version.verify(&lease).await?;
                Ok((version.byte_size, prefix))
            }
        }
    }

    async fn read_bounded(&self, length: u64) -> Result<Arc<[u8]>> {
        let expected = usize::try_from(length)?;
        match self {
            Self::Bytes(bytes) => {
                ensure!(bytes.len() == expected, "attachment length changed");
                Ok(bytes.clone())
            }
            Self::File { lease, version, .. } => {
                let mut lease = lease.lock().await;
                version.verify(&lease).await?;
                lease.rewind().await?;
                let mut bytes = Vec::with_capacity(expected);
                (&mut *lease)
                    .take(length.saturating_add(1))
                    .read_to_end(&mut bytes)
                    .await?;
                version.verify(&lease).await?;
                ensure!(bytes.len() == expected, "attachment length changed");
                Ok(bytes.into())
            }
        }
    }

    async fn verify_version(&self) -> Result<()> {
        if let Self::File { lease, version, .. } = self {
            let lease = lease.lock().await;
            version.verify(&lease).await?;
        }
        Ok(())
    }
}

impl PreparedSource {
    pub(in crate::studio::runtime) async fn bytes(&self) -> Result<Arc<[u8]>> {
        if let Some(normalized) = &self.normalized {
            self.original.verify_version().await?;
            return Ok(normalized.clone());
        }
        self.original
            .read_bounded(self.facts.bytes.context("attachment has no direct bytes")?)
            .await
    }

    pub(in crate::studio::runtime) async fn retain(
        &self,
        store: &FileResourceStore,
        cancellation: CancellationToken,
    ) -> Result<ResourceReference> {
        let media_type = self
            .facts
            .media_type
            .as_deref()
            .context("attachment MIME missing")?;
        let reference = match (&self.normalized, &self.original) {
            (Some(bytes), _) => {
                self.original.verify_version().await?;
                store.retain_bytes(bytes.clone(), media_type).await?
            }
            (None, Source::Bytes(bytes)) => store.retain_bytes(bytes.clone(), media_type).await?,
            (None, Source::File { lease, version, .. }) => {
                let mut lease = lease.lock().await;
                version.verify(&lease).await?;
                lease.rewind().await?;
                let handle = lease.try_clone().await?.into_std().await;
                let reference = store
                    .retain_open_file(handle, media_type.into(), cancellation)
                    .await?;
                version.verify(&lease).await?;
                reference
            }
        };
        ensure!(
            Some(reference.byte_len()) == self.facts.bytes,
            "attachment changed while archiving"
        );
        Ok(reference)
    }

    pub(in crate::studio::runtime) fn host_authorization(
        &self,
        session_id: &str,
        thread_id: &str,
    ) -> Result<Option<HostAttachmentAuthorization>> {
        let Source::File {
            host_path: Some(path),
            version,
            ..
        } = &self.original
        else {
            return Ok(None);
        };
        Ok(Some(HostAttachmentAuthorization::new(
            session_id,
            thread_id,
            &self.id,
            path.clone(),
            self.filename.clone(),
            version,
        )?))
    }

    pub(in crate::studio::runtime) fn record(
        &self,
        thread_id: &str,
        storage: AttachmentStorage,
    ) -> Result<AttachmentRecord> {
        let (media_type, dimensions) = match storage {
            AttachmentStorage::Snapshot { .. } => (
                self.facts
                    .media_type
                    .as_deref()
                    .context("attachment MIME missing")?,
                self.facts.dimensions,
            ),
            AttachmentStorage::Location { .. } => (self.original_media_type, None),
        };
        let modality = match self.facts.modality {
            crate::AttachmentModality::Image => StudioAttachmentModality::Image,
            crate::AttachmentModality::Video => StudioAttachmentModality::Video,
            crate::AttachmentModality::File => StudioAttachmentModality::File,
        };
        Ok(AttachmentRecord {
            id: self.id.clone(),
            thread_id: thread_id.into(),
            modality,
            media_type: media_type.into(),
            filename: Some(self.filename.clone()),
            width: dimensions.map(|(width, _)| width),
            height: dimensions.map(|(_, height)| height),
            storage,
            created_at: crate::studio::unix_seconds(),
        })
    }

    pub(in crate::studio::runtime) fn position_storage(
        &self,
        location: &PreparedLocation,
    ) -> AttachmentStorage {
        AttachmentStorage::Location {
            domain: location.domain,
            locator_id: location.authorization.authorization_id.clone(),
            byte_size: Some(location.authorization.byte_size),
            origin_kind: self.origin,
            lifetime: if location.temporary.is_some() {
                AttachmentLocationLifetime::SessionTemporary
            } else {
                AttachmentLocationLifetime::External
            },
        }
    }

    pub(in crate::studio::runtime) async fn location(
        &self,
        destination: &ComposerDestination,
        thread_id: &str,
        cancellation: &CancellationToken,
    ) -> Result<PreparedLocation> {
        if let Some(authorization) = self.host_authorization(&destination.session_id, thread_id)? {
            authorization.validate_source().await?;
            return Ok(PreparedLocation {
                domain: AttachmentDomain::Host,
                authorization,
                temporary: None,
            });
        }
        let root = &destination.uploads;
        // The layout is obtained from the workspace/session binding and every managed
        // component is checked before creating the attachment's private directory.
        let anchor = &destination.upload_anchor;
        pl_tool::workspace::path_safety::validate_path_for_write_async(anchor, root).await?;
        tokio::fs::create_dir_all(root).await?;
        let root = tokio::fs::canonicalize(root).await?;
        let temporary = tempfile::Builder::new()
            .prefix("attachment-")
            .tempdir_in(&root)?;
        let path = temporary.path().join(&self.filename);
        let (file, pending) = tempfile::NamedTempFile::new_in(temporary.path())?.into_parts();
        let mut outfile = tokio::fs::File::from_std(file);
        let copy = async {
            let copied = match &self.original {
                Source::Bytes(bytes) => {
                    outfile.write_all(bytes).await?;
                    bytes.len() as u64
                }
                Source::File { lease, version, .. } => {
                    let mut lease = lease.lock().await;
                    version.verify(&lease).await?;
                    lease.rewind().await?;
                    let copied = tokio::io::copy(
                        &mut (&mut *lease).take(self.original_len.saturating_add(1)),
                        &mut outfile,
                    )
                    .await?;
                    version.verify(&lease).await?;
                    copied
                }
            };
            Ok::<_, anyhow::Error>(copied)
        };
        let len = tokio::select! {
            biased;
            _ = cancellation.cancelled() => anyhow::bail!("attachment preparation cancelled"),
            result = copy => result?,
        };
        ensure!(
            len == self.original_len,
            "attachment changed while materializing its location"
        );
        outfile.sync_all().await?;
        let staged_version = FileVersion::read(&outfile).await?;
        drop(outfile);
        let installed = path.clone();
        tokio::task::spawn_blocking(move || pending.persist_noclobber(installed)).await??;
        let path = tokio::fs::canonicalize(path).await?;
        let version = FileVersion::read(&tokio::fs::File::open(&path).await?).await?;
        ensure!(
            version.same_file(&staged_version) && version.byte_size == len,
            "attachment changed while publishing its location"
        );
        let authority = HostAttachmentAuthorization::new(
            &destination.session_id,
            thread_id,
            &self.id,
            path,
            self.filename.clone(),
            &version,
        )?;
        Ok(PreparedLocation {
            domain: destination.uploads_domain,
            authorization: authority,
            temporary: Some(temporary),
        })
    }
}

pub(in crate::studio::runtime) struct PreparedLocation {
    pub(in crate::studio::runtime) domain: AttachmentDomain,
    pub(in crate::studio::runtime) authorization: HostAttachmentAuthorization,
    pub(in crate::studio::runtime) temporary: Option<tempfile::TempDir>,
}

impl PreparedLocation {
    pub(in crate::studio::runtime) fn note(&self, remote: bool) -> Result<String> {
        location_note(
            self.domain,
            &self.authorization.path,
            &self.authorization.filename,
            (remote && self.domain == AttachmentDomain::Host)
                .then_some(self.authorization.authorization_id.as_str()),
        )
    }
}

pub(in crate::studio::runtime) async fn sources(
    operation: &Operation,
    inputs: &[ComposerAttachmentSource],
) -> Result<Vec<PreparedSource>> {
    ensure!(
        inputs.len() <= MAX_COMPOSER_ATTACHMENTS,
        "too many Composer attachments"
    );
    let mut result = Vec::with_capacity(inputs.len());
    for (slot, input) in inputs.iter().enumerate() {
        let source = tokio::select! {
            biased;
            _ = operation.cancellation.cancelled() => anyhow::bail!("attachment preparation cancelled"),
            result = prepare_source(operation, slot, input) => result?,
        };
        result.push(source);
    }
    Ok(result)
}

async fn prepare_source(
    operation: &Operation,
    slot: usize,
    input: &ComposerAttachmentSource,
) -> Result<PreparedSource> {
    let origin = match input {
        ComposerAttachmentSource::LocalFile { .. } => AttachmentOriginKind::HostFile,
        ComposerAttachmentSource::Bytes { .. } => AttachmentOriginKind::Memory,
        ComposerAttachmentSource::RemoteUrl { .. } => AttachmentOriginKind::RemoteUrl,
        ComposerAttachmentSource::SourceRef { .. } => AttachmentOriginKind::HttpUpload,
        ComposerAttachmentSource::Retained { .. } => AttachmentOriginKind::Retained,
    };
    let (filename, original) = match input {
        ComposerAttachmentSource::LocalFile { path, .. } => {
            // The local picker/drop caller keeps its OS security scope open through this operation.
            // A bookmark alone cannot grant server-side path access.
            let filename = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("attachment");
            (filename.to_string(), Source::open(path, true, None).await?)
        }
        ComposerAttachmentSource::Bytes { filename, bytes } => {
            (filename.clone(), Source::Bytes(bytes.clone()))
        }
        ComposerAttachmentSource::RemoteUrl { url, filename } => {
            let parsed = url::Url::parse(url)?;
            let name = parsed
                .path_segments()
                .and_then(|mut segments| segments.next_back())
                .unwrap_or("attachment");
            let bytes =
                remote::fetch_remote_snapshot(url, remote::MAX_GENERIC_SOURCE_BYTES).await?;
            (
                filename.clone().unwrap_or_else(|| name.into()),
                Source::Bytes(bytes.into()),
            )
        }
        ComposerAttachmentSource::SourceRef { source_ref } => {
            let (filename, lease) = operation.source(slot, source_ref)?;
            (
                filename,
                Source::open(&staged_path(&lease), false, Some(lease)).await?,
            )
        }
        ComposerAttachmentSource::Retained {
            store,
            reference,
            filename,
        } => {
            let lease = store
                .verified_file(reference.clone(), operation.cancellation.clone())
                .await?;
            let lease = tokio::fs::File::from_std(lease);
            let version = FileVersion::read(&lease).await?;
            (
                filename.clone(),
                Source::File {
                    lease: Box::new(Mutex::new(lease)),
                    version,
                    host_path: None,
                    _staged_path: None,
                },
            )
        }
    };
    let filename = safe_filename(&filename);
    let (len, prefix) = original.prefix().await?;
    let (modality, original_media_type, image) = sniff(&filename, &prefix);
    let mut media_type = original_media_type;
    let mut dimensions = None;
    let mut normalized = None;
    let mut bytes = Some(len);
    if let Some(format) = image {
        bytes = None;
        if len <= MAX_IMAGE_BYTES {
            let bounded = original.read_bounded(len).await?;
            let media = media_type;
            let normalized_image =
                tokio::task::spawn_blocking(move || normalize_image(format, media, bounded))
                    .await??;
            if let Some(image) = normalized_image {
                media_type = image.media_type;
                dimensions = Some(image.dimensions);
                bytes = Some(image.bytes.len() as u64);
                normalized = Some(image.bytes.into());
            }
        }
    }
    let id = new_id("attachment");
    Ok(PreparedSource {
        filename,
        facts: FileFacts {
            slot,
            source_id: Arc::from(id.as_str()),
            phase: Phase::FirstSend,
            modality: modality.into(),
            media_type: Some(Arc::from(media_type)),
            bytes,
            dimensions,
            has_safe_url: false,
            may_disclose_location: true,
            has_readable_location: true,
        },
        id,
        original,
        normalized,
        original_len: len,
        original_media_type,
        origin,
    })
}

fn normalize_image(
    format: image::ImageFormat,
    media_type: &'static str,
    bytes: Arc<[u8]>,
) -> Result<Option<crate::studio::store::attachment::NormalizedImageAttachment>> {
    let header = ImageReader::with_format(Cursor::new(&bytes), format).into_dimensions();
    let Ok((width, height)) = header else {
        return Ok(None);
    };
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_DECODE_PIXELS {
        return Ok(None);
    }
    let mut reader = ImageReader::with_format(Cursor::new(&bytes), format);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(192 * 1024 * 1024);
    reader.limits(limits);
    let Ok(image) = reader.decode() else {
        return Ok(None);
    };
    normalize_image_attachment(media_type, bytes.to_vec(), image).map(Some)
}

fn sniff(
    name: &str,
    prefix: &[u8],
) -> (
    StudioAttachmentModality,
    &'static str,
    Option<image::ImageFormat>,
) {
    use StudioAttachmentModality::{File, Image, Video};
    let image_type = match image::guess_format(prefix).ok() {
        Some(format @ image::ImageFormat::Png) => Some((format, "image/png")),
        Some(format @ image::ImageFormat::Jpeg) => Some((format, "image/jpeg")),
        Some(format @ image::ImageFormat::Gif) => Some((format, "image/gif")),
        Some(format @ image::ImageFormat::WebP) => Some((format, "image/webp")),
        _ => None,
    };
    if let Some((format, media)) = image_type {
        return (Image, media, Some(format));
    }
    if prefix.get(4..8) == Some(b"ftyp") {
        let mime = if name.to_ascii_lowercase().ends_with(".mov") {
            "video/quicktime"
        } else {
            "video/mp4"
        };
        return (Video, mime, None);
    }
    if prefix.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        return (Video, "video/webm", None);
    }
    let mime = if prefix.starts_with(b"%PDF-") {
        "application/pdf"
    } else if prefix.starts_with(b"PK\x03\x04") {
        "application/zip"
    } else if !prefix.contains(&0) && std::str::from_utf8(prefix).is_ok() {
        "text/plain"
    } else {
        "application/octet-stream"
    };
    (File, mime, None)
}

pub(in crate::studio::runtime) fn safe_filename(filename: &str) -> String {
    let clean: String = filename
        .chars()
        .take(100)
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let clean = clean.trim_matches(['.', ' ']);
    let stem = clean
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    if clean.is_empty()
        || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit())
        || clean.len() > 200
    {
        return "attachment".into();
    }
    clean.into()
}

pub(in crate::studio::runtime) fn input_fingerprint(
    text: &str,
    attachments: &[ComposerAttachmentSource],
) -> String {
    let mut hash = Sha256::new();
    let mut part = |bytes: &[u8]| {
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    part(text.as_bytes());
    for input in attachments {
        match input {
            ComposerAttachmentSource::SourceRef { source_ref } => {
                part(b"source-ref");
                part(source_ref.as_bytes());
            }
            ComposerAttachmentSource::LocalFile {
                path,
                security_bookmark,
            } => {
                part(b"local-file");
                part(path.as_os_str().as_encoded_bytes());
                part(security_bookmark.as_deref().unwrap_or_default());
            }
            ComposerAttachmentSource::Bytes { filename, bytes } => {
                part(b"bytes");
                part(filename.as_bytes());
                part(bytes);
            }
            ComposerAttachmentSource::RemoteUrl { url, filename } => {
                part(b"url");
                part(url.as_bytes());
                part(filename.as_deref().unwrap_or_default().as_bytes());
            }
            ComposerAttachmentSource::Retained {
                reference,
                filename,
                ..
            } => {
                part(b"retained");
                part(reference.id().as_bytes());
                part(reference.content_digest().as_bytes());
                part(filename.as_bytes());
            }
        }
    }
    hex::encode(hash.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn direct_delivery_rejects_an_equal_length_rewrite_after_source_preparation() -> Result<()>
    {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("source.txt");
        let mut writer = std::fs::File::create(&path)?;
        std::io::Write::write_all(&mut writer, b"old text")?;
        let original_time =
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        writer.set_modified(original_time)?;
        let inputs = [ComposerAttachmentSource::LocalFile {
            path: path.clone(),
            security_bookmark: None,
        }];
        let operation =
            super::super::staging::AttachmentStaging::default().begin("source-version", &inputs)?;
        let prepared = sources(&operation, &inputs).await?;
        assert_eq!(&*prepared[0].bytes().await?, b"old text");

        std::io::Seek::rewind(&mut writer)?;
        std::io::Write::write_all(&mut writer, b"new text")?;
        writer.set_modified(original_time + std::time::Duration::from_secs(2))?;
        drop(writer);
        let error = prepared[0].bytes().await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("attachment source version changed"),
            "{error:#}"
        );
        Ok(())
    }
}
