//! Unified `ConversationFeed` port combining `TimelineDataLayer`, `LiveStatusDataLayer`,
//! and `SessionMetaLayer` over one per-thread stream and explicit on-demand queries.

use std::sync::{Arc, Mutex, Weak};

use anyhow::Result;
use tokio::sync::{mpsc, watch};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use any_agent::thread::UsageSummary;

use crate::history::HistoryReader;
use crate::{StudioError, StudioErrorCode};
use pl_studio_storage::resource_store::{FileResourceStore, ResourceReference, ResourceWindow};

/// Resolves the Runtime owner's grant before Session reads the resource window.
pub type ResolveFeedResource = dyn for<'a> Fn(
        &'a HistoryReader,
        &'a str,
        &'a str,
    ) -> futures::future::BoxFuture<
        'a,
        Result<(FileResourceStore, ResourceReference), StudioError>,
    > + Send
    + Sync;

use super::live_status_layer::LiveStatusCut;
use super::meta_bus::MetaEventBus;
use super::models::{
    ConversationEvent, LiveStatusPhase, LiveStatusSnapshot, SessionMetaSnapshot, TimelinePatch,
    WorkGroupMemberPage, WorkMemberDetail, WorkMemberRef,
};
use super::session_detail::{SessionDetailKind, SessionDetailSnapshot, SessionDetailWindow};
use super::timeline_layer::TimelineDataLayer;

const FEED_CHANNEL_CAPACITY: usize = 512;

fn session_meta_head(mut snapshot: SessionMetaSnapshot) -> SessionMetaSnapshot {
    if let Some(plan) = snapshot.plan.as_mut() {
        plan.document = None;
    }
    if let Some(plan) = snapshot
        .runtime
        .as_mut()
        .and_then(|runtime| runtime.plan.as_mut())
    {
        plan.document = None;
    }
    snapshot
}

fn live_matches_metadata(cut: &LiveStatusCut, meta: &SessionMetaSnapshot) -> bool {
    cut.execution_id.as_deref().is_none_or(|id| {
        meta.runtime
            .as_ref()
            .and_then(|runtime| runtime.execution.as_ref())
            .is_some_and(|run| run.id() == id)
    })
}

#[derive(Debug)]
pub struct SessionMetaLayer {
    state: Mutex<SessionMetaSnapshot>,
}

impl SessionMetaLayer {
    #[must_use]
    pub fn new(initial: SessionMetaSnapshot) -> Self {
        Self {
            state: Mutex::new(initial),
        }
    }

    #[must_use]
    pub fn empty(thread_id: impl Into<String>) -> Self {
        let thread_id = thread_id.into();
        Self::new(SessionMetaSnapshot {
            thread_id: thread_id.clone(),
            status: crate::ThreadStatus::Idle,
            title: Some(String::new()),
            parent_thread_id: None,
            root_thread_id: thread_id,
            owner_epoch: String::new(),
            revision: 0,
            active_turn: None,
            last_turn: None,
            activity: None,
            usage: UsageSummary::default(),
            context_metrics: None,
            model_route: None,
            runtime: None,
            storage_state: None,
            interactions: Vec::new(),
            pending_interaction_count: 0,
            plan: None,
            mode: None,
            execution_present: false,
        })
    }

    #[must_use]
    pub fn snapshot(&self) -> SessionMetaSnapshot {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn qualifies_live(&self, cut: &LiveStatusCut) -> bool {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        live_matches_metadata(cut, &state)
    }

    pub(super) fn detail_snapshot(&self, kind: SessionDetailKind) -> SessionDetailSnapshot {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        SessionDetailSnapshot::capture(&guard, kind)
    }

    pub fn update(&self, next: SessionMetaSnapshot) -> Option<SessionMetaSnapshot> {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *guard == next {
            return None;
        }
        *guard = next.clone();
        Some(next)
    }
}

struct FeedInner {
    resolve_resource: Arc<ResolveFeedResource>,
    thread_id: String,
    reader: Mutex<Option<HistoryReader>>,
    timeline: tokio::sync::Mutex<TimelineDataLayer>,
    live_status: Mutex<LiveStatusSnapshot>,
    session_meta: SessionMetaLayer,
    events_rx: tokio::sync::Mutex<mpsc::Receiver<ConversationEvent>>,
    events_tx: mpsc::Sender<ConversationEvent>,
    cancel: CancellationToken,
    tasks: TaskTracker,
}

impl Drop for FeedInner {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl FeedInner {
    async fn lock_timeline(&self) -> Result<tokio::sync::MutexGuard<'_, TimelineDataLayer>> {
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => Err(stale_feed_error()),
            timeline = self.timeline.lock() => Ok(timeline),
        }
    }

    fn reader(&self) -> std::sync::MutexGuard<'_, Option<HistoryReader>> {
        self.reader
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn request_close(&self) {
        self.cancel.cancel();
        if let Some(reader) = self.reader().as_ref() {
            reader.request_close();
        }
    }

    async fn close_inner(&self) {
        self.request_close();
        self.tasks.close();
        self.tasks.wait().await;
        let reader = self.reader().clone();
        if let Some(reader) = reader {
            reader.close().await;
            self.reader().take();
        }
    }
}

/// Non-owning close handle registered on `ObservationSlot` so thread deletion or shutdown can
/// revoke read qualification and join `HistoryReader` without creating an `Arc` cycle.
#[derive(Clone)]
pub struct FeedCloseHandle(Weak<FeedInner>);

impl FeedCloseHandle {
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.0
            .upgrade()
            .is_none_or(|inner| inner.cancel.is_cancelled())
    }

    pub fn request_close(&self) {
        if let Some(inner) = self.0.upgrade() {
            inner.request_close();
        }
    }

    pub async fn close(&self) {
        if let Some(inner) = self.0.upgrade() {
            inner.close_inner().await;
        }
    }
}

fn stale_feed_error() -> anyhow::Error {
    crate::StudioError::new(
        crate::StudioErrorCode::StaleRevision,
        "ConversationFeed is closed or retired",
        false,
    )
    .into()
}

/// Single conversation observation port replacing separate `HistoryReader`, `CurrentReader`,
/// `CurrentWatch`, and `CurrentBodyWatch` handles.
#[derive(Clone)]
pub struct ConversationFeed {
    inner: Arc<FeedInner>,
}

impl std::fmt::Debug for ConversationFeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConversationFeed")
            .field("thread_id", &self.inner.thread_id)
            .finish_non_exhaustive()
    }
}

impl ConversationFeed {
    /// Opens a feed at a SQLite cut and follows its writer across cold and live transitions.
    pub async fn open(
        thread_id: impl Into<String>,
        reader: HistoryReader,
        mut bus_rx: watch::Receiver<Option<MetaEventBus>>,
        initial_meta: SessionMetaSnapshot,
        initial_limit: u32,
        resolve_resource: Arc<ResolveFeedResource>,
    ) -> Result<Self> {
        let thread_id = thread_id.into();
        let initial_bus = bus_rx.borrow_and_update().clone();
        let initial_bus_meta = initial_bus.as_ref().and_then(MetaEventBus::latest_meta);
        let initial_meta_revision = initial_bus_meta.as_ref().map(|meta| meta.revision);
        let initial_meta = initial_bus_meta
            .map(|m| (*m).clone())
            .unwrap_or(initial_meta);
        let initial_live = initial_bus
            .as_ref()
            .map(|bus| Arc::clone(&bus.subscribe_live().borrow()))
            .filter(|cut| live_matches_metadata(cut, &initial_meta))
            .map_or_else(LiveStatusSnapshot::default, |cut| cut.status.clone());

        let mut tl = TimelineDataLayer::new();
        let reset_patch = tl.load_initial_page(&reader, initial_limit).await?;

        let (events_tx, events_rx) = mpsc::channel(FEED_CHANNEL_CAPACITY);
        let initial_events = vec![
            ConversationEvent::Timeline(reset_patch),
            ConversationEvent::SessionMeta(session_meta_head(initial_meta.clone())),
            ConversationEvent::LiveStatus(initial_live.clone()),
        ];

        let inner = Arc::new(FeedInner {
            resolve_resource,
            thread_id,
            reader: Mutex::new(Some(reader)),
            timeline: tokio::sync::Mutex::new(tl),
            live_status: Mutex::new(initial_live.clone()),
            session_meta: SessionMetaLayer::new(initial_meta),
            events_rx: tokio::sync::Mutex::new(events_rx),
            events_tx,
            cancel: CancellationToken::new(),
            tasks: TaskTracker::new(),
        });

        for event in initial_events {
            if !send_event(&inner, event).await {
                return Err(stale_feed_error());
            }
        }

        let pump_inner = Arc::clone(&inner);
        inner.tasks.spawn(run_feed_pump(
            pump_inner,
            bus_rx,
            initial_bus,
            initial_live.revision,
            initial_meta_revision,
        ));

        Ok(Self { inner })
    }

    #[must_use]
    pub fn close_handle(&self) -> FeedCloseHandle {
        FeedCloseHandle(Arc::downgrade(&self.inner))
    }

    #[must_use]
    pub fn thread_id(&self) -> &str {
        &self.inner.thread_id
    }

    #[must_use]
    pub fn live_status_snapshot(&self) -> LiveStatusSnapshot {
        self.inner
            .live_status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    #[must_use]
    pub fn session_meta_snapshot(&self) -> SessionMetaSnapshot {
        session_meta_head(self.inner.session_meta.snapshot())
    }

    /// Reads the selected full metadata field from this Feed's most recently applied cut.
    /// Compare both owner epoch and revision before combining windows from separate requests.
    pub fn read_session_detail(
        &self,
        kind: SessionDetailKind,
        offset: u64,
        max_bytes: u32,
    ) -> Result<SessionDetailWindow> {
        self.ensure_active()?;
        let snapshot = self.inner.session_meta.detail_snapshot(kind);
        let window = snapshot.window(offset, max_bytes)?;
        self.ensure_active()?;
        Ok(window)
    }

    #[must_use]
    pub fn cancellation_token(&self) -> CancellationToken {
        self.inner.cancel.clone()
    }

    fn ensure_active(&self) -> Result<()> {
        if self.inner.cancel.is_cancelled() {
            return Err(stale_feed_error());
        }
        Ok(())
    }

    pub async fn next_event(&self) -> Option<ConversationEvent> {
        let mut rx = tokio::select! {
            biased;
            () = self.inner.cancel.cancelled() => return None,
            rx = self.inner.events_rx.lock() => rx,
        };
        tokio::select! {
            biased;
            () = self.inner.cancel.cancelled() => None,
            event = rx.recv() => event,
        }
    }

    pub async fn load_older(&self, cursor: String, limit: u32) -> Result<TimelinePatch> {
        let mut tl = self.inner.lock_timeline().await?;
        let reader = self.history_reader()?;
        let patch = tl.load_older(&reader, cursor, limit).await?;
        self.ensure_active()?;
        Ok(patch)
    }

    pub async fn load_work_group_members(
        &self,
        after_seq: Option<u64>,
        before_seq: Option<u64>,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<WorkGroupMemberPage> {
        let reader = self.history_reader()?;
        let members = TimelineDataLayer::load_work_group_members(
            &reader, after_seq, before_seq, cursor, limit,
        )
        .await?;
        self.ensure_active()?;
        Ok(members)
    }

    pub async fn read_resource_window(
        &self,
        resource_id: &str,
        offset: u64,
        max_bytes: u32,
    ) -> std::result::Result<ResourceWindow, StudioError> {
        let retired = || {
            StudioError::new(
                StudioErrorCode::StaleRevision,
                "ConversationFeed is closed or retired",
                false,
            )
        };
        let reader = self.history_reader().map_err(|_| retired())?;
        let (resources, reference) =
            (self.inner.resolve_resource)(&reader, self.thread_id(), resource_id).await?;
        let window = resources
            .read_range(&reference, offset, max_bytes as usize)
            .await
            .map_err(super::resource_read_error)?;
        self.ensure_active().map_err(|_| retired())?;
        Ok(window)
    }

    pub async fn read_work_member_detail(
        &self,
        reference: WorkMemberRef,
        cursor: Option<String>,
    ) -> Result<WorkMemberDetail> {
        let reader = self.history_reader()?;
        let detail = TimelineDataLayer::read_work_member_detail(&reader, reference, cursor).await?;
        self.ensure_active()?;
        Ok(detail)
    }

    pub async fn read_boundary_detail(&self, event_id: String) -> Result<super::TimelineItem> {
        use crate::history::{HistoryDemand, HistoryError, HistoryTimelineRole};
        let reader = self.history_reader()?;
        let record = reader
            .read_event(
                event_id,
                HistoryDemand {
                    max_rows: 1,
                    max_bytes: super::timeline_layer::TIMELINE_DEMAND_BYTES,
                },
            )
            .await?;
        if record.timeline_role != HistoryTimelineRole::Boundary {
            return Err(HistoryError::InvalidCursor.into());
        }
        self.ensure_active()?;
        Ok(super::decoder::decode_boundary_item(&record))
    }

    pub async fn reset_to_latest(&self, limit: u32) -> Result<TimelinePatch> {
        self.ensure_active()?;
        // Keep the rebuilt cut and its first patch in the same ordering as live appends.
        let mut timeline = self.inner.lock_timeline().await?;
        // The caller may be the only consumer. Fail before changing the cut
        // when no slot is available for the corresponding reset event.
        let permit = self
            .inner
            .events_tx
            .try_reserve()
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => anyhow::Error::from(StudioError::new(
                    StudioErrorCode::Busy,
                    "conversation event queue is full",
                    true,
                )),
                mpsc::error::TrySendError::Closed(_) => stale_feed_error(),
            })?;
        let reader = self.history_reader()?;
        let patch = timeline.load_initial_page(&reader, limit).await?;
        self.ensure_active()?;
        permit.send(ConversationEvent::Timeline(patch.clone()));
        Ok(patch)
    }

    pub fn request_close(&self) {
        self.inner.request_close();
    }

    fn history_reader(&self) -> Result<HistoryReader> {
        self.ensure_active()?;
        self.inner.reader().clone().ok_or_else(stale_feed_error)
    }

    pub async fn close(&self) {
        self.inner.close_inner().await;
    }
}

async fn send_event(inner: &FeedInner, event: ConversationEvent) -> bool {
    tokio::select! {
        biased;
        () = inner.cancel.cancelled() => false,
        result = inner.events_tx.send(event) => result.is_ok(),
    }
}

fn stage_live_status(inner: &FeedInner, mut snapshot: LiveStatusSnapshot) -> ConversationEvent {
    let mut current = inner
        .live_status
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    snapshot.revision = current.revision.saturating_add(1);
    *current = snapshot.clone();
    ConversationEvent::LiveStatus(snapshot)
}

async fn drain_committed(inner: &FeedInner, through: u64) -> Result<bool> {
    const PAGE_ROWS: usize = 256;

    let Some(reader) = inner.reader().clone() else {
        return Ok(false);
    };
    loop {
        let Ok(timeline) = inner.lock_timeline().await else {
            return Ok(false);
        };
        let after = timeline.cut_seq();
        drop(timeline);
        if after >= through {
            return Ok(true);
        }
        let records = reader
            .committed_events_after(after, through, PAGE_ROWS)
            .await?;
        anyhow::ensure!(
            records
                .first()
                .is_some_and(|record| record.seq == after + 1),
            "committed history is missing a row after sequence {after}"
        );
        for record in records {
            let input_id = match &record.source {
                Some(crate::ChatSourceId::Input { input_id }) => Some(input_id.as_str()),
                _ => None,
            };
            let recovery_covered =
                super::timeline_layer::covers_model_recovery(&reader, &record).await?;
            // A boundary emits one append and possibly an input acknowledgement.
            // Reserve before taking the timeline lock. A reset may advance the cut
            // during this wait, so discard already covered rows under the lock.
            let count = if record.timeline_role == crate::history::HistoryTimelineRole::Boundary {
                1 + usize::from(input_id.is_some())
            } else {
                0
            };
            let mut permits = tokio::select! {
                biased;
                () = inner.cancel.cancelled() => return Ok(false),
                result = inner.events_tx.reserve_many(count) => match result {
                    Ok(permits) => permits,
                    Err(_) => return Ok(false),
                }
            };
            let Ok(mut timeline) = inner.lock_timeline().await else {
                return Ok(false);
            };
            if record.seq <= timeline.cut_seq() {
                continue;
            }
            anyhow::ensure!(
                record.seq == timeline.cut_seq() + 1,
                "committed history has a gap before sequence {}",
                record.seq
            );
            for event in timeline.on_history_record(&record, input_id, recovery_covered) {
                permits
                    .next()
                    .expect("reserved every timeline event")
                    .send(event);
            }
        }
    }
}

async fn drain_or_report(inner: &FeedInner, through: u64) -> bool {
    match drain_committed(inner, through).await {
        Ok(active) => active,
        Err(error) => {
            let _ = send_event(
                inner,
                ConversationEvent::ResyncRequired {
                    reason: format!("cannot read committed conversation history: {error:#}"),
                },
            )
            .await;
            false
        }
    }
}

async fn run_feed_pump(
    inner: Arc<FeedInner>,
    mut bus_rx: watch::Receiver<Option<MetaEventBus>>,
    mut current_bus: Option<MetaEventBus>,
    mut last_live_rev: u64,
    mut last_meta_rev: Option<u64>,
) {
    let mut attached_on_open = current_bus.is_some();
    let mut bus_watch_closed = false;
    loop {
        let Some(bus) = current_bus.take() else {
            if bus_watch_closed {
                return;
            }
            tokio::select! {
                biased;
                () = inner.cancel.cancelled() => return,
                changed = bus_rx.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    current_bus = bus_rx.borrow_and_update().clone();
                }
            }
            continue;
        };

        let mut committed = bus.history().subscribe_committed();
        let mut live = bus.subscribe_live();
        let mut meta = bus.subscribe_meta();
        let through = *committed.borrow_and_update();
        if !drain_or_report(&inner, through).await {
            return;
        }
        loop {
            let snapshot = meta.borrow_and_update().clone();
            if let Some(snapshot) = snapshot
                && (!attached_on_open || last_meta_rev.is_none_or(|rev| snapshot.revision > rev))
            {
                last_meta_rev = Some(snapshot.revision);
                if let Some(updated) = inner.session_meta.update((*snapshot).clone())
                    && !send_event(
                        &inner,
                        ConversationEvent::SessionMeta(session_meta_head(updated)),
                    )
                    .await
                {
                    return;
                }
            }
            // The transient actor can run ahead of the Current projection. A
            // busy frame for a new run must not be delivered beside an older
            // actionable Stop. Revisit a held frame when metadata catches up.
            let cut = live.borrow_and_update().clone();
            if (!attached_on_open || cut.status.revision > last_live_rev)
                && inner.session_meta.qualifies_live(&cut)
            {
                last_live_rev = cut.status.revision;
                if !send_event(&inner, stage_live_status(&inner, cut.status.clone())).await {
                    return;
                }
            }
            attached_on_open = true;

            tokio::select! {
                biased;
                () = inner.cancel.cancelled() => return,
                () = bus.closed() => {
                    current_bus = bus_rx.borrow_and_update().clone()
                        .filter(|candidate| !candidate.ptr_eq(&bus));
                    break;
                }
                changed = bus_rx.changed(), if !bus_watch_closed => {
                    if changed.is_err() {
                        bus_watch_closed = true;
                    } else {
                        let next = bus_rx.borrow_and_update().clone();
                        if !next.as_ref().is_some_and(|candidate| candidate.ptr_eq(&bus)) {
                            current_bus = next;
                            break;
                        }
                    }
                }
                _ = committed.changed() => {
                    let through = *committed.borrow_and_update();
                    if !drain_or_report(&inner, through).await {
                        return;
                    }
                }
                _ = live.changed() => {}
                _ = meta.changed() => {}
            }
        }
        attached_on_open = false;
        last_live_rev = 0;
        last_meta_rev = None;
        let through = *committed.borrow();
        if !drain_or_report(&inner, through).await {
            return;
        }

        let needs_idle = current_bus.is_none()
            && inner
                .live_status
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .phase
                != LiveStatusPhase::Idle;
        if needs_idle
            && !send_event(
                &inner,
                stage_live_status(&inner, LiveStatusSnapshot::default()),
            )
            .await
        {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{HistoryLimits, HistoryStore};
    use std::time::Duration;

    #[tokio::test]
    async fn new_live_execution_waits_for_its_own_stop_identity_in_the_feed() -> Result<()> {
        use any_agent::thread::{ActiveExecution, CoreEvent, CoreLiveEvent, ExecutionPhase};

        let temp = tempfile::tempdir()?;
        let id = "stop-identity-feed";
        let store = HistoryStore::open(
            &temp.path().join("history.sqlite"),
            id,
            HistoryLimits::default(),
        )
        .await?;
        let bus = MetaEventBus::open(
            store.clone(),
            any_agent::thread::current::RuntimeEpoch::new(),
        );
        let mut meta = SessionMetaLayer::empty(id).snapshot();
        meta.revision = 1;
        meta.execution_present = true;
        meta.runtime = Some(serde_json::from_value(serde_json::json!({
            "threadId": id,
            "updatedAt": 0,
            "usage": {
                "diagnostics": crate::ThreadUsageDiagnostics::default(),
                "modelId": "fixture",
                "latestContextTokens": 0, "promptTokens": 0, "completionTokens": 0,
                "cachedPromptTokens": 0, "totalTokens": 0, "updatedAt": 0
            },
            "execution": {"id": "old", "phase": "running"}
        }))?);
        bus.update_session_meta(meta.clone());
        let feed = crate::timeline::tests::open_test_feed(
            id,
            store.reader(),
            Some(bus.clone()),
            meta.clone(),
            1,
        )
        .await?;
        let result = tokio::time::timeout(Duration::from_secs(4), async {
            anyhow::ensure!(matches!(
                feed.next_event().await,
                Some(ConversationEvent::Timeline(_))
            ), "the initial history frame must remain first");
            anyhow::ensure!(matches!(
                feed.next_event().await,
                Some(ConversationEvent::SessionMeta(value))
                    if value.runtime.as_ref()
                        .and_then(|runtime| runtime.execution.as_ref())
                        .is_some_and(|run| run.id() == "old")
            ), "the initial control frame must identify the running execution");
            anyhow::ensure!(matches!(
                feed.next_event().await,
                Some(ConversationEvent::LiveStatus(_))
            ), "the initial live frame must follow its control identity");
            let mut live = bus.subscribe_live();
            bus.emit_core_event(CoreEvent::Live(CoreLiveEvent::RunActivity {
                execution: Some(ActiveExecution {
                    id: "new".into(),
                    phase: ExecutionPhase::Running,
                    turn_id: Some("new-turn".into()),
                }),
            }))
            .await;
            live.changed().await?;
            // Let the feed make real progress, but deliberately withhold the new
            // execution from the slower metadata publisher until after that cut.
            meta.revision = 2;
            bus.update_session_meta(meta.clone());
            anyhow::ensure!(
                matches!(feed.next_event().await, Some(ConversationEvent::SessionMeta(value))
                    if value.revision == 2),
                "the new run became visible while Stop still targeted the old run"
            );

            meta.revision = 3;
            meta.runtime.as_mut().unwrap().execution = Some(crate::AgentExecution::new(
                "new",
                crate::AgentExecutionPhase::Running,
                Some("new-turn".into()),
            ));
            bus.update_session_meta(meta);
            anyhow::ensure!(
                matches!(feed.next_event().await, Some(ConversationEvent::SessionMeta(value))
                    if value.runtime.as_ref().and_then(|runtime| runtime.execution.as_ref()).is_some_and(|run| run.id() == "new")),
                "the new execution must be delivered by canonical metadata first"
            );
            anyhow::ensure!(
                matches!(feed.next_event().await, Some(ConversationEvent::LiveStatus(status))
                    if matches!(status.phase, LiveStatusPhase::Working { .. })),
                "a matched live frame must still be presented"
            );
            Ok::<_, anyhow::Error>(())
        })
        .await;
        feed.close().await;
        bus.close().await;
        store.close().await?;
        result?
    }

    async fn emit_stop_test_execution(bus: &MetaEventBus, id: &str) -> Result<()> {
        use any_agent::thread::{ActiveExecution, CoreEvent, CoreLiveEvent, ExecutionPhase};

        let mut changes = bus.subscribe_live();
        bus.emit_core_event(CoreEvent::Live(CoreLiveEvent::RunActivity {
            execution: Some(ActiveExecution {
                id: id.into(),
                phase: ExecutionPhase::Running,
                turn_id: Some(format!("turn-{id}")),
            }),
        }))
        .await;
        changes.changed().await?;
        Ok(())
    }

    #[tokio::test]
    async fn stop_feed_can_close_while_an_unmatched_live_cut_never_qualifies() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let id = "unmatched-stop-feed";
        let store = HistoryStore::open(
            &temp.path().join("history.sqlite"),
            id,
            HistoryLimits::default(),
        )
        .await?;
        let bus = MetaEventBus::open(
            store.clone(),
            any_agent::thread::current::RuntimeEpoch::new(),
        );
        let meta = SessionMetaLayer::empty(id).snapshot();
        let feed = crate::timeline::tests::open_test_feed(
            id,
            store.reader(),
            Some(bus.clone()),
            meta.clone(),
            1,
        )
        .await?;
        let result = tokio::time::timeout(Duration::from_secs(4), async {
            for _ in 0..3 {
                anyhow::ensure!(feed.next_event().await.is_some());
            }
            emit_stop_test_execution(&bus, "not-in-meta").await?;
            bus.update_session_meta(SessionMetaSnapshot {
                revision: 1,
                ..meta
            });
            anyhow::ensure!(matches!(
                feed.next_event().await,
                Some(ConversationEvent::SessionMeta(value)) if value.revision == 1
            ));
            anyhow::ensure!(matches!(
                feed.live_status_snapshot().phase,
                LiveStatusPhase::Idle
            ));
            // Keep the publisher alive with no possible matching update, even during close.
            feed.close().await;
            anyhow::ensure!(feed.next_event().await.is_none());
            Ok::<_, anyhow::Error>(())
        })
        .await;
        bus.close().await;
        // Unblock a faulty pump so this test can report its deadline failure cleanly.
        feed.close().await;
        store.close().await?;
        result?
    }

    #[tokio::test]
    async fn stop_feed_reattach_uses_new_generations_identity_despite_old_delayed_frames()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let id = "stop-feed-reattach";
        let store = HistoryStore::open(
            &temp.path().join("history.sqlite"),
            id,
            HistoryLimits::default(),
        )
        .await?;
        let old = MetaEventBus::open(
            store.clone(),
            any_agent::thread::current::RuntimeEpoch::new(),
        );
        let new = MetaEventBus::open(
            store.clone(),
            any_agent::thread::current::RuntimeEpoch::new(),
        );
        let mut meta = SessionMetaLayer::empty(id).snapshot();
        meta.owner_epoch = old.runtime_epoch().to_string();
        meta.revision = 50;
        meta.execution_present = true;
        meta.runtime = Some(serde_json::from_value(serde_json::json!({
            "threadId": id, "updatedAt": 0,
            "usage": {
                "diagnostics": crate::ThreadUsageDiagnostics::default(),
                "modelId": "fixture", "latestContextTokens": 0, "promptTokens": 0,
                "completionTokens": 0, "cachedPromptTokens": 0, "totalTokens": 0, "updatedAt": 0
            },
            "execution": {"id": "old", "phase": "running"}
        }))?);
        old.update_session_meta(meta.clone());
        let (bus_tx, updates) = watch::channel(Some(old.clone()));
        let feed = ConversationFeed::open(
            id,
            store.reader(),
            updates,
            meta.clone(),
            1,
            crate::timeline::tests::unavailable_resource(),
        )
        .await?;
        let result = tokio::time::timeout(Duration::from_secs(4), async {
            for _ in 0..3 {
                anyhow::ensure!(feed.next_event().await.is_some());
            }
            emit_stop_test_execution(&old, "old").await?;
            anyhow::ensure!(matches!(feed.next_event().await, Some(ConversationEvent::LiveStatus(
                LiveStatusSnapshot { phase: LiveStatusPhase::Working { .. }, .. }
            ))));
            emit_stop_test_execution(&old, "unmatched-old").await?;
            old.update_session_meta(SessionMetaSnapshot { revision: 51, ..meta.clone() });
            anyhow::ensure!(matches!(
                feed.next_event().await,
                Some(ConversationEvent::SessionMeta(value)) if value.revision == 51
            ));

            // This new actor's revision starts at 1, below the old metadata watermark.
            let epoch = new.runtime_epoch().to_string();
            new.update_session_meta(SessionMetaSnapshot {
                revision: 1, owner_epoch: epoch.clone(), runtime: None,
                execution_present: false, ..meta.clone()
            });
            emit_stop_test_execution(&new, "new").await?;
            bus_tx.send(Some(new.clone()))?;
            anyhow::ensure!(matches!(feed.next_event().await,
                Some(ConversationEvent::SessionMeta(value))
                    if value.owner_epoch == epoch && value.revision == 1));

            // The retired actor can finish queued writes, but its observed output is retired.
            emit_stop_test_execution(&old, "late-old").await?;
            old.update_session_meta(SessionMetaSnapshot { revision: 99, ..meta.clone() });
            meta.revision = 2;
            meta.owner_epoch = epoch.clone();
            meta.runtime.as_mut().unwrap().execution = Some(crate::AgentExecution::new(
                "new", crate::AgentExecutionPhase::Running, Some("turn-new".into()),
            ));
            new.update_session_meta(meta);
            anyhow::ensure!(matches!(feed.next_event().await,
                Some(ConversationEvent::SessionMeta(value))
                    if value.owner_epoch == epoch && value.revision == 2
                        && value.runtime.as_ref().and_then(|r| r.execution.as_ref()).is_some_and(|execution| execution.id() == "new")
            ), "the new canonical execution must pass the retired watermark");
            anyhow::ensure!(matches!(feed.next_event().await, Some(ConversationEvent::LiveStatus(
                LiveStatusSnapshot { phase: LiveStatusPhase::Working { .. }, .. }
            ))), "the new actor's initially unmatched cut must not remain held");
            Ok::<_, anyhow::Error>(())
        }).await;
        feed.close().await;
        old.close().await;
        new.close().await;
        store.close().await?;
        result?
    }

    #[tokio::test]
    async fn slow_feed_catches_up_to_committed_history_and_latest_metadata() -> Result<()> {
        use crate::history::{HistoryEvent, HistoryEventKind, HistoryTimelineRole};

        let temp = tempfile::tempdir()?;
        let id = "lagged-feed";
        let store = HistoryStore::open(
            &temp.path().join("history.sqlite"),
            id,
            HistoryLimits::default(),
        )
        .await?;
        let bus = MetaEventBus::open(
            store.clone(),
            any_agent::thread::current::RuntimeEpoch::new(),
        );
        let mut meta = SessionMetaLayer::empty(id).snapshot();
        let feed = crate::timeline::tests::open_test_feed(
            id,
            store.reader(),
            Some(bus.clone()),
            meta.clone(),
            64,
        )
        .await?;
        while feed
            .inner
            .events_tx
            .try_send(ConversationEvent::SessionMeta(meta.clone()))
            .is_ok()
        {}
        meta.revision = 1;
        bus.update_session_meta(meta.clone());
        tokio::time::timeout(Duration::from_secs(2), async {
            while feed.session_meta_snapshot().revision != 1 {
                tokio::task::yield_now().await;
            }
        })
        .await?;

        let mut through = 0;
        // Direct writes represent producers such as SSH observation outside the Core bus.
        for batch in 0..20 {
            let events: Vec<_> = (0..250)
                .map(|item| {
                    HistoryEvent::new(
                        format!("{batch}:{item}"),
                        HistoryEventKind::RunStarted,
                        HistoryTimelineRole::Hidden,
                        1,
                    )
                })
                .collect();
            through = *store.accept_batch(&events).await?.last().unwrap();
            store.flush().await?;
        }
        assert_eq!(through, 5000);
        for revision in 2..=4096 {
            meta.revision = revision;
            bus.update_session_meta(meta.clone());
        }
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match feed.next_event().await {
                    Some(ConversationEvent::SessionMeta(latest))
                        if latest.revision == meta.revision =>
                    {
                        break;
                    }
                    Some(ConversationEvent::ResyncRequired { reason }) => {
                        anyhow::bail!("recoverable lag requested a client retry: {reason}");
                    }
                    Some(_) => {}
                    None => anyhow::bail!("feed closed while reattaching"),
                }
            }
            while feed.inner.timeline.lock().await.cut_seq() != through {
                tokio::task::yield_now().await;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        feed.close().await;
        bus.close().await;
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn full_event_queue_without_a_consumer_does_not_block_close() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = HistoryStore::open(
            temp.path().join("history.sqlite"),
            "full-feed",
            HistoryLimits::default(),
        )
        .await?;
        let bus = MetaEventBus::open(
            store.clone(),
            any_agent::thread::current::RuntimeEpoch::new(),
        );
        let meta = SessionMetaLayer::empty("full-feed").snapshot();
        let feed = crate::timeline::tests::open_test_feed(
            "full-feed",
            store.reader(),
            Some(bus.clone()),
            meta.clone(),
            64,
        )
        .await?;
        // Fill the actual outgoing channel; no receiver ever drains it.
        while feed
            .inner
            .events_tx
            .try_send(ConversationEvent::SessionMeta(meta.clone()))
            .is_ok()
        {}
        assert_eq!(feed.inner.events_tx.capacity(), 0);
        let reset = tokio::time::timeout(Duration::from_secs(2), feed.reset_to_latest(64)).await?;
        let error = reset.expect_err("reset cannot publish to a full queue");
        let error = error
            .downcast_ref::<StudioError>()
            .expect("typed feed error");
        assert_eq!(error.code, StudioErrorCode::Busy);
        assert!(error.retryable);
        let mut updated = meta;
        updated.revision = 7;
        bus.update_session_meta(updated);
        // Updating the exposed snapshot happens immediately before the pump awaits its send.
        tokio::time::timeout(Duration::from_secs(2), async {
            while feed.session_meta_snapshot().revision != 7 {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        tokio::time::timeout(Duration::from_secs(2), feed.close()).await?;
        assert!(
            tokio::time::timeout(Duration::from_secs(2), feed.next_event())
                .await?
                .is_none()
        );
        bus.close().await;
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn close_cancels_both_receive_and_receiver_lock_waiters() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = HistoryStore::open(
            temp.path().join("history.sqlite"),
            "empty-feed",
            HistoryLimits::default(),
        )
        .await?;
        let feed = crate::timeline::tests::open_test_feed(
            "empty-feed",
            store.reader(),
            None,
            SessionMetaLayer::empty("empty-feed").snapshot(),
            64,
        )
        .await?;
        for _ in 0..3 {
            assert!(feed.next_event().await.is_some());
        }
        let mut first = std::pin::pin!(feed.next_event());
        let mut second = std::pin::pin!(feed.next_event());
        assert!(futures::poll!(&mut first).is_pending());
        assert!(futures::poll!(&mut second).is_pending());
        tokio::time::timeout(Duration::from_secs(2), feed.close()).await?;
        assert!(
            tokio::time::timeout(Duration::from_secs(2), first)
                .await?
                .is_none()
        );
        assert!(
            tokio::time::timeout(Duration::from_secs(2), second)
                .await?
                .is_none()
        );
        store.close().await?;
        Ok(())
    }
}
