//! Acceptance of JSONL rows is separate from confirmation of the on-disk file.

use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use tokio::fs::{File, OpenOptions};
use tokio::io::{AsyncWriteExt, BufWriter};

use super::blob_sink::hash_file;

pub(super) struct EventFile {
    path: PathBuf,
    writer: Option<BufWriter<File>>,
    digest: Sha256,
    write_failed: bool,
}

impl EventFile {
    pub(super) fn new(path: PathBuf) -> Self {
        Self {
            path,
            writer: None,
            digest: Sha256::new(),
            write_failed: false,
        }
    }

    pub(super) fn can_append(&self) -> bool {
        !self.write_failed
    }

    pub(super) async fn append(&mut self, row: &[u8]) -> Result<()> {
        ensure!(
            !self.write_failed,
            "events file has a previous write failure"
        );
        let result = self.append_inner(row).await;
        if result.is_err() {
            self.write_failed = true;
        } else {
            self.digest.update(row);
        }
        result
    }

    async fn append_inner(&mut self, row: &[u8]) -> Result<()> {
        if self.writer.is_none() {
            let file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&self.path)
                .await
                .with_context(|| format!("open events file {}", self.path.display()))?;
            self.writer = Some(BufWriter::new(file));
        }
        self.writer
            .as_mut()
            .expect("events file opened")
            .write_all(row)
            .await?;
        Ok(())
    }

    /// Expose `runStarted` before runtime startup can fail without a Session
    /// to finalize the archive. Final durability is still checked at seal.
    pub(super) async fn flush_start(&mut self) -> Result<()> {
        self.writer
            .as_mut()
            .context("events file not initialized")?
            .flush()
            .await
            .context("flush runStarted event")
    }

    /// Only return a final digest if the actual file agrees with the sequence
    /// of complete rows the writer accepted. An I/O error can leave a torn row.
    pub(super) async fn finish(&mut self) -> Result<Option<String>> {
        let Some(mut writer) = self.writer.take() else {
            return Ok(None);
        };
        writer.flush().await.context("flush events file")?;
        let file = writer.into_inner();
        file.sync_all().await.context("sync events file")?;
        drop(file);
        let actual = hash_file(&self.path).await.context("measure events file")?;
        let expected = hex::encode(self.digest.clone().finalize());
        ensure!(
            actual == expected,
            "events file does not match the complete JSONL rows written"
        );
        Ok(Some(actual))
    }
}
