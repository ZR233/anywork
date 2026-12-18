//! Controlled relocation of a registered checkout, used when a worktree pool moves.
use super::*;
use crate::worktree::text;
use git2::Repository;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};

/// Outcome of moving one registered checkout to a new location.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovedWorktreeInfo {
    /// Registration name below the repository's admin directory; unchanged by the move.
    pub name: String,
    pub old_path: String,
    pub new_path: String,
    pub head_commit: String,
    /// Branch checked out at `head_commit`, or `None` for a detached `HEAD`.
    pub branch_name: Option<String>,
    /// True when the checkout was copied across filesystems instead of renamed.
    pub copied: bool,
}

static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

fn absolute(path: &Path) -> Result<PathBuf> {
    Ok(std::path::absolute(path)?)
}

/// Renders an absolute path the way Git stores links on both platforms.
fn link_text(path: &Path) -> Result<String> {
    Ok(text(&absolute(path)?)?.replace('\\', "/"))
}

fn same_path(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    match (left.canonicalize(), right.canonicalize()) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

fn registered_name(repo: &Repository, path: &Path) -> Result<Option<String>> {
    for name in repo.worktrees()?.iter() {
        let Some(name) = name? else { continue };
        if same_path(repo.find_worktree(name)?.path(), path) {
            return Ok(Some(name.to_owned()));
        }
    }
    Ok(None)
}

fn ensure_parent(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    Ok(())
}

/// Rewrites both linking files: `<admin>/gitdir` and the checkout's `.git` file.
fn write_links(admin: &Path, checkout: &Path) -> Result<()> {
    let link = checkout.join(".git");
    match link.symlink_metadata() {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
            return Err(Error::Unsupported("redirected Git metadata"));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::Changed);
        }
        Err(error) => return Err(error.into()),
    }
    std::fs::write(admin.join("gitdir"), format!("{}\n", link_text(&link)?))?;
    std::fs::write(&link, format!("gitdir: {}\n", link_text(admin)?))?;
    Ok(())
}

/// Confirms that registration, admin backlink and `HEAD` all describe the same checkout.
fn verify(
    repo: &Repository,
    admin: &Path,
    name: &str,
    checkout: &Path,
    head_commit: Oid,
) -> Result<()> {
    let linked = Repository::open(checkout)?;
    let worktree = git2::Worktree::open_from_repository(&linked)?;
    worktree.validate()?;
    let registrations = repo
        .worktrees()?
        .iter()
        .filter(|entry| matches!(entry, Ok(Some(value)) if *value == name))
        .count();
    if worktree.name()? != Some(name)
        || !same_path(worktree.path(), checkout)
        || !same_path(repo.find_worktree(name)?.path(), checkout)
        || registrations != 1
    {
        return Err(Error::Changed);
    }
    if linked.commondir().canonicalize()? != repo.commondir().canonicalize()? {
        return Err(Error::Changed);
    }
    if linked.head()?.peel_to_commit()?.id() != head_commit {
        return Err(Error::Changed);
    }
    if std::fs::read_to_string(admin.join("gitdir"))?.trim_end()
        != link_text(&checkout.join(".git"))?
    {
        return Err(Error::Changed);
    }
    Ok(())
}

fn remove_tree(path: &Path) -> Result<()> {
    let metadata = path.symlink_metadata()?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                make_writable(path, &metadata)?;
                std::fs::remove_file(path)?;
            }
            Err(error) => return Err(error.into()),
        }
        return Ok(());
    }
    for entry in std::fs::read_dir(path)? {
        remove_tree(&entry?.path())?;
    }
    std::fs::remove_dir(path)?;
    Ok(())
}

/// Grants the owner write access that a read-only entry needs before removal.
///
/// On Unix only the owner write bit changes, so a read-only file in a shared checkout never
/// becomes writable for anyone else; Windows clears its read-only file attribute instead.
#[cfg(unix)]
fn make_writable(path: &Path, metadata: &std::fs::Metadata) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = metadata.permissions();
    permissions.set_mode(permissions.mode() | 0o200);
    std::fs::set_permissions(path, permissions)?;
    Ok(())
}

/// Grants the owner write access that a read-only entry needs before removal.
#[cfg(not(unix))]
fn make_writable(path: &Path, metadata: &std::fs::Metadata) -> Result<()> {
    let mut permissions = metadata.permissions();
    #[allow(
        clippy::permissions_set_readonly_false,
        reason = "Unix uses owner-only permission bits in the separate Unix implementation"
    )]
    permissions.set_readonly(false);
    std::fs::set_permissions(path, permissions)?;
    Ok(())
}

/// Copies one entry without following links, keeping symlinks and permissions as they are.
fn copy_entry(from: &Path, to: &Path) -> Result<()> {
    let metadata = from.symlink_metadata()?;
    if metadata.file_type().is_symlink() {
        let target = std::fs::read_link(from)?;
        copy_symlink(&target, to, from)?;
        return Ok(());
    }
    if metadata.is_dir() {
        std::fs::create_dir(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_entry(&entry.path(), &to.join(entry.file_name()))?;
        }
        std::fs::set_permissions(to, metadata.permissions())?;
        return Ok(());
    }
    std::fs::copy(from, to)?;
    std::fs::set_permissions(to, metadata.permissions())?;
    Ok(())
}

#[cfg(unix)]
fn copy_symlink(target: &Path, link: &Path, _source: &Path) -> Result<()> {
    std::os::unix::fs::symlink(target, link)?;
    Ok(())
}

#[cfg(windows)]
fn copy_symlink(target: &Path, link: &Path, source: &Path) -> Result<()> {
    // Only a directory link needs the directory flavour; a dangling link keeps the file form.
    let directory = std::fs::metadata(source).is_ok_and(|metadata| metadata.is_dir());
    if directory {
        std::os::windows::fs::symlink_dir(target, link)?;
    } else {
        std::os::windows::fs::symlink_file(target, link)?;
    }
    Ok(())
}

/// Copies `from` below `into` (a private sibling of the final location) and cuts it over.
///
/// The temporary directory is removed on every failure, so `from` stays the only copy of the
/// checkout and `to` never holds a half-copied worktree.
fn copy_into_place(from: &Path, to: &Path) -> Result<()> {
    let parent = to.parent().ok_or(Error::Invalid("worktree target"))?;
    let temp = (|| -> Result<PathBuf> {
        for _ in 0..16 {
            let candidate = parent.join(format!(
                ".anywork-worktree-move-{}-{}",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::create_dir(&candidate) {
                Ok(()) => return Ok(candidate),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        Err(Error::Invalid("worktree move staging directory"))
    })();
    let temp = temp?;
    let result = (|| -> Result<()> {
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_entry(&entry.path(), &temp.join(entry.file_name()))?;
        }
        std::fs::set_permissions(&temp, from.symlink_metadata()?.permissions())?;
        std::fs::rename(&temp, to)?;
        Ok(())
    })();
    if result.is_err() && temp.try_exists().unwrap_or(false) {
        let _ = remove_tree(&temp);
    }
    result
}

fn relocate(
    repo_root: &Path,
    old_path: &Path,
    new_path: &Path,
    copy: bool,
) -> Result<MovedWorktreeInfo> {
    let checkout = Checkout::open(repo_root)?;
    let repo = &checkout.0;
    checkout.preflight(&["post-checkout", "reference-transaction"])?;
    let old = absolute(old_path)?;
    let new = absolute(new_path)?;
    if old == new {
        return Err(Error::Invalid("worktree move target"));
    }
    match old.symlink_metadata() {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
        Ok(_) => return Err(Error::Unsupported("worktree directory")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::Invalid("missing worktree"));
        }
        Err(error) => return Err(error.into()),
    }
    if new.try_exists()? {
        return Err(Error::Invalid("occupied worktree target"));
    }
    let name = registered_name(repo, &old)?.ok_or(Error::Invalid("unregistered worktree"))?;
    let admin = repo.commondir().join("worktrees").join(&name);
    let (head_commit, branch_name) = {
        let linked = Repository::open(&old)?;
        let worktree = git2::Worktree::open_from_repository(&linked)?;
        worktree.validate()?;
        // A lock protects the registration from pruning; the admin directory that holds it
        // does not move, so a locked checkout relocates like any other.
        if worktree.name()? != Some(name.as_str()) {
            return Err(Error::Changed);
        }
        let head = linked.head()?;
        let commit = head.peel_to_commit()?.id();
        let branch = if head.is_branch() {
            Some(head.shorthand()?.to_owned())
        } else {
            None
        };
        (commit, branch)
    };
    ensure_parent(&new)?;
    let copied = if copy {
        copy_into_place(&old, &new)?;
        true
    } else {
        match std::fs::rename(&old, &new) {
            Ok(()) => false,
            Err(error) if error.kind() == std::io::ErrorKind::CrossesDevices => {
                copy_into_place(&old, &new)?;
                true
            }
            Err(error) => return Err(error.into()),
        }
    };
    let repair =
        write_links(&admin, &new).and_then(|()| verify(repo, &admin, &name, &new, head_commit));
    if let Err(error) = repair {
        if copied {
            // `old` was never modified: only the unverified copy has to disappear.
            let _ = remove_tree(&new);
            return Err(error);
        }
        // Same-filesystem move: put the checkout back where it was and restore its link.
        let rollback = (|| -> Result<()> {
            std::fs::rename(&new, &old)?;
            write_links(&admin, &old)?;
            verify(repo, &admin, &name, &old, head_commit)?;
            Ok(())
        })();
        return match rollback {
            Ok(()) => Err(error),
            Err(rollback) => Err(Error::Partial(Box::new(rollback))),
        };
    }
    if copied {
        remove_tree(&old).map_err(|error| Error::Partial(Box::new(error)))?;
    }
    Ok(MovedWorktreeInfo {
        name,
        old_path: text(&old)?,
        new_path: text(&new)?,
        head_commit: head_commit.to_string(),
        branch_name,
        copied,
    })
}

/// Moves one registered checkout to `new_path`, repairing both Git links afterwards.
///
/// The checkout is renamed when the two locations share a filesystem. A cross-device rename
/// falls back to a verified copy: the checkout is copied into a private sibling of the target,
/// cut over atomically, the links are repaired and only then is the old directory removed. On
/// any failure the old checkout stays complete and no partial new directory is left behind.
pub fn move_worktree(
    repo_root: &Path,
    old_path: &Path,
    new_path: &Path,
) -> Result<MovedWorktreeInfo> {
    relocate(repo_root, old_path, new_path, false)
}

/// Moves one registered checkout using the verified copy flow.
///
/// [`move_worktree`] selects this flow automatically when a rename reports a cross-device
/// error; callers that already know the target lives on another filesystem request it here.
pub fn move_worktree_across_filesystems(
    repo_root: &Path,
    old_path: &Path,
    new_path: &Path,
) -> Result<MovedWorktreeInfo> {
    relocate(repo_root, old_path, new_path, true)
}
