//! Local branch listing, baseline resolution and explicit branch creation.
use super::*;
use git2::{BranchType, Repository};
use serde::{Deserialize, Serialize};

/// One local branch and the commit it points at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchInfo {
    pub name: String,
    pub commit: String,
    /// True only for the branch the checkout's `HEAD` currently points at.
    pub is_head: bool,
}

/// Local branches together with the checkout's current `HEAD` facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryBranchListing {
    /// An unborn branch keeps its name; a detached `HEAD` has none.
    pub current_branch: Option<String>,
    /// `None` while `HEAD` is unborn.
    pub head_commit: Option<String>,
    pub branches: Vec<BranchInfo>,
}

fn open_repository(path: &Path) -> Result<Repository> {
    let repo = Repository::open(path)?;
    if repo.is_bare() {
        return Err(Error::Unsupported("bare repository"));
    }
    Ok(repo)
}

/// The branch an unborn `HEAD` names, without creating or resolving it.
fn unborn_branch(repo: &Repository) -> Result<Option<String>> {
    let head = optional(repo.find_reference("HEAD"))?;
    let target = head
        .as_ref()
        .and_then(|head| head.symbolic_target().ok().flatten());
    Ok(target
        .and_then(|target| target.strip_prefix("refs/heads/"))
        .map(str::to_owned))
}

/// Lists the local branches of the repository at `repo_root` together with its current `HEAD`.
///
/// An unborn `HEAD` is a normal state: it reports the pending branch name, `head_commit: None`
/// and no branches instead of failing. Nothing is created or modified.
pub fn list_branches(repo_root: &Path) -> Result<RepositoryBranchListing> {
    let repo = open_repository(repo_root)?;
    let head = match repo.head() {
        Ok(head) => Some(head),
        Err(error) if error.code() == ErrorCode::UnbornBranch => None,
        Err(error) => return Err(error.into()),
    };
    let current_branch = match &head {
        Some(head) if head.is_branch() => Some(head.shorthand()?.to_owned()),
        Some(_) => None,
        None => unborn_branch(&repo)?,
    };
    let head_commit = match &head {
        Some(head) => Some(head.peel_to_commit()?.id().to_string()),
        None => None,
    };
    let mut branches = Vec::new();
    for entry in repo.branches(Some(BranchType::Local))? {
        let (branch, _) = entry?;
        let name = branch
            .name()?
            .ok_or(Error::Unsupported("non-UTF8 branch name"))?
            .to_owned();
        branches.push(BranchInfo {
            commit: branch.get().peel_to_commit()?.id().to_string(),
            is_head: branch.is_head(),
            name,
        });
    }
    branches.sort_by_key(|branch| branch.name.clone());
    Ok(RepositoryBranchListing {
        current_branch,
        head_commit,
        branches,
    })
}

/// Resolves the baseline reference of a checkout to a full 40 character commit hex.
///
/// `None` resolves `HEAD` and refuses an unborn `HEAD`, because a baseline must name a commit.
/// `Some(reference)` accepts what Git accepts for a local branch, tag, ref or commit id.
pub fn resolve_ref_commit(repo_root: &Path, base_ref: Option<&str>) -> Result<String> {
    let repo = open_repository(repo_root)?;
    let commit = match base_ref {
        None => match repo.head() {
            Ok(head) => head.peel_to_commit()?,
            Err(error) if error.code() == ErrorCode::UnbornBranch => {
                return Err(Error::Invalid("unborn HEAD"));
            }
            Err(error) => return Err(error.into()),
        },
        Some(reference) => {
            if reference.is_empty()
                || reference.contains('\0')
                || reference.starts_with('-')
                || reference.trim() != reference
            {
                return Err(Error::Invalid("base reference"));
            }
            repo.revparse_single(reference)?.peel_to_commit()?
        }
    };
    Ok(commit.id().to_string())
}

fn check_branch_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.contains('\0')
        || name.starts_with('-')
        || name.starts_with("refs/")
        || name == "HEAD"
        || !git2::Branch::name_is_valid(name)?
    {
        return Err(Error::Invalid("branch name"));
    }
    Ok(())
}

impl Checkout {
    /// The branch `HEAD` points at, or `None` for a detached or unborn `HEAD`.
    pub(crate) fn current_branch_name(&self) -> Result<Option<String>> {
        match self.0.head() {
            Ok(head) if head.is_branch() => Ok(Some(head.shorthand()?.to_owned())),
            Ok(_) => Ok(None),
            Err(error) if error.code() == ErrorCode::UnbornBranch => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Creates a local branch at `HEAD` and points `HEAD` at it.
    ///
    /// An existing branch is an error and is never overwritten. The index and every
    /// uncommitted file stay untouched, because the branch starts at the commit `HEAD`
    /// already resolves to.
    pub fn create_branch(&self, name: &str) -> Result<BranchInfo> {
        check_branch_name(name)?;
        self.preflight(&["post-checkout", "reference-transaction"])?;
        let head = self.head()?.ok_or(Error::Invalid("unborn HEAD"))?;
        let commit = head.id();
        if optional(self.0.find_branch(name, BranchType::Local))?.is_some() {
            return Err(Error::Invalid("branch already exists"));
        }
        let reference = format!("refs/heads/{name}");
        let _branch = self.0.branch(name, &head, false)?;
        let finish = || -> Result<()> {
            let mut transaction = self.0.transaction()?;
            transaction.lock_ref("HEAD")?;
            transaction.lock_ref(&reference)?;
            if self.head_id()? != Some(commit)
                || self.0.find_reference(&reference)?.target() != Some(commit)
            {
                return Err(Error::Changed);
            }
            transaction.set_symbolic_target(
                "HEAD",
                &reference,
                None,
                "branch: Created from HEAD",
            )?;
            transaction.commit()?;
            if self.head_id()? != Some(commit) || self.0.head()?.name()? != reference {
                return Err(Error::Changed);
            }
            Ok(())
        };
        if let Err(error) = finish() {
            // Undo only the branch this call created; a concurrent change keeps the error.
            let rollback = (|| -> Result<()> {
                let mut branch = self.0.find_branch(name, BranchType::Local)?;
                if branch.get().target() != Some(commit) {
                    return Err(Error::Changed);
                }
                branch.delete()?;
                Ok(())
            })();
            return match rollback {
                Ok(()) => Err(error),
                Err(rollback) => Err(Error::Partial(Box::new(rollback))),
            };
        }
        Ok(BranchInfo {
            name: name.to_owned(),
            commit: commit.to_string(),
            is_head: true,
        })
    }
}

/// Creates a local branch at the current `HEAD` of `worktree_root` and switches to it.
///
/// The branch name must be a valid local branch name; an already existing branch is an error
/// and is never overwritten. Uncommitted files and the index are left exactly as they are.
pub fn create_branch_here(worktree_root: &Path, branch_name: &str) -> Result<BranchInfo> {
    let checkout = Checkout::open(worktree_root)?;
    checkout.create_branch(branch_name)
}
