use super::*;
use git2::{WorktreeAddOptions, WorktreeLockStatus, WorktreePruneOptions};

/// Discovery for read-only recovery. Missing checkouts may still have registrations.
pub fn registrations(path: &Path) -> Result<Option<(PathBuf, Vec<PathBuf>)>> {
    let Some(repo) = optional(Repository::discover(path))? else {
        return Ok(None);
    };
    let Some(root) = repo.workdir() else {
        return Ok(None);
    };
    let mut paths = Vec::new();
    for name in repo.worktrees()?.iter() {
        paths.push(
            repo.find_worktree(name?.ok_or(Error::Invalid("registration name"))?)?
                .path()
                .to_owned(),
        );
    }
    Ok(Some((root.to_owned(), paths)))
}

impl Checkout {
    /// Caller persists the registration name, target and base before this call.
    pub fn create_detached(&self, name: &str, path: &Path, base: Oid) -> Result<()> {
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            || path.try_exists()?
        {
            return Err(Error::Invalid("worktree name or occupied target"));
        }
        self.preflight(&["post-checkout", "reference-transaction"])?;
        let commit = self.0.find_commit(base)?;
        let tree = commit.tree()?;
        let mut unsupported = None;
        tree.walk(git2::TreeWalkMode::PreOrder, |dir, entry| {
            if let Ok(name) = entry.name() {
                if let Err(error) = self.check_attributes(&Path::new(dir).join(name), false) {
                    unsupported = Some(error);
                    return git2::TreeWalkResult::Abort;
                }
            } else {
                unsupported = Some(Error::Unsupported("non-UTF8 checkout path"));
                return git2::TreeWalkResult::Abort;
            }
            git2::TreeWalkResult::Ok
        })
        .or_else(|e| {
            if unsupported.is_some() {
                Ok(())
            } else {
                Err(e)
            }
        })?;
        if let Some(error) = unsupported {
            return Err(error);
        }
        let branch = self
            .0
            .branch(&format!("anywork-bootstrap/{name}"), &commit, false)?;
        let finish = || -> Result<()> {
            let mut opts = WorktreeAddOptions::new();
            opts.reference(Some(branch.get()));
            let wt = self.0.worktree(name, path, Some(&opts))?;
            wt.validate()?;
            let linked = Repository::open(path)?;
            if linked.head()?.name_bytes() != branch.get().name_bytes()
                || linked.head()?.target() != Some(base)
            {
                return Err(Error::Changed);
            }
            linked.set_head_detached(base)?;
            if !linked.head_detached()? || linked.head()?.target() != Some(base) {
                return Err(Error::Changed);
            }
            let mut transaction = self.0.transaction()?;
            let reference = branch.get().name()?;
            transaction.lock_ref(reference)?;
            if self.0.find_reference(reference)?.target() != Some(base) {
                return Err(Error::Changed);
            }
            transaction.remove(reference)?;
            transaction.commit()?;
            Ok(())
        };
        finish().map_err(|e| Error::Partial(Box::new(e)))
    }

    /// Metadata only. The owner must already have removed the verified checkout.
    pub fn prune_missing(&self, name: &str, expected: &Path) -> Result<()> {
        let wt = self.0.find_worktree(name)?;
        if wt.path() != expected || !matches!(wt.is_locked()?, WorktreeLockStatus::Unlocked) {
            return Err(Error::Changed);
        }
        match expected.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
            Ok(_) => return Err(Error::Changed),
        }
        wt.prune(Some(
            WorktreePruneOptions::new()
                .valid(false)
                .locked(false)
                .working_tree(false),
        ))?;
        if optional(self.0.find_worktree(name))?.is_some() {
            return Err(Error::Changed);
        }
        Ok(())
    }
}

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Registration {
    pub path: String,
    pub locked: bool,
    pub prunable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeStatus {
    pub head: String,
    pub branch: Option<String>,
    pub changed_files: Vec<String>,
    pub ignored_files: Vec<String>,
}

pub(crate) fn text(path: &Path) -> Result<String> {
    Ok(path
        .to_str()
        .ok_or(Error::Unsupported("non-UTF8 Git path"))?
        .to_owned())
}

impl Checkout {
    pub fn create_at(&self, name: &str, path: &Path, base: &str) -> Result<()> {
        self.create_detached(name, path, Oid::from_str(base)?)
    }
    pub fn discover_root(path: &Path) -> Result<String> {
        let repo = Repository::discover(path)?;
        text(
            repo.workdir()
                .ok_or(Error::Unsupported("bare repository"))?,
        )
    }
    pub fn admin(&self) -> Result<String> {
        text(self.0.path())
    }
    pub fn common(&self) -> Result<String> {
        text(self.0.commondir())
    }
    pub fn contains(&self, ancestor: &str, descendant: &str) -> Result<bool> {
        let a = self.0.find_commit(Oid::from_str(ancestor)?)?.id();
        let b = self.0.find_commit(Oid::from_str(descendant)?)?.id();
        Ok(a == b || self.0.graph_descendant_of(b, a)?)
    }
    pub fn list(&self) -> Result<Vec<Registration>> {
        let mut result = Vec::new();
        for name in self.0.worktrees()?.iter() {
            let wt = self
                .0
                .find_worktree(name?.ok_or(Error::Unsupported("unnamed worktree"))?)?;
            result.push(Registration {
                path: text(wt.path())?,
                locked: !matches!(wt.is_locked()?, WorktreeLockStatus::Unlocked),
                prunable: !wt.path().try_exists()?,
            });
        }
        Ok(result)
    }
    pub fn prune_absent_target(&self, path: &Path) -> Result<()> {
        let mut found = None;
        for name in self.0.worktrees()?.iter() {
            let name = name?.ok_or(Error::Changed)?;
            if self.0.find_worktree(name)?.path() == path
                && found.replace(name.to_owned()).is_some()
            {
                return Err(Error::Changed);
            }
        }
        self.prune_missing(&found.ok_or(Error::Changed)?, path)
    }

    pub fn inspect(&self) -> Result<WorktreeStatus> {
        let head = self.0.head()?;
        let mut status = WorktreeStatus {
            head: head.peel_to_commit()?.id().to_string(),
            branch: if head.is_branch() {
                Some(head.shorthand()?.into())
            } else {
                None
            },
            changed_files: Vec::new(),
            ignored_files: Vec::new(),
        };
        let mut options = git2::StatusOptions::new();
        options
            .include_untracked(true)
            .include_ignored(true)
            .recurse_untracked_dirs(true);
        let mut size = 0;
        for entry in self.0.statuses(Some(&mut options))?.iter() {
            let path = entry.path()?;
            size += path.len() + 1;
            if size > 128 * 1024 {
                return Err(Error::Unsupported(
                    "worktree status exceeds inspection limit",
                ));
            }
            if entry.status().is_ignored() {
                status.ignored_files.push(path.into())
            } else {
                status.changed_files.push(path.into())
            }
        }
        Ok(status)
    }

    /// Confirm both directions before handing a checkout to the filesystem owner.
    pub fn removal_registration(
        &self,
        target: &Path,
        force: bool,
        expected_head: Option<&str>,
    ) -> Result<String> {
        let linked = Repository::open(target)?;
        let wt = git2::Worktree::open_from_repository(&linked)?;
        wt.validate()?;
        let name = wt.name()?.ok_or(Error::Changed)?;
        if self.0.find_worktree(name)?.path() != target
            || wt.path() != target
            || linked.commondir().canonicalize()? != self.0.commondir().canonicalize()?
            || !matches!(wt.is_locked()?, WorktreeLockStatus::Unlocked)
        {
            return Err(Error::Changed);
        }
        let head = linked.head()?.peel_to_commit()?;
        if expected_head.is_some_and(|id| id != head.id().to_string()) {
            return Err(Error::Changed);
        }
        // Explicit discard must work even with a corrupt index. Check the committed
        // tree for gitlinks and let the filesystem owner reject nested repositories.
        let mut gitlink = false;
        head.tree()?
            .walk(git2::TreeWalkMode::PreOrder, |_, entry| {
                gitlink |= entry.kind() == Some(git2::ObjectType::Commit);
                git2::TreeWalkResult::Ok
            })?;
        if gitlink || target.join(".gitmodules").try_exists()? {
            return Err(Error::Unsupported("submodule checkout"));
        }
        drop(head);
        if !force {
            let status = Self(linked).inspect()?;
            // Normal child close accepts ignored files. Recovery Safe separately
            // protects them in WorktreeManager before granting removal.
            if !status.changed_files.is_empty() {
                return Err(Error::Invalid("dirty worktree"));
            }
        }
        Ok(name.into())
    }
}
