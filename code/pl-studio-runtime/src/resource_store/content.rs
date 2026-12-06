use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
};

use any_agent::context::{ResourceError, ResourceReference};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use super::{
    FileResourceStore, ID_PREFIX, ResourceInput, ResourceStoreError, ensure_no_links,
    resource_path, retain_input, verify_file, verify_open_file,
};

/// Evidence about the opened file, not about the pathname or the resource ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FileStamp {
    len: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl FileStamp {
    fn from_metadata(metadata: &std::fs::Metadata) -> std::io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Ok(Self {
            len: metadata.len(),
            modified: metadata.modified()?,
            #[cfg(unix)]
            identity: (
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            ),
        })
    }
}

pub const RESOURCE_WINDOW_MAX_BYTES: usize = 64 * 1024;

/// A session-local resource identity; no filesystem or database identity is on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceContentRef {
    pub resource_id: String,
    pub bytes: u64,
    pub media_type: String,
}

impl From<&ResourceReference> for ResourceContentRef {
    fn from(reference: &ResourceReference) -> Self {
        Self {
            resource_id: reference.id().to_owned(),
            bytes: reference.byte_len(),
            media_type: reference.media_type().to_owned(),
        }
    }
}

impl ResourceContentRef {
    /// Restores the digest from a Studio resource ID, without touching the resource file.
    pub fn to_resource_reference(&self) -> Result<ResourceReference, ResourceStoreError> {
        reference(&self.resource_id, self.bytes, &self.media_type)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceWindow {
    pub offset: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes_base64: Option<String>,
    pub total_bytes: u64,
    pub eof: bool,
}

impl FileResourceStore {
    /// Blocking write-ahead publication. Call from a blocking worker in async producers.
    /// Empty values have no resource object. Files may outlive a subsequently failed event commit.
    pub fn store_bytes_if_non_empty(
        &self,
        bytes: &[u8],
        media_type: &str,
    ) -> Result<Option<ResourceContentRef>, ResourceStoreError> {
        if bytes.is_empty() {
            return Ok(None);
        }
        let id = format!("{ID_PREFIX}{}", hex::encode(Sha256::digest(bytes)));
        let reference = reference(&id, bytes.len() as u64, media_type)?;
        let path = resource_path(&self.root, &reference)?;
        match std::fs::symlink_metadata(&path) {
            Ok(_) => {
                verify_file(&path, &reference)?;
                // A concurrent publisher may have installed the file before its directory sync.
                #[cfg(unix)]
                {
                    super::sync_resource_directory_parent(&self.root)?;
                    super::sync_resource_directory(&self.root)?;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                retain_input(
                    &self.root,
                    ResourceInput {
                        reader: bytes,
                        source_path: None,
                    },
                    media_type.to_owned(),
                    None,
                )?;
            }
            Err(source) => return Err(ResourceStoreError::Io { path, source }),
        }
        Ok(Some(ResourceContentRef::from(&reference)))
    }

    /// Reads a bounded window, aligned for UTF-8 text. The next offset is the returned offset
    /// plus the decoded byte length, not the originally requested offset plus `max_bytes`.
    /// At most one full code point is returned when it does not fit the requested budget.
    pub async fn read_range(
        &self,
        resource_id: &str,
        media_type: Option<&str>,
        offset: u64,
        max_bytes: usize,
    ) -> Result<ResourceWindow, ResourceStoreError> {
        let store = self.clone();
        let id = resource_id.to_owned();
        let media_type = media_type.map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            store.read_window_blocking(&id, media_type.as_deref(), offset, max_bytes)
        })
        .await?
    }

    fn is_verified(&self, _id: &str, _stamp: &FileStamp) -> Result<bool, ResourceStoreError> {
        #[cfg(unix)]
        return Ok(self
            .verified
            .read()
            .map_err(|_| ResourceStoreError::VerificationCache)?
            .get(_id)
            == Some(_stamp));
        // Without a stable file identity and change time, rehash on every read.
        #[cfg(not(unix))]
        Ok(false)
    }

    fn read_window_blocking(
        &self,
        id: &str,
        media_type: Option<&str>,
        offset: u64,
        max_bytes: usize,
    ) -> Result<ResourceWindow, ResourceStoreError> {
        let path = self.root.join(resource_hash(id)?);
        ensure_no_links(&path)?;
        let io_error = |source| ResourceStoreError::Io {
            path: path.clone(),
            source,
        };
        if !std::fs::symlink_metadata(&path)
            .map_err(io_error)?
            .is_file()
        {
            return Err(ResourceStoreError::NotFile(path));
        }
        let mut input = File::open(&path).map_err(io_error)?;
        let metadata = input.metadata().map_err(io_error)?;
        if !metadata.is_file() {
            return Err(ResourceStoreError::NotFile(path));
        }
        let stamp = FileStamp::from_metadata(&metadata).map_err(io_error)?;
        let total = stamp.len;
        let verified = self.is_verified(id, &stamp)?;
        // Only a full check of this handle can warm the cache. Publishing by path does not.
        if !verified {
            let reference = reference(id, total, media_type.unwrap_or("application/octet-stream"))?;
            verify_open_file(&mut input, &reference, &CancellationToken::new())?;
        }
        let requested = offset.min(total);
        let budget = max_bytes.clamp(1, RESOURCE_WINDOW_MAX_BYTES);
        let is_text = media_type.is_none_or(text_media_type);
        let start = if is_text && requested < total {
            requested.saturating_sub(3)
        } else {
            requested
        };
        let prefix = (requested - start) as usize;
        let lookahead = if is_text { 3 } else { 0 };
        let to_read = (total - start).min((prefix + budget + lookahead) as u64);
        let mut bytes = Vec::with_capacity(to_read as usize);
        input.seek(SeekFrom::Start(start)).map_err(io_error)?;
        (&mut input)
            .take(to_read)
            .read_to_end(&mut bytes)
            .map_err(io_error)?;
        if bytes.len() as u64 != to_read
            || FileStamp::from_metadata(&input.metadata().map_err(io_error)?).map_err(io_error)?
                != stamp
        {
            return Err(ResourceError::ContentMismatch.into());
        }
        #[cfg(unix)]
        if !verified {
            self.verified
                .write()
                .map_err(|_| ResourceStoreError::VerificationCache)?
                .insert(id.to_owned(), stamp);
        }

        if is_text && let Some((actual, text)) = text_window(&bytes, prefix, budget) {
            let offset = start + actual as u64;
            let eof = offset + text.len() as u64 == total;
            return Ok(ResourceWindow {
                offset,
                text: Some(text.to_owned()),
                bytes_base64: None,
                total_bytes: total,
                eof,
            });
        }
        let end = bytes.len().min(prefix + budget);
        Ok(ResourceWindow {
            offset: requested,
            text: None,
            bytes_base64: Some(STANDARD.encode(&bytes[prefix..end])),
            total_bytes: total,
            eof: start + end as u64 == total,
        })
    }
}

pub(super) fn resource_hash(id: &str) -> Result<&str, ResourceStoreError> {
    id.strip_prefix(ID_PREFIX)
        .filter(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or(ResourceStoreError::Identity)
}

fn reference(
    id: &str,
    bytes: u64,
    media_type: &str,
) -> Result<ResourceReference, ResourceStoreError> {
    let hash = resource_hash(id)?;
    Ok(ResourceReference::new(
        id.to_owned(),
        format!("sha256:{hash}"),
        bytes,
        media_type.to_owned(),
    )?)
}

fn text_media_type(media_type: &str) -> bool {
    let mime = media_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    mime.starts_with("text/")
        || matches!(
            mime.as_str(),
            "application/json"
                | "application/xml"
                | "application/javascript"
                | "application/x-ndjson"
        )
        || mime.ends_with("+json")
        || mime.ends_with("+xml")
}

fn text_window(bytes: &[u8], prefix: usize, budget: usize) -> Option<(usize, &str)> {
    if bytes.is_empty() {
        return Some((0, ""));
    }
    let mut start = prefix;
    while start != 0 && bytes[start] & 0xc0 == 0x80 {
        start -= 1;
    }
    let end = bytes.len().min(start + budget);
    let candidate = &bytes[start..end];
    let text = match std::str::from_utf8(candidate) {
        Ok(text) => text,
        Err(error) if error.error_len().is_none() => {
            let valid = error.valid_up_to();
            // Decode just the incomplete code point, independent of any later invalid bytes.
            let lead = candidate[valid];
            let width = lead.leading_ones() as usize;
            let next_end = start + valid + width;
            std::str::from_utf8(bytes.get(start + valid..next_end)?).ok()?;
            let end = if valid == 0 { next_end } else { start + valid };
            std::str::from_utf8(&bytes[start..end]).ok()?
        }
        Err(_) => return None,
    };
    Some((start, text))
}

#[cfg(test)]
mod window_contract_tests {
    use super::*;

    #[tokio::test]
    async fn cold_read_rejects_corruption_without_caching_then_caches_valid_content()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("resources");
        let writer = FileResourceStore::new(root.clone());
        let reference = writer
            .store_bytes_if_non_empty(b"valid", "text/plain")?
            .unwrap();
        let path = root.join(resource_hash(&reference.resource_id)?);
        let reader = FileResourceStore::new(root);
        std::fs::write(&path, b"wrong")?;
        assert!(
            reader
                .read_range(&reference.resource_id, Some("text/plain"), 0, 5)
                .await
                .is_err()
        );
        let current_stamp = || FileStamp::from_metadata(&std::fs::metadata(&path)?);
        assert!(!reader.is_verified(&reference.resource_id, &current_stamp()?)?);
        std::fs::write(&path, b"valid")?;
        let first = reader
            .read_range(&reference.resource_id, Some("text/plain"), 0, 5)
            .await?;
        assert_eq!(first.text.as_deref(), Some("valid"));
        assert_eq!(
            reader.is_verified(&reference.resource_id, &current_stamp()?)?,
            cfg!(unix)
        );
        let second = reader
            .read_range(&reference.resource_id, Some("text/plain"), 1, 2)
            .await?;
        assert_eq!(second.text.as_deref(), Some("al"));
        // Reject same-length overwrites after a successful cached read, even when
        // the original mtime is restored. The inode's change time still differs.
        let original_mtime = std::fs::metadata(&path)?.modified()?;
        let mut file = std::fs::OpenOptions::new().write(true).open(&path)?;
        std::io::Write::write_all(&mut file, b"wrong")?;
        file.set_times(std::fs::FileTimes::new().set_modified(original_mtime))?;
        drop(file);
        assert!(!reader.is_verified(&reference.resource_id, &current_stamp()?)?);
        assert!(
            reader
                .read_range(&reference.resource_id, Some("text/plain"), 0, 5)
                .await
                .is_err()
        );
        Ok(())
    }

    #[tokio::test]
    async fn text_windows_align_inside_multibyte_characters() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = FileResourceStore::new(dir.path().join("resources"));
        let reference = store
            .store_bytes_if_non_empty("aé中😀z".as_bytes(), "text/plain")?
            .unwrap();
        for (requested, aligned, expected) in [
            (2, 1, "é"),
            (4, 3, "中"),
            (5, 3, "中"),
            (7, 6, "😀"),
            (8, 6, "😀"),
            (9, 6, "😀"),
        ] {
            let window = store
                .read_range(&reference.resource_id, Some("text/plain"), requested, 1)
                .await?;
            assert_eq!(
                (window.offset, window.text.as_deref()),
                (aligned, Some(expected)),
                "requested {requested}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn binary_windows_return_exact_bytes_and_empty_values_are_not_published()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("resources");
        let store = FileResourceStore::new(root.clone());
        assert!(
            store
                .store_bytes_if_non_empty(b"", "application/octet-stream")?
                .is_none()
        );
        assert!(!root.exists());
        let reference = store
            .store_bytes_if_non_empty(&[0, 1, 2, 254, 255], "application/octet-stream")?
            .unwrap();
        let window = store
            .read_range(
                &reference.resource_id,
                Some("application/octet-stream"),
                1,
                3,
            )
            .await?;
        assert_eq!(window.offset, 1);
        assert_eq!(
            STANDARD.decode(window.bytes_base64.unwrap())?,
            vec![1, 2, 254]
        );
        assert!(!window.eof);
        Ok(())
    }
}
