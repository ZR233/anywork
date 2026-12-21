//! Logical-Thread MCP ownership shared by Native and ACP physical instances.
//!
//! Two facts live here and nowhere else:
//!
//! * a per-logical-Thread observation watermark that survives physical owner replacement, so a
//!   consumer caching by Thread id never accepts a lower revision after a Thread is reopened, and
//! * the per-physical-instance owner slot plus the lookup index that lets configuration
//!   reconciliation and shutdown find the original owner.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use super::mcp::ThreadMcpOwner;

pl_bus::channel_family!(THREAD_MCP: String => (), Signal);

/// Observation watermark of one logical Thread across physical owner replacement.
///
/// The MCP runtime generation describes one connection table's lifetime and never changes here.
/// This watermark only orders *published observations* of the Thread MCP topic; it is the
/// baseline a cold read reports and the value every published snapshot carries.
pub(crate) struct ThreadMcpObservation {
    issued: AtomicU64,
    updates: pl_bus::Bus,
    /// Exactly one physical incarnation may publish the next revision.
    current: Mutex<Option<Incarnation>>,
}

struct Incarnation {
    id: u64,
    owner: Weak<ThreadMcpOwner>,
}

impl ThreadMcpObservation {
    pub(super) fn new(updates: pl_bus::Bus) -> Arc<Self> {
        Arc::new(Self {
            issued: AtomicU64::new(0),
            updates,
            current: Mutex::new(None),
        })
    }

    pub(super) fn notify(&self, thread_id: &str) {
        let _ = self.updates.notify(THREAD_MCP.at(thread_id.to_owned()));
    }

    /// Installs the physical owner that may publish from now on.
    pub(super) fn bind(&self, owner: &Arc<ThreadMcpOwner>) {
        *self.current.lock().unwrap_or_else(PoisonError::into_inner) = Some(Incarnation {
            id: owner.incarnation(),
            owner: Arc::downgrade(owner),
        });
    }

    /// Last revision published by any physical owner of this logical Thread.
    pub(crate) fn watermark(&self) -> u64 {
        self.issued.load(Ordering::Acquire)
    }

    /// Issues the next revision for the bound incarnation only.
    ///
    /// A replaced owner keeps running long enough to observe its own shutdown; it must never
    /// publish that frame over its successor, so a failed lookup also suppresses the frame.
    pub(super) fn issue(&self, incarnation: u64) -> Option<u64> {
        let current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        let current = current.as_ref()?;
        if current.id != incarnation || current.owner.strong_count() == 0 {
            return None;
        }
        Some(self.issued.fetch_add(1, Ordering::AcqRel) + 1)
    }

    /// Detaches only this incarnation; a late close never unbinds its successor.
    pub(super) fn release(&self, incarnation: u64) {
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        if current
            .as_ref()
            .is_some_and(|bound| bound.id == incarnation)
        {
            *current = None;
        }
    }

    /// Whether this incarnation still owns the logical Thread's published revision.
    pub(super) fn is_current(&self, incarnation: u64) -> bool {
        self.current
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|bound| bound.id == incarnation && bound.owner.strong_count() > 0)
    }
}

/// The MCP owner of one physical Thread instance, Native or ACP.
///
/// Every instance owns exactly one slot, so sibling ACP sessions sharing one account process
/// still never share a connection table. The physical owner keeps the cleanup responsibility;
/// the slot only adds identity-checked removal.
#[derive(Default)]
pub(crate) struct ThreadMcpSlot {
    owner: Mutex<Option<Arc<ThreadMcpOwner>>>,
}

impl ThreadMcpSlot {
    pub(crate) fn attach(&self, owner: &Arc<ThreadMcpOwner>) {
        *self.owner.lock().unwrap_or_else(PoisonError::into_inner) = Some(owner.clone());
    }

    pub(crate) fn current(&self) -> Option<Arc<ThreadMcpOwner>> {
        self.owner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Compares the published incarnation before removing, so a late close of a replaced owner
    /// never clears its successor.
    pub(crate) fn remove(&self, owner: &Arc<ThreadMcpOwner>) -> bool {
        let mut slot = self.owner.lock().unwrap_or_else(PoisonError::into_inner);
        if slot
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, owner))
        {
            slot.take();
            return true;
        }
        false
    }

    pub(crate) fn has_obligations(&self) -> bool {
        self.owner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    /// Closes producer admission before any dependent resource is released.
    pub(crate) fn cancel_producers(&self) {
        if let Some(owner) = self.current() {
            owner.cancel_producers();
        }
    }
}

/// Process-wide index of the logical Thread's current MCP owner.
///
/// Lookups are keyed by the logical `threadId`, not by a backend, so the same code path serves
/// Native threads and ACP members. Configuration reconciliation reaches every open owner
/// through [`Self::owners`] instead of walking one backend's resource scopes.
///
/// Both facts sit behind one lock on purpose: a reader that resolves "no owner" and an
/// observation watermark must see one instant. Reading them separately could observe no owner
/// together with a revision a concurrently indexed owner already published, and the resulting
/// cold baseline would then share its revision with that owner's first frame.
#[cfg_attr(test, derive(Default))]
pub(crate) struct ThreadMcpIndex {
    state: Mutex<IndexState>,
    updates: pl_bus::Bus,
}

#[derive(Default)]
struct IndexState {
    owners: BTreeMap<String, Weak<ThreadMcpOwner>>,
    observations: BTreeMap<String, Arc<ThreadMcpObservation>>,
}

impl IndexState {
    fn observation(&mut self, thread_id: &str, updates: &pl_bus::Bus) -> Arc<ThreadMcpObservation> {
        self.observations
            .entry(thread_id.to_owned())
            .or_insert_with(|| ThreadMcpObservation::new(updates.clone()))
            .clone()
    }
}

impl ThreadMcpIndex {
    pub(super) fn new(updates: pl_bus::Bus) -> Self {
        Self {
            state: Mutex::new(IndexState::default()),
            updates,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, IndexState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Revision lineage of one logical Thread, created on first use.
    pub(crate) fn observation(&self, thread_id: &str) -> Arc<ThreadMcpObservation> {
        self.lock().observation(thread_id, &self.updates)
    }

    /// Prunes a permanently deleted Thread's cached observation lineage.
    pub(crate) fn forget_deleted(&self, thread_id: &str) {
        let mut state = self.lock();
        state.owners.remove(thread_id);
        state.observations.remove(thread_id);
    }

    pub(super) fn subscribe(
        &self,
        thread_id: String,
    ) -> Option<pl_bus::Subscription<(), pl_bus::Signal>> {
        self.updates.subscribe(THREAD_MCP.at(thread_id)).ok()
    }

    /// Atomically resolves the Thread's current owner and its observation watermark.
    ///
    /// `None` and the watermark describe the same instant, which is what a cold baseline needs:
    /// a later [`Self::register`] cannot be missed here, so the first frame that owner publishes
    /// is always a strictly higher revision than the baseline this call reports.
    pub(crate) fn owner_or_watermark(&self, thread_id: &str) -> (Option<Arc<ThreadMcpOwner>>, u64) {
        let state = self.lock();
        let owner = state.owners.get(thread_id).and_then(Weak::upgrade);
        let watermark = state
            .observations
            .get(thread_id)
            .map_or(0, |observation| observation.watermark());
        (owner, watermark)
    }

    /// Binds and publishes the physical owner as one index cut.
    ///
    /// Releasing the index before committing the first frame would expose the new owner's
    /// construction-time revision alongside the previous incarnation's newer watermark.
    pub(crate) fn register(&self, owner: &Arc<ThreadMcpOwner>) {
        let mut state = self.lock();
        let observation = state.observation(&owner.thread_id, &self.updates);
        observation.bind(owner);
        // Lock order is index -> owner publication -> observation; publication never calls
        // the index. Subscribers woken here cannot resolve the entry until its cut is visible.
        owner.publish_initial();
        state
            .owners
            .insert(owner.thread_id.clone(), Arc::downgrade(owner));
    }

    pub(crate) fn current(&self, thread_id: &str) -> Option<Arc<ThreadMcpOwner>> {
        self.lock().owners.get(thread_id).and_then(Weak::upgrade)
    }

    /// Live owners only; dead weak entries are pruned in place.
    pub(crate) fn owners(&self) -> Vec<Arc<ThreadMcpOwner>> {
        let mut state = self.lock();
        state.owners.retain(|_, owner| owner.strong_count() > 0);
        state.owners.values().filter_map(Weak::upgrade).collect()
    }

    /// Removes this incarnation only; a replaced owner's late close is a no-op.
    pub(crate) fn remove(&self, owner: &Arc<ThreadMcpOwner>) {
        let observation = {
            let mut state = self.lock();
            let published = state
                .owners
                .get(&owner.thread_id)
                .and_then(Weak::upgrade)
                .is_some_and(|current| Arc::ptr_eq(&current, owner));
            if published {
                state.owners.remove(&owner.thread_id);
            }
            state.observation(&owner.thread_id, &self.updates)
        };
        // Released outside the index lock: detaching never contends with a baseline read.
        observation.release(owner.incarnation());
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use pl_tool::mcp::{McpConnector, McpRuntime};

    use super::{ThreadMcpIndex, ThreadMcpSlot};
    use crate::McpScope;
    use crate::studio::thread_factory::mcp::{OwnerMembership, ThreadMcpOwner};

    /// One physical incarnation of `thread_id`, bound to `index`'s observation lineage.
    fn make_owner(index: &ThreadMcpIndex, thread_id: &str) -> Arc<ThreadMcpOwner> {
        ThreadMcpOwner::new(
            OwnerMembership::instance(thread_id.to_owned(), index.observation(thread_id)),
            McpScope::Host,
            std::env::temp_dir(),
            None,
            McpRuntime::new(McpConnector::default()).handle(),
            BTreeMap::new(),
        )
    }

    /// The baseline read and the owner it reports describe one instant, and the first frame
    /// that owner may publish is always a strictly higher revision than a baseline without it.
    #[tokio::test]
    async fn a_registered_owner_is_never_reported_as_a_cold_baseline() {
        let index = ThreadMcpIndex::default();
        let (owner, watermark) = index.owner_or_watermark("thread");
        assert!(owner.is_none(), "an untouched Thread has no owner");
        assert_eq!(
            watermark, 0,
            "no observation was issued for this Thread yet"
        );

        let first = make_owner(&index, "thread");
        index.register(&first);
        let (current, watermark) = index.owner_or_watermark("thread");
        let current = current.expect("a registered owner is visible to a baseline read");
        assert!(Arc::ptr_eq(&current, &first));
        let first_frame = current.read_snapshot();
        assert!(first_frame.active);
        assert_eq!(first_frame.generation, watermark);
        assert!(
            watermark > 0,
            "the first active cut must follow the cold baseline"
        );
    }

    /// A replaced incarnation neither publishes over its successor nor unbinds it when its own
    /// late close arrives.
    #[tokio::test]
    async fn a_replaced_incarnation_cannot_publish_or_unbind_its_successor() {
        let index = ThreadMcpIndex::default();
        let first = make_owner(&index, "thread");
        index.register(&first);
        let observation = index.observation("thread");
        let first_frame = observation
            .issue(first.incarnation())
            .expect("the first incarnation may publish");

        let second = make_owner(&index, "thread");
        index.register(&second);
        assert!(
            observation.issue(first.incarnation()).is_none(),
            "a replaced owner must not publish over its successor"
        );
        assert!(observation.issue(second.incarnation()).is_some());
        assert!(!first.is_current_incarnation());
        assert!(second.is_current_incarnation());

        // The replaced owner still owns a real close; that close must not clear the successor.
        index.remove(&first);
        assert!(
            index
                .current("thread")
                .is_some_and(|current| Arc::ptr_eq(&current, &second))
        );
        assert!(second.is_current_incarnation());
        assert_eq!(observation.watermark(), first_frame + 2);
    }

    /// Removing the current owner leaves the Thread cold, but the revision lineage survives so a
    /// same-id reopen always publishes higher than anything the client already accepted.
    #[tokio::test]
    async fn a_cold_read_after_close_reports_the_last_watermark() {
        let index = ThreadMcpIndex::default();
        let owner = make_owner(&index, "thread");
        index.register(&owner);
        let published = index
            .observation("thread")
            .issue(owner.incarnation())
            .expect("the bound incarnation may publish");

        index.remove(&owner);
        let (current, watermark) = index.owner_or_watermark("thread");
        assert!(current.is_none());
        assert_eq!(
            watermark, published,
            "a closed Thread reports its watermark"
        );
        assert!(
            index
                .observation("thread")
                .issue(owner.incarnation())
                .is_none(),
            "a removed incarnation must not publish again"
        );

        let reopened = make_owner(&index, "thread");
        index.register(&reopened);
        let reopened_frame = index
            .observation("thread")
            .issue(reopened.incarnation())
            .expect("the reopened incarnation may publish");
        assert!(
            reopened_frame > watermark,
            "a reopen must publish a higher revision than the closed watermark"
        );
    }

    /// The slot keeps one physical owner and clears it only for that same owner.
    #[tokio::test]
    async fn the_slot_removes_only_the_attached_owner() {
        let index = ThreadMcpIndex::default();
        let slot = ThreadMcpSlot::default();
        let first = make_owner(&index, "thread");
        let second = make_owner(&index, "thread");

        assert!(!slot.has_obligations());
        assert!(!slot.remove(&second), "an empty slot has nothing to remove");
        slot.attach(&first);
        assert!(slot.has_obligations());
        assert!(
            !slot.remove(&second),
            "a late close of another owner keeps the attached one"
        );
        assert!(
            slot.current()
                .is_some_and(|current| Arc::ptr_eq(&current, &first))
        );
        assert!(slot.remove(&first));
        assert!(slot.current().is_none());
        assert!(!slot.has_obligations());
    }

    /// Reconciliation reaches live owners only; a dropped instance leaves no schedulable entry.
    #[tokio::test]
    async fn owners_reports_live_incarnations_only() {
        let index = ThreadMcpIndex::default();
        let live = make_owner(&index, "live");
        index.register(&live);
        {
            let dropped = make_owner(&index, "dropped");
            index.register(&dropped);
        }

        let owners = index.owners();
        assert_eq!(
            owners.len(),
            1,
            "a dropped owner leaves no schedulable entry"
        );
        assert!(Arc::ptr_eq(&owners[0], &live));
        assert!(index.current("dropped").is_none());
    }

    /// A baseline read that resolves no owner must never hide a frame that a concurrently
    /// registered owner publishes: the frame is always a strictly higher revision.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_cold_baseline_never_shares_its_revision_with_a_later_first_frame() {
        for round in 0..200 {
            let index = Arc::new(ThreadMcpIndex::default());
            let barrier = Arc::new(tokio::sync::Barrier::new(2));
            let publisher = tokio::spawn({
                let index = index.clone();
                let barrier = barrier.clone();
                async move {
                    barrier.wait().await;
                    let owner = make_owner(&index, "thread");
                    index.register(&owner);
                    (owner.read_snapshot().generation, owner)
                }
            });
            barrier.wait().await;
            let (current, watermark) = index.owner_or_watermark("thread");
            let published = publisher.await.expect("publisher task");

            let (revision, _owner) = published;
            if let Some(owner) = current {
                assert!(owner.is_current_incarnation(), "round {round}");
                assert_eq!(revision, watermark, "round {round}");
            } else {
                assert!(
                    revision > watermark,
                    "round {round}: frame {revision} must be newer than baseline {watermark}"
                );
            }
        }
    }

    /// Concurrent replace/close/baseline traffic must keep every incarnation's issue decision
    /// and the single watermark consistent, without deadlock or lost revisions.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_registration_and_baselines_keep_one_watermark() {
        const WORKERS: usize = 4;
        const ROUNDS: usize = 25;

        let index = Arc::new(ThreadMcpIndex::default());
        let issued = Arc::new(AtomicU64::new(0));
        let barrier = Arc::new(tokio::sync::Barrier::new(WORKERS + 1));

        let mut workers = Vec::new();
        for _ in 0..WORKERS {
            let index = index.clone();
            let issued = issued.clone();
            let barrier = barrier.clone();
            workers.push(tokio::spawn(async move {
                barrier.wait().await;
                for _ in 0..ROUNDS {
                    let owner = make_owner(&index, "shared");
                    index.register(&owner);
                    if index
                        .observation("shared")
                        .issue(owner.incarnation())
                        .is_some()
                    {
                        issued.fetch_add(1, Ordering::Relaxed);
                    }
                    let _ = index.owner_or_watermark("shared");
                    let _ = index.owners();
                    index.remove(&owner);
                }
            }));
        }
        barrier.wait().await;
        for worker in workers {
            worker.await.expect("worker task");
        }

        let (current, watermark) = index.owner_or_watermark("shared");
        assert!(current.is_none(), "every round removed its own owner");
        assert_eq!(
            watermark,
            (WORKERS * ROUNDS) as u64 + issued.load(Ordering::Relaxed),
            "each registration and successful follow-up issue owns exactly one revision"
        );
        assert!(index.owners().is_empty());
    }
}
