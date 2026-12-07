//! Generated-file publication that retains concurrent writers' content.
//!
//! An advisory [`lock`] only coordinates project publishers. It is NOT file
//! compare-and-swap and cannot exclude an editor. Never rename a candidate over
//! the live target. Instead, move the actual target directory entry into a new,
//! exclusive recovery directory in the target's parent, validate it THERE, then
//! install the candidate with `hard_link` (which fails if the target exists).
//! Validated, still-equal existing bytes take a read-only `Unchanged` fast path
//! before allocating any recovery directory; this observation is not CAS.
//!
//! Recovery storage is permanent: no Drop/cleanup/unlink/overwrite of its files,
//! on success OR failure. An editor holding the original file open may continue
//! writing to that inode, including after successful publication. Keeping only
//! a byte-copy or deleting the retained entry after one last hash would lose
//! those writes. Always report the recovery location, even on success.
//!
//! There is a visible missing-target interval, and a failed installation may
//! leave the original only at the reported recovery path. Do not auto-restore:
//! an unconditional rename back could itself clobber a concurrent save. This is
//! content retention, not a claim of atomic replacement, CAS, or crash/power-loss
//! durability. Like tempfile, this assumes a trusted parent and private recovery
//! namespace; it does not protect against deliberate tampering with that
//! namespace by a process with the same filesystem authority.

use anyhow::{Context as _, Result, bail};
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PublishOutcome {
    Unchanged,
    Written,
}

/// Reads `path` only when it is a regular file (never a symlink) whose first
/// lines open with exactly this generator's `marker`; returns its content as the
/// fingerprint the caller passes back to [`publish`].
///
/// The marker has to open the file byte for byte, because a marker that only
/// appears later would let unrelated content claim ownership and the publisher
/// would overwrite a file the scanner refuses to skip. The marker may span lines
/// (the Dart bindings carry a multi-line provenance header), so the check is
/// "starts with the whole marker and the next byte is a newline or the end of
/// the file" rather than "the first line equals the marker".
/// Whether `content` opens with exactly this project's generated marker.
///
/// Contract: the marker is the exact opening bytes of the file and its
/// terminating newline is **not** part of it. Generated files are LF-only, so
/// the byte after the marker must be a newline or the end of the file. A
/// carriage return (CRLF), a trailing space or any other byte fails closed
/// instead of being normalised: the emitter never writes those, and guessing
/// would let the scanner and the publisher accept different files.
pub(crate) fn marker_opens(content: &str, marker: &str) -> bool {
    let marker = marker.trim_end_matches('\n');
    match content.strip_prefix(marker) {
        Some(rest) => rest.is_empty() || rest.starts_with('\n'),
        None => false,
    }
}

pub(crate) fn read_owned(path: &Path, marker: &str) -> Result<Option<String>> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| format!("failed to inspect {}", path.display()));
        }
    };
    if metadata.file_type().is_symlink() {
        bail!(
            "refusing to touch {}: it is a symbolic link",
            path.display()
        );
    }
    if !metadata.is_file() {
        bail!(
            "refusing to touch {}: it is not a regular file",
            path.display()
        );
    }
    let content =
        fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))?;
    if !marker_opens(&content, marker) {
        bail!(
            "refusing to overwrite {}: it does not open with this generator's marker",
            path.display()
        );
    }
    Ok(Some(content))
}

/// Advisory cross-process lock for the observers publish sequence.
///
/// Every official entry point that publishes an observation artifact (the
/// shared `generate-gui` step) takes it before reading its inputs and holds it
/// until the artifact is published. Acquisition is non-blocking: a second
/// publisher fails with a clear error instead of queueing, so there is no lock
/// ordering to deadlock on (this is the only lock in the sequence). The OS
/// releases it when the process exits, including on a crash.
pub(crate) struct PublishLock {
    file: fs::File,
}

pub(crate) fn lock(path: &Path) -> Result<PublishLock> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let file = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)
        .with_context(|| format!("failed to open the publish lock {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(PublishLock { file }),
        Err(std::fs::TryLockError::WouldBlock) => bail!(
            "another process holds the observation publish lock ({})",
            path.display()
        ),
        Err(std::fs::TryLockError::Error(error)) => {
            bail!("cannot take the publish lock {}: {error}", path.display())
        }
    }
}

impl Drop for PublishLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// Publishes only after ownership/semantic checks performed by the caller.
///
/// A missing target uses no-clobber creation. An existing target is preserved as
/// a directory entry (not copied), checked against `expected` after the move,
/// and replaced by a no-clobber link. Thus a save that wins either boundary is
/// preserved: before the move in recovery, or after the move at the live path.
/// Even if a writer changes the old inode after validation, recovery retains it.
pub(crate) fn publish(
    path: &Path,
    expected: Option<&str>,
    content: &str,
) -> Result<PublishOutcome> {
    match (fs::symlink_metadata(path), expected) {
        (Ok(metadata), _) if metadata.file_type().is_symlink() || !metadata.is_file() => {
            bail!(
                "refusing to touch {}: it is not a regular file",
                path.display()
            );
        }
        (Ok(_), None) => bail!(
            "refusing to overwrite {}: it appeared after the check",
            path.display()
        ),
        (Err(error), Some(_)) if error.kind() == std::io::ErrorKind::NotFound => {
            bail!(
                "refusing to recreate {}: it disappeared after the check",
                path.display()
            );
        }
        (Err(error), _) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(error).with_context(|| format!("failed to inspect {}", path.display()));
        }
        _ => {}
    }
    // Only a still-matching, validated old snapshot can take this read-only
    // branch. Do not allocate recovery storage for a normal repeated generate.
    if expected == Some(content) && unchanged_regular_file(path, content)? {
        return Ok(PublishOutcome::Unchanged);
    }
    let publication = RetainedPublication::stage(path, content)?;
    let result = (|| {
        if let Some(previous) = expected {
            publication.preserve_previous(path, previous)?;
        }
        publication.install_no_clobber(path)
    })();
    result
        .with_context(|| publication.recovery_message(path))
        .map(|()| PublishOutcome::Written)
}

/// One read-only observation, not CAS: an editor may save after the final read.
/// Never write back to "restore" that observed equality. Changed bytes or
/// metadata decline the fast path; errors/nonregular paths fail closed.
fn unchanged_regular_file(path: &Path, content: &str) -> Result<bool> {
    use std::io::Read as _;
    let inspect = || -> Result<fs::Metadata> {
        let metadata = fs::symlink_metadata(path)
            .with_context(|| format!("failed to inspect {}", path.display()))?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            bail!(
                "refusing to touch {}: it is not a regular file",
                path.display()
            );
        }
        Ok(metadata)
    };
    let before = inspect()?;
    let mut file =
        fs::File::open(path).with_context(|| format!("failed to read {}", path.display()))?;
    let opened = file.metadata()?;
    if !opened.is_file() {
        bail!(
            "refusing to read {}: it is not a regular file",
            path.display()
        );
    }
    let mut actual = Vec::new();
    file.read_to_end(&mut actual)
        .with_context(|| format!("failed to read {}", path.display()))?;
    let after_read = file.metadata()?;
    let current = inspect()?;
    // Metadata checks only reject observed drift. They do not claim an atomic
    // filesystem identity/byte comparison, nor protection from later saves.
    let stable = [&before, &after_read, &current]
        .into_iter()
        .all(|metadata| {
            metadata.len() == opened.len()
                && matches!((metadata.modified(), opened.modified()),
                (Ok(left), Ok(right)) if left == right)
        });
    Ok(stable && actual == content.as_bytes())
}

/// A publication's private, same-filesystem storage. PathBuf has no destructor
/// that deletes files: once allocated, neither old nor candidate is cleaned up.
/// In particular, never keep a TempDir/NamedTempFile guard around moved entries.
struct RetainedPublication {
    directory: PathBuf,
    candidate: PathBuf,
    previous: PathBuf,
}

impl RetainedPublication {
    fn stage(path: &Path, content: &str) -> Result<Self> {
        let parent = path.parent().context("generated path has no parent")?;
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
        let name = path
            .file_name()
            .context("generated path has no file name")?;
        let prefix = format!(".{}.publish-", name.to_string_lossy());
        let mut builder = tempfile::Builder::new();
        // Disable cleanup at construction, not just after the move. A panic,
        // early error or unwinding must not recursively remove retained data.
        builder.prefix(&prefix).disable_cleanup(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let directory = builder
            .tempdir_in(parent)
            .with_context(|| {
                format!(
                    "failed to reserve recovery storage next to {}",
                    path.display()
                )
            })?
            .keep();
        let publication = Self {
            candidate: directory.join("candidate"),
            previous: directory.join("previous"),
            directory,
        };
        // Report BEFORE moving anything, so a terminated publisher also leaves
        // a useful recovery location in its output. Windows inherits the
        // trusted parent's ACL; Unix additionally makes this directory 0700.
        eprintln!("{}", publication.recovery_message(path));
        let staged = (|| -> Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&publication.candidate)?;
            file.write_all(content.as_bytes())?;
            file.sync_all()?;
            // Drop the handle, but never unlink its directory entry. This also
            // lets Windows hard-link the candidate without an open write handle.
            Ok(())
        })();
        staged.with_context(|| publication.recovery_message(path))?;
        Ok(publication)
    }

    fn preserve_previous(&self, path: &Path, expected: &str) -> Result<()> {
        // `previous` is absent inside OUR exclusively allocated namespace.
        // rename never targets the live name and never follows a symlink at
        // `path`. If an editor atomically saved B after the caller read A, B is
        // the entry moved here; it is not lost as with candidate -> live rename.
        // Cross-filesystem moves and Windows sharing/permission failures stop
        // here; there is no copy/delete fallback.
        fs::rename(path, &self.previous).with_context(|| {
            format!(
                "failed to preserve {} as {}; original entry was not replaced by a candidate",
                path.display(),
                self.previous.display()
            )
        })?;
        match current_fingerprint(&self.previous)? {
            Some(actual) if actual == expected => Ok(()),
            Some(_) => bail!(
                "refusing to publish {}: the actual moved entry differs from the validated snapshot; \
                 all moved content is retained at {} (live path may be absent or concurrently recreated)",
                path.display(),
                self.previous.display()
            ),
            None => bail!(
                "retained entry {} unexpectedly disappeared",
                self.previous.display()
            ),
        }
    }

    fn install_no_clobber(&self, path: &Path) -> Result<()> {
        // Per std::fs::hard_link, an existing file/directory/symlink at `path`
        // is an error. The candidate is our closed, create_new regular file on
        // the same filesystem. No rename/remove/retry fallback is allowed.
        fs::hard_link(&self.candidate, path).with_context(|| {
            format!(
                "no-clobber installation at {} failed; any competing entry is untouched",
                path.display()
            )
        })
    }

    fn recovery_message(&self, path: &Path) -> String {
        format!(
            "publication recovery for {}: retained directory {}; moved original (if any) {}; \
             candidate {}; no automatic cleanup or overwrite rollback; keep the original entry \
             while any writer may still hold it open",
            path.display(),
            self.directory.display(),
            self.previous.display(),
            self.candidate.display()
        )
    }
}

fn current_fingerprint(path: &Path) -> Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => bail!(
            "refusing to touch {}: it is not a regular file",
            path.display()
        ),
        Ok(_) => {
            Ok(Some(fs::read_to_string(path).with_context(|| {
                format!("failed to read {}", path.display())
            })?))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("failed to inspect {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::{PublishOutcome, RetainedPublication, marker_opens, publish};
    use std::fs;
    use std::io::{Seek as _, SeekFrom, Write as _};
    use std::path::Path;

    fn fixture() -> tempfile::TempDir {
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("target/xtask/retained-publication-tests");
        fs::create_dir_all(&base).unwrap();
        tempfile::Builder::new()
            .prefix("case-")
            .tempdir_in(base)
            .unwrap()
    }

    #[test]
    fn unchanged_publications_allocate_nothing_and_keep_the_original_inode() {
        let temp = fixture();
        let path = temp.path().join("artifact");
        fs::write(&path, "A").unwrap();
        let mut editor = fs::OpenOptions::new().write(true).open(&path).unwrap();
        for _ in 0..3 {
            assert_eq!(
                publish(&path, Some("A"), "A").unwrap(),
                PublishOutcome::Unchanged
            );
            assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
        }
        // A handle opened BEFORE publish must still address the live inode.
        // A later editor save is not undone after an Unchanged observation.
        editor.write_all(b"B").unwrap();
        editor.sync_all().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "B");
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
    }

    #[test]
    fn drift_after_validation_is_preserved_and_never_reported_as_written() {
        for candidate in ["A", "B"] {
            let temp = fixture();
            let path = temp.path().join("artifact");
            fs::write(&path, "A").unwrap();
            let snapshot = fs::read_to_string(&path).unwrap();
            // Noncooperating editor saves between validation and publication.
            fs::write(&path, "B").unwrap();
            let error = format!(
                "{:#}",
                publish(&path, Some(&snapshot), candidate).unwrap_err()
            );
            let retained = fs::read_dir(temp.path())
                .unwrap()
                .map(|entry| entry.unwrap().path().join("previous"))
                .find(|entry| fs::read_to_string(entry).ok().as_deref() == Some("B"))
                .expect("actual editor content must remain recoverable");
            assert!(error.contains(&retained.display().to_string()), "{error}");
            assert!(!path.exists(), "drift must not install any candidate");
            // Even when B equals the candidate, it differs from the validated
            // snapshot: neither Unchanged nor Written is a valid success.
        }
    }

    #[test]
    fn public_publisher_updates_owned_file_and_retains_actual_original() {
        let temp = fixture();
        let path = temp.path().join("artifact");
        publish(&path, None, "A").unwrap();
        publish(&path, Some("A"), "candidate").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "candidate");
        let originals: Vec<_> = fs::read_dir(temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().path().join("previous"))
            .filter(|entry| entry.is_file())
            .collect();
        assert_eq!(originals.len(), 1);
        assert_eq!(fs::read_to_string(&originals[0]).unwrap(), "A");
        // A stale snapshot must not silently overwrite B. Its actual content
        // is retained even though the live path becomes absent on this error.
        fs::write(&path, "B").unwrap();
        let error = format!("{:#}", publish(&path, Some("candidate"), "C").unwrap_err());
        let retained_b = fs::read_dir(temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().path().join("previous"))
            .find(|entry| fs::read_to_string(entry).ok().as_deref() == Some("B"))
            .expect("actual replaced entry B must survive");
        assert!(error.contains(&retained_b.display().to_string()), "{error}");
        assert!(!path.exists());
    }

    #[test]
    fn save_between_snapshot_and_move_is_retained_and_rejected() {
        let temp = fixture();
        let path = temp.path().join("artifact");
        fs::write(&path, "A").unwrap();
        let publication = RetainedPublication::stage(&path, "candidate").unwrap();
        let editor_staging = temp.path().join("editor-save");
        fs::write(&editor_staging, "B").unwrap();
        // Model an editor's atomic save, not a second generator taking our
        // advisory lock. The std rename semantics replace this fixture A.
        fs::rename(editor_staging, &path).unwrap();
        let error = format!(
            "{:#}",
            publication.preserve_previous(&path, "A").unwrap_err()
        );
        assert!(
            error.contains(&publication.previous.display().to_string()),
            "{error}"
        );
        let retained = publication.previous.clone();
        drop(publication);
        assert_eq!(fs::read_to_string(retained).unwrap(), "B");
        assert!(!path.exists());
    }

    #[test]
    fn save_or_create_after_the_move_wins_no_clobber_installation() {
        for existed in [false, true] {
            let temp = fixture();
            let path = temp.path().join("artifact");
            let publication = RetainedPublication::stage(&path, "candidate").unwrap();
            if existed {
                fs::write(&path, "A").unwrap();
                publication.preserve_previous(&path, "A").unwrap();
            }
            fs::write(&path, "B").unwrap();
            assert!(publication.install_no_clobber(&path).is_err());
            let previous = publication.previous.clone();
            let candidate = publication.candidate.clone();
            drop(publication);
            assert_eq!(fs::read_to_string(&path).unwrap(), "B");
            assert_eq!(fs::read_to_string(candidate).unwrap(), "candidate");
            if existed {
                assert_eq!(fs::read_to_string(previous).unwrap(), "A");
            }
        }
    }

    #[test]
    fn original_open_handle_writes_survive_after_success_and_drop() {
        let temp = fixture();
        let path = temp.path().join("artifact");
        fs::write(&path, "A").unwrap();
        let mut editor = fs::OpenOptions::new().write(true).open(&path).unwrap();
        let publication = RetainedPublication::stage(&path, "candidate").unwrap();
        publication.preserve_previous(&path, "A").unwrap();
        let retained = publication.previous.clone();
        publication.install_no_clobber(&path).unwrap();
        drop(publication);
        editor.seek(SeekFrom::Start(0)).unwrap();
        editor.set_len(0).unwrap();
        editor.write_all(b"late in-place save B").unwrap();
        editor.sync_all().unwrap();
        assert_eq!(
            fs::read_to_string(&retained).unwrap(),
            "late in-place save B"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "candidate");
        // Close writer before this test's fixture is reclaimed.
        drop(editor);
    }

    #[test]
    fn replacement_with_directory_is_preserved_without_recursive_cleanup() {
        let temp = fixture();
        let path = temp.path().join("artifact");
        let publication = RetainedPublication::stage(&path, "candidate").unwrap();
        fs::create_dir(&path).unwrap();
        fs::write(path.join("manual"), "B").unwrap();
        assert!(publication.preserve_previous(&path, "A").is_err());
        let retained = publication.previous.clone();
        drop(publication);
        assert_eq!(fs::read_to_string(retained.join("manual")).unwrap(), "B");
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn replacement_with_symlink_is_moved_not_followed_and_never_unlinked() {
        let temp = fixture();
        let path = temp.path().join("artifact");
        let manual = temp.path().join("manual");
        fs::write(&manual, "B").unwrap();
        let publication = RetainedPublication::stage(&path, "candidate").unwrap();
        std::os::unix::fs::symlink(&manual, &path).unwrap();
        assert!(publication.preserve_previous(&path, "A").is_err());
        let retained = publication.previous.clone();
        drop(publication);
        assert!(
            fs::symlink_metadata(&retained)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_link(retained).unwrap(), manual);
        assert_eq!(fs::read_to_string(manual).unwrap(), "B");
        assert!(!path.exists());
    }

    const SINGLE: &str =
        "// generated by `cargo xtask generate-gui`: observation export index - do not edit";
    const MULTI: &str = "// GENERATED CODE - DO NOT MODIFY BY HAND.\n// second provenance line\n";

    /// Both real emitters' headers open their file: the single-line index marker
    /// and the multi-line provenance constant whose own text ends with a newline.
    #[test]
    fn marker_opens_accepts_both_emitters_headers() {
        // Index output: marker, newline, body.
        assert!(marker_opens(
            &format!("{SINGLE}\npub mod events {{}}\n"),
            SINGLE
        ));
        // Dart bindings, non-empty: the marker ends with a newline and the first
        // import follows immediately.
        assert!(marker_opens(&format!("{MULTI}import 'x' as y;\n"), MULTI));
        // Dart bindings, empty: an extra blank line precedes the class.
        assert!(marker_opens(
            &format!("{MULTI}\nfinal class T {{}}\n"),
            MULTI
        ));
        // A file that is exactly the marker has no body and is still ours.
        assert!(marker_opens(MULTI.trim_end_matches('\n'), MULTI));
    }

    /// The LF contract is enforced, not normalised.
    #[test]
    fn marker_opens_rejects_crlf_trailing_space_and_later_markers() {
        assert!(!marker_opens(
            &format!("{SINGLE} \npub mod events {{}}\n"),
            SINGLE
        ));
        assert!(!marker_opens(
            &format!("{SINGLE}\r\npub mod events {{}}\n"),
            SINGLE
        ));
        assert!(!marker_opens(&format!("\n{SINGLE}\n"), SINGLE));
        assert!(!marker_opens(&format!("{SINGLE}extra\n"), SINGLE));
    }
}
