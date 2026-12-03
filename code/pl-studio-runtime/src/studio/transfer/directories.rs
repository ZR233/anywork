//! Directory creation relative to a verified, open parent on each execution side.
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use pl_remote_helper::{Executor, TargetPath};

#[derive(Clone, Copy)]
pub(super) enum Mode {
    Uploads,
    Private,
}

pub(super) fn prepare_host(anchor: &Path, path: &Path, mode: Mode) -> Result<PathBuf> {
    let relative = path
        .strip_prefix(anchor)
        .context("directory is outside the transfer owner")?;
    ensure!(
        !relative.as_os_str().is_empty(),
        "transfer directory must be below its owner"
    );
    #[cfg(unix)]
    unix::prepare(anchor, relative, mode)?;
    #[cfg(windows)]
    super::windows::prepare_directories(anchor, relative, mode)?;
    Ok(path.to_owned())
}

pub(super) async fn prepare_workspace(
    executor: &Executor,
    anchor: &TargetPath,
    path: &TargetPath,
    mode: Mode,
) -> Result<()> {
    ensure!(
        executor.target_info().os == "linux",
        "Workspace transfer requires Linux"
    );
    let relative = executor
        .relative_path(anchor, path)?
        .context("directory is outside the transfer Workspace")?;
    let mode = match mode {
        Mode::Uploads => "uploads",
        Mode::Private => "private",
    };
    // Fixed program and source. Paths are separate data arguments derived from the owner.
    let status = executor
        .command("/usr/bin/python3")
        .args([
            "-I",
            "-S",
            "-c",
            include_str!("directories.py"),
            anchor.as_str(),
            &relative,
            mode,
        ])
        .status()
        .await?;
    ensure!(
        status.success(),
        "Workspace transfer directory could not be created safely ({status:?})"
    );
    Ok(())
}

pub(super) async fn remove_published_proof(
    executor: &Executor,
    directory: &TargetPath,
) -> Result<()> {
    if executor.is_local() {
        let directory = PathBuf::from(directory.as_str());
        return tokio::task::spawn_blocking(move || {
            #[cfg(unix)]
            unix::remove_proof(&directory)?;
            #[cfg(windows)]
            super::windows::remove_proof(&directory)?;
            Ok(())
        })
        .await?;
    }
    let status = executor
        .command("/usr/bin/python3")
        .args([
            "-I",
            "-S",
            "-c",
            include_str!("directories.py"),
            directory.as_str(),
            "",
            "reap-proof",
        ])
        .status()
        .await?;
    ensure!(
        status.success(),
        "Workspace transfer proof could not be removed safely ({status:?})"
    );
    Ok(())
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::{
        ffi::CString,
        fs::File,
        io,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::{ffi::OsStrExt, fs::MetadataExt},
        },
        path::Component,
    };

    fn open_existing(path: &Path) -> Result<File> {
        let mut root = File::open("/")?;
        let mut components = path.components();
        ensure!(
            components.next() == Some(Component::RootDir),
            "transfer owner path must be absolute"
        );
        for component in components {
            root = child(&root, component, None)?;
        }
        Ok(root)
    }

    pub(super) fn prepare(anchor: &Path, relative: &Path, mode: Mode) -> Result<()> {
        let mut root = open_existing(anchor)?;
        let mut parts = relative.components().peekable();
        while let Some(component) = parts.next() {
            let private = parts.peek().is_none() && matches!(mode, Mode::Private);
            root = child(&root, component, Some(if private { 0o700 } else { 0o777 }))?;
            if private {
                let metadata = root.metadata()?;
                // SAFETY: geteuid takes no inputs and returns the current effective UID.
                ensure!(
                    metadata.mode() & 0o7777 == 0o700
                        && metadata.uid() == unsafe { libc::geteuid() },
                    "transfer directory must be owned by this user with permissions 0700"
                );
            }
        }
        Ok(())
    }

    pub(super) fn remove_proof(path: &Path) -> Result<()> {
        let directory = open_existing(path)?;
        // SAFETY: directory is a live no-follow handle, and the leaf is a fixed terminated name.
        if unsafe { libc::unlinkat(directory.as_raw_fd(), c"proof".as_ptr(), 0) } != 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::NotFound {
                return Err(error.into());
            }
        }
        directory.sync_all()?;
        Ok(())
    }

    fn child(parent: &File, component: Component<'_>, mode: Option<libc::mode_t>) -> Result<File> {
        let Component::Normal(name) = component else {
            anyhow::bail!("invalid transfer directory component");
        };
        let name = CString::new(name.as_bytes())?;
        let open = || {
            // SAFETY: parent is a live directory, and name is one terminated path component.
            let fd = unsafe {
                libc::openat(
                    parent.as_raw_fd(),
                    name.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: openat returned a fresh owned descriptor, transferred only here.
            Ok(unsafe { File::from_raw_fd(fd) })
        };
        match open() {
            Err(error) if error.kind() == io::ErrorKind::NotFound && mode.is_some() => {
                // SAFETY: the same anchored parent and single component are live during creation.
                if unsafe {
                    libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), mode.unwrap_or_default())
                } != 0
                {
                    let error = io::Error::last_os_error();
                    if error.kind() != io::ErrorKind::AlreadyExists {
                        return Err(error.into());
                    }
                }
                Ok(open()?)
            }
            result => Ok(result?),
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn directory_creation_rejects_link_ancestors_without_creating_anything_at_the_target()
    -> Result<()> {
        let root = tempfile::tempdir()?;
        let anchor = root.path().canonicalize()?;
        let outside = tempfile::tempdir()?;
        std::fs::create_dir(anchor.join("swapped"))?;
        let candidate = anchor.join("swapped/new/leaf");
        pl_tool::workspace::path_safety::validate_path_for_write(&anchor, &candidate)?;
        std::fs::rename(anchor.join("swapped"), anchor.join("original"))?;
        std::os::unix::fs::symlink(outside.path(), anchor.join("swapped"))?;
        for mode in [Mode::Private, Mode::Uploads] {
            assert!(prepare_host(&anchor, &candidate, mode).is_err());
            assert!(!outside.path().join("new").exists());
        }
        let script = include_str!("directories.py");
        let output = std::process::Command::new("/usr/bin/python3")
            .args([
                "-I",
                "-S",
                "-c",
                script,
                super::super::paths::utf8(&anchor)?,
                "swapped/new/leaf",
                "uploads",
            ])
            .output()?;
        assert!(!output.status.success());
        assert!(!outside.path().join("new").exists());
        let safe = anchor.join("new/leaf");
        prepare_host(&anchor, &safe, Mode::Private)?;
        assert!(safe.is_dir());
        Ok(())
    }
}
