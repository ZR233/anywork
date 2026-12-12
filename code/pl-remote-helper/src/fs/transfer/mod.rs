//! Target-owned, sequential file transactions. Callers supply already authorized
//! absolute paths and a private staging root on the destination volume.
mod storage;
pub(crate) fn directory_identity(path: &std::path::Path) -> std::io::Result<String> {
    storage::Directory::open(path)?.identity()
}
pub(crate) mod transport;
#[cfg(any(windows, test))]
mod windows_path;
mod writers;

use super::{FileReader, FileSystem};
use crate::{ExecutionError, executor::ExecutorBackend};
use serde::{Deserialize, Serialize};
use sha2::{
    Digest, Sha256,
    digest::common::hazmat::{SerializableState, SerializedState},
};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
    sync::OnceLock,
};
pub use storage::FileVersion;
use storage::{Directory, invalid, random_id};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio_util::sync::CancellationToken;

pub const CHUNK_SIZE: u64 = 4 * 1024 * 1024;
pub const CHECKPOINT_BYTES: u64 = 16 * 1024 * 1024;
const HASH_FORMAT: &str = "sha2-0.11.1/digest-0.11.3";

#[derive(Debug, Clone, thiserror::Error, Serialize, Deserialize)]
pub enum TransferError {
    #[error("invalid transfer: {0}")]
    InvalidInput(String),
    #[error("source version changed")]
    SourceChanged,
    #[error("stale writer epoch")]
    StaleWriter,
    #[error("expected offset does not match target prefix")]
    OffsetMismatch,
    #[error("SHA-256 digest mismatch")]
    DigestMismatch,
    #[error("publication cannot be proved")]
    UnknownPublication,
    #[error("transfer is already terminal")]
    Terminal,
    #[error(transparent)]
    Io(#[from] crate::TargetIoError),
    #[error("transfer transport: {0}")]
    Transport(String),
    #[error("transfer cancelled")]
    Cancelled,
}
impl From<io::Error> for TransferError {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::InvalidInput {
            return Self::InvalidInput(error.to_string());
        }
        Self::Io(crate::TargetIoError {
            operation: format!("file transfer ({error})"),
            kind: error.kind().into(),
            raw_os_error: error.raw_os_error(),
        })
    }
}
impl From<ExecutionError> for TransferError {
    fn from(error: ExecutionError) -> Self {
        Self::Transport(error.to_string())
    }
}
type Result<T> = std::result::Result<T, TransferError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Collision {
    CreateNew,
    ReplaceAtomic,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferState {
    InProgress,
    Published,
    Aborted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferBegin {
    pub staging_root: String,
    pub destination: String,
    pub source_version: FileVersion,
    pub collision: Collision,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferLocator {
    pub staging_root: String,
    pub transfer_id: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferStatus {
    pub locator: TransferLocator,
    pub writer_epoch: u64,
    pub bytes_received: u64,
    pub durable_offset: u64,
    pub source_version: FileVersion,
    pub destination: String,
    pub state: TransferState,
    pub sha256: Option<[u8; 32]>,
    /// Diagnostic bytes reread only to recover an incompatible hasher format.
    pub recovery_bytes_read: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusRequest {
    pub locator: TransferLocator,
    /// Explicit recovery: revoke older writers, discard unconfirmed tail.
    pub acquire_writer: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteChunk {
    pub locator: TransferLocator,
    pub writer_epoch: u64,
    pub expected_offset: u64,
    pub length: u64,
    /// A durability barrier independent of application chunk size.
    pub checkpoint: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitRequest {
    pub locator: TransferLocator,
    pub writer_epoch: u64,
    pub total_length: u64,
    pub source_sha256: [u8; 32],
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AbortRequest {
    pub locator: TransferLocator,
    pub writer_epoch: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadRange {
    pub path: String,
    pub expected_version: Option<FileVersion>,
    pub offset: u64,
    pub length: u64,
}
impl ReadRange {
    pub fn checked_end(&self) -> Result<u64> {
        self.offset
            .checked_add(self.length)
            .ok_or_else(|| TransferError::InvalidInput("range overflow".into()))
    }
}
pub struct RangeReader {
    pub version: FileVersion,
    pub reader: FileReader,
}

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    format_version: u32,
    generation: u64,
    binding: TransferBegin,
    part_identity: String,
    destination_directory: String,
    writer_epoch: u64,
    offset: u64,
    hash_format: String,
    hash_state: Vec<u8>,
    state: TransferState,
    sha256: Option<[u8; 32]>,
    recovery_bytes_read: u64,
}
#[derive(Serialize, Deserialize)]
struct Envelope {
    record: Record,
    checksum: [u8; 32],
}
#[derive(Serialize, Deserialize)]
struct Active {
    process: String,
    record: Record,
    durable_offset: u64,
    checksum: [u8; 32],
}
#[derive(Serialize, Deserialize)]
struct Intent {
    version: FileVersion,
    digest: [u8; 32],
}
#[derive(Serialize, Deserialize)]
struct CheckedIntent {
    intent: Intent,
    checksum: [u8; 32],
}

struct Transaction {
    root: Directory,
    dir: Directory,
    _lock: File,
    locator: TransferLocator,
    record: Record,
    durable_offset: u64,
}

fn process_nonce() -> &'static str {
    static NONCE: OnceLock<String> = OnceLock::new();
    NONCE
        .get_or_init(|| random_id().expect("operating system random source"))
        .as_str()
}

fn load_record(dir: &Directory) -> Result<Record> {
    let mut candidates = Vec::new();
    for slot in ["checkpoint-0", "checkpoint-1"] {
        if let Ok(envelope) = dir.read_json::<Envelope>(slot)
            && envelope.record.format_version == 1
            && <[u8; 32]>::from(Sha256::digest(
                serde_json::to_vec(&envelope.record).map_err(io::Error::other)?,
            )) == envelope.checksum
        {
            candidates.push(envelope.record);
        }
    }
    candidates
        .into_iter()
        .max_by_key(|r| r.generation)
        .ok_or_else(|| TransferError::InvalidInput("no valid durable checkpoint".into()))
}

impl Transaction {
    fn open(locator: TransferLocator, active: bool) -> Result<Self> {
        if locator.transfer_id.len() != 48
            || !locator.transfer_id.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(TransferError::InvalidInput("invalid transfer ID".into()));
        }
        let root = Directory::open(Path::new(&locator.staging_root))?;
        root.private()?;
        let dir = root.child(&locator.transfer_id, false)?;
        let lock = dir.open_file("lock", true, false)?;
        lock.lock()?;
        let mut record = load_record(&dir)?;
        let durable_offset = record.offset;
        if active
            && let Ok(pending) = dir.read_json::<Active>("active")
            && pending.process == process_nonce()
            && pending.record.generation == record.generation
            && pending.record.writer_epoch == record.writer_epoch
            && pending.record.binding == record.binding
            && pending.record.part_identity == record.part_identity
            && pending.record.destination_directory == record.destination_directory
            && pending.durable_offset == durable_offset
            && <[u8; 32]>::from(Sha256::digest(
                serde_json::to_vec(&pending.record).map_err(io::Error::other)?,
            )) == pending.checksum
        {
            record = pending.record;
        }
        Ok(Self {
            root,
            dir,
            _lock: lock,
            locator,
            record,
            durable_offset,
        })
    }

    fn status(&self) -> TransferStatus {
        TransferStatus {
            locator: self.locator.clone(),
            writer_epoch: self.record.writer_epoch,
            bytes_received: self.record.offset,
            durable_offset: self.durable_offset,
            source_version: self.record.binding.source_version.clone(),
            destination: self.record.binding.destination.clone(),
            state: self.record.state,
            sha256: self.record.sha256,
            recovery_bytes_read: self.record.recovery_bytes_read,
        }
    }
    fn part(&self) -> Result<File> {
        let file = self.dir.open_file("data.part", true, false)?;
        if FileVersion::of(&file)?.identity != self.record.part_identity {
            return Err(TransferError::InvalidInput(
                "staging file identity changed".into(),
            ));
        }
        Ok(file)
    }
    fn epoch(&self, epoch: u64) -> Result<()> {
        if self.record.writer_epoch != epoch {
            Err(TransferError::StaleWriter)
        } else {
            Ok(())
        }
    }
    fn checkpoint(&mut self) -> Result<()> {
        self.record.generation = self
            .record
            .generation
            .checked_add(1)
            .ok_or_else(|| invalid("checkpoint sequence overflow"))?;
        let checksum =
            Sha256::digest(serde_json::to_vec(&self.record).map_err(io::Error::other)?).into();
        self.dir.store(
            &format!("checkpoint-{}", self.record.generation % 2),
            &Envelope {
                record: self.record.clone(),
                checksum,
            },
            true,
        )?;
        self.durable_offset = self.record.offset;
        Ok(())
    }
    fn pending(&self) -> Result<()> {
        self.dir.store(
            "active",
            &Active {
                process: process_nonce().into(),
                record: self.record.clone(),
                durable_offset: self.durable_offset,
                checksum: Sha256::digest(
                    serde_json::to_vec(&self.record).map_err(io::Error::other)?,
                )
                .into(),
            },
            false,
        )?;
        Ok(())
    }
    fn hash(&mut self, file: &mut File) -> Result<Sha256> {
        if self.record.hash_format == HASH_FORMAT
            && let Ok(state) =
                SerializedState::<Sha256>::try_from(self.record.hash_state.as_slice())
            && let Ok(hash) = Sha256::deserialize(&state)
        {
            return Ok(hash);
        }
        // Explicit compatibility recovery only. Normal chunk and commit paths
        // deserialize the target's own trusted, checksummed hasher state.
        let mut hash = Sha256::new();
        file.seek(SeekFrom::Start(0))?;
        let mut left = self.record.offset;
        let mut buffer = [0; 64 * 1024];
        while left > 0 {
            let amount = left.min(buffer.len() as u64) as usize;
            file.read_exact(&mut buffer[..amount])?;
            self.record.recovery_bytes_read = self
                .record
                .recovery_bytes_read
                .checked_add(amount as u64)
                .ok_or_else(|| invalid("recovery byte count overflow"))?;
            hash.update(&buffer[..amount]);
            left -= amount as u64;
        }
        Ok(hash)
    }
    fn recover_publication(&mut self) -> Result<bool> {
        let intent = match self.dir.read_json::<CheckedIntent>("intent") {
            Ok(checked) => {
                let checksum: [u8; 32] =
                    Sha256::digest(serde_json::to_vec(&checked.intent).map_err(io::Error::other)?)
                        .into();
                if checksum != checked.checksum {
                    return Err(TransferError::UnknownPublication);
                }
                checked.intent
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let proof_absent = self
                    .dir
                    .open_file("proof", false, false)
                    .is_err_and(|error| error.kind() == io::ErrorKind::NotFound);
                if self.record.state == TransferState::Published
                    || !proof_absent
                    || (self.record.state == TransferState::InProgress && self.part().is_err())
                {
                    return Err(TransferError::UnknownPublication);
                }
                return Ok(false);
            }
            Err(_) => return Err(TransferError::UnknownPublication),
        };
        if self.record.state == TransferState::Aborted {
            return Ok(false);
        }
        let proof = self
            .dir
            .open_file("proof", false, false)
            .and_then(|f| FileVersion::of(&f))
            .map_err(|_| TransferError::UnknownPublication)?;
        if proof != intent.version {
            return Err(TransferError::UnknownPublication);
        }
        let (parent, name) = Directory::parent(&self.record.binding.destination)
            .map_err(|_| TransferError::UnknownPublication)?;
        if parent.identity()? != self.record.destination_directory {
            return Err(TransferError::UnknownPublication);
        }
        let target = parent
            .open_file(&name, false, false)
            .and_then(|f| FileVersion::of(&f));
        if target.is_ok_and(|version| version == intent.version) {
            self.record.state = TransferState::Published;
            self.record.sha256 = Some(intent.digest);
            self.checkpoint()?;
            return Ok(true);
        }
        // Rename removes data.part. Its absence plus an unprovable target is
        // ambiguous: never replay replacement or delete the user's target.
        if self.part().is_err() || self.record.state == TransferState::Published {
            return Err(TransferError::UnknownPublication);
        }
        Ok(false)
    }
}

fn begin(request: TransferBegin) -> Result<TransferStatus> {
    let root = Directory::open(Path::new(&request.staging_root))?;
    root.private()?;
    let (destination, _) = Directory::parent(&request.destination)?;
    if root.identity()?.split(':').next() != destination.identity()?.split(':').next() {
        return Err(TransferError::InvalidInput(
            "staging and destination must be on the same volume".into(),
        ));
    }
    let id = random_id()?;
    let dir = root.child(&id, true)?;
    let lock = dir.open_file("lock", true, true)?;
    dir.open_file("revoke-lock", true, true)?;
    writers::initialize(&dir)?;
    lock.lock()?;
    let part = dir.open_file("data.part", true, true)?;
    part.sync_all()?;
    let record = Record {
        format_version: 1,
        generation: 0,
        part_identity: FileVersion::of(&part)?.identity,
        destination_directory: destination.identity()?,
        binding: request.clone(),
        writer_epoch: 1,
        offset: 0,
        hash_format: HASH_FORMAT.into(),
        hash_state: Sha256::new().serialize().to_vec(),
        state: TransferState::InProgress,
        sha256: None,
        recovery_bytes_read: 0,
    };
    let mut tx = Transaction {
        root,
        dir,
        _lock: lock,
        record,
        durable_offset: 0,
        locator: TransferLocator {
            staging_root: request.staging_root,
            transfer_id: id,
        },
    };
    tx.checkpoint()?;
    tx.root.sync()?;
    Ok(tx.status())
}

#[cfg(test)]
mod tests;
fn status(request: StatusRequest) -> Result<TransferStatus> {
    let mut revocation = if request.acquire_writer {
        Some(writers::revoke(&request.locator, None)?)
    } else {
        None
    };
    let mut tx = Transaction::open(request.locator, false)?;
    if tx.recover_publication()? {
        return Ok(tx.status());
    }
    if let Some(revocation) = revocation.as_mut()
        && tx.record.state == TransferState::InProgress
    {
        let part = tx.part()?;
        if part.metadata()?.len() < tx.record.offset {
            return Err(invalid("durable prefix truncated").into());
        }
        if part.metadata()?.len() > tx.record.offset {
            part.set_len(tx.record.offset)?;
        }
        part.sync_data()?;
        tx.record.writer_epoch = revocation.advance(tx.record.writer_epoch)?;
        tx.checkpoint()?;
        tx.pending()?;
    }
    Ok(tx.status())
}
fn commit(request: CommitRequest) -> Result<TransferStatus> {
    let mut tx = Transaction::open(request.locator, true)?;
    tx.epoch(request.writer_epoch)?;
    if request.total_length != tx.record.binding.source_version.size {
        return Err(invalid("commit length differs from bound source").into());
    }
    if tx.recover_publication()? {
        if tx.record.sha256 != Some(request.source_sha256) {
            return Err(TransferError::DigestMismatch);
        }
        return Ok(tx.status());
    }
    if tx.record.state != TransferState::InProgress {
        return Err(TransferError::Terminal);
    }
    if writers::is_revoked(&tx.locator, request.writer_epoch)? {
        return Err(TransferError::StaleWriter);
    }
    if tx.record.offset != request.total_length {
        return Err(TransferError::OffsetMismatch);
    }
    let mut part = tx.part()?;
    let digest: [u8; 32] = tx.hash(&mut part)?.finalize().into();
    if digest != request.source_sha256 {
        return Err(TransferError::DigestMismatch);
    }
    part.sync_all()?;
    tx.checkpoint()?;
    let version = FileVersion::of(&part)?;
    if version.size != request.total_length {
        return Err(TransferError::OffsetMismatch);
    }
    match tx.dir.link("data.part", "proof") {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            if FileVersion::of(&tx.dir.open_file("proof", false, false)?)? != version {
                return Err(TransferError::UnknownPublication);
            }
        }
        Err(error) => return Err(error.into()),
    }
    let intent = Intent { version, digest };
    let checksum = Sha256::digest(serde_json::to_vec(&intent).map_err(io::Error::other)?).into();
    tx.dir
        .store("intent", &CheckedIntent { intent, checksum }, true)?;
    let (parent, name) = Directory::parent(&tx.record.binding.destination)?;
    if parent.identity()? != tx.record.destination_directory {
        return Err(TransferError::UnknownPublication);
    }
    // Existing destination links/devices are rejected even for ReplaceAtomic.
    match parent.open_file(&name, false, false) {
        Ok(_) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error.into()),
    }
    tx.dir.rename(
        "data.part",
        &parent,
        &name,
        tx.record.binding.collision == Collision::ReplaceAtomic,
    )?;
    parent.sync()?;
    tx.dir.sync()?;
    tx.record.state = TransferState::Published;
    tx.record.sha256 = Some(digest);
    tx.checkpoint()?;
    Ok(tx.status())
}
fn abort(request: AbortRequest) -> Result<TransferStatus> {
    // File lock is also the join boundary for in-flight chunk/commit I/O.
    let mut revocation = writers::revoke(&request.locator, Some(request.writer_epoch))?;
    let mut tx = Transaction::open(request.locator, false)?;
    if tx.recover_publication()? {
        return Ok(tx.status());
    }
    for name in ["data.part", "proof"] {
        match tx.dir.open_file(name, false, false) {
            Ok(file) => {
                if FileVersion::of(&file)?.identity != tx.record.part_identity {
                    return Err(TransferError::InvalidInput(
                        "refusing to remove an unregistered staging file".into(),
                    ));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
    }
    if tx.record.state != TransferState::Aborted {
        // The control lease validated against the independent issued high-water
        // mark. The data checkpoint may legitimately have fallen back further.
        tx.record.writer_epoch = revocation.advance(tx.record.writer_epoch)?;
        tx.record.state = TransferState::Aborted;
        tx.checkpoint()?;
    }
    for name in ["data.part", "proof", "intent", "active"] {
        match tx.dir.remove(name) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
    }
    // Retain only the small, authenticated Aborted receipt for status/retries.
    tx.dir.sync()?;
    Ok(tx.status())
}

fn write_chunk(
    request: WriteChunk,
    mut input: tokio::sync::mpsc::Receiver<Vec<u8>>,
    stop: CancellationToken,
) -> Result<TransferStatus> {
    if stop.is_cancelled() {
        return Err(TransferError::Cancelled);
    }
    if writers::is_revoked(&request.locator, request.writer_epoch)? {
        return Err(TransferError::StaleWriter);
    }
    let locator = request.locator.clone();
    let mut tx = Transaction::open(request.locator, true)?;
    if stop.is_cancelled() {
        return Err(TransferError::Cancelled);
    }
    if writers::is_revoked(&locator, request.writer_epoch)? {
        return Err(TransferError::StaleWriter);
    }
    tx.epoch(request.writer_epoch)?;
    if tx.record.state != TransferState::InProgress {
        return Err(TransferError::Terminal);
    }
    if tx.record.offset != request.expected_offset {
        return Err(TransferError::OffsetMismatch);
    }
    let end = request
        .expected_offset
        .checked_add(request.length)
        .ok_or_else(|| invalid("chunk range overflow"))?;
    if end > tx.record.binding.source_version.size {
        return Err(invalid("chunk exceeds bound source size").into());
    }
    let mut part = tx.part()?;
    if part.metadata()?.len() < tx.record.offset {
        return Err(invalid("prefix truncated").into());
    }
    if part.metadata()?.len() > tx.record.offset {
        part.set_len(tx.record.offset)?;
    }
    let mut hash = tx.hash(&mut part)?;
    part.seek(SeekFrom::Start(tx.record.offset))?;
    let mut received = tx.record.offset;
    while let Some(bytes) = input.blocking_recv() {
        if stop.is_cancelled() {
            return Err(TransferError::Cancelled);
        }
        received = received
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| invalid("chunk overflow"))?;
        if received > end {
            return Err(invalid("chunk longer than declared").into());
        }
        part.write_all(&bytes)?;
        hash.update(&bytes);
    }
    if stop.is_cancelled() {
        return Err(TransferError::Cancelled);
    }
    if received != end {
        return Err(invalid("short chunk body").into());
    }
    tx.record.offset = received;
    tx.record.hash_format = HASH_FORMAT.into();
    tx.record.hash_state = hash.serialize().to_vec();
    if request.checkpoint || received - tx.durable_offset >= CHECKPOINT_BYTES {
        part.sync_data()?;
        tx.checkpoint()?;
    }
    tx.pending()?;
    Ok(tx.status())
}

impl FileSystem {
    async fn transfer_control<
        S: Serialize + Send + 'static,
        R: serde::de::DeserializeOwned + Send + 'static,
    >(
        &self,
        route: &'static str,
        request: S,
        operation: fn(S) -> Result<R>,
    ) -> Result<R> {
        if self.executor.is_closed() {
            return Err(TransferError::Transport("executor closed".into()));
        }
        match &self.executor.inner.backend {
            ExecutorBackend::Remote(connection) => {
                connection.json::<_, Result<R>>(route, &request).await?
            }
            ExecutorBackend::Local => {
                let (send, receive) = tokio::sync::oneshot::channel();
                self.executor.inner.tasks.spawn(async move {
                    let result = tokio::task::spawn_blocking(move || operation(request))
                        .await
                        .map_err(|e| TransferError::Transport(e.to_string()))
                        .and_then(|r| r);
                    let _ = send.send(result);
                });
                receive
                    .await
                    .map_err(|e| TransferError::Transport(e.to_string()))?
            }
        }
    }
    pub async fn transfer_begin(&self, request: TransferBegin) -> Result<TransferStatus> {
        self.transfer_control("/fs/transfer/begin", request, begin)
            .await
    }
    pub async fn transfer_status(&self, request: StatusRequest) -> Result<TransferStatus> {
        self.transfer_control("/fs/transfer/status", request, status)
            .await
    }
    pub async fn transfer_commit(&self, request: CommitRequest) -> Result<TransferStatus> {
        self.transfer_control("/fs/transfer/commit", request, commit)
            .await
    }
    pub async fn transfer_abort(&self, request: AbortRequest) -> Result<TransferStatus> {
        self.transfer_control("/fs/transfer/abort", request, abort)
            .await
    }
    pub async fn transfer_write_chunk<R: AsyncRead + Unpin + Send>(
        &self,
        request: WriteChunk,
        input: R,
    ) -> Result<TransferStatus> {
        if self.executor.is_closed() {
            return Err(TransferError::Transport("executor closed".into()));
        }
        match &self.executor.inner.backend {
            ExecutorBackend::Remote(connection) => {
                transport::upload(connection, request, input).await
            }
            ExecutorBackend::Local => {
                let permit = tokio::select! {
                    _ = self.executor.inner.closing.cancelled() => return Err(TransferError::Cancelled),
                    permit = self.executor.inner.transfer_slots.clone().acquire_owned() => permit.map_err(|e| TransferError::Transport(e.to_string()))?,
                };
                let stop = self.executor.inner.closing.child_token();
                let _cancel = stop.clone().drop_guard();
                let (send, mut receive) = tokio::sync::mpsc::channel(1);
                let (result, mut observed) = tokio::sync::oneshot::channel();
                let worker_stop = stop.clone();
                let monitor_tasks = self.executor.inner.tasks.clone();
                self.executor.inner.tasks.spawn(async move {
                    let _permit = permit;
                    let (forward, input) = tokio::sync::mpsc::channel(1);
                    let manager_stop = worker_stop.clone();
                    let monitor_locator = request.locator.clone();
                    let monitor_epoch = request.writer_epoch;
                    let mut worker = tokio::task::spawn_blocking(move || write_chunk(request, input, worker_stop));
                    // Closing the registered forwarding owner drops its sender
                    // even if the public upload future remains unpolled.
                    let (early, forwarding_error) = {
                        let forwarding = async move {
                            let mut monitor = tokio::time::interval(std::time::Duration::from_millis(100));
                            monitor.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                            monitor.tick().await;
                            loop {
                                let message = tokio::select! {
                                    _ = manager_stop.cancelled() => return Ok::<_, TransferError>(()),
                                    _ = monitor.tick() => {
                                        let locator = monitor_locator.clone();
                                        let revoked = monitor_tasks.spawn_blocking(move || writers::is_revoked(&locator, monitor_epoch)).await
                                            .map_err(|e| TransferError::Transport(e.to_string())).and_then(|r| r);
                                        match revoked {
                                            Ok(false) => continue,
                                            Ok(true) => { manager_stop.cancel(); return Ok(()); }
                                            Err(error) => { manager_stop.cancel(); return Err(error); }
                                        }
                                    }
                                    message = receive.recv() => match message { Some(message) => message, None => return Ok(()) },
                                };
                                tokio::select! {
                                    _ = manager_stop.cancelled() => return Ok(()),
                                    result = forward.send(message) => if result.is_err() { return Ok(()); },
                                }
                            }
                        };
                        tokio::pin!(forwarding);
                        tokio::select! {
                            result = &mut worker => (Some(result), None),
                            result = &mut forwarding => (None, result.err()),
                        }
                    };
                    let outcome = match early { Some(result) => result, None => worker.await }
                    .map_err(|e| TransferError::Transport(e.to_string()))
                    .and_then(|r| r);
                    let _ = result.send(match forwarding_error { Some(error) => Err(error), None => outcome });
                });
                let mut input = input;
                loop {
                    let mut bytes = vec![0; 64 * 1024];
                    let length = tokio::select! {
                        _ = stop.cancelled() => return Err(TransferError::Cancelled),
                        result = &mut observed => return result.map_err(|e| TransferError::Transport(e.to_string()))?,
                        length = input.read(&mut bytes) => length?,
                    };
                    if length == 0 {
                        break;
                    }
                    bytes.truncate(length);
                    let sent = tokio::select! {
                        _ = stop.cancelled() => return Err(TransferError::Cancelled),
                        result = &mut observed => return result.map_err(|e| TransferError::Transport(e.to_string()))?,
                        result = send.send(bytes) => result,
                    };
                    if sent.is_err() {
                        break;
                    }
                }
                drop(send);
                observed
                    .await
                    .map_err(|e| TransferError::Transport(e.to_string()))?
            }
        }
    }
    pub async fn read_range(&self, request: ReadRange) -> Result<RangeReader> {
        request.checked_end()?;
        let path = self.executor.path(&request.path)?;
        self.validate(&path)?;
        transport::read_range(self, request).await
    }
}
