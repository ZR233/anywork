use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex, Weak},
};

use crate::{AttachmentPresentationStorage, AttachmentStorage, ThreadAttachment};
use anyhow::{Context, Result, bail};
use image::GenericImageView;

use crate::studio::records::AttachmentRecord;
use crate::studio::store::StudioStore;

pub(in crate::studio) mod authority;
pub(in crate::studio) mod catalog_schema;

pub(in crate::studio) const ATTACHMENT_CATALOG_SCHEMA_VERSION: u32 = 4;

#[derive(Default)]
pub(super) struct AttachmentCatalogLocks {
    by_thread: Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
    #[cfg(test)]
    write_pause: crate::studio::io_pause::IoPause,
    #[cfg(all(test, target_os = "linux"))]
    write_fault: Mutex<Option<(String, AttachmentWriteFault)>>,
}

#[cfg(all(test, target_os = "linux"))]
#[derive(Clone, Copy)]
pub(in crate::studio) enum AttachmentWriteFault {
    BeforeReplace,
    AfterReplace { fail_restore: bool },
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::studio) struct AttachmentCatalog {
    pub(in crate::studio) schema_version: u32,
    pub(in crate::studio) thread_id: String,
    pub(in crate::studio) records: Vec<AttachmentRecord>,
    #[serde(default)]
    pub(in crate::studio) host_authorizations: Vec<crate::HostAttachmentAuthorization>,
}

/// Retains the catalog's reader/writer gate until the actor accepts the input or rollback ends.
#[must_use = "retain the publication until the actor receipt or rollback"]
pub(in crate::studio) struct AttachmentPublication<'a> {
    store: &'a StudioStore,
    previous: AttachmentCatalog,
    _gate: tokio::sync::OwnedMutexGuard<()>,
}

/// The catalog may still contain the attempted publication. Callers must retain its objects.
#[derive(Debug, thiserror::Error)]
#[error("attachment catalog write failed and restoration could not be confirmed")]
pub(in crate::studio) struct AttachmentPublicationUncertain {
    #[source]
    write: anyhow::Error,
    recovery: anyhow::Error,
}

impl AttachmentPublication<'_> {
    pub(in crate::studio) async fn rollback(self) -> Result<()> {
        self.store.save_attachment_catalog(&self.previous).await
    }
}

impl StudioStore {
    #[cfg(test)]
    pub(in crate::studio) fn attachment_write_pause(&self) -> &crate::studio::io_pause::IoPause {
        &self.attachment_locks.write_pause
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(in crate::studio) fn fail_attachment_write(
        &self,
        thread_id: &str,
        fault: AttachmentWriteFault,
    ) {
        let previous = self
            .attachment_locks
            .write_fault
            .lock()
            .unwrap()
            .replace((thread_id.into(), fault));
        assert!(previous.is_none());
    }

    async fn lock_attachment_catalog(&self, thread_id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let gate = {
            let mut locks = self.attachment_locks.by_thread.lock().unwrap();
            if let Some(gate) = locks.get(thread_id).and_then(Weak::upgrade) {
                gate
            } else {
                locks.retain(|_, lock| lock.strong_count() != 0);
                let gate = Arc::new(tokio::sync::Mutex::new(()));
                locks.insert(thread_id.to_owned(), Arc::downgrade(&gate));
                gate
            }
        };
        gate.lock_owned().await
    }

    /// Lists attachments with session-relative blob references. Use the materialization methods
    /// to read their bytes; the returned references are independent of the process working directory.
    pub async fn list_thread_attachments(&self, thread_id: &str) -> Result<Vec<AttachmentRecord>> {
        let _guard = self.lock_attachment_catalog(thread_id).await;
        Ok(self.load_attachment_catalog(thread_id).await?.records)
    }

    /// Resolves an exact Location record for its owning Thread. Snapshots have no Location.
    pub async fn thread_attachment_location(
        &self,
        thread_id: &str,
        attachment_id: &str,
    ) -> Result<Option<crate::ThreadAttachmentLocation>> {
        let catalog = {
            let _guard = self.lock_attachment_catalog(thread_id).await;
            self.load_attachment_catalog(thread_id).await?
        };
        let record = catalog
            .records
            .iter()
            .find(|record| record.id == attachment_id)
            .context("attachment does not belong to Thread")?;
        let AttachmentStorage::Location {
            domain, locator_id, ..
        } = &record.storage
        else {
            return Ok(None);
        };
        let owner = self
            .catalog()
            .agent_by_thread(thread_id)
            .context("unknown attachment Thread")?;
        let authority = catalog
            .host_authorizations
            .iter()
            .find(|entry| {
                entry.authorization_id == *locator_id
                    && entry.attachment_id == attachment_id
                    && entry.thread_id == thread_id
                    && entry.session_id == owner.session_id
            })
            .context("attachment location authority is missing")?;
        let display_path = authority
            .path
            .to_str()
            .context("attachment path is not valid Unicode")?
            .to_owned();
        let is_local = match domain {
            crate::AttachmentDomain::Host => true,
            crate::AttachmentDomain::Workspace => {
                let destination = self.composer_destination(thread_id)?;
                !destination.remote && authority.path.starts_with(&destination.execution_root)
            }
        };
        let local_path = if is_local && authority.validate_source().await.is_ok() {
            Some(display_path.clone())
        } else {
            None
        };
        Ok(Some(crate::ThreadAttachmentLocation {
            domain: *domain,
            display_path,
            local_path,
        }))
    }

    pub(super) async fn attachment_authorizations(
        &self,
        thread_id: &str,
    ) -> Result<Vec<crate::HostAttachmentAuthorization>> {
        let _guard = self.lock_attachment_catalog(thread_id).await;
        Ok(self
            .load_attachment_catalog(thread_id)
            .await?
            .host_authorizations)
    }

    pub(in crate::studio) async fn record_attachments(
        &self,
        thread_id: &str,
        records: Vec<AttachmentRecord>,
        authorizations: Vec<crate::HostAttachmentAuthorization>,
    ) -> Result<Option<AttachmentPublication<'_>>> {
        if records.is_empty() && authorizations.is_empty() {
            return Ok(None);
        }
        let gate = self.lock_attachment_catalog(thread_id).await;
        let previous = self.load_attachment_catalog(thread_id).await?;
        #[cfg(test)]
        self.attachment_write_pause().reach(thread_id).await;
        let mut catalog = previous.clone();
        catalog.records.extend(records);
        catalog.host_authorizations.extend(authorizations);
        if let Err(write) = self.save_attachment_catalog(&catalog).await {
            // A directory sync error can follow replacement. Resolve the installed contents
            // under this same gate before the caller releases any of the new objects.
            let recovery = match self.load_attachment_catalog(thread_id).await {
                Ok(observed) if observed == previous => return Err(write),
                Ok(observed) if observed == catalog => {
                    match self.save_attachment_catalog(&previous).await {
                        Ok(()) => return Err(write),
                        Err(restore) => restore.context("restore previous attachment catalog"),
                    }
                }
                Ok(_) => anyhow::anyhow!("attachment catalog changed outside the publication"),
                Err(observe) => observe.context("verify installed attachment catalog"),
            };
            let error = AttachmentPublicationUncertain { write, recovery };
            tracing::error!(
                %thread_id,
                write = %format_args!("{:#}", error.write),
                recovery = %format_args!("{:#}", error.recovery),
                "Attachment catalog write could not be settled"
            );
            return Err(error.into());
        }
        Ok(Some(AttachmentPublication {
            store: self,
            previous,
            _gate: gate,
        }))
    }

    pub async fn load_attachments(
        &self,
        thread_id: &str,
        attachment_ids: &[String],
    ) -> Result<Vec<AttachmentRecord>> {
        if attachment_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut records = self.list_thread_attachments(thread_id).await?;
        let mut ordered = Vec::with_capacity(attachment_ids.len());
        let mut seen = std::collections::BTreeSet::new();
        for attachment_id in attachment_ids {
            if !seen.insert(attachment_id) {
                bail!("duplicate attachment id: {attachment_id}");
            }
            let index = records
                .iter()
                .position(|record| record.id == *attachment_id)
                .with_context(|| format!("attachment {attachment_id} does not belong to Thread"))?;
            ordered.push(records.swap_remove(index));
        }
        Ok(ordered)
    }

    pub(crate) async fn attachment_resource(
        &self,
        thread_id: &str,
        resource_id: &str,
    ) -> Result<Option<crate::resource_store::ResourceReference>> {
        Ok(self
            .list_thread_attachments(thread_id)
            .await?
            .iter()
            .filter_map(attachment_content_ref)
            .find(|reference| reference.id() == resource_id))
    }

    pub(crate) async fn read_attachment_bytes(
        &self,
        thread_id: &str,
        attachment_id: &str,
    ) -> Result<(Vec<u8>, String)> {
        use any_agent::context::ResourceReader;
        let record = self
            .load_attachments(thread_id, &[attachment_id.into()])
            .await?
            .pop()
            .context("attachment is unavailable")?;
        let reference = attachment_content_ref(&record)
            .ok_or_else(|| crate::StudioError::invalid_argument("位置附件没有归档预览。"))?;
        let media_type = reference.media_type().to_owned();
        let bytes = self
            .session_resources(thread_id)?
            .read(reference, Default::default())
            .await?;
        Ok((bytes.to_vec(), media_type))
    }

    async fn load_attachment_catalog(&self, thread_id: &str) -> Result<AttachmentCatalog> {
        let session = self.registered_session_paths(thread_id)?;
        let path = session.attachments_catalog();
        super::session_layout::safe_path(&self.paths, &path).await?;
        match tokio::fs::read_to_string(&path).await {
            Ok(content) => {
                let upgraded =
                    catalog_schema::prepare_v3(&path, &content, &session.resources_dir())?;
                let catalog = if let Some(catalog) = &upgraded {
                    catalog.clone()
                } else {
                    catalog_schema::decode(&path, &content)?
                };
                self.validate_attachments(&session, &catalog)
                    .await
                    .map_err(|error| {
                        crate::toml_schema::migration_error(
                            &path,
                            "attachment-catalog",
                            Some(catalog.schema_version),
                            ATTACHMENT_CATALOG_SCHEMA_VERSION,
                            "validate",
                            error,
                        )
                    })?;
                if upgraded.is_some() {
                    catalog_schema::backup_v3(&path, content.as_bytes())?;
                    write_migrated_attachment_catalog(&path, &catalog).await?;
                }
                Ok(catalog)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(AttachmentCatalog {
                schema_version: ATTACHMENT_CATALOG_SCHEMA_VERSION,
                thread_id: thread_id.into(),
                records: Vec::new(),
                host_authorizations: Vec::new(),
            }),
            Err(error) => Err(error.into()),
        }
    }

    async fn validate_attachments(
        &self,
        session: &crate::studio::paths::SessionPaths,
        catalog: &AttachmentCatalog,
    ) -> Result<()> {
        anyhow::ensure!(
            catalog.thread_id == session.thread_id(),
            "attachment catalog identity mismatch"
        );
        let session_id = self
            .catalog()
            .agent_by_thread(session.thread_id())
            .context("unknown Thread")?
            .session_id;
        let mut authorities = std::collections::BTreeMap::new();
        for authority in &catalog.host_authorizations {
            anyhow::ensure!(
                authority.thread_id == catalog.thread_id
                    && authority.session_id == session_id
                    && authority.path.is_absolute()
                    && uuid::Uuid::parse_str(&authority.authorization_id).is_ok()
                    && authorities
                        .insert(
                            authority.authorization_id.as_str(),
                            authority.attachment_id.as_str()
                        )
                        .is_none(),
                "attachment authorization identity mismatch"
            );
        }
        let mut ids = std::collections::BTreeSet::new();
        for record in &catalog.records {
            anyhow::ensure!(
                record.thread_id == catalog.thread_id && ids.insert(record.id.as_str()),
                "attachment identity mismatch"
            );
            match &record.storage {
                AttachmentStorage::Snapshot { resource_id, .. } => {
                    self.validate_attachment_resource(session, resource_id)
                        .await?;
                }
                AttachmentStorage::Location {
                    locator_id,
                    preview,
                    ..
                } => {
                    anyhow::ensure!(
                        authorities.get(locator_id.as_str()) == Some(&record.id.as_str()),
                        "attachment location authority is missing"
                    );
                    if let Some(preview) = preview {
                        anyhow::ensure!(
                            record.modality == crate::StudioAttachmentModality::Image
                                && preview.byte_size > 0
                                && preview.byte_size <= MAX_PREVIEW_BYTES as u64
                                && is_common_image_media_type(&preview.media_type),
                            "invalid attachment preview metadata"
                        );
                        self.validate_attachment_resource(session, &preview.resource_id)
                            .await?;
                    }
                }
            }
        }
        Ok(())
    }

    async fn validate_attachment_resource(
        &self,
        session: &crate::studio::paths::SessionPaths,
        resource_id: &str,
    ) -> Result<()> {
        let path = session
            .resources_dir()
            .join(crate::resource_store::resource_key(resource_id)?);
        super::session_layout::safe_path(&self.paths, &path).await
    }

    async fn save_attachment_catalog(&self, catalog: &AttachmentCatalog) -> Result<()> {
        let session = self.registered_session_paths(&catalog.thread_id)?;
        self.validate_attachments(&session, catalog).await?;
        tokio::fs::create_dir_all(session.root()).await?;
        #[cfg(all(test, target_os = "linux"))]
        let fault = self.take_attachment_write_fault(&catalog.thread_id);
        #[cfg(all(test, target_os = "linux"))]
        if matches!(fault, Some(AttachmentWriteFault::BeforeReplace)) {
            return Err(std::io::Error::other(
                "injected attachment catalog failure before replace",
            )
            .into());
        }
        write_migrated_attachment_catalog(&session.attachments_catalog(), catalog).await?;
        #[cfg(all(test, target_os = "linux"))]
        if matches!(fault, Some(AttachmentWriteFault::AfterReplace { .. })) {
            return Err(std::io::Error::other(
                "injected attachment catalog directory sync failure",
            )
            .into());
        }
        Ok(())
    }

    #[cfg(all(test, target_os = "linux"))]
    fn take_attachment_write_fault(&self, thread_id: &str) -> Option<AttachmentWriteFault> {
        let mut faults = self.attachment_locks.write_fault.lock().unwrap();
        let (owner, fault) = faults.as_mut()?;
        if owner.as_str() != thread_id {
            return None;
        }
        let fault = *fault;
        if matches!(
            fault,
            AttachmentWriteFault::AfterReplace { fail_restore: true }
        ) {
            *faults = Some((thread_id.into(), AttachmentWriteFault::BeforeReplace));
        } else {
            *faults = None;
        }
        Some(fault)
    }
}

pub(in crate::studio) async fn write_migrated_attachment_catalog(
    path: &Path,
    catalog: &AttachmentCatalog,
) -> Result<()> {
    let contents = catalog_schema::encode(catalog)?.into_bytes();
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        pl_tool::workspace::write_file_atomically(&path, &contents)
    })
    .await??;
    Ok(())
}

pub(super) const MAX_IMAGE_SIDE: u32 = 2000;
pub(super) const MAX_BASE64_IMAGE_BYTES: usize = 5 * 1024 * 1024;
const MAX_PREVIEW_SIDE: u32 = 1280;
const MAX_PREVIEW_BYTES: usize = 512 * 1024;
const JPEG_COMPRESSION_QUALITIES: [u8; 6] = [85, 75, 65, 55, 45, 35];
const JPEG_COMPRESSION_MAX_SIDES: [u32; 6] = [2000, 1600, 1280, 1024, 768, 512];

pub(in crate::studio) struct EncodedImageAttachment {
    pub(in crate::studio) media_type: &'static str,
    pub(in crate::studio) bytes: Arc<[u8]>,
    pub(in crate::studio) dimensions: (u32, u32),
}

pub(in crate::studio) fn normalize_image_attachment(
    media_type: &'static str,
    bytes: Arc<[u8]>,
    decoded_image: &image::DynamicImage,
) -> Result<EncodedImageAttachment> {
    let dimensions = decoded_image.dimensions();
    if dimensions.0.max(dimensions.1) <= MAX_IMAGE_SIDE {
        let (media_type, candidate) = if is_common_image_media_type(media_type) {
            (media_type, Some(bytes))
        } else {
            ("image/png", try_encode_png(decoded_image).map(Arc::from))
        };
        if let Some(bytes) = candidate.filter(|bytes| model_image_size_fits(bytes.len())) {
            return Ok(EncodedImageAttachment {
                media_type,
                bytes,
                dimensions,
            });
        }
    }

    compress_image_attachment(decoded_image, MAX_IMAGE_SIDE, model_image_size_fits)
}

/// Derives a bounded presentation image from bytes already decoded under Composer limits.
pub(in crate::studio) fn prepare_image_preview_bytes(
    source: &EncodedImageAttachment,
    decoded_image: &image::DynamicImage,
) -> Result<EncodedImageAttachment> {
    let (width, height) = source.dimensions;
    if width.max(height) <= MAX_PREVIEW_SIDE && source.bytes.len() <= MAX_PREVIEW_BYTES {
        return Ok(EncodedImageAttachment {
            media_type: source.media_type,
            bytes: source.bytes.clone(),
            dimensions: source.dimensions,
        });
    }
    let thumbnail;
    let candidate = if decoded_image.width().max(decoded_image.height()) > MAX_PREVIEW_SIDE {
        thumbnail = decoded_image.thumbnail(MAX_PREVIEW_SIDE, MAX_PREVIEW_SIDE);
        &thumbnail
    } else {
        decoded_image
    };
    if candidate.color().has_alpha()
        && let Some(bytes) =
            try_encode_png(candidate).filter(|bytes| bytes.len() <= MAX_PREVIEW_BYTES)
    {
        return Ok(EncodedImageAttachment {
            media_type: "image/png",
            bytes: bytes.into(),
            dimensions: candidate.dimensions(),
        });
    }
    compress_image_attachment(candidate, MAX_PREVIEW_SIDE, |len| len <= MAX_PREVIEW_BYTES)
}

fn is_common_image_media_type(media_type: &str) -> bool {
    matches!(
        media_type,
        "image/png" | "image/jpeg" | "image/webp" | "image/gif"
    )
}

fn model_image_size_fits(byte_size: usize) -> bool {
    base64_encoded_len(byte_size) <= MAX_BASE64_IMAGE_BYTES
}

pub(super) fn base64_encoded_len(byte_len: usize) -> usize {
    byte_len.div_ceil(3) * 4
}

fn compress_image_attachment(
    decoded_image: &image::DynamicImage,
    side_limit: u32,
    size_fits: impl Fn(usize) -> bool,
) -> Result<EncodedImageAttachment> {
    for max_side in JPEG_COMPRESSION_MAX_SIDES
        .into_iter()
        .filter(|side| *side <= side_limit)
    {
        let thumbnail;
        let candidate = if decoded_image.width() > max_side || decoded_image.height() > max_side {
            thumbnail = decoded_image.thumbnail(max_side, max_side);
            &thumbnail
        } else {
            decoded_image
        };
        let dimensions = candidate.dimensions();
        let rgb = candidate.to_rgb8();
        for quality in JPEG_COMPRESSION_QUALITIES {
            let bytes = encode_jpeg(&rgb, quality)?;
            if size_fits(bytes.len()) {
                return Ok(EncodedImageAttachment {
                    media_type: "image/jpeg",
                    bytes: bytes.into(),
                    dimensions,
                });
            }
        }
    }
    bail!("image attachment is too large after compression")
}

fn try_encode_png(image: &image::DynamicImage) -> Option<Vec<u8>> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    match image.write_to(&mut bytes, image::ImageFormat::Png) {
        Ok(()) => Some(bytes.into_inner()),
        Err(error) => {
            tracing::debug!(%error, "Image attachment PNG encoding unavailable; trying JPEG");
            None
        }
    }
}

fn encode_jpeg(rgb: &image::RgbImage, quality: u8) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, quality);
    encoder
        .encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .with_context(|| "failed to compress image attachment")?;
    Ok(bytes)
}

fn attachment_content_ref(
    record: &AttachmentRecord,
) -> Option<crate::resource_store::ResourceReference> {
    let (id, bytes, media_type) = match &record.storage {
        AttachmentStorage::Snapshot {
            resource_id,
            byte_size,
        } => (resource_id, *byte_size, &record.media_type),
        AttachmentStorage::Location {
            preview: Some(preview),
            ..
        } => (&preview.resource_id, preview.byte_size, &preview.media_type),
        AttachmentStorage::Location { preview: None, .. } => return None,
    };
    crate::ResourceReference::new(id.clone(), bytes, media_type.clone()).ok()
}

pub(crate) fn thread_attachment(record: &AttachmentRecord) -> ThreadAttachment {
    ThreadAttachment {
        id: record.id.clone(),
        resource_ref: attachment_content_ref(record),
        modality: record.modality.into(),
        media_type: record.media_type.clone(),
        filename: record.filename.clone(),
        width: record.width,
        height: record.height,
        byte_size: record.storage.byte_size(),
        storage: match &record.storage {
            AttachmentStorage::Snapshot { .. } => AttachmentPresentationStorage::Snapshot,
            AttachmentStorage::Location {
                domain, preview, ..
            } => AttachmentPresentationStorage::Location {
                domain: *domain,
                has_preview: preview.is_some(),
            },
        },
    }
}
