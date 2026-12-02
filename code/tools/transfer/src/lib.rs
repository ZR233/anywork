//! Shared `transfer_file` author. Authorization, stable endpoint identity,
//! durable binding/checkpoint storage and task ownership belong to the host.
use pl_agent_tool::typed::TypedTool;
use pl_remote_helper::{
    Executor, TargetPath,
    fs::transfer::{
        self, AbortRequest, Collision, CommitRequest, FileVersion, ReadRange, StatusRequest,
        TransferBegin, TransferError, TransferLocator, TransferState, TransferStatus, WriteChunk,
    },
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{
    Digest, Sha256,
    digest::common::hazmat::{SerializableState, SerializedState},
};
use std::{
    future::Future,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

pub const TRANSFER_FILE_TOOL: &str = "transfer_file";
const SOURCE_HASH_FORMAT: &str = "sha2-0.11.1/digest-0.11.3";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Domain {
    Host,
    Workspace,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Source {
    AttachedSource { authorization_id: String },
    SessionPath { domain: Domain, path: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Destination {
    pub domain: Domain,
    /// Absent means this domain's session temp/uploads/<safe-filename>.
    pub path: Option<String>,
}
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CollisionPolicy {
    #[default]
    CreateNew,
    ReplaceAtomic,
}
impl From<CollisionPolicy> for Collision {
    fn from(value: CollisionPolicy) -> Self {
        match value {
            CollisionPolicy::CreateNew => Self::CreateNew,
            CollisionPolicy::ReplaceAtomic => Self::ReplaceAtomic,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Start {
    pub source: Source,
    pub destination: Destination,
    #[serde(default)]
    pub collision: CollisionPolicy,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum TransferArgs {
    Start {
        source: Source,
        destination: Destination,
        #[serde(default)]
        collision: CollisionPolicy,
    },
    Resume {
        transfer_id: String,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Transfer(#[from] TransferError),
    #[error("host transfer port: {0}")]
    Host(#[source] Box<dyn std::error::Error + Send + Sync>),
    #[error("invalid transfer: {0}")]
    Invalid(String),
    #[error("transfer cancelled")]
    Cancelled,
    /// The resume stopped during preparation. The existing transaction is retained.
    #[error("resume cancelled for transfer {transfer_id}")]
    ResumeCancelled { transfer_id: String },
}
impl From<pl_remote_helper::ExecutionError> for Error {
    fn from(error: pl_remote_helper::ExecutionError) -> Self {
        TransferError::from(error).into()
    }
}
impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        TransferError::from(error).into()
    }
}
pub type Result<T> = std::result::Result<T, Error>;

/// A capability selected and authorized by the host, never decoded from model JSON.
#[derive(Debug, Clone)]
pub struct SourceEndpoint {
    pub domain: Domain,
    pub executor: Executor,
    pub path: TargetPath,
    /// Display filename only; never interpreted as a path.
    pub filename: String,
}
#[derive(Debug, Clone)]
pub struct DestinationEndpoint {
    pub domain: Domain,
    pub executor: Executor,
    /// A target-interpreted, host-authorized path, or the session uploads default.
    pub path: Option<TargetPath>,
    pub uploads: TargetPath,
    /// Private, same-volume root; host creates it with private permissions.
    pub staging_root: TargetPath,
}
#[derive(Debug, Clone)]
pub struct ResolvedTransfer {
    pub source: SourceEndpoint,
    pub destination: DestinationEndpoint,
}
/// Hosts persist stable endpoints and grants, and rebind concrete executors on resume.
#[derive(Debug, Clone)]
pub struct BoundTransfer {
    pub endpoints: ResolvedTransfer,
    pub target: TransferStatus,
}

/// Sensitive hasher state produced solely by this author. The host must protect
/// integrity/confidentiality and bind it to the operation/source version/offset.
/// Retain the last confirmed checkpoint and its pending successor, so loss of a
/// target ACK can select either exact offset without retransmitting a prefix.
#[derive(Clone, Serialize, Deserialize)]
pub struct SourceCheckpoint {
    pub format: String,
    pub version: FileVersion,
    pub offset: u64,
    pub state: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferProgress {
    pub transfer_id: String,
    pub bytes_received: u64,
    pub durable_bytes: u64,
    pub total_bytes: u64,
}

/// Native and ACP supply the same port. Every resolve/check must enforce both
/// ends' current grants, data release, endpoint identity, session ownership,
/// confined/read-only/writablePaths rules and reserved-path exclusions.
pub trait TransferPort: Send + Sync + 'static {
    fn resolve_start(
        &self,
        request: Start,
    ) -> impl Future<Output = Result<ResolvedTransfer>> + Send;
    fn resolve_resume(
        &self,
        transfer_id: &str,
    ) -> impl Future<Output = Result<BoundTransfer>> + Send;
    /// Persist binding before any payload is copied; errors must remain visible.
    fn bind(&self, transfer: BoundTransfer) -> impl Future<Output = Result<()>> + Send;
    /// Called before acquiring a writer and at each chunk. Return `Error::Cancelled`
    /// when the host observes explicit cancellation.
    fn check(&self, transfer: &BoundTransfer) -> impl Future<Output = Result<()>> + Send;
    /// Read the host's live cancellation after the resume binding is saved.
    /// Explicit cancellation returns `true`; owner shutdown returns a host error.
    /// Hosts that use the execution token directly may use the default.
    fn resume_preparation_cancelled(&self) -> Result<bool> {
        Ok(false)
    }
    fn load_source_checkpoint(
        &self,
        transfer_id: &str,
        offset: u64,
    ) -> impl Future<Output = Result<Option<SourceCheckpoint>>> + Send;
    fn save_source_checkpoint(
        &self,
        transfer_id: &str,
        checkpoint: SourceCheckpoint,
    ) -> impl Future<Output = Result<()>> + Send;
    /// Fast, nonblocking observation. This author throttles intermediate updates.
    fn progress(&self, progress: TransferProgress);
}

/// Model-facing result is small regardless of payload size. Counts use decimal
/// strings to preserve precision through JavaScript/JSON clients.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TransferOutcome {
    pub transfer_id: String,
    pub destination: String,
    pub bytes: String,
    pub sha256: String,
}

pub struct TransferFileTool<P> {
    port: Arc<P>,
}
impl<P> TransferFileTool<P> {
    pub fn new(port: Arc<P>) -> Self {
        Self { port }
    }
}
impl<P: TransferPort> TypedTool for TransferFileTool<P> {
    const NAME: &'static str = TRANSFER_FILE_TOOL;
    const DESCRIPTION: &'static str = "Transfer an authorized file between host and workspace, or explicitly resume a transfer by ID. Payload bytes stay outside tool JSON. The default destination is the target session uploads directory; existing files are preserved unless replace_atomic is requested.";
    type Args = TransferArgs;
    /// The host owns and joins the execution, and cancels this token on explicit cancellation.
    type Context = CancellationToken;
    type Output = TransferOutcome;
    type Error = Error;

    async fn execute(
        &self,
        args: TransferArgs,
        cancel: CancellationToken,
    ) -> Result<TransferOutcome> {
        let mut bound = match args {
            TransferArgs::Start {
                source,
                destination,
                collision,
            } => {
                if let Source::SessionPath { domain, .. } = &source
                    && *domain == destination.domain
                {
                    return Err(Error::Invalid(
                        "source and destination domains must differ".into(),
                    ));
                }
                let mut endpoints = self
                    .port
                    .resolve_start(Start {
                        source,
                        destination,
                        collision,
                    })
                    .await?;
                if endpoints.source.domain == endpoints.destination.domain {
                    return Err(Error::Invalid(
                        "resolved source and destination domains must differ".into(),
                    ));
                }
                if endpoints.destination.path.is_none() {
                    let filename = safe_filename(&endpoints.source.filename)?;
                    endpoints.destination.path = Some(
                        endpoints
                            .destination
                            .executor
                            .join_path(&endpoints.destination.uploads, &filename)?,
                    );
                }
                let source = endpoints
                    .source
                    .executor
                    .fs()
                    .read_range(ReadRange {
                        path: endpoints.source.path.as_str().into(),
                        expected_version: None,
                        offset: 0,
                        length: 0,
                    })
                    .await?;
                let version = source.version;
                let path = endpoints
                    .destination
                    .path
                    .as_ref()
                    .expect("resolved destination")
                    .as_str()
                    .to_owned();
                // Validate exact paths through the host before allocating target staging.
                let provisional = BoundTransfer {
                    endpoints: endpoints.clone(),
                    target: TransferStatus {
                        locator: TransferLocator {
                            staging_root: endpoints.destination.staging_root.as_str().into(),
                            transfer_id: String::new(),
                        },
                        writer_epoch: 0,
                        bytes_received: 0,
                        durable_offset: 0,
                        source_version: version.clone(),
                        destination: path.clone(),
                        state: TransferState::InProgress,
                        sha256: None,
                        recovery_bytes_read: 0,
                    },
                };
                self.port.check(&provisional).await?;
                if cancel.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                let target = endpoints
                    .destination
                    .executor
                    .fs()
                    .transfer_begin(TransferBegin {
                        staging_root: endpoints.destination.staging_root.as_str().into(),
                        destination: path,
                        source_version: version,
                        collision: collision.into(),
                    })
                    .await?;
                let bound = BoundTransfer { endpoints, target };
                if let Err(error) = self.port.bind(bound.clone()).await {
                    abort_bound(&bound).await?;
                    return Err(error);
                }
                bound
            }
            TransferArgs::Resume { transfer_id } => {
                let mut bound = self.port.resolve_resume(&transfer_id).await?;
                if bound.target.locator.transfer_id != transfer_id {
                    return Err(Error::Invalid(
                        "host returned a different transfer binding".into(),
                    ));
                }
                match self.port.check(&bound).await {
                    Err(Error::Cancelled) if bound.target.state == TransferState::InProgress => {
                        return Err(Error::ResumeCancelled { transfer_id });
                    }
                    result => result?,
                }
                // A completed check can race explicit cancellation. Observe the helper's
                // publication decision without taking the writer or discarding its prefix.
                let cancelled = cancel.is_cancelled();
                let status = bound
                    .endpoints
                    .destination
                    .executor
                    .fs()
                    .transfer_status(StatusRequest {
                        locator: bound.target.locator.clone(),
                        acquire_writer: !cancelled,
                    })
                    .await?;
                if status.source_version != bound.target.source_version
                    || status.destination != bound.target.destination
                {
                    return Err(Error::Invalid(
                        "target transaction differs from host binding".into(),
                    ));
                }
                if cancelled && status.state == TransferState::InProgress {
                    return Err(Error::ResumeCancelled { transfer_id });
                }
                bound.target = status;
                self.port.bind(bound.clone()).await?;
                // The host's cancellation relay can lag behind the original task token.
                // Read the live state after binding, at the transition to copying.
                let cancellation_notified = cancel.is_cancelled();
                if bound.target.state == TransferState::InProgress
                    && (self.port.resume_preparation_cancelled()? || cancellation_notified)
                {
                    return Err(Error::ResumeCancelled { transfer_id });
                }
                bound
            }
        };
        if bound.target.state == TransferState::Published {
            return outcome(&bound.target);
        }
        if bound.target.state == TransferState::Aborted {
            return Err(TransferError::Terminal.into());
        }
        let operation = self.copy(&mut bound);
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => None,
            result = operation => Some(result),
        };
        match result {
            None | Some(Err(Error::Cancelled)) => {
                let status = abort_bound(&bound).await?;
                if status.state == TransferState::Published {
                    outcome(&status)
                } else {
                    Err(Error::Cancelled)
                }
            }
            Some(result) => result,
        }
    }
}

impl<P: TransferPort> TransferFileTool<P> {
    async fn copy(&self, bound: &mut BoundTransfer) -> Result<TransferOutcome> {
        let total = bound.target.source_version.size;
        let offset = bound.target.durable_offset;
        if offset > total {
            return Err(Error::Invalid("target prefix exceeds source length".into()));
        }
        let checkpoint = self
            .port
            .load_source_checkpoint(&bound.target.locator.transfer_id, offset)
            .await?;
        let mut hash = if offset == 0 {
            Sha256::new()
        } else if let Some(checkpoint) = checkpoint
            && checkpoint.version == bound.target.source_version
            && checkpoint.offset == offset
            && checkpoint.format == SOURCE_HASH_FORMAT
            && let Ok(state) = SerializedState::<Sha256>::try_from(checkpoint.state.as_slice())
            && let Ok(hash) = Sha256::deserialize(&state)
        {
            hash
        } else {
            // Missing/incompatible trusted source state: bounded explicit prefix
            // recovery, never concatenate finalized prefix digests.
            let mut prefix = bound
                .endpoints
                .source
                .executor
                .fs()
                .read_range(ReadRange {
                    path: bound.endpoints.source.path.as_str().into(),
                    expected_version: Some(bound.target.source_version.clone()),
                    offset: 0,
                    length: offset,
                })
                .await?;
            let mut hash = Sha256::new();
            let mut buffer = vec![0; 64 * 1024];
            loop {
                let count = prefix.reader.read(&mut buffer).await?;
                if count == 0 {
                    break;
                }
                hash.update(&buffer[..count]);
            }
            hash
        };
        let mut offset = offset;
        let mut last_progress = Instant::now()
            .checked_sub(Duration::from_secs(1))
            .unwrap_or_else(Instant::now);
        self.report(bound);
        while offset < total {
            self.port.check(bound).await?;
            let length = (total - offset).min(transfer::CHUNK_SIZE);
            let mut range = bound
                .endpoints
                .source
                .executor
                .fs()
                .read_range(ReadRange {
                    path: bound.endpoints.source.path.as_str().into(),
                    expected_version: Some(bound.target.source_version.clone()),
                    offset,
                    length,
                })
                .await?;
            let mut bytes = vec![
                0;
                usize::try_from(length)
                    .map_err(|_| Error::Invalid("chunk size overflow".into()))?
            ];
            range.reader.read_exact(&mut bytes).await?;
            // Observe the producer's final metadata/error check too.
            let mut tail = [0];
            if range.reader.read(&mut tail).await? != 0 {
                return Err(Error::Invalid("range exceeded length".into()));
            }
            hash.update(&bytes);
            let next = offset
                .checked_add(length)
                .ok_or_else(|| Error::Invalid("progress overflow".into()))?;
            let checkpoint =
                next == total || next - bound.target.durable_offset >= transfer::CHECKPOINT_BYTES;
            if checkpoint {
                self.port
                    .save_source_checkpoint(
                        &bound.target.locator.transfer_id,
                        SourceCheckpoint {
                            format: SOURCE_HASH_FORMAT.into(),
                            version: bound.target.source_version.clone(),
                            offset: next,
                            state: hash.serialize().to_vec(),
                        },
                    )
                    .await?;
            }
            bound.target = bound
                .endpoints
                .destination
                .executor
                .fs()
                .transfer_write_chunk(
                    WriteChunk {
                        locator: bound.target.locator.clone(),
                        writer_epoch: bound.target.writer_epoch,
                        expected_offset: offset,
                        length,
                        checkpoint,
                    },
                    bytes.as_slice(),
                )
                .await?;
            if bound.target.bytes_received != next || bound.target.durable_offset > next {
                return Err(Error::Invalid("invalid target progress".into()));
            }
            offset = next;
            if last_progress.elapsed() >= Duration::from_millis(200) {
                self.report(bound);
                last_progress = Instant::now();
            }
        }
        self.port.check(bound).await?;
        // Revalidate even an empty source or a resume at EOF.
        let _version = bound
            .endpoints
            .source
            .executor
            .fs()
            .read_range(ReadRange {
                path: bound.endpoints.source.path.as_str().into(),
                expected_version: Some(bound.target.source_version.clone()),
                offset: total,
                length: 0,
            })
            .await?;
        bound.target = bound
            .endpoints
            .destination
            .executor
            .fs()
            .transfer_commit(CommitRequest {
                locator: bound.target.locator.clone(),
                writer_epoch: bound.target.writer_epoch,
                total_length: total,
                source_sha256: hash.finalize().into(),
            })
            .await?;
        self.port.bind(bound.clone()).await?;
        self.report(bound);
        outcome(&bound.target)
    }
    fn report(&self, bound: &BoundTransfer) {
        self.port.progress(TransferProgress {
            transfer_id: bound.target.locator.transfer_id.clone(),
            bytes_received: bound.target.bytes_received,
            durable_bytes: bound.target.durable_offset,
            total_bytes: bound.target.source_version.size,
        });
    }
}

async fn abort_bound(bound: &BoundTransfer) -> Result<TransferStatus> {
    Ok(bound
        .endpoints
        .destination
        .executor
        .fs()
        .transfer_abort(AbortRequest {
            locator: bound.target.locator.clone(),
            writer_epoch: bound.target.writer_epoch,
        })
        .await?)
}
fn outcome(status: &TransferStatus) -> Result<TransferOutcome> {
    if status.state != TransferState::Published {
        return Err(TransferError::Terminal.into());
    }
    let digest = status
        .sha256
        .ok_or_else(|| Error::Invalid("published receipt missing digest".into()))?;
    Ok(TransferOutcome {
        transfer_id: status.locator.transfer_id.clone(),
        destination: status.destination.clone(),
        bytes: status.source_version.size.to_string(),
        sha256: digest.iter().map(|b| format!("{b:02x}")).collect(),
    })
}

/// Treat the input as a basename, never extract a final component from an
/// arbitrary path. Reject traversal, Windows devices and private staging names.
/// Replace only portable filename punctuation after these security checks.
pub fn safe_filename(value: &str) -> Result<String> {
    if value.is_empty()
        || value.len() > 240
        || value.contains(['/', '\\'])
        || value == "."
        || value == ".."
    {
        return Err(Error::Invalid("unsafe source filename".into()));
    }
    let value: String = value
        .chars()
        .map(|c| {
            if c.is_control() || ":<>\"|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let value = value.trim_end_matches(['.', ' ']);
    let upper = value
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let device = |prefix| {
        upper.strip_prefix(prefix).is_some_and(|s| {
            matches!(
                s,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    };
    let lower = value.to_ascii_lowercase();
    if value.is_empty()
        || ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&upper.as_str())
        || device("COM")
        || device("LPT")
        || lower.ends_with(".part")
        || lower.contains("manifest")
        || lower.starts_with(".anywork-")
    {
        return Err(Error::Invalid("reserved source filename".into()));
    }
    Ok(value.into())
}

#[cfg(test)]
mod tests;
