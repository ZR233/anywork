//! Small, authenticated recovery records. The helper remains authoritative for publication.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use pl_remote_helper::fs::transfer::{TransferState, TransferStatus};
use pl_tool_transfer::{Domain, Source, SourceCheckpoint};
use ring::{
    aead,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};

use super::WorkspaceIdentity;

const MAGIC: &[u8] = b"anywork/transfer/1\0";
const MAX_RECORD: u64 = 64 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    pub source: Source,
    pub source_path: String,
    pub workspace: WorkspaceIdentity,
    pub host_root: String,
    pub destination_domain: Domain,
    pub target: TransferStatus,
    pub checkpoints: Vec<SourceCheckpoint>,
}

impl Binding {
    pub fn save_checkpoint(&mut self, acknowledged: u64, next: SourceCheckpoint) -> Result<()> {
        ensure!(
            next.version == self.target.source_version
                && next.offset > acknowledged
                && next.offset <= next.version.size,
            "source checkpoint does not match transfer"
        );
        // A retry at the same offset must never evict the last acknowledged checkpoint.
        self.checkpoints.retain(|slot| slot.offset == acknowledged);
        self.checkpoints.push(next);
        Ok(())
    }

    pub fn update_target(&mut self, status: TransferStatus) -> Result<()> {
        ensure!(
            self.target.source_version == status.source_version
                && self.target.destination == status.destination
                && self.target.locator.staging_root == status.locator.staging_root
                && self.target.locator.transfer_id == status.locator.transfer_id,
            "target transaction differs from the durable binding"
        );
        if status.state != TransferState::InProgress {
            self.checkpoints.clear();
        }
        self.target = status;
        Ok(())
    }
}

pub(super) struct Ledger {
    pub root: PathBuf,
    pub session_id: String,
    pub thread_id: String,
}

impl Ledger {
    pub fn open(&self, id: &str, create: bool) -> Result<Record> {
        ensure!(valid_transfer_id(id), "invalid transfer ID");
        let file = self.root.join(format!("{id}.sealed"));
        if !create {
            verify_regular(&file)?;
            ensure!(
                file.is_file(),
                "transfer binding is unavailable for this session and Thread"
            );
        }
        let lock = open_lock(&self.root.join(format!("{id}.lock")))?;
        lock.try_lock().context("transfer is already active")?;
        let lock = RecordLock(lock);
        ensure!(
            !create || !file.try_exists()?,
            "transfer ID is already bound"
        );
        let key = self.key(create)?;
        let aad = serde_json::to_vec(&(&self.session_id, &self.thread_id, id))?;
        Ok(Record {
            file,
            key,
            aad,
            _lock: lock,
        })
    }

    fn key(&self, create: bool) -> Result<aead::LessSafeKey> {
        let path = self.root.join("record.key");
        let lock = open_lock(&self.root.join("record-key.lock"))?;
        lock.lock()?;
        let _guard = RecordLock(lock);
        let key = match read_bounded(&path, 32) {
            Ok(key) => key,
            Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
                let mut key = vec![0; 32];
                random(&mut key)?;
                pl_tool::workspace::write_file_atomically_in_existing_directory(&path, &key)?;
                key
            }
            Err(error) => return Err(error.into()),
        };
        Ok(aead::LessSafeKey::new(
            aead::UnboundKey::new(&aead::AES_256_GCM, &key)
                .map_err(|_| anyhow::anyhow!("invalid transfer record key"))?,
        ))
    }
}

pub(super) struct Record {
    file: PathBuf,
    key: aead::LessSafeKey,
    aad: Vec<u8>,
    // Keep the same interprocess writer lease alive during cancellation and blocking I/O.
    _lock: RecordLock,
}

// On Unix a concurrent fork can keep the open file description alive until exec.
// Release the writer at the end of our lease even if the last close happens later.
struct RecordLock(File);

impl Drop for RecordLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

impl Record {
    pub fn load(&self) -> Result<Binding> {
        let bytes = read_bounded(&self.file, MAX_RECORD)
            .context("transfer binding is unavailable for this session and Thread")?;
        let payload = bytes
            .strip_prefix(MAGIC)
            .context("invalid transfer record format")?;
        let (nonce, sealed) = payload
            .split_at_checked(aead::NONCE_LEN)
            .context("incomplete transfer record")?;
        let mut sealed = sealed.to_vec();
        let plaintext = self
            .key
            .open_in_place(
                aead::Nonce::try_assume_unique_for_key(nonce).expect("fixed nonce length"),
                aead::Aad::from(&self.aad),
                &mut sealed,
            )
            .map_err(|_| anyhow::anyhow!("transfer record authentication failed"))?;
        Ok(serde_json::from_slice(plaintext)?)
    }

    pub fn save(&self, binding: &Binding) -> Result<()> {
        let mut nonce = [0; aead::NONCE_LEN];
        random(&mut nonce)?;
        let mut sealed = serde_json::to_vec(binding)?;
        self.key
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(&self.aad),
                &mut sealed,
            )
            .map_err(|_| anyhow::anyhow!("could not protect transfer record"))?;
        let bytes = [MAGIC, &nonce, &sealed].concat();
        ensure!(
            bytes.len() as u64 <= MAX_RECORD,
            "transfer record is too large"
        );
        Ok(pl_tool::workspace::write_file_atomically_in_existing_directory(&self.file, &bytes)?)
    }
}

fn random(bytes: &mut [u8]) -> Result<()> {
    SystemRandom::new()
        .fill(bytes)
        .map_err(|_| anyhow::anyhow!("transfer entropy unavailable"))
}

pub(super) fn valid_transfer_id(id: &str) -> bool {
    id.len() == 48
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn open_lock(path: &Path) -> io::Result<File> {
    verify_regular(path)?;
    let mut options = OpenOptions::new();
    options.create(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

pub(super) fn read_bounded(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    verify_regular(path)?;
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversized transfer record",
        ));
    }
    Ok(bytes)
}

pub(super) fn verify_regular(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata)
            if metadata.is_file()
                && !pl_tool::workspace::path_safety::is_link_or_reparse(&metadata) =>
        {
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid transfer record entry",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_remote_helper::fs::transfer::{FileVersion, TransferLocator};

    #[test]
    fn checkpoints_survive_retries_and_sealed_records_reject_other_owners_and_damage() -> Result<()>
    {
        let directory = tempfile::tempdir()?;
        let make_ledger = |session: &str, thread: &str| Ledger {
            root: directory.path().into(),
            session_id: session.into(),
            thread_id: thread.into(),
        };
        let id = "a".repeat(48);
        let original = make_ledger("s1", "t1");
        let record = original.open(&id, true)?;
        let version = FileVersion {
            identity: "1:2".into(),
            size: 80,
            modified_nanos: 42,
        };
        let mut binding = Binding {
            source: Source::AttachedSource {
                authorization_id: "authorization".into(),
            },
            source_path: "/host/file".into(),
            workspace: WorkspaceIdentity {
                endpoint: super::super::WorkspaceEndpoint::Local,
                root: "/project".into(),
            },
            host_root: "/host/workspace".into(),
            destination_domain: Domain::Workspace,
            target: TransferStatus {
                locator: TransferLocator {
                    staging_root: "/stage".into(),
                    transfer_id: id.clone(),
                },
                writer_epoch: 1,
                bytes_received: 0,
                durable_offset: 0,
                source_version: version.clone(),
                destination: "/project/file".into(),
                state: TransferState::InProgress,
                sha256: None,
                recovery_bytes_read: 0,
            },
            checkpoints: vec![],
        };
        let checkpoint = |offset| SourceCheckpoint {
            format: "test".into(),
            version: version.clone(),
            offset,
            state: b"unflushed source bytes".to_vec(),
        };
        binding.save_checkpoint(0, checkpoint(16))?;
        for _ in 0..3 {
            binding.save_checkpoint(16, checkpoint(32))?;
        }
        record.save(&binding)?;
        let file = record.file.clone();
        assert!(
            !fs::read(&file)?
                .windows(b"authorization".len())
                .any(|part| part == b"authorization")
        );
        assert!(
            original.open(&id, false).is_err(),
            "only one writer owns the transfer"
        );
        drop(record);
        let resumed = original.open(&id, false)?.load()?;
        assert_eq!(
            resumed
                .checkpoints
                .iter()
                .map(|slot| slot.offset)
                .collect::<Vec<_>>(),
            [16, 32]
        );
        for (session, thread) in [("s1", "t2"), ("s2", "t1")] {
            let transplanted = make_ledger(session, thread).open(&id, false)?;
            let error = transplanted
                .load()
                .err()
                .context("transplanted record was accepted")?;
            assert!(error.to_string().contains("authentication"));
        }
        let mut bytes = fs::read(&file)?;
        *bytes.last_mut().expect("sealed data") ^= 1;
        fs::write(&file, bytes)?;
        assert!(original.open(&id, false)?.load().is_err());
        Ok(())
    }
}
