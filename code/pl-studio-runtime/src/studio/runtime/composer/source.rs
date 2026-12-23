use std::{
    io::Cursor,
    path::{Path, PathBuf},
    sync::Arc,
};

use any_agent::context::ResourceReference;
use anyhow::{Context, Result, ensure};
use image::{ImageDecoder, ImageReader};
use pl_model::attachment_delivery::{FileFacts, Phase};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt},
    sync::Mutex,
};
use tokio_util::sync::CancellationToken;

use pl_studio_storage::resource_store::FileResourceStore;

use crate::{
    AttachmentRecord, AttachmentStorage, ComposerAttachmentSource, LocationPreviewSnapshot,
    StudioAttachmentModality,
    studio::{
        new_id,
        store::attachment::{
            EncodedImageAttachment,
            authority::{ComposerDestination, FileVersion},
            normalize_image_attachment, prepare_image_preview_bytes,
        },
    },
};

use super::{
    remote,
    staging::{MAX_COMPOSER_ATTACHMENTS, Operation},
};

const SNIFF_BYTES: u64 = 8 * 1024;
const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;
const MAX_UNCOMPRESSED_BMP_BYTES: u64 = 64 * 1024 * 1024;
const MAX_DECODE_PIXELS: u64 = 24_000_000;
const MAX_DECODE_ALLOC: u64 = 192 * 1024 * 1024;

struct PreparedImage {
    inline: EncodedImageAttachment,
    preview: Option<EncodedImageAttachment>,
}

pub(in crate::studio::runtime) struct PreparedSource {
    pub(in crate::studio::runtime) id: String,
    pub(in crate::studio::runtime) filename: String,
    pub(in crate::studio::runtime) facts: FileFacts,
    original: Source,
    normalized: Option<Arc<[u8]>>,
    image_preview: Option<EncodedImageAttachment>,
    original_len: u64,
    retained: tokio::sync::OnceCell<(Arc<PathBuf>, ResourceReference)>,
    converted: bool,
    pub(in crate::studio::runtime) original_media_type: &'static str,
}

enum Source {
    File {
        lease: Box<Mutex<tokio::fs::File>>,
        version: FileVersion,
    },
    Bytes(Arc<[u8]>),
}

impl Source {
    async fn open(path: &Path) -> Result<Self> {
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

    /// A new-session draft may already own the exact resource in the destination
    /// store. Never reuse an identity across two session resource roots.
    pub(in crate::studio::runtime) async fn retain_draft_original(
        &self,
        store: &FileResourceStore,
        cancellation: CancellationToken,
    ) -> Result<ResourceReference> {
        let (root, reference) = self
            .retained
            .get_or_try_init(|| async {
                let reference = self
                    .retain_original(store, self.original_media_type, cancellation.clone())
                    .await?;
                Ok::<_, anyhow::Error>((Arc::new(store.root().to_owned()), reference))
            })
            .await?;
        if root.as_path() == store.root() && reference.media_type() == self.original_media_type {
            self.original.verify_version().await?;
            return Ok(reference.clone());
        }
        self.retain_original(store, self.original_media_type, cancellation)
            .await
    }

    async fn retain_original(
        &self,
        store: &FileResourceStore,
        media_type: &str,
        cancellation: CancellationToken,
    ) -> Result<ResourceReference> {
        let reference = match &self.original {
            Source::Bytes(bytes) => store.retain_bytes(bytes.clone(), media_type).await?,
            Source::File { lease, version, .. } => {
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
            reference.byte_len() == self.original_len,
            "attachment changed while retaining its contents"
        );
        Ok(reference)
    }

    /// One archiving path for every Composer channel and every delivery choice.
    pub(in crate::studio::runtime) async fn archive(
        &self,
        destination: &ComposerDestination,
        thread_id: &str,
        cancellation: &CancellationToken,
    ) -> Result<AttachmentRecord> {
        let store = &destination.resource_store;
        let original = self
            .retain_draft_original(store, cancellation.clone())
            .await?;
        let normalized = if self.converted {
            let bytes = self
                .normalized
                .as_ref()
                .context("missing normalized attachment")?;
            let mime = self
                .facts
                .media_type
                .as_deref()
                .context("missing normalized media type")?;
            Some(store.retain_bytes(bytes.clone(), mime).await?)
        } else {
            None
        };
        let preview = if let Some(image) = &self.image_preview {
            let reference = if self
                .normalized
                .as_ref()
                .is_some_and(|data| Arc::ptr_eq(data, &image.bytes))
            {
                normalized.as_ref().unwrap_or(&original).clone()
            } else {
                store
                    .retain_bytes(image.bytes.clone(), image.media_type)
                    .await?
            };
            Some(LocationPreviewSnapshot {
                resource_id: reference.id().into(),
                media_type: image.media_type.into(),
                byte_size: reference.byte_len(),
            })
        } else {
            None
        };
        let dimensions = self.image_preview.as_ref().map(|image| image.dimensions);
        let modality = match self.facts.modality {
            crate::AttachmentModality::Image => StudioAttachmentModality::Image,
            crate::AttachmentModality::Video => StudioAttachmentModality::Video,
            crate::AttachmentModality::File => StudioAttachmentModality::File,
        };
        Ok(AttachmentRecord {
            id: self.id.clone(),
            thread_id: thread_id.into(),
            modality,
            media_type: self.original_media_type.into(),
            filename: Some(self.filename.clone()),
            width: dimensions.map(|(w, _)| w),
            height: dimensions.map(|(_, h)| h),
            storage: AttachmentStorage::Retained {
                domain: destination.uploads_domain,
                original,
                normalized,
                preview,
            },
            created_at: crate::studio::unix_seconds(),
        })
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
            _ = operation.cancellation().cancelled() => anyhow::bail!("attachment preparation cancelled"),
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
    let retained = tokio::sync::OnceCell::new();
    let (filename, original) = match input {
        ComposerAttachmentSource::LocalFile { path, .. } => {
            // The local picker/drop caller keeps its OS security scope open through this operation.
            // A bookmark alone cannot grant server-side path access.
            let filename = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("attachment");
            (filename.to_string(), Source::open(path).await?)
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
        ComposerAttachmentSource::Retained {
            store_root,
            reference,
            filename,
        } => {
            let _ = retained.set((store_root.clone(), reference.clone()));
            let lease = FileResourceStore::new(store_root.as_ref().clone())
                .open_file(reference.clone(), operation.cancellation().clone())
                .await?;
            let lease = tokio::fs::File::from_std(lease);
            let version = FileVersion::read(&lease).await?;
            (
                filename.clone(),
                Source::File {
                    lease: Box::new(Mutex::new(lease)),
                    version,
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
    let mut converted = false;
    let mut image_preview = None;
    let mut bytes = Some(len);
    if let Some(format) = image {
        bytes = None;
        let max_bytes = if matches!(
            input,
            ComposerAttachmentSource::LocalFile { .. } | ComposerAttachmentSource::Retained { .. }
        ) && format == image::ImageFormat::Bmp
            && is_uncompressed_bmp(&prefix)
        {
            MAX_UNCOMPRESSED_BMP_BYTES
        } else {
            MAX_IMAGE_BYTES
        };
        if len <= max_bytes {
            let bounded = original.read_bounded(len).await?;
            let media = media_type;
            let original_bytes = bounded.clone();
            let normalized_image =
                tokio::task::spawn_blocking(move || normalize_image(format, media, bounded))
                    .await??;
            if let Some(image) = normalized_image {
                media_type = image.inline.media_type;
                dimensions = Some(image.inline.dimensions);
                bytes = Some(image.inline.bytes.len() as u64);
                converted = !Arc::ptr_eq(&image.inline.bytes, &original_bytes);
                normalized = Some(image.inline.bytes);
                image_preview = image.preview;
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
        image_preview,
        original_len: len,
        original_media_type,
        retained,
        converted,
    })
}

fn is_uncompressed_bmp(prefix: &[u8]) -> bool {
    // The DIB header starts at byte 14. The 12-byte core header has no
    // compression field. Windows headers store BI_RGB or BI_BITFIELDS there
    // for uncompressed pixels.
    match prefix.get(14..18) {
        Some([12, 0, 0, 0]) => prefix.len() >= 26,
        Some([40 | 52 | 56 | 108 | 124, 0, 0, 0]) => {
            matches!(prefix.get(30..34), Some([0 | 3, 0, 0, 0]))
        }
        _ => false,
    }
}

fn normalize_image(
    format: image::ImageFormat,
    media_type: &'static str,
    bytes: Arc<[u8]>,
) -> Result<Option<PreparedImage>> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes.as_ref()), format);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits.clone());
    let Ok(mut decoder) = reader.into_decoder() else {
        return Ok(None);
    };
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_DECODE_PIXELS {
        return Ok(None);
    }
    // Match ImageReader::decode's accounting for the decoded output buffer before
    // giving the decoder the rest of the allocation budget for its own work.
    if limits.reserve(decoder.total_bytes()).is_err() || decoder.set_limits(limits).is_err() {
        return Ok(None);
    }
    let Ok(image) = image::DynamicImage::from_decoder(decoder) else {
        return Ok(None);
    };
    let inline = normalize_image_attachment(media_type, bytes, &image)?;
    let preview = match prepare_image_preview_bytes(&inline, &image) {
        Ok(preview) => Some(preview),
        Err(error) => {
            tracing::debug!(%error, "Image attachment presentation preview unavailable");
            None
        }
    };
    Ok(Some(PreparedImage { inline, preview }))
}

#[cfg(test)]
#[test]
fn image_signatures_are_recognized_independent_of_filename() {
    for (prefix, expected) in [
        (b"BM".as_slice(), "image/bmp"),
        (b"\0\0\x01\0".as_slice(), "image/x-icon"),
        (b"II\x2a\0".as_slice(), "image/tiff"),
        (b"MM\0\x2a".as_slice(), "image/tiff"),
    ] {
        let (modality, media_type, format) = sniff("unknown.bin", prefix);
        assert_eq!(modality, StudioAttachmentModality::Image, "{expected}");
        assert_eq!(media_type, expected);
        assert!(format.is_some());
    }
}

#[cfg(test)]
#[test]
fn avi_and_matroska_are_distinct_from_riff_audio_and_webm() {
    for (prefix, expected) in [
        (b"RIFF\x00\x00\x00\x00AVI ".as_slice(), "video/x-msvideo"),
        (
            b"\x1a\x45\xdf\xa3\x8b\x42\x82\x88matroska".as_slice(),
            "video/x-matroska",
        ),
        (
            b"\x1a\x45\xdf\xa3\x87\x42\x82\x84webm".as_slice(),
            "video/webm",
        ),
    ] {
        let (modality, mime, _) = sniff("unknown.bin", prefix);
        assert_eq!(modality, StudioAttachmentModality::Video);
        assert_eq!(mime, expected);
    }
    assert_eq!(
        sniff("audio.wav", b"RIFF\x00\x00\x00\x00WAVE").1,
        "audio/wav"
    );
    assert_eq!(sniff("voice.MP3", b"ID3\x04").1, "audio/mpeg");
    assert_eq!(sniff("voice.mp3", &[0xff, 0xfb, 0x90]).1, "audio/mpeg");
    assert_eq!(sniff("voice.mp3", b"hello").1, "text/plain");
    assert_eq!(sniff("voice.m4a", b"0000ftypM4A ").1, "audio/mp4");
    assert_eq!(sniff("voice.ogg", b"OggS...OpusHead").1, "audio/ogg");
    assert_eq!(
        sniff(
            "voice.webm",
            b"\x1a\x45\xdf\xa3webm...A_OPUS\x1f\x43\xb6\x75\x86\x85V_VP9"
        )
        .1,
        "audio/webm"
    );
    assert_eq!(
        sniff(
            "movie.webm",
            b"\x1a\x45\xdf\xa3webm...\x86\x85V_VP9...A_OPUS"
        )
        .1,
        "video/webm"
    );
}

#[cfg(test)]
#[test]
fn composer_rejects_truncated_and_malformed_image_attachments() -> Result<()> {
    use image::ImageFormat;

    for (format, signature, malformed) in [
        (
            ImageFormat::Bmp,
            b"BM".as_slice(),
            b"BM\x12\0\0\0\0\0\0\0\x12\0\0\0\xff\xff\xff\xff".as_slice(),
        ),
        (
            ImageFormat::Ico,
            b"\0\0\x01\0".as_slice(),
            b"\0\0\x01\0\x01\0\x10\x10\0\0\x01\0\x20\0\x40\0\0\0\xff\xff\xff\xff".as_slice(),
        ),
        (
            ImageFormat::Tiff,
            b"II\x2a\0".as_slice(),
            b"II\x2a\0\xff\xff\xff\xff".as_slice(),
        ),
    ] {
        for bytes in [signature, malformed] {
            let (modality, media_type, detected) = sniff("unknown.bin", bytes);
            assert_eq!(modality, StudioAttachmentModality::Image);
            assert_eq!(detected, Some(format));
            assert!(
                normalize_image(format, media_type, bytes.into())?.is_none(),
                "invalid {format:?} should produce neither inline bytes nor a preview"
            );
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn additional_image_formats_normalize_and_large_inputs_compress() -> Result<()> {
    use image::{DynamicImage, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};

    for (format, input_type) in [
        (ImageFormat::Bmp, "image/bmp"),
        (ImageFormat::Ico, "image/x-icon"),
        (ImageFormat::Tiff, "image/tiff"),
    ] {
        let source = if format == ImageFormat::Ico {
            DynamicImage::from(RgbaImage::from_pixel(24, 12, Rgba([30, 90, 170, 128])))
        } else {
            DynamicImage::from(RgbImage::from_pixel(24, 12, Rgb([30, 90, 170])))
        };
        let mut encoded = Cursor::new(Vec::new());
        source.write_to(&mut encoded, format)?;
        let (_, media_type, detected) = sniff("image.bin", encoded.get_ref());
        assert_eq!(media_type, input_type);
        assert_eq!(detected, Some(format));
        let image = normalize_image(format, media_type, encoded.into_inner().into())?
            .with_context(|| format!("valid {format:?} image should normalize"))?;
        assert_eq!(image.inline.media_type, "image/png", "{format:?}");
        assert_eq!(image::guess_format(&image.inline.bytes)?, ImageFormat::Png);
        assert_eq!(
            image::load_from_memory(&image.inline.bytes)?.to_rgba8(),
            source.to_rgba8(),
            "{format:?}"
        );
        let preview = image.preview.context("valid image should have a preview")?;
        assert!(Arc::ptr_eq(&image.inline.bytes, &preview.bytes));
    }

    let mut encoded = Cursor::new(Vec::new());
    DynamicImage::new_rgb8(2400, 1200).write_to(&mut encoded, ImageFormat::Bmp)?;
    let image = normalize_image(ImageFormat::Bmp, "image/bmp", encoded.into_inner().into())?
        .context("oversized image should compress")?;
    assert_eq!(image.inline.media_type, "image/jpeg");
    assert_eq!(image.inline.dimensions, (2000, 1000));
    assert_eq!(image::guess_format(&image.inline.bytes)?, ImageFormat::Jpeg);
    let preview = image
        .preview
        .context("oversized image should have a preview")?;
    let decoded = image::load_from_memory(&preview.bytes)?;
    assert_eq!((decoded.width(), decoded.height()), (1280, 640));
    assert!(preview.bytes.len() <= 512 * 1024);
    Ok(())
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
        Some(format @ image::ImageFormat::Bmp) => Some((format, "image/bmp")),
        Some(format @ image::ImageFormat::Ico) => Some((format, "image/x-icon")),
        Some(format @ image::ImageFormat::Tiff) => Some((format, "image/tiff")),
        _ => None,
    };
    if let Some((format, media)) = image_type {
        return (Image, media, Some(format));
    }
    if prefix.starts_with(b"RIFF") && prefix.get(8..12) == Some(b"WAVE") {
        return (File, "audio/wav", None);
    }
    // ID3 tags can also prefix other formats. For untagged MP3 require a
    // Layer III frame sync, valid MPEG version, bitrate and sample rate.
    if (prefix.starts_with(b"ID3") && name.to_ascii_lowercase().ends_with(".mp3"))
        || matches!(prefix, [0xff, b, c, ..] if b & 0xe6 == 0xe2 && b & 0x18 != 0x08
            && c & 0xf0 != 0xf0 && c & 0x0c != 0x0c)
    {
        return (File, "audio/mpeg", None);
    }
    if prefix.starts_with(b"OggS")
        && (prefix.windows(8).any(|w| w == b"OpusHead")
            || prefix.windows(7).any(|w| w == b"\x01vorbis"))
    {
        return (File, "audio/ogg", None);
    }
    if prefix.get(4..8) == Some(b"ftyp") {
        if prefix.get(8..12) == Some(b"M4A ") || name.to_ascii_lowercase().ends_with(".m4a") {
            return (File, "audio/mp4", None);
        }
        let mime = if name.to_ascii_lowercase().ends_with(".mov") {
            "video/quicktime"
        } else {
            "video/mp4"
        };
        return (Video, mime, None);
    }
    if prefix.starts_with(b"RIFF") && prefix.get(8..12) == Some(b"AVI ") {
        return (Video, "video/x-msvideo", None);
    }
    if prefix.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        // Only inspect track metadata before the first Cluster. Compressed
        // frames can contain arbitrary byte sequences, including codec names.
        let header = prefix
            .windows(4)
            .position(|w| w == b"\x1f\x43\xb6\x75")
            .map_or(prefix, |end| &prefix[..end]);
        if header.windows(4).any(|w| w == b"webm")
            && (header.windows(6).any(|w| w == b"A_OPUS")
                || header.windows(8).any(|w| w == b"A_VORBIS"))
            && !header
                .windows(4)
                .any(|w| matches!(w, [0x86, _, b'V', b'_']))
        {
            return (File, "audio/webm", None);
        }
        // EBML marks both WebM and Matroska. The usual one-byte-sized EBML
        // DocType identifies Matroska without mistaking WebM for MKV.
        let mime = if prefix
            .windows(11)
            .any(|bytes| bytes == b"\x42\x82\x88matroska")
        {
            "video/x-matroska"
        } else {
            "video/webm"
        };
        return (Video, mime, None);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn draft_original_is_reused_only_in_its_own_store_and_copy_can_be_cancelled() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("large.bin");
        std::fs::File::create(&path)?.set_len(33 * 1024 * 1024)?;
        let inputs = [ComposerAttachmentSource::LocalFile {
            path,
            security_bookmark: None,
        }];
        let operation =
            super::super::staging::AttachmentStaging::default().begin("large-file", &inputs)?;
        let prepared = sources(&operation, &inputs).await?;
        let store = FileResourceStore::new(dir.path().join("resources"));
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert!(
            prepared[0]
                .retain_draft_original(&store, cancelled)
                .await
                .is_err()
        );
        let saved = prepared[0]
            .retain_draft_original(&store, CancellationToken::new())
            .await?;
        assert_eq!(saved.byte_len(), 33 * 1024 * 1024);
        let again = prepared[0]
            .retain_draft_original(&store, CancellationToken::new())
            .await?;
        assert_eq!(again, saved);
        assert_eq!(std::fs::read_dir(store.root())?.count(), 1);
        let other = FileResourceStore::new(dir.path().join("other"));
        let copied = prepared[0]
            .retain_draft_original(&other, CancellationToken::new())
            .await?;
        assert_ne!(copied.id(), saved.id());
        assert_eq!(
            other.open_resource_file(&copied)?.metadata()?.len(),
            saved.byte_len()
        );
        Ok(())
    }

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
