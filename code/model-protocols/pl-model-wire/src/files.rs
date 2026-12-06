//! File delivery ports, protocol parts and session-scoped upload coordination.
use crate::completion::{AttachmentInput, AttachmentSource, ResourceAccess};
use crate::protocol::ProtocolEndpoint;
use attachment_delivery::{BoundMethods, FileFacts, MethodFailure};
use futures::future::BoxFuture;
pub use pl_model_types::attachment_delivery;
pub use pl_model_types::context::{CancellationToken, VerifiedSource};
use pl_protocol::PureError;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::AsyncReadExt;

use crate::{model::ModelDefinition, protocol::WireApi};

pub struct FileUploadRequest<'a> {
    pub client: &'a reqwest::Client,
    pub endpoint: &'a ProtocolEndpoint,
    pub model_headers: &'a HashMap<String, String>,
    pub input: &'a AttachmentInput,
    pub source: VerifiedSource,
    pub now: i64,
}

/// Do not start a request with a hosted reference about to expire.
pub const UPLOAD_EXPIRY_SAFETY_SECONDS: i64 = 60;

pub struct UploadedFile {
    pub id: String,
    pub expires_at: i64,
}

/// What the upload boundary knows about a failed submission's remote effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadFailureOutcome {
    /// The request was not submitted, or the endpoint explicitly rejected it.
    Rejected,
    /// A file may have been created; automatic replay could duplicate the upload.
    Unknown,
}

/// A single upload's error and independently observed submission outcome.
#[derive(Debug)]
pub struct FileUploadFailure {
    pub source: PureError,
    pub outcome: UploadFailureOutcome,
}

impl std::fmt::Display for FileUploadFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(&self.source, formatter)
    }
}

impl std::error::Error for FileUploadFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// Provider implementation of a single upload attempt.
pub type UploadFile = for<'a> fn(
    FileUploadRequest<'a>,
) -> std::pin::Pin<
    Box<
        dyn std::future::Future<Output = Result<Option<UploadedFile>, FileUploadFailure>>
            + Send
            + 'a,
    >,
>;

/// Registered upload implementation and the revision that isolates its cached file IDs.
#[derive(Debug)]
pub struct FileUploadService {
    pub id: crate::protocol::FileUploadCapability,
    pub cache_revision: &'static str,
    pub upload: UploadFile,
}

pub trait ProtocolFiles: Send + Sync + std::fmt::Debug {
    fn bind(
        &self,
        endpoint: &ProtocolEndpoint,
        model: &ModelDefinition,
    ) -> pl_protocol::Result<BoundMethods<NativeFileIo, WirePart>>;
}

/// Protocol-produced message object, ready for the codec to place at its occurrence slot.
#[derive(Clone)]
pub struct WirePart {
    slot: usize,
    wire: WireApi,
    value: Arc<Map<String, Value>>,
    provider_file_id: Option<Arc<str>>,
    location: bool,
}

impl WirePart {
    pub fn new(slot: usize, wire: WireApi, value: Map<String, Value>) -> Self {
        Self {
            slot,
            wire,
            value: Arc::new(value),
            provider_file_id: None,
            location: false,
        }
    }

    pub fn slot(&self) -> usize {
        self.slot
    }

    pub fn value(&self, expected: WireApi) -> pl_protocol::Result<&Map<String, Value>> {
        if self.wire != expected {
            return Err(PureError::ConfigError(
                "prepared attachment belongs to a different wire codec".into(),
            ));
        }
        Ok(&self.value)
    }

    pub fn with_provider_file_id(mut self, id: impl Into<Arc<str>>) -> Self {
        self.provider_file_id = Some(id.into());
        self
    }

    pub fn provider_file_id(&self) -> Option<&str> {
        self.provider_file_id.as_deref()
    }

    pub fn as_location(mut self) -> Self {
        self.location = true;
        self
    }

    pub fn is_location(&self) -> bool {
        self.location
    }
}

impl std::fmt::Debug for WirePart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WirePart")
            .field("slot", &self.slot)
            .field("wire", &self.wire)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct LocationAvailability {
    pub may_disclose: bool,
    pub readable: bool,
}

/// Host-owned authority, scoped to a frozen request's attachment identities.
pub trait LocationResolver: Send + Sync + std::fmt::Debug {
    /// Returns already known facts. This operation may not resolve a path or perform I/O.
    fn availability(&self, source_id: &str) -> LocationAvailability;

    /// Rechecks authority and returns the exact, safe model-visible location text to disclose.
    fn resolve<'a>(
        &'a self,
        file: &'a FileFacts,
        cancellation: CancellationToken,
    ) -> BoxFuture<'a, Result<String, MethodFailure>>;
}

/// Runtime-owned source table. Protocols obtain leases from `NativeFileIo`.
pub trait NativeFileSources: Send + Sync {
    fn input(&self, slot: usize) -> &AttachmentInput;
    fn is_tool_output(&self, slot: usize) -> bool;
    fn open<'a>(
        &'a self,
        slot: usize,
        cancellation: CancellationToken,
    ) -> BoxFuture<'a, Result<VerifiedSource, MethodFailure>>;
}

/// Request-scoped services for selected protocol methods.
pub struct NativeFileIo {
    pub client: reqwest::Client,
    pub endpoint: ProtocolEndpoint,
    pub model: ModelDefinition,
    pub cancellation: CancellationToken,
    pub location_resolver: Option<Arc<dyn LocationResolver>>,
    pub sources: Arc<dyn NativeFileSources>,
    pub uploads: UploadCache,
    pub fingerprint: u64,
    pub now: i64,
}

impl NativeFileIo {
    pub fn input(&self, file: &FileFacts) -> &AttachmentInput {
        self.sources.input(file.slot)
    }

    pub async fn open_stream(&self, file: &FileFacts) -> Result<VerifiedSource, MethodFailure> {
        self.sources
            .open(file.slot, self.cancellation.clone())
            .await
    }

    /// Reads only a selected inline source, within the bytes reserved by the pure quote.
    pub async fn read_inline(&self, file: &FileFacts) -> Result<Vec<u8>, MethodFailure> {
        let source = self.open_stream(file).await?;
        let len = source.byte_len();
        let capacity = usize::try_from(len).map_err(|error| MethodFailure::Failed(error.into()))?;
        let mut bytes = Vec::with_capacity(capacity);
        let mut reader = source.into_reader().take(len.saturating_add(1));
        tokio::select! {
            biased;
            _ = self.cancellation.cancelled() => return Err(MethodFailure::Cancelled),
            read = reader.read_to_end(&mut bytes) => read.map_err(|error| MethodFailure::Failed(error.into()))?,
        };
        if bytes.len() != capacity {
            return Err(MethodFailure::Failed("inline source length changed".into()));
        }
        Ok(bytes)
    }

    pub async fn location(&self, file: &FileFacts) -> Result<String, MethodFailure> {
        let resolver = self.location_resolver.as_ref().ok_or_else(|| {
            MethodFailure::UnavailableBeforeSend(
                "attachment location resolver is unavailable".into(),
            )
        })?;
        tokio::select! {
            biased;
            _ = self.cancellation.cancelled() => Err(MethodFailure::Cancelled),
            result = resolver.resolve(file, self.cancellation.clone()) => result,
        }
    }

    /// Deduplicates uploads by endpoint, service, material identity and upload semantics.
    pub async fn upload(
        &self,
        file: &FileFacts,
        service: &FileUploadService,
        semantics: &str,
    ) -> Result<String, MethodFailure> {
        let source = self.open_stream(file).await?;
        let key = UploadKey {
            fingerprint: self.fingerprint,
            service: service.id.as_str().into(),
            revision: service.cache_revision,
            material: match &self.input(file).source {
                AttachmentSource::Resource { reference, access } => UploadMaterial::Retained {
                    access: access.clone(),
                    id: reference.id().to_owned(),
                    len: reference.byte_len(),
                },
                _ => UploadMaterial::Buffered(source.reference().id().into()),
            },
            semantics: semantics.into(),
        };
        let owner = match self
            .uploads
            .acquire(key, self.now, &self.cancellation)
            .await?
        {
            UploadAccess::Owner(owner) => owner,
            UploadAccess::Ready(id) => return Ok(id),
        };
        let uploaded = (service.upload)(FileUploadRequest {
            client: &self.client,
            endpoint: &self.endpoint,
            model_headers: &self.model.extra.binding.request.headers,
            input: self.input(file),
            source,
            now: self.now,
        });
        let uploaded = tokio::select! {
            biased;
            _ = self.cancellation.cancelled() => return Err(MethodFailure::Cancelled),
            result = uploaded => result,
        };
        match uploaded {
            Ok(Some(file)) => {
                let id = file.id.clone();
                owner.finish(Some(UploadState::Ready(file)));
                Ok(id)
            }
            Ok(None) => {
                owner.finish(Some(UploadState::Unsupported));
                Err(upload_unsupported())
            }
            Err(error) => match error.outcome {
                UploadFailureOutcome::Rejected => {
                    owner.finish(None);
                    Err(MethodFailure::Failed(Box::new(error.source)))
                }
                UploadFailureOutcome::Unknown => {
                    Err(MethodFailure::UnknownEffect(Box::new(error.source)))
                }
            },
        }
    }
}

/// Converts an owned async-read lease into a reqwest streaming body with bounded buffering.
/// The caller supplies the lease's known length to its HTTP or multipart framing.
pub fn streaming_body(source: VerifiedSource) -> reqwest::Body {
    reqwest::Body::wrap_stream(futures::stream::try_unfold(
        source.into_reader(),
        |mut reader| async {
            let mut bytes = vec![0; 16 * 1024];
            let count = reader.read(&mut bytes).await?;
            bytes.truncate(count);
            Ok::<_, std::io::Error>((count != 0).then_some((bytes, reader)))
        },
    ))
}

#[derive(Debug, PartialEq, Eq, Hash, Clone)]
struct UploadKey {
    fingerprint: u64,
    service: String,
    revision: &'static str,
    material: UploadMaterial,
    semantics: String,
}

#[derive(Debug, PartialEq, Eq, Hash, Clone)]
enum UploadMaterial {
    Retained {
        access: ResourceAccess,
        id: String,
        len: u64,
    },
    Buffered(String),
}

enum UploadState {
    InFlight(tokio::sync::watch::Sender<()>),
    Unknown,
    Ready(UploadedFile),
    Unsupported,
}

#[derive(Clone, Default)]
pub struct UploadCache(Arc<Mutex<HashMap<UploadKey, UploadState>>>);

enum UploadAccess {
    Owner(UploadOwner),
    Ready(String),
}

struct UploadOwner {
    cache: UploadCache,
    key: Option<UploadKey>,
    lease: tokio::sync::watch::Receiver<()>,
}

impl UploadOwner {
    fn finish(mut self, state: Option<UploadState>) {
        self.update(state);
    }

    fn update(&mut self, state: Option<UploadState>) {
        let Some(key) = self.key.take() else { return };
        let mut cache = self.cache.0.lock().expect("upload cache lock");
        if matches!(cache.get(&key), Some(UploadState::InFlight(sender)) if sender.subscribe().same_channel(&self.lease))
        {
            // Dropping the sender wakes waiters, which recheck the new state under the same lock.
            cache.remove(&key);
            if let Some(state) = state {
                cache.insert(key, state);
            }
        }
    }
}

impl Drop for UploadOwner {
    fn drop(&mut self) {
        self.update(Some(UploadState::Unknown));
    }
}

fn upload_unsupported() -> MethodFailure {
    MethodFailure::UnavailableBeforeSend(Box::new(PureError::ConfigError(
        "endpoint does not support this file upload".into(),
    )))
}

impl UploadCache {
    async fn acquire(
        &self,
        key: UploadKey,
        now: i64,
        cancellation: &CancellationToken,
    ) -> Result<UploadAccess, MethodFailure> {
        loop {
            let mut wait = {
                let mut cache = self.0.lock().expect("upload cache lock");
                match cache.get(&key) {
                    Some(UploadState::Ready(file)) if file.expires_at > now.saturating_add(UPLOAD_EXPIRY_SAFETY_SECONDS) => return Ok(UploadAccess::Ready(file.id.clone())),
                    Some(UploadState::Unsupported) => return Err(upload_unsupported()),
                    Some(UploadState::Unknown) => return Err(MethodFailure::UnknownEffect(Box::new(PureError::HttpError("previous attachment upload outcome is unknown; start a new model session before uploading again".into())))),
                    Some(UploadState::InFlight(sender)) => sender.subscribe(),
                    _ => {
                        let (sender, lease) = tokio::sync::watch::channel(());
                        cache.insert(key.clone(), UploadState::InFlight(sender));
                        return Ok(UploadAccess::Owner(UploadOwner { cache: self.clone(), key: Some(key), lease }));
                    }
                }
            };
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => return Err(MethodFailure::Cancelled),
                _ = wait.changed() => {}
            }
        }
    }

    pub fn expire(&self, fingerprint: u64, id: &str) -> bool {
        let mut cache = self.0.lock().expect("upload cache lock");
        let before = cache.len();
        cache.retain(|key, state| {
            key.fingerprint != fingerprint
                || !matches!(state, UploadState::Ready(file) if file.id == id)
        });
        cache.len() != before
    }

    pub fn clear(&self) {
        self.0.lock().expect("upload cache lock").clear();
    }
}

mod media;
pub use media::{
    FormatMedia, MediaDelivery, MediaDeliveryPolicy, bind_media, bind_media_with_policy, json_fits,
};

#[cfg(test)]
mod tests {
    use super::*;
    use futures::poll;

    fn key() -> UploadKey {
        UploadKey {
            fingerprint: 1,
            service: "fixture".into(),
            revision: "one",
            material: UploadMaterial::Buffered("immutable".into()),
            semantics: "purpose".into(),
        }
    }

    #[tokio::test]
    async fn concurrent_upload_waits_for_the_owners_receipt() {
        let cache = UploadCache::default();
        let cancellation = CancellationToken::new();
        let UploadAccess::Owner(owner) = cache.acquire(key(), 0, &cancellation).await.unwrap()
        else {
            panic!("first caller must own the upload")
        };
        let mut waiting = Box::pin(cache.acquire(key(), 0, &cancellation));
        assert!(poll!(&mut waiting).is_pending());
        owner.finish(Some(UploadState::Ready(UploadedFile {
            id: "the-only-handle".into(),
            expires_at: 1000,
        })));
        let UploadAccess::Ready(id) = waiting.await.unwrap() else {
            panic!("a waiter must reuse the receipt")
        };
        assert_eq!(id, "the-only-handle");
    }

    #[tokio::test]
    async fn ready_upload_requires_refresh_at_the_safety_boundary() {
        let cache = UploadCache::default();
        let cancellation = CancellationToken::new();
        let UploadAccess::Owner(owner) = cache.acquire(key(), 0, &cancellation).await.unwrap()
        else {
            panic!("first caller must own the upload");
        };
        owner.finish(Some(UploadState::Ready(UploadedFile {
            id: "old".into(),
            expires_at: 1000,
        })));
        let UploadAccess::Ready(id) = cache.acquire(key(), 939, &cancellation).await.unwrap()
        else {
            panic!("receipt still has more than 60 seconds left");
        };
        assert_eq!(id, "old");
        let UploadAccess::Owner(owner) = cache.acquire(key(), 940, &cancellation).await.unwrap()
        else {
            panic!("near expiry must acquire a fresh upload instead of returning the old one");
        };
        owner.finish(Some(UploadState::Ready(UploadedFile {
            id: "fresh".into(),
            expires_at: 2000,
        })));
        let UploadAccess::Ready(id) = cache.acquire(key(), 940, &cancellation).await.unwrap()
        else {
            panic!("new receipt must be reused");
        };
        assert_eq!(id, "fresh");
    }

    #[tokio::test]
    async fn an_interrupted_owner_wakes_waiters_and_prevents_another_submission() {
        let cache = UploadCache::default();
        let cancellation = CancellationToken::new();
        let UploadAccess::Owner(owner) = cache.acquire(key(), 0, &cancellation).await.unwrap()
        else {
            panic!("first caller must own the upload")
        };
        let mut waiting = Box::pin(cache.acquire(key(), 0, &cancellation));
        assert!(poll!(&mut waiting).is_pending());
        drop(owner);
        assert!(matches!(
            waiting.await,
            Err(MethodFailure::UnknownEffect(_))
        ));
        assert!(matches!(
            cache.acquire(key(), 0, &cancellation).await,
            Err(MethodFailure::UnknownEffect(_))
        ));
    }

    #[tokio::test]
    async fn unknown_effect_is_scoped_to_the_same_service_content_and_semantics() {
        let cache = UploadCache::default();
        let cancellation = CancellationToken::new();
        let UploadAccess::Owner(owner) = cache.acquire(key(), 0, &cancellation).await.unwrap()
        else {
            panic!("first caller must own the upload")
        };
        drop(owner);

        for different in [
            UploadKey {
                fingerprint: 2,
                ..key()
            },
            UploadKey {
                service: "other-service".into(),
                ..key()
            },
            UploadKey {
                revision: "two",
                ..key()
            },
            UploadKey {
                material: UploadMaterial::Buffered("other-content".into()),
                ..key()
            },
            UploadKey {
                semantics: "other-purpose".into(),
                ..key()
            },
        ] {
            assert!(matches!(
                cache.acquire(different, 0, &cancellation).await.unwrap(),
                UploadAccess::Owner(_)
            ));
        }
        assert!(matches!(
            cache.acquire(key(), 0, &cancellation).await,
            Err(MethodFailure::UnknownEffect(_))
        ));
    }
}
