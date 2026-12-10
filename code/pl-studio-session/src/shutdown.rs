//! Close the existing generation's forest and retained preparations before draining collaboration.

use std::{collections::BTreeSet, future::Future};

use crate::{MemberIdentity, MemberIndex};

/// The generation's resource operations. Snapshot and coverage updates use its original short
/// state lock; Native/ACP process and storage joins run outside that lock.
pub trait ShutdownResources: Sync {
    type Error: Send;

    fn cancel_admitted(&self);
    fn uncovered(&self, covered: &BTreeSet<String>) -> CloseBatch;
    fn cover(&self, covered: &mut BTreeSet<String>, batch: &CloseBatch);
    fn close_root(&self, id: String) -> impl Future<Output = Vec<(String, Self::Error)>> + Send;
    fn discard_orphan(&self, id: &str) -> impl Future<Output = Result<(), Self::Error>> + Send;
    fn drain_preparations(&self) -> impl Future<Output = ()> + Send;
    fn failed_preparations(&self) -> Vec<String>;
    fn settle_failed_preparation(
        &self,
        id: &str,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;
    fn drain_collaboration(&self) -> impl Future<Output = Result<(), Self::Error>> + Send;
}

/// Independent roots and unpublished children whose parent cannot close them in this batch.
pub struct CloseBatch {
    roots: Vec<String>,
    orphan_unpublished: Vec<String>,
}

impl CloseBatch {
    /// Mark the roots and all currently reachable descendants before joining the batch.
    pub fn mark_covered<E: MemberIdentity>(
        &self,
        members: &MemberIndex<E>,
        covered: &mut BTreeSet<String>,
    ) {
        let mut stack = self.roots.clone();
        while let Some(id) = stack.pop() {
            if !covered.insert(id.clone()) {
                continue;
            }
            for (child, entry) in &members.entries {
                if members.membership_parent(entry) == Some(id.as_str()) {
                    stack.push(child.clone());
                }
            }
        }
        covered.extend(self.orphan_unpublished.iter().cloned());
    }
}

/// Select the current independent roots. A late member whose parent is covered must be closed in
/// a later batch: the earlier close no longer owns that dependency.
pub fn select_uncovered<'a, E: MemberIdentity>(
    members: &MemberIndex<E>,
    unpublished: impl Iterator<Item = (&'a String, &'a str)>,
    covered: &BTreeSet<String>,
) -> CloseBatch {
    let parent_unavailable =
        |parent: &str| !members.entries.contains_key(parent) || covered.contains(parent);
    let mut roots = Vec::new();
    for (id, entry) in &members.entries {
        if !covered.contains(id)
            && members
                .membership_parent(entry)
                .is_none_or(parent_unavailable)
        {
            roots.push(id.clone());
        }
    }
    let mut orphan_unpublished = Vec::new();
    for (id, parent) in unpublished {
        if !covered.contains(id) && parent_unavailable(parent) {
            orphan_unpublished.push(id.clone());
        }
    }
    CloseBatch {
        roots,
        orphan_unpublished,
    }
}

/// Execute one already admitted generation close. The caller retains the shared task and its
/// report; retry admission and leaf resource cleanup remain with their existing owners.
pub async fn close_generation<R: ShutdownResources>(resources: &R) -> Vec<(String, R::Error)> {
    resources.cancel_admitted();
    let mut covered = BTreeSet::new();

    // Start independent forest/orphan closes without waiting for the global preparation ACK.
    // Success still requires that ACK, including any owner admitted before cancellation.
    let first = resources.uncovered(&covered);
    resources.cover(&mut covered, &first);
    let (mut failures, ()) = futures::join!(
        close_batch(resources, first),
        resources.drain_preparations(),
    );

    loop {
        let batch = resources.uncovered(&covered);
        if batch.roots.is_empty() && batch.orphan_unpublished.is_empty() {
            break;
        }
        resources.cover(&mut covered, &batch);
        failures.extend(close_batch(resources, batch).await);
    }

    let outcomes = futures::future::join_all(resources.failed_preparations().into_iter().map(
        |id| async move {
            let result = resources.settle_failed_preparation(&id).await;
            (id, result)
        },
    ))
    .await;
    for (id, result) in outcomes {
        if let Err(error) = result {
            failures.push((id, error));
        }
    }
    // Leaf shutdown may still publish a final delivery, so keep collaboration live until
    // every producer completed and its owner drained.
    if failures.is_empty()
        && let Err(error) = resources.drain_collaboration().await
    {
        failures.push(("agent-operations".into(), error));
    }
    failures
}

async fn close_batch<R: ShutdownResources>(
    resources: &R,
    batch: CloseBatch,
) -> Vec<(String, R::Error)> {
    let roots = batch.roots.into_iter().map(|id| resources.close_root(id));
    let orphans = batch.orphan_unpublished.into_iter().map(|id| async move {
        let result = resources.discard_orphan(&id).await;
        (id, result)
    });
    let (tree_failures, orphan_outcomes) = futures::join!(
        futures::future::join_all(roots),
        futures::future::join_all(orphans),
    );
    let mut failures = tree_failures.into_iter().flatten().collect::<Vec<_>>();
    for (id, result) in orphan_outcomes {
        if let Err(error) = result {
            failures.push((id, error));
        }
    }
    failures
}
