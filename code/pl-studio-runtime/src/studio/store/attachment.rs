use std::sync::Arc;

use crate::{AttachmentPresentationStorage, AttachmentStorage, ThreadAttachment};
use anyhow::{Context, Result, bail};
use image::GenericImageView;

use crate::studio::records::AttachmentRecord;
use crate::studio::store::StudioStore;
use pl_studio_storage::attachments::{
    AttachmentCatalogHost, AttachmentCatalogLocation, AttachmentPublication, MAX_PREVIEW_BYTES,
    is_common_image_media_type,
};

pub(in crate::studio) mod authority;
pub(in crate::studio) mod catalog_schema;

pub(in crate::studio) use pl_studio_storage::attachments::{
    ATTACHMENT_CATALOG_SCHEMA_VERSION, AttachmentPublicationUncertain,
};
/// 本代次的附件清单：授权条目是宿主签发的位置授权，清单文件的读取、发布与回滚由存储域持有。
pub(in crate::studio) type AttachmentCatalog =
    pl_studio_storage::attachments::AttachmentCatalog<crate::HostAttachmentAuthorization>;

impl AttachmentCatalogHost for StudioStore {
    fn catalog_location(&self, thread_id: &str) -> Result<AttachmentCatalogLocation> {
        let session = self.registered_session_paths(thread_id)?;
        Ok(AttachmentCatalogLocation {
            thread_id: session.thread_id().to_owned(),
            root: session.root().to_path_buf(),
            path: session.attachments_catalog(),
            resources: session.resources_dir(),
            data_home: self.paths.home().to_path_buf(),
        })
    }

    fn catalog_session_id(&self, thread_id: &str) -> Result<String> {
        Ok(self
            .catalog()
            .agent_by_thread(thread_id)
            .context("unknown Thread")?
            .session_id)
    }
}

impl StudioStore {
    async fn load_attachment_catalog(&self, thread_id: &str) -> Result<AttachmentCatalog> {
        self.attachment_catalogs
            .load(self, thread_id, &catalog_schema::prepare_v3)
            .await
    }

    /// Lists attachments with session-relative blob references. Use the materialization methods
    /// to read their bytes; the returned references are independent of the process working directory.
    pub async fn list_thread_attachments(&self, thread_id: &str) -> Result<Vec<AttachmentRecord>> {
        let _guard = self.attachment_catalogs.lock(thread_id).await;
        Ok(self.load_attachment_catalog(thread_id).await?.records)
    }

    /// Resolves an exact Location record for its owning Thread. Snapshots have no Location.
    pub async fn thread_attachment_location(
        &self,
        thread_id: &str,
        attachment_id: &str,
    ) -> Result<Option<crate::ThreadAttachmentLocation>> {
        let catalog = {
            let _guard = self.attachment_catalogs.lock(thread_id).await;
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
        let _guard = self.attachment_catalogs.lock(thread_id).await;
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
    ) -> Result<Option<AttachmentPublication<'_, crate::HostAttachmentAuthorization>>> {
        self.attachment_catalogs
            .publish(
                self,
                thread_id,
                &catalog_schema::prepare_v3,
                records,
                authorizations,
            )
            .await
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
    ) -> Result<Option<pl_studio_storage::resource_store::ResourceReference>> {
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
}

pub(super) const MAX_IMAGE_SIDE: u32 = 2000;
pub(super) const MAX_BASE64_IMAGE_BYTES: usize = 5 * 1024 * 1024;
const MAX_PREVIEW_SIDE: u32 = 1280;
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
) -> Option<pl_studio_storage::resource_store::ResourceReference> {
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
    pl_studio_storage::resource_store::ResourceReference::new(id.clone(), bytes, media_type.clone())
        .ok()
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
