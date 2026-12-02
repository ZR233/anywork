//! A separate control lock revokes epochs before joining the data lock.
//! Foreground stream owners observe this small target record while waiting for
//! input; this also works between independent foreground helper processes.
use super::{Directory, Result, TransferError, TransferLocator, load_record};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fs::File, io, path::Path};

pub(super) struct RevocationLease {
    _lock: File,
    dir: Directory,
    issued: u64,
    revoked: u64,
}

#[derive(Serialize, Deserialize)]
struct Revoked {
    format_version: u32,
    epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    issued_epoch: Option<u64>,
    checksum: [u8; 32],
}
impl RevocationLease {
    pub fn advance(&mut self, checkpoint_epoch: u64) -> Result<u64> {
        let next = checkpoint_epoch
            .max(self.issued)
            .max(self.revoked)
            .checked_add(1)
            .ok_or_else(|| TransferError::InvalidInput("writer epoch overflow".into()))?;
        // Reserve durably before the data checkpoint or an ACK can expose this
        // epoch. A failed checkpoint consumes a token rather than reusing it.
        persist(&self.dir, next, self.revoked)?;
        self.issued = next;
        Ok(next)
    }
}

fn checksum(issued: u64, revoked: u64) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(2_u32.to_le_bytes());
    hash.update(issued.to_le_bytes());
    hash.update(revoked.to_le_bytes());
    hash.finalize().into()
}

fn persist(dir: &Directory, issued: u64, revoked: u64) -> Result<()> {
    dir.store(
        "revoked",
        &Revoked {
            format_version: 2,
            epoch: revoked,
            issued_epoch: Some(issued),
            checksum: checksum(issued, revoked),
        },
        false,
    )?;
    // Make revocation visible to the foreground reader before waiting for fsync,
    // then make the fencing bounds durable before issuing any successor lease.
    dir.open_file("revoked", true, false)?.sync_all()?;
    dir.sync()?;
    Ok(())
}

pub(super) fn initialize(dir: &Directory) -> Result<()> {
    persist(dir, 1, 0)
}
fn directory(locator: &TransferLocator) -> Result<Directory> {
    if locator.transfer_id.len() != 48
        || !locator.transfer_id.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(TransferError::InvalidInput("invalid transfer ID".into()));
    }
    let root = Directory::open(Path::new(&locator.staging_root))?;
    root.private()?;
    Ok(root.child(&locator.transfer_id, false)?)
}
fn epochs(dir: &Directory) -> Result<Revoked> {
    match dir.read_json::<Revoked>("revoked") {
        Ok(record)
            if record.format_version == 1
                && record.issued_epoch.is_none()
                && record.checksum
                    == <[u8; 32]>::from(Sha256::digest(record.epoch.to_le_bytes())) =>
        {
            Ok(record)
        }
        Ok(record)
            if record.format_version == 2
                && record.issued_epoch.is_some_and(|issued| {
                    issued >= record.epoch && record.checksum == checksum(issued, record.epoch)
                }) =>
        {
            Ok(record)
        }
        Ok(_) => Err(TransferError::InvalidInput(
            "damaged revocation record".into(),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(TransferError::InvalidInput(
            "missing writer epoch ledger; freshness cannot be proved".into(),
        )),
        Err(error) => Err(error.into()),
    }
}
pub(super) fn is_revoked(locator: &TransferLocator, epoch: u64) -> Result<bool> {
    Ok(epoch <= epochs(&directory(locator)?)?.epoch)
}
pub(super) fn revoke(locator: &TransferLocator, epoch: Option<u64>) -> Result<RevocationLease> {
    let dir = directory(locator)?;
    let lock = dir.open_file("revoke-lock", true, false)?;
    lock.lock()?;
    // Only recovery and abort change epochs, and both retain this control lock
    // through their transaction. A chunk may checkpoint but never changes epoch.
    let record = load_record(&dir)?;
    if record.state != super::TransferState::InProgress {
        return Ok(RevocationLease {
            _lock: lock,
            dir,
            issued: record.writer_epoch,
            revoked: record.writer_epoch,
        });
    }
    let previous = epochs(&dir)?;
    // Format 1 stored only the revoked bound. Its successor could already have
    // been issued by the old implementation, even if that checkpoint was lost.
    // Decode it conservatively here; all writes use the current format.
    let issued = match previous.issued_epoch {
        Some(issued) => issued,
        None => previous
            .epoch
            .checked_add(1)
            .ok_or_else(|| TransferError::InvalidInput("legacy writer epoch overflow".into()))?,
    }
    .max(record.writer_epoch);
    let revoked = previous.epoch;
    if epoch.is_some_and(|epoch| epoch != issued) {
        return Err(TransferError::StaleWriter);
    }
    let revoked = revoked.max(issued);
    persist(&dir, issued, revoked)?;
    Ok(RevocationLease {
        _lock: lock,
        dir,
        issued,
        revoked,
    })
}
