//! Persistent resource bytes, independent of tool payload formats and session SQL schemas.

mod command_archive;
mod content;
mod spill;

pub use content::{RESOURCE_WINDOW_MAX_BYTES, ResourceContentRef, ResourceWindow};
pub use spill::spill_oversized_json_leaves;
pub(crate) use spill::{EVENT_BYTES, LEAF_BYTES};

pub use command_archive::ExecutorCommandOutputArchive;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use any_agent::context::{ResourceReadError, ResourceReader, ResourceReference, VerifiedSource};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

const ID_PREFIX: &str = "pl.studio.resource:";

/// Identity prefix owned by this store; the only producer of durable tool media references.
pub const RESOURCE_ID_PREFIX: &str = ID_PREFIX;

/// Compares byte ownership proofs, not the media descriptions carried by their producers.
/// A match does not authorize a read or replace the store's on-disk verification.
pub(crate) fn same_archived_bytes(left: &ResourceReference, right: &ResourceReference) -> bool {
    left.id() == right.id()
        && left.content_digest() == right.content_digest()
        && left.byte_len() == right.byte_len()
}

/// Largest single **command capture** this store will archive.
///
/// This ceiling is deliberately scoped to the command-output archive, not to every retained resource:
/// an attachment, import or other user resource keeps its existing unbounded streaming semantics, and
/// the generic `retain_file`/`retain_bytes` paths impose no such limit. The command capture copy is
/// bounded in chunks, never read whole into memory, and a capture past this ceiling is refused with a
/// typed error instead of being copied without bound. It sits above the command operation's own
/// capture ceiling, so a complete capture plus its framing headers still archives, while a runaway
/// capture cannot fill the disk with one copy.
pub const MAX_COMMAND_ARCHIVE_BYTES: u64 = 32 * 1024 * 1024;

/// Content-addressed resource service rooted in a host-selected persistent directory.
/// Clones share immutable objects; closing a Thread never deletes another Thread's bytes.
#[derive(Debug, Clone)]
pub struct FileResourceStore {
    root: Arc<PathBuf>,
    #[cfg(unix)]
    verified: Arc<std::sync::RwLock<std::collections::HashMap<String, content::FileStamp>>>,
}

impl PartialEq for FileResourceStore {
    fn eq(&self, other: &Self) -> bool {
        self.root == other.root
    }
}

impl Eq for FileResourceStore {}

#[derive(Debug, thiserror::Error)]
pub enum ResourceStoreError {
    #[error("resource store IO failed at {path}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("resource byte stream could not be read")]
    Read(#[source] std::io::Error),
    #[error("resource exceeds the {limit}-byte retention ceiling")]
    TooLarge { limit: u64 },
    #[error("resource source is not a regular file: {0}")]
    NotFile(PathBuf),
    #[error("resource identity is not owned by this store")]
    Identity,
    #[error("resource metadata or bytes failed integrity validation")]
    Integrity(#[from] any_agent::context::ResourceError),
    #[error("resource worker failed")]
    Worker(#[from] tokio::task::JoinError),
    #[error("resource JSON serialization failed")]
    Json(#[from] serde_json::Error),
    #[error("resource verification cache is poisoned")]
    VerificationCache,
    #[error("resource read cancelled")]
    Cancelled,
}

impl FileResourceStore {
    /// Selects the persistent directory without creating files or reading configuration.
    pub fn new(root: PathBuf) -> Self {
        Self {
            root: Arc::new(root),
            #[cfg(unix)]
            verified: Arc::default(),
        }
    }

    /// Retains exact source bytes. The capture is not removed, including on failure.
    ///
    /// # Errors
    /// Rejects non-files, invalid media descriptions, corrupt existing objects and IO failure.
    pub async fn retain_file(
        &self,
        source: &Path,
        media_type: &str,
    ) -> Result<ResourceReference, ResourceStoreError> {
        let source = source.to_owned();
        let media_type = media_type.to_owned();
        let root = self.root.clone();
        tokio::task::spawn_blocking(move || retain(&root, &source, media_type, None)).await?
    }

    /// Retains exact in-memory bytes with the same immutable identity and durability as file captures.
    ///
    /// # Errors
    /// Returns invalid media metadata, existing-content corruption, or storage failure.
    pub async fn retain_bytes(
        &self,
        bytes: Arc<[u8]>,
        media_type: &str,
    ) -> Result<ResourceReference, ResourceStoreError> {
        let root = self.root.clone();
        let media_type = media_type.to_owned();
        tokio::task::spawn_blocking(move || {
            retain_input(
                &root,
                ResourceInput {
                    reader: std::io::Cursor::new(bytes),
                    source_path: None,
                },
                media_type,
                None,
            )
        })
        .await?
    }

    pub(crate) async fn retain_open_file(
        &self,
        file: File,
        media_type: String,
        cancellation: CancellationToken,
    ) -> Result<ResourceReference, ResourceStoreError> {
        let root = self.root.clone();
        tokio::task::spawn_blocking(move || {
            retain_input(
                &root,
                ResourceInput {
                    reader: CancellableFile { file, cancellation },
                    source_path: None,
                },
                media_type,
                None,
            )
        })
        .await?
    }

    pub(crate) async fn verified_file(
        &self,
        reference: ResourceReference,
        cancellation: CancellationToken,
    ) -> Result<File, ResourceReadError> {
        let root = self.root.clone();
        tokio::task::spawn_blocking(move || {
            let path = resource_path(&root, &reference)?;
            open_verified_file(&path, &reference, &cancellation)
        })
        .await
        .map_err(|error| unavailable(error.into()))?
        .map_err(|error| match error {
            ResourceStoreError::Cancelled => ResourceReadError::Cancelled,
            ResourceStoreError::Integrity(error) => error.into(),
            other => unavailable(other),
        })
    }
}

struct CancellableFile {
    file: File,
    cancellation: CancellationToken,
}

impl Read for CancellableFile {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if self.cancellation.is_cancelled() {
            return Err(std::io::Error::other("resource retention cancelled"));
        }
        self.file.read(buffer)
    }
}

/// Maps a resource retention failure to the tool boundary.
///
/// A real disk failure — the capture could not be copied or made durable — is reported as the typed
/// storage category core latches, so the Thread pauses further admission instead of continuing as if
/// the bytes were archived. An oversized or malformed source is a policy refusal that leaves the
/// capture intact for inspection, so it stays a plain tool error rather than a Thread-wide pause. The
/// category is chosen from the typed error, never parsed out of its text.
fn retention_failure(error: ResourceStoreError) -> any_agent::tool::opaque::ToolError {
    match error {
        ResourceStoreError::Io { source, .. } | ResourceStoreError::Read(source) => {
            retention_io_fault(source)
        }
        other => any_agent::tool::opaque::ToolError::new(other),
    }
}

/// Maps a local disk failure while staging or retaining bytes to the typed storage category.
///
/// The remote archive stages the transfer locally before it content-addresses it, so a local write or
/// flush failure has to reach core as the same typed storage fact a local capture failure does; a
/// remote *transfer* failure stays a plain tool error because it is not a storage fault.
fn retention_io_fault(error: std::io::Error) -> any_agent::tool::opaque::ToolError {
    let source = any_agent::thread::cold::ColdStoreError {
        source: Box::new(error),
    };
    any_agent::tool::opaque::ToolError::new(any_agent::thread::cold::OutputStorageFault::new(
        any_agent::thread::cold::StorageFaultKind::BlobFailed,
        Arc::new(source),
    ))
}

impl ResourceReader for FileResourceStore {
    async fn read(
        &self,
        reference: ResourceReference,
        cancellation: CancellationToken,
    ) -> Result<Arc<[u8]>, ResourceReadError> {
        if cancellation.is_cancelled() {
            return Err(ResourceReadError::Cancelled);
        }
        let path = resource_path(&self.root, &reference).map_err(unavailable)?;
        let bytes = tokio::fs::read(&path)
            .await
            .map_err(|source| unavailable(ResourceStoreError::Io { path, source }))?;
        if cancellation.is_cancelled() {
            return Err(ResourceReadError::Cancelled);
        }
        reference.verify(&bytes)?;
        Ok(Arc::from(bytes))
    }

    async fn open_stream(
        &self,
        reference: ResourceReference,
        cancellation: CancellationToken,
    ) -> Result<VerifiedSource, ResourceReadError> {
        let file = self
            .verified_file(reference.clone(), cancellation.clone())
            .await?;
        if cancellation.is_cancelled() {
            return Err(ResourceReadError::Cancelled);
        }
        // Stream the handle that was verified. A rename or replacement of its directory entry
        // cannot redirect the reader, and published objects are never modified by the store.
        Ok(VerifiedSource::from_verified_reader(
            reference,
            tokio::fs::File::from_std(file),
        ))
    }
}

fn unavailable(source: ResourceStoreError) -> ResourceReadError {
    ResourceReadError::Unavailable {
        source: Box::new(source),
    }
}

fn retain_command_capture_file(
    root: &Path,
    mut source: File,
) -> Result<ResourceReference, ResourceStoreError> {
    source
        .seek(SeekFrom::Start(0))
        .map_err(ResourceStoreError::Read)?;
    retain_input(
        root,
        ResourceInput {
            reader: source,
            source_path: None,
        },
        "application/octet-stream".to_owned(),
        Some(MAX_COMMAND_ARCHIVE_BYTES),
    )
}

fn retain(
    root: &Path,
    source: &Path,
    media_type: String,
    limit: Option<u64>,
) -> Result<ResourceReference, ResourceStoreError> {
    let source_error = |source_error| ResourceStoreError::Io {
        path: source.to_owned(),
        source: source_error,
    };
    let input = File::open(source).map_err(source_error)?;
    if !input.metadata().map_err(source_error)?.is_file() {
        return Err(ResourceStoreError::NotFile(source.to_owned()));
    }
    retain_input(
        root,
        ResourceInput {
            reader: input,
            source_path: Some(source.to_owned()),
        },
        media_type,
        limit,
    )
}

struct ResourceInput<R> {
    reader: R,
    source_path: Option<PathBuf>,
}

fn retain_input(
    root: &Path,
    mut input: ResourceInput<impl Read>,
    media_type: String,
    limit: Option<u64>,
) -> Result<ResourceReference, ResourceStoreError> {
    let store_error = |source_error| ResourceStoreError::Io {
        path: root.to_owned(),
        source: source_error,
    };
    ensure_no_links(root)?;
    prepare_resource_directory(root)?;
    // tempfile's Win32 publication does not add extended-length syntax itself. Keep the
    // native spelling inside this IO boundary; resource identities and error paths stay original.
    #[cfg(windows)]
    let native_root = std::fs::canonicalize(root).map_err(store_error)?;
    #[cfg(windows)]
    let native_root = native_root.as_path();
    #[cfg(not(windows))]
    let native_root = root;
    let mut temporary = tempfile::NamedTempFile::new_in(native_root).map_err(store_error)?;
    let mut digest = Sha256::new();
    let mut length = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = input
            .reader
            .read(&mut buffer)
            .map_err(|source| match &input.source_path {
                Some(path) => ResourceStoreError::Io {
                    path: path.clone(),
                    source,
                },
                None => ResourceStoreError::Read(source),
            })?;
        if count == 0 {
            break;
        }
        length = length
            .checked_add(count as u64)
            .ok_or_else(|| store_error(std::io::Error::other("resource length overflow")))?;
        // Refuse a source past the caller's ceiling while copying, before writing the chunk that would
        // cross it: a huge file is never materialized as an unbounded second copy, and the caller gets
        // a typed reason instead of a silently truncated object. `None` keeps the generic
        // resource/attachment semantics unbounded.
        if let Some(limit) = limit
            && length > limit
        {
            return Err(ResourceStoreError::TooLarge { limit });
        }
        temporary.write_all(&buffer[..count]).map_err(store_error)?;
        digest.update(&buffer[..count]);
    }
    let hash = hex::encode(digest.finalize());
    let reference = ResourceReference::new(
        format!("{ID_PREFIX}{hash}"),
        format!("sha256:{hash}"),
        length,
        media_type,
    )?;
    temporary.as_file().sync_all().map_err(store_error)?;
    let destination = resource_path(root, &reference)?;
    #[cfg(windows)]
    let native_destination = resource_path(native_root, &reference)?;
    #[cfg(windows)]
    let native_destination = native_destination.as_path();
    #[cfg(not(windows))]
    let native_destination = destination.as_path();
    match temporary.persist_noclobber(native_destination) {
        Ok(_) => {}
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
            // Preserve a conflicting object for diagnosis. Never overwrite historical bytes.
            verify_file(&destination, &reference)?;
        }
        Err(error) => {
            return Err(ResourceStoreError::Io {
                path: destination,
                source: error.error,
            });
        }
    }
    #[cfg(unix)]
    sync_resource_directory(root)?;
    Ok(reference)
}

/// Publish each newly created directory entry before creating its children. A retry or concurrent
/// creator may find the last directory before its parent sync finished, so confirm that entry too.
/// Existing ancestors beyond this boundary belong to their creator, not every retained object.
fn prepare_resource_directory(root: &Path) -> Result<(), ResourceStoreError> {
    let mut missing = Vec::new();
    #[cfg(unix)]
    let mut existing = Path::new(".");
    for directory in root.ancestors().filter(|path| !path.as_os_str().is_empty()) {
        match std::fs::symlink_metadata(directory) {
            Ok(metadata) if metadata.is_dir() => {
                #[cfg(unix)]
                {
                    existing = directory;
                }
                break;
            }
            Ok(_) => {
                return Err(ResourceStoreError::Io {
                    path: directory.to_owned(),
                    source: std::io::Error::new(
                        std::io::ErrorKind::NotADirectory,
                        "resource directory ancestor is not a directory",
                    ),
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => missing.push(directory),
            Err(source) => {
                return Err(ResourceStoreError::Io {
                    path: directory.to_owned(),
                    source,
                });
            }
        }
    }
    #[cfg(unix)]
    sync_resource_directory_parent(existing)?;
    for directory in missing.into_iter().rev() {
        match std::fs::create_dir(directory) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                ensure_no_links(directory)?;
                let metadata = std::fs::symlink_metadata(directory).map_err(|source| {
                    ResourceStoreError::Io {
                        path: directory.to_owned(),
                        source,
                    }
                })?;
                if !metadata.is_dir() {
                    return Err(ResourceStoreError::Io {
                        path: directory.to_owned(),
                        source: error,
                    });
                }
            }
            Err(source) => {
                return Err(ResourceStoreError::Io {
                    path: directory.to_owned(),
                    source,
                });
            }
        }
        #[cfg(unix)]
        sync_resource_directory_parent(directory)?;
    }
    Ok(())
}

#[cfg(unix)]
fn sync_resource_directory_parent(directory: &Path) -> Result<(), ResourceStoreError> {
    if let Some(parent) = directory.parent() {
        sync_resource_directory(if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        })?;
    }
    Ok(())
}

#[cfg(unix)]
fn sync_resource_directory(directory: &Path) -> Result<(), ResourceStoreError> {
    File::open(directory)
        .and_then(|handle| handle.sync_all())
        .map_err(|source| ResourceStoreError::Io {
            path: directory.to_owned(),
            source,
        })
}

fn resource_path(
    root: &Path,
    reference: &ResourceReference,
) -> Result<PathBuf, ResourceStoreError> {
    reference.validate()?;
    let hash = content::resource_hash(reference.id())?;
    if reference.content_digest() != format!("sha256:{hash}") {
        return Err(ResourceStoreError::Identity);
    }
    let path = root.join(hash);
    ensure_no_links(&path)?;
    Ok(path)
}

/// Reliable resources never traverse a link, including an already existing object with valid bytes.
fn ensure_no_links(path: &Path) -> Result<(), ResourceStoreError> {
    for entry in path.ancestors() {
        if entry.as_os_str().is_empty() {
            continue;
        }
        match std::fs::symlink_metadata(entry) {
            Ok(meta) if pl_tool::workspace::path_safety::is_link_or_reparse(&meta) => {
                return Err(ResourceStoreError::Io {
                    path: entry.to_owned(),
                    source: std::io::Error::other("reliable resource path crosses a link"),
                });
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(ResourceStoreError::Io {
                    path: entry.to_owned(),
                    source,
                });
            }
        }
    }
    Ok(())
}

fn verify_file(path: &Path, reference: &ResourceReference) -> Result<(), ResourceStoreError> {
    open_verified_file(path, reference, &CancellationToken::new()).map(drop)
}

fn open_verified_file(
    path: &Path,
    reference: &ResourceReference,
    cancellation: &CancellationToken,
) -> Result<File, ResourceStoreError> {
    let io_error = |source| ResourceStoreError::Io {
        path: path.to_owned(),
        source,
    };
    if cancellation.is_cancelled() {
        return Err(ResourceStoreError::Cancelled);
    }
    if !std::fs::symlink_metadata(path).map_err(io_error)?.is_file() {
        return Err(ResourceStoreError::NotFile(path.to_owned()));
    }
    let mut input = File::open(path).map_err(io_error)?;
    let metadata = input.metadata().map_err(io_error)?;
    if !metadata.is_file() || metadata.len() != reference.byte_len() {
        return Err(ResourceStoreError::Integrity(
            any_agent::context::ResourceError::ContentMismatch,
        ));
    }
    verify_open_file(&mut input, reference, cancellation).map_err(|error| match error {
        ResourceStoreError::Read(source) => io_error(source),
        other => other,
    })?;
    Ok(input)
}

fn verify_open_file(
    input: &mut File,
    reference: &ResourceReference,
    cancellation: &CancellationToken,
) -> Result<(), ResourceStoreError> {
    let mut digest = Sha256::new();
    let mut length = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        if cancellation.is_cancelled() {
            return Err(ResourceStoreError::Cancelled);
        }
        let count = input.read(&mut buffer).map_err(ResourceStoreError::Read)?;
        if count == 0 {
            break;
        }
        length = length
            .checked_add(count as u64)
            .filter(|length| *length <= reference.byte_len())
            .ok_or(ResourceStoreError::Integrity(
                any_agent::context::ResourceError::ContentMismatch,
            ))?;
        digest.update(&buffer[..count]);
    }
    if length != reference.byte_len()
        || format!("sha256:{}", hex::encode(digest.finalize())) != reference.content_digest()
    {
        return Err(ResourceStoreError::Integrity(
            any_agent::context::ResourceError::ContentMismatch,
        ));
    }
    input
        .seek(SeekFrom::Start(0))
        .map_err(ResourceStoreError::Read)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn verified_stream_reads_the_open_archive_even_after_path_replacement()
    -> anyhow::Result<()> {
        use tokio::io::AsyncReadExt;

        let directory = tempfile::tempdir()?;
        let store = FileResourceStore::new(directory.path().join("resources"));
        let original = Arc::<[u8]>::from(vec![31; 160 * 1024]);
        let reference = store
            .retain_bytes(original.clone(), "application/octet-stream")
            .await?;
        let source = store
            .open_stream(reference.clone(), CancellationToken::new())
            .await?;
        let path = resource_path(&store.root, &reference)?;
        let replacement = directory.path().join("replacement");
        std::fs::write(&replacement, vec![7; original.len()])?;
        std::fs::rename(replacement, path)?;

        let mut output = Vec::new();
        source.into_reader().read_to_end(&mut output).await?;
        assert_eq!(output.as_slice(), &*original);
        assert!(matches!(
            store.open_stream(reference, CancellationToken::new()).await,
            Err(ResourceReadError::Integrity(_))
        ));
        Ok(())
    }

    #[tokio::test]
    async fn new_resource_directories_retry_without_overwriting_and_share_concurrent_bytes()
    -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let parent = directory.path().join("session");
        let root = parent.join("nested/resources");
        let store = FileResourceStore::new(root.clone());
        let bytes: Arc<[u8]> = Arc::from(b"one durable resource".as_slice());
        std::fs::write(&parent, b"preserve this conflicting file")?;
        assert!(matches!(
            store.retain_bytes(bytes.clone(), "text/plain").await,
            Err(ResourceStoreError::Io { .. })
        ));
        assert_eq!(
            std::fs::read(&parent)?,
            b"preserve this conflicting file",
            "directory preparation must not remove an existing source"
        );
        std::fs::remove_file(&parent)?;
        let other = FileResourceStore::new(root.clone());
        let (first, second) = tokio::join!(
            store.retain_bytes(bytes.clone(), "text/plain"),
            other.retain_bytes(bytes.clone(), "text/plain"),
        );
        let reference = first?;
        assert_eq!(reference, second?);
        assert_eq!(
            store
                .read(reference, CancellationToken::new())
                .await?
                .as_ref(),
            bytes.as_ref()
        );
        assert_eq!(std::fs::read_dir(root)?.count(), 1);
        Ok(())
    }

    /// The command-archive ceiling is a typed refusal on the command path only, not a new generic limit.
    #[tokio::test]
    async fn the_command_archive_ceiling_is_scoped_to_the_command_path() {
        let root = tempfile::tempdir().expect("an isolated retention root");
        let store = FileResourceStore::new(root.path().to_path_buf());
        let source = root.path().join("capture.bin");
        let oversized = vec![0_u8; MAX_COMMAND_ARCHIVE_BYTES as usize + 1];
        std::fs::write(&source, &oversized).expect("the oversized capture is written");

        let error = retain_command_capture_file(
            root.path(),
            std::fs::File::open(&source).expect("the oversized capture opens"),
        )
        .expect_err("a command capture past the ceiling is a typed refusal");
        assert!(matches!(
            error,
            ResourceStoreError::TooLarge { limit } if limit == MAX_COMMAND_ARCHIVE_BYTES
        ));

        // The generic resource/attachment path keeps its unbounded streaming semantics: the same
        // oversized source still archives, so the command ceiling is not a new generic limit.
        store
            .retain_file(&source, "application/octet-stream")
            .await
            .expect("a generic resource is not bounded by the command archive ceiling");
    }

    /// A local disk failure is the typed storage fact core latches; a policy refusal is not.
    #[test]
    fn retention_failure_maps_local_io_to_the_typed_storage_fault() {
        let io_failure =
            retention_failure(ResourceStoreError::Read(std::io::Error::other("disk full")));
        let fault = io_failure
            .source
            .downcast_ref::<any_agent::thread::cold::OutputStorageFault>()
            .expect("a local IO failure is the typed storage fault core latches");
        assert_eq!(
            fault.kind,
            any_agent::thread::cold::StorageFaultKind::BlobFailed
        );

        let refusal = retention_failure(ResourceStoreError::TooLarge {
            limit: MAX_COMMAND_ARCHIVE_BYTES,
        });
        assert!(
            refusal
                .source
                .downcast_ref::<any_agent::thread::cold::OutputStorageFault>()
                .is_none(),
            "an oversized source is a policy refusal, not a Thread-wide storage fault"
        );
    }
}
