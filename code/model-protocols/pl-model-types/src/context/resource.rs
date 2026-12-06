//! Injected resource reads with length checks, independent of filesystems and providers.
use super::{ResourceError, ResourceReference};
use futures::future::BoxFuture;
use std::{fmt, future::Future, pin::Pin, sync::Arc};
use tokio::io::AsyncRead;
pub use tokio_util::sync::CancellationToken;

/// Reads retained binary material. The implementation owns storage and physical location policy.
pub trait ResourceReader: Send + Sync + fmt::Debug + 'static {
    /// Reads a complete resource under cancellation; the framework checks their declared length.
    fn read(
        &self,
        reference: ResourceReference,
        cancellation: CancellationToken,
    ) -> impl Future<Output = Result<Arc<[u8]>, ResourceReadError>> + Send;

    /// Opens a fresh lease over the verified, immutable bytes named by `reference`.
    /// The default keeps existing storage readers usable through their buffered read.
    fn open_stream(
        &self,
        reference: ResourceReference,
        cancellation: CancellationToken,
    ) -> impl Future<Output = Result<VerifiedSource, ResourceReadError>> + Send {
        async move {
            let bytes = self.read(reference.clone(), cancellation).await?;
            if bytes.len() as u64 != reference.byte_len() {
                return Err(ResourceError::LengthMismatch.into());
            }
            Ok(VerifiedSource::from_verified_reader(
                reference,
                std::io::Cursor::new(bytes),
            ))
        }
    }
}

/// An owned, one-shot stream of previously verified immutable material.
/// Obtain a new lease from `ResourceAccess` to reopen the same resource.
pub struct VerifiedSource {
    reference: ResourceReference,
    reader: Pin<Box<dyn AsyncRead + Send + 'static>>,
}

impl VerifiedSource {
    /// Creates a lease over immutable bytes already owned by the caller.
    pub fn from_bytes(
        id: String,
        media_type: String,
        bytes: Arc<[u8]>,
    ) -> Result<Self, ResourceError> {
        let reference = ResourceReference::new(id, bytes.len() as u64, media_type)?;
        Ok(Self::from_verified_reader(
            reference,
            std::io::Cursor::new(bytes),
        ))
    }

    /// The storage owner must establish that this reader yields exactly the bytes named by
    /// `reference` and that the lease prevents replacement for as long as it can be read.
    pub fn from_verified_reader(
        reference: ResourceReference,
        reader: impl AsyncRead + Send + 'static,
    ) -> Self {
        Self {
            reference,
            reader: Box::pin(reader),
        }
    }

    pub fn byte_len(&self) -> u64 {
        self.reference.byte_len()
    }
    pub fn reference(&self) -> &ResourceReference {
        &self.reference
    }
    pub fn into_reader(self) -> Pin<Box<dyn AsyncRead + Send + 'static>> {
        self.reader
    }
}

impl fmt::Debug for VerifiedSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerifiedSource")
            .field("byte_len", &self.byte_len())
            .finish_non_exhaustive()
    }
}

/// Resource availability and integrity errors cannot be replaced with empty/default content.
#[derive(Debug, thiserror::Error)]
pub enum ResourceReadError {
    #[error("resource read cancelled")]
    Cancelled,
    #[error("resource content is invalid: {0}")]
    Integrity(#[from] ResourceError),
    #[error("resource is unavailable: {source}")]
    Unavailable {
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
}

trait ErasedReader: Send + Sync + fmt::Debug {
    fn read(
        &self,
        reference: ResourceReference,
        cancellation: CancellationToken,
    ) -> BoxFuture<'_, Result<Arc<[u8]>, ResourceReadError>>;
    fn open_stream(
        &self,
        reference: ResourceReference,
        cancellation: CancellationToken,
    ) -> BoxFuture<'_, Result<VerifiedSource, ResourceReadError>>;
}
impl<T: ResourceReader> ErasedReader for T {
    fn read(
        &self,
        reference: ResourceReference,
        cancellation: CancellationToken,
    ) -> BoxFuture<'_, Result<Arc<[u8]>, ResourceReadError>> {
        Box::pin(ResourceReader::read(self, reference, cancellation))
    }
    fn open_stream(
        &self,
        reference: ResourceReference,
        cancellation: CancellationToken,
    ) -> BoxFuture<'_, Result<VerifiedSource, ResourceReadError>> {
        Box::pin(ResourceReader::open_stream(self, reference, cancellation))
    }
}

/// Shareable resource service lease. A prepared model request captures this exact implementation.
#[derive(Debug, Clone)]
pub struct ResourceAccess(Arc<dyn ErasedReader>);
impl PartialEq for ResourceAccess {
    fn eq(&self, other: &Self) -> bool {
        self.same_service(other)
    }
}
impl Eq for ResourceAccess {}

impl std::hash::Hash for ResourceAccess {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::ptr::hash(Arc::as_ptr(&self.0).cast::<()>(), state);
    }
}

impl ResourceAccess {
    /// Erases an explicitly configured storage reader.
    pub fn new(reader: impl ResourceReader) -> Self {
        Self(Arc::new(reader))
    }

    pub fn same_service(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Reads and verifies binary material before the model adapter can encode it.
    ///
    /// # Errors
    /// Rejects cancelled reads, unavailable material, and a changed length.
    pub async fn read(
        &self,
        reference: &ResourceReference,
        cancellation: CancellationToken,
    ) -> Result<Arc<[u8]>, ResourceReadError> {
        reference.validate()?;
        if cancellation.is_cancelled() {
            return Err(ResourceReadError::Cancelled);
        }
        let content = self.0.read(reference.clone(), cancellation.clone()).await?;
        if cancellation.is_cancelled() {
            return Err(ResourceReadError::Cancelled);
        }
        if content.len() as u64 != reference.byte_len() {
            return Err(ResourceError::LengthMismatch.into());
        }
        Ok(content)
    }

    /// Acquires a stream carrying the exact requested resource identity.
    pub async fn open_stream(
        &self,
        reference: &ResourceReference,
        cancellation: CancellationToken,
    ) -> Result<VerifiedSource, ResourceReadError> {
        reference.validate()?;
        let source = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(ResourceReadError::Cancelled),
            source = self.0.open_stream(reference.clone(), cancellation.clone()) => source?,
        };
        if source.reference.id() != reference.id() {
            return Err(ResourceReadError::Unavailable {
                source: "resource reader opened a different identity".into(),
            });
        }
        if source.byte_len() != reference.byte_len() {
            return Err(ResourceError::LengthMismatch.into());
        }
        Ok(source)
    }
}
