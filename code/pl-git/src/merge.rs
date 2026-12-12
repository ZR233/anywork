use super::*;
use git2::{Status, build::CheckoutBuilder};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeMode {
    Default,
    FastForwardOnly,
    NoFastForward,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeOutcome {
    UpToDate,
    FastForward(Oid),
    Committed(Oid),
    Conflicted,
    Pending,
}

impl Checkout {
    pub(super) fn merge_parent(&mut self) -> Result<Oid> {
        if self.0.state() != RepositoryState::Merge
            || self.0.path().join("MERGE_AUTOSTASH").try_exists()?
        {
            return Err(Error::Unsupported(
                "expected ordinary merge without autostash",
            ));
        }
        let mut ids = Vec::new();
        self.0.mergehead_foreach(|id| {
            ids.push(*id);
            true
        })?;
        match ids.as_slice() {
            [id] => Ok(*id),
            _ => Err(Error::Unsupported("multiple merge heads")),
        }
    }

    pub fn continue_merge(&mut self) -> Result<Oid> {
        self.merge_parent()?;
        self.commit(&self.0.message()?, false)
    }

    pub fn merge(
        &mut self,
        revision: &str,
        mode: MergeMode,
        no_commit: bool,
        message: Option<&str>,
    ) -> Result<MergeOutcome> {
        if self.0.state() != RepositoryState::Clean {
            return Err(Error::Invalid("operation in progress"));
        }
        if message.is_some_and(|m| m.trim().is_empty() || m.contains('\0')) {
            return Err(Error::Invalid("merge message"));
        }
        self.preflight(&["pre-merge-commit", "post-merge", "reference-transaction"])?;
        let target = self.0.revparse_single(revision)?.peel_to_commit()?.id();
        let ours = self
            .head_id()?
            .ok_or(Error::Unsupported("merge into unborn branch"))?;
        let annotated = self.0.find_annotated_commit(target)?;
        let (analysis, pref) = self.0.merge_analysis(&[&annotated])?;
        if analysis.is_up_to_date() {
            return Ok(MergeOutcome::UpToDate);
        }
        let mode = match mode {
            MergeMode::Default if pref.is_fastforward_only() => MergeMode::FastForwardOnly,
            MergeMode::Default if pref.is_no_fast_forward() => MergeMode::NoFastForward,
            other => other,
        };
        if !analysis.is_fast_forward() && mode == MergeMode::FastForwardOnly {
            return Err(Error::Invalid("not a fast-forward"));
        }
        let current = self.0.find_commit(ours)?.tree()?;
        let incoming = self.0.find_commit(target)?.tree()?;
        for delta in self
            .0
            .diff_tree_to_tree(Some(&current), Some(&incoming), None)?
            .deltas()
        {
            if let Some(path) = delta.new_file().path() {
                self.check_attributes(path, true)?;
            }
        }
        drop((current, incoming));
        // libgit2's default status also includes ignored runtime directories.
        // The safe checkout below independently protects path collisions.
        let mut tracked = git2::StatusOptions::new();
        tracked.include_untracked(false).include_ignored(false);
        if !self.0.statuses(Some(&mut tracked))?.is_empty() {
            return Err(Error::Unsupported("merge with tracked changes"));
        }
        if analysis.is_fast_forward() && mode != MergeMode::NoFastForward {
            let head = self.0.head()?;
            let name = head.name()?;
            let mut tx = self.0.transaction()?;
            tx.lock_ref("HEAD")?;
            if name != "HEAD" {
                tx.lock_ref(name)?;
            }
            if self.head_id()? != Some(ours) || self.0.head()?.name()? != name {
                return Err(Error::Changed);
            }
            tx.set_target(name, target, None, "merge: fast-forward")?;
            self.0.reference("ORIG_HEAD", ours, true, "merge")?;
            self.0
                .checkout_tree(
                    self.0.find_commit(target)?.as_object(),
                    Some(CheckoutBuilder::new().safe().overwrite_ignored(false)),
                )
                .map_err(|e| Error::Partial(Box::new(e.into())))?;
            tx.commit()
                .map_err(|e| Error::Partial(Box::new(e.into())))?;
            return Ok(MergeOutcome::FastForward(target));
        }
        if !no_commit {
            self.commit_checks()?;
            self.0.signature()?;
        }
        self.0
            .merge(
                &[&annotated],
                None,
                Some(CheckoutBuilder::new().safe().overwrite_ignored(false)),
            )
            .map_err(|e| Error::Partial(Box::new(e.into())))?;
        drop(annotated);
        if self.0.index()?.has_conflicts() {
            return Ok(MergeOutcome::Conflicted);
        }
        if no_commit {
            return Ok(MergeOutcome::Pending);
        }
        let result = match message {
            Some(msg) => self.commit(msg, false),
            None => self.continue_merge(),
        };
        result
            .map(MergeOutcome::Committed)
            .map_err(|e| Error::Partial(Box::new(e)))
    }

    /// Restore only index differences and conflicts. Never issue an unscoped
    /// checkout, even when a resolved merge has the same tree as HEAD.
    pub fn abort_merge(&mut self) -> Result<()> {
        self.merge_parent()?;
        self.preflight(&[])?;
        let head = self.0.head()?.peel_to_commit()?;
        if self.0.refname_to_id("ORIG_HEAD")? != head.id() {
            return Err(Error::Changed);
        }
        let mut checkout = CheckoutBuilder::new();
        checkout
            .force()
            .disable_pathspec_match(true)
            .remove_untracked(false)
            .overwrite_ignored(false);
        let mut affected = false;
        for entry in self.0.statuses(None)?.iter() {
            let state = entry.status();
            if !state.intersects(
                Status::CONFLICTED
                    | Status::INDEX_NEW
                    | Status::INDEX_MODIFIED
                    | Status::INDEX_DELETED
                    | Status::INDEX_TYPECHANGE
                    | Status::INDEX_RENAMED,
            ) {
                continue;
            }
            if state.intersects(
                Status::WT_MODIFIED
                    | Status::WT_NEW
                    | Status::WT_TYPECHANGE
                    | Status::INDEX_RENAMED,
            ) {
                return Err(Error::Unsupported("ambiguous edits during merge"));
            }
            let path = entry.path()?;
            self.check_attributes(Path::new(path), true)?;
            let file = self.0.workdir().ok_or(Error::Changed)?.join(path);
            if path.ends_with('/')
                || file.is_dir()
                || (state.is_index_deleted() && file.try_exists()?)
            {
                return Err(Error::Unsupported("directory conflict"));
            }
            checkout.path(path);
            affected = true;
        }
        if affected {
            self.0
                .checkout_tree(head.as_object(), Some(&mut checkout))
                .map_err(|e| Error::Partial(Box::new(e.into())))?;
        }
        if self.0.index()?.has_conflicts() {
            return Err(Error::Changed);
        }
        self.0.cleanup_state()?;
        Ok(())
    }
}
