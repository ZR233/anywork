//! Close the existing generation's forest and retained preparations before draining collaboration.

use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
};

use futures::future::BoxFuture;
use pl_studio_storage::ClosePurpose;

use crate::{
    SessionId, ThreadAssemblyError,
    members::{EntryRegistry, SessionBackends},
};
use pl_studio_protocol::prelude::{CloseStatus, ReleaseState};
use std::{sync::Arc, time::Instant};

mod report;
pub use report::{
    GenerationCloseReport, MemberCloseReport, MemberObligations, RegistrationBoundary,
    SessionConsumers, SessionShutdownReport, WriteConfirmation,
};
use report::{elapsed_ms, resource_report, session_resource, shutdown_issue};

/// The caller owns this observation choice; the generation phase cannot change it.
#[derive(Clone, Copy)]
pub enum CloseWait {
    Bounded,
    Join,
}

/// The generation's resource operations. Snapshot and coverage updates use its original short
/// state lock; Native/ACP process and storage joins run outside that lock.
pub trait ShutdownResources: Sync {
    fn member_report(&self, id: &str, preparation: bool) -> MemberCloseReport;

    fn cancel_admitted(&self);
    fn uncovered(&self, covered: &BTreeSet<String>) -> CloseBatch;
    /// Snapshot direct children and unpublished children of one member under the generation lock.
    /// `frozen` overrides the live member edges for an already authorized deletion scope.
    fn child_dependencies(&self, id: &str, frozen: Option<&[String]>)
    -> (Vec<String>, Vec<String>);
    fn drain_member_preparations(&self, id: &str) -> impl Future<Output = ()> + Send;
    fn discard_unpublished(
        &self,
        id: &str,
    ) -> impl Future<Output = Result<(), ThreadAssemblyError>> + Send;
    fn close_member(
        &self,
        id: &str,
        purpose: ClosePurpose,
        wait: CloseWait,
        report: &mut MemberCloseReport,
    ) -> impl Future<Output = Result<(), ThreadAssemblyError>> + Send;
    fn drain_preparations(&self) -> impl Future<Output = ()> + Send;
    fn failed_preparations(&self) -> Vec<String>;
    fn settle_failed_preparation(
        &self,
        id: &str,
        wait: CloseWait,
    ) -> impl Future<Output = Result<(), ThreadAssemblyError>> + Send;
    fn drain_collaboration(&self) -> impl Future<Output = Result<(), ThreadAssemblyError>> + Send;
}

/// Independent roots and unpublished children whose parent cannot close them in this batch.
pub struct CloseBatch {
    roots: Vec<String>,
    orphan_unpublished: Vec<String>,
}

/// Select the current independent roots. A late member whose parent is covered must be closed in
/// a later batch: the earlier close no longer owns that dependency.
pub fn select_uncovered<'a, B: SessionBackends>(
    members: &EntryRegistry<B>,
    unpublished: impl Iterator<Item = (&'a String, &'a str)>,
    covered: &BTreeSet<String>,
) -> CloseBatch {
    let parent_unavailable =
        |parent: &str| !members.contains_thread(parent) || covered.contains(parent);
    let mut roots = Vec::new();
    for (id, entry) in members.iter() {
        if !covered.contains(id)
            && members
                .membership_parent(entry)
                .is_none_or(parent_unavailable)
        {
            roots.push(id.to_owned());
        }
    }
    let mut orphan_unpublished = Vec::new();
    for (id, parent) in unpublished {
        if !covered.contains(id) && !members.contains_thread(id) && parent_unavailable(parent) {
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
pub async fn close_generation(
    id: &SessionId,
    resources: &impl ShutdownResources,
) -> GenerationCloseReport {
    resources.cancel_admitted();
    let mut covered = BTreeSet::new();

    // This preparation ACK is essential to the registration boundary, but not a
    // precondition to closing unrelated members.
    let first = resources.uncovered(&covered);
    let (mut members, ()) = futures::join!(
        close_batch(resources, first),
        resources.drain_preparations(),
    );

    covered.extend(members.iter().map(|member| member.thread_id.clone()));
    loop {
        let batch = resources.uncovered(&covered);
        if batch.roots.is_empty() && batch.orphan_unpublished.is_empty() {
            break;
        }
        let reports = close_batch(resources, batch).await;
        covered.extend(reports.iter().map(|member| member.thread_id.clone()));
        members.extend(reports);
    }

    members.extend(
        futures::future::join_all(resources.failed_preparations().into_iter().map(
            |id| async move {
                let mut report = resources.member_report(&id, true);
                let started = Instant::now();
                let result = resources
                    .settle_failed_preparation(&id, CloseWait::Join)
                    .await;
                if result.is_ok() {
                    report.confirm_retirement();
                }
                report.finish(started, result);
                report
            },
        ))
        .await,
    );

    // A retained member may still publish a terminal result to collaboration.
    // A failed physical close of a proven stopped producer need not block it.
    let blocked_by: Vec<_> = members
        .iter()
        .filter(|member| !member.can_stop_collaboration())
        .map(|member| member.close.resource.clone())
        .collect();
    let mut collaboration = resource_report(
        session_resource(id, Some("agent-operations")),
        CloseStatus::Blocked,
        ReleaseState::Retained,
    );
    let mut errors = Vec::new();
    if blocked_by.is_empty() {
        let started = Instant::now();
        match resources.drain_collaboration().await {
            Ok(()) => {
                collaboration.status = CloseStatus::Closed;
                collaboration.release = ReleaseState::Released;
            }
            Err(error) => {
                collaboration.status = CloseStatus::Failed;
                collaboration.release = ReleaseState::Unknown;
                collaboration.issues.push(shutdown_issue(&error));
                errors.push(error);
            }
        }
        collaboration.elapsed_ms = elapsed_ms(started);
    } else {
        collaboration.blocked_by = blocked_by;
    }
    GenerationCloseReport {
        members: members.into_iter().map(Arc::new).collect(),
        collaboration,
        membership: RegistrationBoundary::Frozen,
        errors,
    }
}

async fn close_batch(
    resources: &impl ShutdownResources,
    batch: CloseBatch,
) -> Vec<MemberCloseReport> {
    let roots = batch
        .roots
        .into_iter()
        .map(|id| close_subtree(resources, id, ClosePurpose::Preserve, None, CloseWait::Join));
    let orphans = batch
        .orphan_unpublished
        .into_iter()
        .map(|id| discard_after_preparation(resources, id));
    let (trees, orphans) = futures::join!(
        futures::future::join_all(roots),
        futures::future::join_all(orphans),
    );
    trees.into_iter().flatten().chain(orphans).collect()
}

/// Close bottom-up, without treating a retained member as a failure of its
/// healthy siblings. The blocked parent records the exact direct dependencies.
pub fn close_subtree<'a, R: ShutdownResources>(
    resources: &'a R,
    id: String,
    purpose: ClosePurpose,
    frozen: Option<&'a BTreeMap<String, Vec<String>>>,
    wait: CloseWait,
) -> BoxFuture<'a, Vec<MemberCloseReport>> {
    Box::pin(async move {
        let member_edges = frozen.map(|edges| edges.get(&id).map_or(&[][..], Vec::as_slice));
        let (children, unpublished) = resources.child_dependencies(&id, member_edges);
        let child_futures = children
            .iter()
            .cloned()
            .map(|child| close_subtree(resources, child, purpose, frozen, wait));
        let unpublished_futures = unpublished
            .iter()
            .filter(|child| !children.contains(child))
            .cloned()
            .map(|child| discard_after_preparation(resources, child));
        let (mut trees, mut discarded, ()) = futures::join!(
            futures::future::join_all(child_futures),
            futures::future::join_all(unpublished_futures),
            resources.drain_member_preparations(&id),
        );

        // An already admitted preparation can register after the first snapshot.
        // Re-read this node after its own preparation ACK, not after unrelated
        // branches. Never close the parent before its newly published child.
        let (late_members, late_unpublished) = resources.child_dependencies(&id, member_edges);
        let late_children = late_members
            .iter()
            .filter(|child| !children.contains(child))
            .cloned()
            .map(|child| close_subtree(resources, child, purpose, frozen, wait));
        let late_unpublished = late_unpublished
            .into_iter()
            .filter(|child| !unpublished.contains(child) && !late_members.contains(child))
            .map(|child| discard_after_preparation(resources, child));
        let (late_trees, late_orphans) = futures::join!(
            futures::future::join_all(late_children),
            futures::future::join_all(late_unpublished),
        );
        trees.extend(late_trees);
        discarded.extend(late_orphans);
        let blocked_by = trees
            .iter()
            .filter_map(|tree| tree.last())
            .chain(&discarded)
            .filter(|child| !child.close.is_released())
            .map(|child| child.close.resource.clone())
            .collect::<Vec<_>>();
        let mut reports = trees
            .into_iter()
            .flatten()
            .chain(discarded)
            .collect::<Vec<_>>();
        let mut report = resources.member_report(&id, false);
        if blocked_by.is_empty() {
            let started = Instant::now();
            let result = resources
                .close_member(&id, purpose, wait, &mut report)
                .await;
            let result = match result {
                Ok(()) if purpose == ClosePurpose::Delete => {
                    resources.settle_failed_preparation(&id, wait).await
                }
                result => result,
            };
            if result.is_ok() {
                report.confirm_retirement();
            }
            report.finish(started, result);
        } else {
            report.block(blocked_by);
        }
        reports.push(report);
        reports
    })
}

async fn discard_after_preparation(
    resources: &impl ShutdownResources,
    child: String,
) -> MemberCloseReport {
    resources.drain_member_preparations(&child).await;
    let mut report = resources.member_report(&child, true);
    let started = Instant::now();
    let result = resources.discard_unpublished(&child).await;
    if result.is_ok() {
        report.confirm_retirement();
    }
    report.finish(started, result);
    report
}
