//! Reconcile an atomic write whose error may have occurred after replacement.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, ensure};

pub(super) type FileBytes = Option<Arc<[u8]>>;

pub(super) enum Attempt {
    Durable,
    Unconfirmed {
        previous: FileBytes,
        error: anyhow::Error,
    },
}

pub(super) async fn install(
    path: PathBuf,
    bytes: Arc<[u8]>,
    fail_after_install: bool,
) -> Result<Attempt> {
    tokio::task::spawn_blocking(move || {
        let previous = read(&path).with_context(|| {
            format!(
                "persist ACP state `{}`: read previous image",
                path.display()
            )
        })?;
        let result = pl_tool::workspace::write_file_atomically(&path, &bytes);
        #[cfg(test)]
        let result = if fail_after_install && result.is_ok() {
            Err(io::Error::other(
                "injected failure after replacing ACP state",
            ))
        } else {
            result
        };
        #[cfg(not(test))]
        let _ = fail_after_install;
        let Err(error) = result else {
            return Ok(Attempt::Durable);
        };
        let error =
            anyhow::Error::new(error).context(format!("persist ACP state `{}`", path.display()));
        // Equality with the previous image is evidence that this candidate did
        // not replace it. A read error or an unknown image leaves the write fenced.
        match read(&path) {
            Ok(found) if found.as_deref() != Some(bytes.as_ref()) && found == previous => {
                Err(error)
            }
            _ => Ok(Attempt::Unconfirmed { previous, error }),
        }
    })
    .await
    .context("join ACP state persist")?
}

pub(super) async fn confirm(path: PathBuf, bytes: Arc<[u8]>, previous: FileBytes) -> Result<()> {
    tokio::task::spawn_blocking(move || {
        let found = read(&path)?;
        if found.as_deref() == Some(bytes.as_ref()) {
            // The canonical writer already synchronized the temporary file. On
            // Windows its replacement uses MOVEFILE_WRITE_THROUGH.
            #[cfg(not(windows))]
            fs::File::open(path.parent().context("ACP state path has no parent")?)?.sync_all()?;
            return Ok(());
        }
        ensure!(
            found == previous,
            "ACP state changed while confirming the previous write"
        );
        // The previous image is still installed. Retry the exact candidate and
        // keep it fenced until this write also returns a durable result.
        Ok(pl_tool::workspace::write_file_atomically(&path, &bytes)?)
    })
    .await
    .context("join ACP state confirmation")?
    .context("confirm previous ACP state write")
}

fn read(path: &Path) -> io::Result<FileBytes> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes.into())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}
