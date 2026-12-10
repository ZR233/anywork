//! Close the existing generation's forest and retained preparations before draining collaboration.

use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
};

use futures::future::BoxFuture;
use pl_studio_storage::ClosePurpose;

use crate::{MemberIdentity, MemberIndex};

/// The caller owns this observation choice; the generation phase cannot change it.
#[derive(Clone, Copy)]
pub enum CloseWait {
    Bounded,
    Join,
}

/// The generation's resource operations. Snapshot and coverage updates use its original short
/// state lock; Native/ACP process and storage joins run outside that lock.
pub trait ShutdownResources: Sync {
    type Error: Send;

    fn cancel_admitted(&self);
    fn uncovered(&self, covered: &BTreeSet<String>) -> CloseBatch;
    fn cover(&self, covered: &mut BTreeSet<String>, batch: &CloseBatch);
    /// Snapshot direct children and unpublished children of one member under the generation lock.
    /// `frozen` overrides the live member edges for an already authorized deletion scope.
    fn child_dependencies(&self, id: &str, frozen: Option<&[String]>)
    -> (Vec<String>, Vec<String>);
    fn drain_member_preparations(&self, id: &str) -> impl Future<Output = ()> + Send;
    fn discard_unpublished(&self, id: &str)
    -> impl Future<Output = Result<(), Self::Error>> + Send;
    fn close_member(
        &self,
        id: &str,
        purpose: ClosePurpose,
        wait: CloseWait,
    ) -> impl Future<Output = Result<(), Self::Error>> + Send;
    fn drain_preparations(&self) -> impl Future<Output = ()> + Send;
    fn failed_preparations(&self) -> Vec<String>;
    fn settle_failed_preparation(
        &self,
        id: &str,
        wait: CloseWait,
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
            let result = resources
                .settle_failed_preparation(&id, CloseWait::Join)
                .await;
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
    let roots = batch
        .roots
        .into_iter()
        .map(|id| close_subtree(resources, id, ClosePurpose::Preserve, None, CloseWait::Join));
    let orphans = batch
        .orphan_unpublished
        .into_iter()
        .map(|id| async move { discard_after_preparation(resources, id).await });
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

/// Close a subtree bottom-up. Only the node's own dependencies can delay its close.
/// An authorized frozen scope replaces live entry edges, but never omits unpublished resources.
pub fn close_subtree<'a, R: ShutdownResources>(
    resources: &'a R,
    id: String,
    purpose: ClosePurpose,
    frozen: Option<&'a BTreeMap<String, Vec<String>>>,
    wait: CloseWait,
) -> BoxFuture<'a, Vec<(String, R::Error)>> {
    Box::pin(async move {
        let member_edges = frozen.map(|edges| edges.get(&id).map_or(&[][..], Vec::as_slice));
        let (children, unpublished) = resources.child_dependencies(&id, member_edges);
        let child_futures = children
            .into_iter()
            .map(|child| close_subtree(resources, child, purpose, frozen, wait));
        let unpublished_futures = unpublished
            .into_iter()
            .map(|child| discard_after_preparation(resources, child));
        let (child_failures, discarded, ()) = futures::join!(
            futures::future::join_all(child_futures),
            futures::future::join_all(unpublished_futures),
            resources.drain_member_preparations(&id),
        );
        let mut failures = child_failures.into_iter().flatten().collect::<Vec<_>>();
        failures.extend(
            discarded
                .into_iter()
                .filter_map(|(child, outcome)| outcome.err().map(|error| (child, error))),
        );

        if let Err(error) = resources.close_member(&id, purpose, wait).await {
            failures.push((id, error));
        } else if purpose == ClosePurpose::Delete
            && let Err(error) = resources.settle_failed_preparation(&id, wait).await
        {
            failures.push((id, error));
        }
        failures
    })
}

async fn discard_after_preparation<R: ShutdownResources>(
    resources: &R,
    child: String,
) -> (String, Result<(), R::Error>) {
    resources.drain_member_preparations(&child).await;
    let outcome = resources.discard_unpublished(&child).await;
    (child, outcome)
}
