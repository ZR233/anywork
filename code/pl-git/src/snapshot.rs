//! Archive recovery snapshots: hidden refs that preserve uncommitted work across cleanup.
use super::*;
use crate::worktree::text;
use git2::{BranchType, ObjectType, Repository};
use serde::{Deserialize, Serialize};

/// Ref namespace reserved for archived worktree recovery snapshots.
///
/// Callers pass a complete ref such as `refs/anywork/snapshots/<thread-id>`; every entry point
/// refuses any name outside this namespace, so deleting or moving one snapshot can never touch
/// a branch or another ref.
pub const WORKTREE_SNAPSHOT_REF_PREFIX: &str = "refs/anywork/snapshots/";

/// A snapshot ref this call wrote, and the committed facts it preserves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeSnapshotInfo {
    pub ref_name: String,
    pub snapshot_commit: String,
    /// The commit the checkout's `HEAD` resolved to while the snapshot was taken.
    pub head_commit: String,
    /// The branch the checkout had checked out, or `None` for a detached `HEAD`.
    pub branch_name: Option<String>,
    /// True when the captured tree differs from `head_commit`, i.e. uncommitted work exists.
    pub has_uncommitted_changes: bool,
}

/// The checkout rebuilt from one snapshot ref.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoredWorktreeInfo {
    pub path: String,
    /// Registration name of the rebuilt worktree below the repository's admin directory.
    pub worktree_name: String,
    pub snapshot_ref: String,
    pub snapshot_commit: String,
    /// `HEAD` of the rebuilt checkout: the snapshot's parent commit.
    pub head_commit: String,
    /// The named branch checked out at `head_commit`, or `None` for a detached `HEAD`.
    pub branch_name: Option<String>,
    /// True when the snapshot's uncommitted changes were written back to the worktree files.
    pub restored_uncommitted_changes: bool,
}

fn check_snapshot_ref(snapshot_ref: &str) -> Result<()> {
    let Some(suffix) = snapshot_ref.strip_prefix(WORKTREE_SNAPSHOT_REF_PREFIX) else {
        return Err(Error::Invalid("snapshot ref prefix"));
    };
    if suffix.is_empty()
        || suffix.starts_with('/')
        || suffix.ends_with('/')
        || suffix.contains("..")
        || snapshot_ref.contains('\0')
        || snapshot_ref.trim() != snapshot_ref
        || !git2::Reference::is_valid_name(snapshot_ref)
    {
        return Err(Error::Invalid("snapshot ref"));
    }
    Ok(())
}

/// Identity for the worktree registration of one restored target path.
///
/// The name is derived from the target path alone, so a restore of the same location never
/// collides with the registration of a different location.
fn registration_name(target: &Path) -> Result<String> {
    let target = std::path::absolute(target)?;
    Ok(Oid::hash_object(ObjectType::Blob, target.to_string_lossy().as_bytes())?.to_string())
}

/// Captures the checkout at `worktree_root` into the hidden ref `snapshot_ref`.
///
/// The snapshot commit carries the committed `HEAD` tree plus every staged, unstaged, deleted
/// and untracked but not ignored worktree file, with `HEAD` as its parent. The real index, the
/// working tree, `HEAD` and every branch stay untouched: the repository's own index object is
/// only loaded into memory and never written back.
pub fn capture_worktree_snapshot(
    worktree_root: &Path,
    snapshot_ref: &str,
) -> Result<WorktreeSnapshotInfo> {
    check_snapshot_ref(snapshot_ref)?;
    let checkout = Checkout::open(worktree_root)?;
    checkout.preflight(&["post-checkout", "reference-transaction"])?;
    let repo = &checkout.0;
    let head = checkout.head()?.ok_or(Error::Invalid("unborn HEAD"))?;
    let head_commit = head.id();
    let branch_name = checkout.current_branch_name()?;
    let head_tree = head.tree()?;

    // Start from the committed tree so staged, unstaged, deleted and untracked work all show
    // up as differences of the worktree against `HEAD`. `write()` is never called, so the
    // checkout's real `.git/index` is never rewritten.
    let mut index = repo.index()?;
    index.read(true)?;
    index.read_tree(&head_tree)?;
    let mut rejected = None;
    let result = index.add_all(
        ["*"],
        IndexAddOption::DEFAULT,
        Some(&mut |path, _| {
            if let Err(error) = checkout.check_attributes(path, false) {
                rejected = Some(error);
                return -1;
            }
            0
        }),
    );
    if let Some(error) = rejected {
        drop(index);
        return Err(error);
    }
    result?;
    let tree_id = index.write_tree_to(repo)?;
    drop(index);
    let tree = repo.find_tree(tree_id)?;
    let has_uncommitted_changes = tree_id != head_tree.id();
    let signature = match repo.signature() {
        Ok(signature) => signature,
        // Archiving must not depend on the user's Git identity; the snapshot is an internal
        // object reachable only from the hidden snapshot ref.
        Err(_) => git2::Signature::now("anywork", "anywork@localhost")?,
    };
    let snapshot_commit = repo.commit(
        None,
        &signature,
        &signature,
        "anywork worktree snapshot",
        &tree,
        &[&head],
    )?;
    // Only the dedicated snapshot ref moves; `HEAD`, branches and the real index stay as they are.
    repo.reference(
        snapshot_ref,
        snapshot_commit,
        true,
        "anywork worktree snapshot",
    )?;
    Ok(WorktreeSnapshotInfo {
        ref_name: snapshot_ref.to_owned(),
        snapshot_commit: snapshot_commit.to_string(),
        head_commit: head_commit.to_string(),
        branch_name,
        has_uncommitted_changes,
    })
}

/// Whether `branch` is already checked out by another worktree of `repo`.
///
/// The registration of `own` is ignored: it is the checkout this restore is about to create.
fn branch_used_elsewhere(repo: &Repository, reference: &str, own: &str) -> Result<bool> {
    match repo.head() {
        Ok(head) => {
            if head.name()? == reference {
                return Ok(true);
            }
        }
        Err(error) if error.code() == ErrorCode::UnbornBranch => {}
        Err(error) => return Err(error.into()),
    }
    let worktrees = repo.commondir().join("worktrees");
    if !worktrees.try_exists()? {
        return Ok(false);
    }
    for entry in std::fs::read_dir(&worktrees)? {
        let admin = entry?.path();
        if admin.file_name().and_then(|name| name.to_str()) == Some(own) {
            continue;
        }
        match std::fs::read_to_string(admin.join("HEAD")) {
            Ok(head) if head.trim_end() == format!("ref: {reference}") => return Ok(true),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(false)
}

/// Rebuilds a managed worktree at `target_path` from the hidden ref `snapshot_ref`.
///
/// The new checkout keeps the snapshot's parent commit as `HEAD`, with the index matching it, so
/// the uncommitted work captured in the snapshot appears again as ordinary uncommitted changes.
/// `preferred_branch` is checked out when it still points at that commit and no other worktree
/// uses it; otherwise the checkout keeps a detached `HEAD`.
pub fn restore_worktree_from_snapshot(
    repo_root: &Path,
    target_path: &Path,
    snapshot_ref: &str,
    preferred_branch: Option<&str>,
) -> Result<RestoredWorktreeInfo> {
    check_snapshot_ref(snapshot_ref)?;
    let checkout = Checkout::open(repo_root)?;
    let repo = &checkout.0;
    let snapshot = optional(repo.find_reference(snapshot_ref))?
        .ok_or(Error::Invalid("missing snapshot ref"))?
        .peel_to_commit()?;
    if snapshot.parent_count() != 1 {
        return Err(Error::Invalid("snapshot commit parents"));
    }
    let snapshot_commit = snapshot.id();
    let head_commit = snapshot.parent(0)?.id();
    let head = repo.find_commit(head_commit)?;
    let head_tree = head.tree()?;
    let restore_changes = snapshot.tree_id() != head_tree.id();
    if target_path.try_exists()? {
        return Err(Error::Invalid("occupied worktree target"));
    }
    if let Some(parent) = target_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let name = registration_name(target_path)?;
    // Check out the snapshot content, then move `HEAD` and the index back onto the committed
    // baseline: the files stay at the snapshot state while Git reports them as uncommitted work.
    let base = if restore_changes {
        snapshot_commit
    } else {
        head_commit
    };
    checkout.create_detached(&name, target_path, base)?;
    let linked = Repository::open(target_path)?;
    if restore_changes {
        let finish = || -> Result<()> {
            linked.set_head_detached(head_commit)?;
            let mut index = linked.index()?;
            index.read_tree(&head_tree)?;
            index.write()?;
            Ok(())
        };
        finish().map_err(|error| Error::Partial(Box::new(error)))?;
    }
    let mut branch_name = None;
    if let Some(branch) = preferred_branch {
        let reference = format!("refs/heads/{branch}");
        let usable = match optional(repo.find_branch(branch, BranchType::Local))? {
            Some(branch) => {
                branch.get().peel_to_commit()?.id() == head_commit
                    && !branch_used_elsewhere(repo, &reference, &name)?
            }
            None => false,
        };
        if usable {
            let finish = || -> Result<()> {
                linked.set_head(&reference)?;
                Ok(())
            };
            finish().map_err(|error| Error::Partial(Box::new(error)))?;
            branch_name = Some(branch.to_owned());
        }
    }
    let head = linked.head()?;
    let expected = match &branch_name {
        Some(branch) => format!("refs/heads/{branch}"),
        None => "HEAD".to_owned(),
    };
    if head.peel_to_commit()?.id() != head_commit || head.name()? != expected.as_str() {
        return Err(Error::Changed);
    }
    let mut index = linked.index()?;
    if index.write_tree_to(&linked)? != head_tree.id() {
        return Err(Error::Changed);
    }
    Ok(RestoredWorktreeInfo {
        path: text(target_path)?,
        worktree_name: name,
        snapshot_ref: snapshot_ref.to_owned(),
        snapshot_commit: snapshot_commit.to_string(),
        head_commit: head_commit.to_string(),
        branch_name,
        restored_uncommitted_changes: restore_changes,
    })
}

/// Deletes the hidden snapshot ref `snapshot_ref`.
///
/// Returns `false` when the ref does not exist, so repeated cleanup is idempotent. Only refs
/// inside [`WORKTREE_SNAPSHOT_REF_PREFIX`] can be deleted.
pub fn delete_snapshot_ref(repo_root: &Path, snapshot_ref: &str) -> Result<bool> {
    check_snapshot_ref(snapshot_ref)?;
    let checkout = Checkout::open(repo_root)?;
    match optional(checkout.0.find_reference(snapshot_ref))? {
        Some(mut reference) => {
            reference.delete()?;
            Ok(true)
        }
        None => Ok(false),
    }
}
