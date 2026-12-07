use std::io::{Read, Seek, SeekFrom};

use any_agent::context::{ResourceError, ResourceReference};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};

use super::{
    FileResourceStore, ResourceInput, ResourceStoreError, open_resource_file, retain_input,
};

pub const RESOURCE_WINDOW_MAX_BYTES: usize = 64 * 1024;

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
    ) -> Result<Option<ResourceReference>, ResourceStoreError> {
        if bytes.is_empty() {
            return Ok(None);
        }
        retain_input(
            &self.root,
            ResourceInput {
                reader: bytes,
                source_path: None,
            },
            media_type.to_owned(),
            None,
        )
        .map(Some)
    }

    /// Reads a bounded window, aligned for UTF-8 text. The next offset is the returned offset
    /// plus the decoded byte length, not the originally requested offset plus `max_bytes`.
    /// At most one full code point is returned when it does not fit the requested budget.
    pub async fn read_range(
        &self,
        reference: &ResourceReference,
        offset: u64,
        max_bytes: usize,
    ) -> Result<ResourceWindow, ResourceStoreError> {
        let store = self.clone();
        let reference = reference.clone();
        tokio::task::spawn_blocking(move || {
            store.read_window_blocking(&reference, offset, max_bytes)
        })
        .await?
    }

    fn read_window_blocking(
        &self,
        reference: &ResourceReference,
        offset: u64,
        max_bytes: usize,
    ) -> Result<ResourceWindow, ResourceStoreError> {
        let mut input = open_resource_file(&self.root, reference)?;
        let total = reference.byte_len();
        let requested = offset.min(total);
        let budget = max_bytes.clamp(1, RESOURCE_WINDOW_MAX_BYTES);
        let is_text = text_media_type(reference.media_type());
        let start = if is_text && requested < total {
            requested.saturating_sub(3)
        } else {
            requested
        };
        let prefix = (requested - start) as usize;
        let lookahead = if is_text { 3 } else { 0 };
        let to_read = (total - start).min((prefix + budget + lookahead) as u64);
        let mut bytes = Vec::with_capacity(to_read as usize);
        input
            .seek(SeekFrom::Start(start))
            .map_err(ResourceStoreError::Read)?;
        (&mut input)
            .take(to_read)
            .read_to_end(&mut bytes)
            .map_err(ResourceStoreError::Read)?;
        if bytes.len() as u64 != to_read {
            return Err(ResourceError::LengthMismatch.into());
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
            let window = store.read_range(&reference, requested, 1).await?;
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
        let window = store.read_range(&reference, 1, 3).await?;
        assert_eq!(window.offset, 1);
        assert_eq!(
            STANDARD.decode(window.bytes_base64.unwrap())?,
            vec![1, 2, 254]
        );
        assert!(!window.eof);
        Ok(())
    }
}
