#![allow(clippy::permissions_set_readonly_false)]
//! Synchronous Git operations for execution on the machine owning the checkout.
use git2::{ErrorCode, IndexAddOption, Oid, Repository, RepositoryInitOptions, RepositoryState};
use std::path::{Path, PathBuf};

mod branches;
mod merge;
mod relocate;
mod snapshot;
mod worktree;
pub use branches::{
    BranchInfo, RepositoryBranchListing, create_branch_here, list_branches, resolve_ref_commit,
};
pub use merge::{MergeMode, MergeOutcome};
pub use relocate::{MovedWorktreeInfo, move_worktree, move_worktree_across_filesystems};
pub use snapshot::{
    RestoredWorktreeInfo, WORKTREE_SNAPSHOT_REF_PREFIX, WorktreeSnapshotInfo,
    capture_worktree_snapshot, delete_snapshot_ref, restore_worktree_from_snapshot,
};
pub use worktree::{Registration, WorktreeStatus, registrations};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Git(#[from] git2::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("unsupported Git operation: {0}")]
    Unsupported(&'static str),
    #[error("invalid Git input: {0}")]
    Invalid(&'static str),
    #[error("repository state changed, inspect the checkout before retrying")]
    Changed,
    #[error("Git write may be incomplete: {0}")]
    Partial(#[source] Box<Error>),
}
type Result<T> = std::result::Result<T, Error>;

pub struct Checkout(Repository);

fn optional<T>(result: std::result::Result<T, git2::Error>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.code() == ErrorCode::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

// libgit2 takes the index lock during publication. Also detect replacement
// while staging files or materializing the tree, before attempting that write.
fn index_stamp(index: &git2::Index) -> Result<Option<(u64, std::time::SystemTime)>> {
    let path = index.path().ok_or(Error::Unsupported("in-memory index"))?;
    match path.metadata() {
        Ok(metadata) => Ok(Some((metadata.len(), metadata.modified()?))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn paths(spec: &[String]) -> Result<()> {
    if spec.is_empty() || spec.iter().any(|p| p.is_empty() || p.contains('\0')) {
        return Err(Error::Invalid("expected non-empty pathspec"));
    }
    if spec.iter().any(|p| {
        p.starts_with(':') || Path::new(p).is_absolute() || p.split(['/', '\\']).any(|s| s == "..")
    }) {
        return Err(Error::Unsupported("pathspec magic or outside checkout"));
    }
    Ok(())
}

impl Checkout {
    pub fn init(path: &Path, branch: Option<&str>) -> Result<Self> {
        match path.join(".git").symlink_metadata() {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(Error::Unsupported("redirected .git"));
            }
            Ok(_) => return Self::open(path),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        if let Some(existing) = optional(Repository::open(path))?
            && existing.is_bare()
        {
            return Err(Error::Unsupported("bare repository"));
        }
        let mut options = RepositoryInitOptions::new();
        options.external_template(false).mkdir(false).mkpath(false);
        let default = optional(git2::Config::open_default()?.get_string("init.defaultBranch"))?;
        if let Some(name) = branch.or(default.as_deref()) {
            if name.starts_with('-') || name.contains('\0') || !git2::Branch::name_is_valid(name)? {
                return Err(Error::Invalid("initial branch"));
            }
            options.initial_head(name);
        }
        Ok(Self(Repository::init_opts(path, &options)?))
    }

    pub fn open(path: &Path) -> Result<Self> {
        let repo = Repository::open(path)?;
        if repo.is_bare() {
            return Err(Error::Unsupported("bare repository"));
        }
        if repo.workdir().ok_or(Error::Changed)?.canonicalize()? != path.canonicalize()? {
            return Err(Error::Unsupported("redirected worktree"));
        }
        Ok(Self(repo))
    }

    fn preflight(&self, hooks: &[&str]) -> Result<()> {
        let config = self.0.config()?;
        for key in ["core.sparseCheckout", "index.sparse"] {
            if optional(config.get_bool(key))?.unwrap_or(false) {
                return Err(Error::Unsupported("sparse checkout/index"));
            }
        }
        if !hooks.is_empty() {
            if optional(config.get_path("core.hooksPath"))?.is_some() {
                return Err(Error::Unsupported("custom hooks path"));
            }
            for hook in hooks {
                if self.0.commondir().join("hooks").join(hook).try_exists()? {
                    return Err(Error::Unsupported("Git hook"));
                }
            }
        }
        Ok(())
    }

    fn head(&self) -> Result<Option<git2::Commit<'_>>> {
        match self.0.head() {
            Ok(head) => Ok(Some(head.peel_to_commit()?)),
            Err(e) if e.code() == ErrorCode::UnbornBranch => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn head_id(&self) -> Result<Option<Oid>> {
        Ok(self.head()?.map(|c| c.id()))
    }

    pub fn add(&self, spec: &[String]) -> Result<()> {
        paths(spec)?;
        self.preflight(&[])?;
        let mut index = self.0.index()?;
        index.read(true)?;
        let original = index_stamp(&index)?;
        // add_all accepts unmatched pathspecs. Check the index as well as
        // the worktree so that staging a tracked deletion remains possible.
        for pattern in spec {
            if pattern == "." || pattern == "./" {
                continue;
            }
            let matcher = git2::Pathspec::new([pattern.as_str()])?;
            let flags = git2::PathspecFlags::FIND_FAILURES | git2::PathspecFlags::FAILURES_ONLY;
            if matcher.match_index(&index, flags)?.failed_entries().len() != 0
                && matcher
                    .match_workdir(&self.0, flags)?
                    .failed_entries()
                    .len()
                    != 0
            {
                return Err(Error::Invalid("pathspec did not match any files"));
            }
        }
        let mut rejected = None;
        let result = index.add_all(
            spec,
            IndexAddOption::CHECK_PATHSPEC,
            Some(&mut |path, _| {
                if let Err(error) = self.check_attributes(path, false) {
                    rejected = Some(error);
                    return -1;
                }
                0
            }),
        );
        if let Some(error) = rejected {
            index.read(true)?;
            return Err(error);
        }
        result?;
        if index_stamp(&index)? != original {
            index.read(true)?;
            return Err(Error::Changed);
        }
        index.write()?;
        Ok(())
    }

    pub fn reset(&self, spec: &[String]) -> Result<()> {
        paths(spec)?;
        self.preflight(&[])?;
        let head = self.head()?;
        self.0
            .reset_default(head.as_ref().map(|c| c.as_object()), spec)?;
        Ok(())
    }

    fn check_attributes(&self, path: &Path, merge: bool) -> Result<()> {
        use git2::{AttrCheckFlags, AttrValue};
        for key in ["filter", "working-tree-encoding", "merge"] {
            if key == "merge" && !merge {
                continue;
            }
            let attr = AttrValue::from_bytes(self.0.get_attr_bytes(
                path,
                key,
                AttrCheckFlags::FILE_THEN_INDEX,
            )?);
            match (key, attr) {
                (_, AttrValue::Unspecified | AttrValue::False) => {}
                ("merge", AttrValue::True | AttrValue::String("text" | "binary" | "union")) => {}
                _ => {
                    return Err(Error::Unsupported(
                        "filter, encoding or custom merge driver",
                    ));
                }
            }
        }
        Ok(())
    }

    fn commit_checks(&self) -> Result<()> {
        self.preflight(&[
            "pre-commit",
            "prepare-commit-msg",
            "commit-msg",
            "post-commit",
            "reference-transaction",
        ])?;
        if optional(self.0.config()?.get_bool("commit.gpgSign"))?.unwrap_or(false) {
            return Err(Error::Unsupported("commit signing"));
        }
        Ok(())
    }

    pub fn commit(&mut self, message: &str, allow_empty: bool) -> Result<Oid> {
        if message.trim().is_empty() || message.contains('\0') {
            return Err(Error::Invalid("commit message"));
        }
        self.commit_checks()?;
        let merge = match self.0.state() {
            RepositoryState::Clean => None,
            RepositoryState::Merge => Some(self.merge_parent()?),
            _ => return Err(Error::Unsupported("repository operation in progress")),
        };
        let signature = self.0.signature().map_err(|_| {
            Error::Invalid("configure user.name and user.email on the execution host")
        })?;
        let mut index = self.0.index()?;
        index.read(true)?;
        let stamp = index_stamp(&index)?;
        let reference = self.0.find_reference("HEAD")?;
        if index.has_conflicts() {
            return Err(Error::Invalid("unmerged paths"));
        }
        let mut parents = Vec::new();
        if let Some(head) = self.head()? {
            parents.push(head);
        }
        if let Some(other) = merge {
            if parents.is_empty() {
                return Err(Error::Changed);
            }
            parents.push(self.0.find_commit(other)?);
        }
        let tree = self.0.find_tree(index.write_tree()?)?;
        if !allow_empty
            && parents.len() < 2
            && parents
                .first()
                .map_or(tree.is_empty(), |p| p.tree_id() == tree.id())
        {
            return Err(Error::Invalid("nothing to commit"));
        }
        if index_stamp(&index)? != stamp
            || self.0.find_reference("HEAD")?.symbolic_target_bytes()
                != reference.symbolic_target_bytes()
            || self.head_id()? != parents.first().map(|c| c.id())
        {
            return Err(Error::Changed);
        }
        let parents = parents.iter().collect::<Vec<_>>();
        let oid = self.0.commit(
            Some("HEAD"),
            &signature,
            &signature,
            message,
            &tree,
            &parents,
        )?;
        if merge.is_some() {
            self.0
                .cleanup_state()
                .map_err(|e| Error::Partial(Box::new(e.into())))?;
        }
        Ok(oid)
    }
}

mod operation;
pub use operation::*;
