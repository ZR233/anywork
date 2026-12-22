//! Unified `ConversationFeed` port combining `TimelineDataLayer`, `LiveStatusDataLayer`,
//! and `SessionMetaLayer` over `pl_observation::ObservationGate` and explicit on-demand queries.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, Weak};

use anyhow::Result;
use pl_observation::{ObservationGate, PullSignal, PullStep, SignalClosed};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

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
use super::models::{
    ConversationEvent, LiveStatusPhase, LiveStatusSnapshot, SessionMetaSnapshot, TimelinePatch,
    WorkGroupMemberPage, WorkMemberDetail, WorkMemberRef,
};
use super::presentation_source::ThreadPresentationSource;
use super::session_detail::{SessionDetailKind, SessionDetailSnapshot, SessionDetailWindow};
use super::timeline_layer::TimelineDataLayer;

const COMMITTED_PAGE_ROWS: usize = 256;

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

struct ActiveSource {
    source: ThreadPresentationSource,
    committed: watch::Receiver<u64>,
    live: watch::Receiver<Arc<LiveStatusCut>>,
    meta: watch::Receiver<Option<Arc<SessionMetaSnapshot>>>,
}

impl ActiveSource {
    fn attach(source: ThreadPresentationSource) -> Self {
        let committed = source.history().subscribe_committed();
        let live = source.subscribe_live();
        let meta = source.subscribe_meta();
        Self {
            source,
            committed,
            live,
            meta,
        }
    }
}

struct FeedSignal {
    source_rx: watch::Receiver<Option<ThreadPresentationSource>>,
    source_rx_closed: bool,
    continue_rx: watch::Receiver<u64>,
    attached: Option<ActiveSource>,
    committed_closed: bool,
    live_closed: bool,
    meta_closed: bool,
}

impl FeedSignal {
    fn new(
        source_rx: watch::Receiver<Option<ThreadPresentationSource>>,
        continue_rx: watch::Receiver<u64>,
        initial_source: Option<&ThreadPresentationSource>,
    ) -> Self {
        let attached = initial_source
            .filter(|source| !source.is_closed())
            .cloned()
            .map(ActiveSource::attach);
        Self {
            source_rx,
            source_rx_closed: false,
            continue_rx,
            attached,
            committed_closed: false,
            live_closed: false,
            meta_closed: false,
        }
    }

    fn sync_attachment(&mut self) {
        let latest = if self.source_rx_closed {
            None
        } else {
            self.source_rx.borrow_and_update().clone()
        };
        let keep = match (&self.attached, &latest) {
            (Some(current), Some(candidate)) => {
                !current.source.is_closed() && current.source.ptr_eq(candidate)
            }
            (Some(current), None) => self.source_rx_closed && !current.source.is_closed(),
            _ => false,
        };
        if !keep {
            self.attached = latest
                .filter(|source| !source.is_closed())
                .map(ActiveSource::attach);
            self.committed_closed = false;
            self.live_closed = false;
            self.meta_closed = false;
        }
    }
}

impl PullSignal for FeedSignal {
    async fn changed(&mut self) -> std::result::Result<(), SignalClosed> {
        loop {
            let source_rx_closed = self.source_rx_closed;
            let committed_closed = self.committed_closed;
            let live_closed = self.live_closed;
            let meta_closed = self.meta_closed;
            let source_rx = &mut self.source_rx;
            let continue_rx = &mut self.continue_rx;
            let (cancel, committed, live, meta) = match self.attached.as_mut() {
                Some(active) => (
                    Some(active.source.cancellation_token()),
                    (!committed_closed).then_some(&mut active.committed),
                    (!live_closed).then_some(&mut active.live),
                    (!meta_closed).then_some(&mut active.meta),
                ),
                None => (None, None, None, None),
            };
            let mut source_watch_ended = false;
            let mut committed_ended = false;
            let mut live_ended = false;
            let mut meta_ended = false;

            tokio::select! {
                biased;
                res = continue_rx.changed() => {
                    if res.is_err() {
                        return Err(SignalClosed);
                    }
                    return Ok(());
                }
                () = async {
                    match cancel.as_ref() {
                        Some(token) => token.cancelled().await,
                        None => std::future::pending().await,
                    }
                } => return Ok(()),
                res = source_rx.changed(), if !source_rx_closed => {
                    if res.is_err() {
                        source_watch_ended = true;
                    } else {
                        return Ok(());
                    }
                }
                res = async {
                    match committed {
                        Some(rx) => rx.changed().await,
                        None => std::future::pending().await,
                    }
                } => {
                    if res.is_ok() {
                        return Ok(());
                    }
                    committed_ended = true;
                }
                res = async {
                    match live {
                        Some(rx) => rx.changed().await,
                        None => std::future::pending().await,
                    }
                } => {
                    if res.is_ok() {
                        return Ok(());
                    }
                    live_ended = true;
                }
                res = async {
                    match meta {
                        Some(rx) => rx.changed().await,
                        None => std::future::pending().await,
                    }
                } => {
                    if res.is_ok() {
                        return Ok(());
                    }
                    meta_ended = true;
                }
            }

            if source_watch_ended {
                self.source_rx_closed = true;
            }
            if committed_ended {
                self.committed_closed = true;
            }
            if live_ended {
                self.live_closed = true;
            }
            if meta_ended {
                self.meta_closed = true;
            }
        }
    }

    fn mark_current(&mut self) {
        let _ = self.continue_rx.borrow_and_update();
        self.sync_attachment();
        if let Some(active) = self.attached.as_mut() {
            let _ = active.committed.borrow_and_update();
            let _ = active.live.borrow_and_update();
            let _ = active.meta.borrow_and_update();
        }
    }
}

struct FeedReadState {
    source_rx: watch::Receiver<Option<ThreadPresentationSource>>,
    current: Option<ActiveSource>,
    attached_on_open: bool,
    last_live_rev: u64,
    last_meta_rev: Option<u64>,
    pending_through: Option<u64>,
    drain_failed: bool,
    /// Strictly bounded staging slot: at most initial 3 frames, or 1 history boundary pair +
    /// 1 latest meta + 1 latest live status. Never accumulates per-frame backlog.
    staged: VecDeque<ConversationEvent>,
}

impl FeedReadState {
    fn stage_watches(&mut self, inner: &FeedInner) {
        let Some(active) = self.current.as_ref() else {
            return;
        };
        let meta_snapshot = active.meta.borrow().clone();
        if let Some(snapshot) = meta_snapshot
            && (!self.attached_on_open
                || self.last_meta_rev.is_none_or(|rev| snapshot.revision > rev))
        {
            self.last_meta_rev = Some(snapshot.revision);
            if let Some(updated) = inner.session_meta.update((*snapshot).clone()) {
                self.staged
                    .push_back(ConversationEvent::SessionMeta(session_meta_head(updated)));
            }
        }
        // The transient projection can run ahead of the Current metadata projection.
        // A busy frame for a new run must not be delivered beside an older actionable Stop.
        let cut = active.live.borrow().clone();
        if (!self.attached_on_open || cut.status.revision > self.last_live_rev)
            && inner.session_meta.qualifies_live(&cut)
        {
            self.last_live_rev = cut.status.revision;
            self.staged
                .push_back(stage_live_status(inner, cut.status.clone()));
        }
        self.attached_on_open = true;
    }

    fn has_unseen_watch(&self, inner: &FeedInner) -> bool {
        let Some(active) = self.current.as_ref() else {
            return false;
        };
        let meta_newer = active.meta.borrow().as_ref().is_some_and(|snapshot| {
            !self.attached_on_open || self.last_meta_rev.is_none_or(|rev| snapshot.revision > rev)
        });
        let live_newer = {
            let cut = active.live.borrow();
            (!self.attached_on_open || cut.status.revision > self.last_live_rev)
                && inner.session_meta.qualifies_live(&cut)
        };
        meta_newer || live_newer
    }

    fn should_continue(&self, inner: &FeedInner) -> bool {
        !self.staged.is_empty() || self.pending_through.is_some() || self.has_unseen_watch(inner)
    }

    fn reset_attachment(&mut self, next: Option<ThreadPresentationSource>, inner: &FeedInner) {
        self.current = next
            .filter(|source| !source.is_closed())
            .map(ActiveSource::attach);
        self.attached_on_open = false;
        self.last_live_rev = 0;
        self.last_meta_rev = None;
        self.pending_through = None;
        if self.current.is_none()
            && inner
                .live_status
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .phase
                != LiveStatusPhase::Idle
        {
            self.staged
                .push_back(stage_live_status(inner, LiveStatusSnapshot::default()));
        }
    }
}

enum DrainOutcome {
    CaughtUp,
    More {
        through: u64,
    },
    Emitted {
        events: Vec<ConversationEvent>,
        through: u64,
    },
    Closed,
}

enum FeedRead {
    Reset(Box<ConversationEvent>),
    PopStaged,
    Drain {
        outcome: Result<DrainOutcome>,
        detach_to: Option<Option<ThreadPresentationSource>>,
    },
    CheckWatches {
        attach: Option<ThreadPresentationSource>,
    },
    Idle,
}

struct FeedInner {
    resolve_resource: Arc<ResolveFeedResource>,
    thread_id: String,
    reader: Mutex<Option<HistoryReader>>,
    timeline: tokio::sync::Mutex<TimelineDataLayer>,
    live_status: Mutex<LiveStatusSnapshot>,
    session_meta: SessionMetaLayer,
    staged_reset: Mutex<Option<ConversationEvent>>,
    continue_tx: watch::Sender<u64>,
    next_lock: tokio::sync::Mutex<()>,
    gate: ObservationGate<FeedSignal, FeedReadState>,
    cancel: CancellationToken,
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

    fn wake_pull(&self) {
        self.continue_tx
            .send_modify(|rev| *rev = rev.wrapping_add(1));
    }

    fn take_staged_reset(&self) -> Option<ConversationEvent> {
        self.staged_reset
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    fn request_close(&self) {
        self.cancel.cancel();
        self.gate.request_close();
        if let Some(reader) = self.reader().as_ref() {
            reader.request_close();
        }
    }

    async fn close_inner(&self) {
        self.request_close();
        self.gate
            .release(|state| {
                state.current = None;
                state.staged.clear();
            })
            .await;
        let _ = self.take_staged_reset();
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

/// Single conversation observation port driven by `ObservationGate` over stamped watches and
/// bounded `HistoryStore` cursors (no per-reader `mpsc` queue or background pump task).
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
    /// Opens a feed at a SQLite cut and follows its presentation source across cold and live transitions.
    pub async fn open(
        thread_id: impl Into<String>,
        reader: HistoryReader,
        mut source_rx: watch::Receiver<Option<ThreadPresentationSource>>,
        initial_meta: SessionMetaSnapshot,
        initial_limit: u32,
        resolve_resource: Arc<ResolveFeedResource>,
    ) -> Result<Self> {
        let thread_id = thread_id.into();
        let initial_source = source_rx.borrow_and_update().clone();
        let (continue_tx, continue_rx) = watch::channel(0u64);
        // Register all watch receivers BEFORE reading the baseline cut so concurrent updates
        // remain marked pending for the next pull.
        let signal = FeedSignal::new(source_rx.clone(), continue_rx, initial_source.as_ref());

        let initial_active = initial_source
            .filter(|source| !source.is_closed())
            .map(ActiveSource::attach);
        let initial_source_meta = initial_active
            .as_ref()
            .and_then(|active| active.meta.borrow().clone());
        let initial_meta_revision = initial_source_meta.as_ref().map(|meta| meta.revision);
        let initial_meta = initial_source_meta
            .map(|m| (*m).clone())
            .unwrap_or(initial_meta);
        let (initial_live, initial_live_rev) = match initial_active.as_ref() {
            Some(active) => {
                let cut = active.live.borrow().clone();
                let rev = cut.status.revision;
                let live = if live_matches_metadata(&cut, &initial_meta) {
                    cut.status.clone()
                } else {
                    LiveStatusSnapshot::default()
                };
                (live, rev)
            }
            None => (LiveStatusSnapshot::default(), 0),
        };
        let initial_through = initial_active
            .as_ref()
            .map(|active| *active.committed.borrow());

        let mut tl = TimelineDataLayer::new();
        let reset_patch = tl.load_initial_page(&reader, initial_limit).await?;

        let mut staged = VecDeque::with_capacity(3);
        staged.push_back(ConversationEvent::Timeline(reset_patch));
        staged.push_back(ConversationEvent::SessionMeta(session_meta_head(
            initial_meta.clone(),
        )));
        staged.push_back(ConversationEvent::LiveStatus(initial_live.clone()));

        let read_state = FeedReadState {
            source_rx,
            attached_on_open: initial_active.is_some(),
            current: initial_active,
            last_live_rev: initial_live_rev,
            last_meta_rev: initial_meta_revision,
            pending_through: initial_through,
            drain_failed: false,
            staged,
        };

        let cancel = CancellationToken::new();
        let gate = ObservationGate::open(signal, read_state, cancel.child_token());
        let inner = Arc::new(FeedInner {
            resolve_resource,
            thread_id,
            reader: Mutex::new(Some(reader)),
            timeline: tokio::sync::Mutex::new(tl),
            live_status: Mutex::new(initial_live),
            session_meta: SessionMetaLayer::new(initial_meta),
            staged_reset: Mutex::new(None),
            continue_tx,
            next_lock: tokio::sync::Mutex::new(()),
            gate,
            cancel,
        });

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
        let _guard = tokio::select! {
            biased;
            () = self.inner.cancel.cancelled() => return None,
            guard = self.inner.next_lock.lock() => guard,
        };
        enum ReadPlan {
            Ready(FeedRead),
            Drain {
                through: u64,
                detach_to: Option<Option<ThreadPresentationSource>>,
            },
        }
        let inner = &self.inner;
        let result = inner
            .gate
            .next_async(
                stale_feed_error(),
                |state| {
                    let plan = if let Some(reset) = inner.take_staged_reset() {
                        ReadPlan::Ready(FeedRead::Reset(Box::new(reset)))
                    } else if !state.staged.is_empty() {
                        ReadPlan::Ready(FeedRead::PopStaged)
                    } else if state.drain_failed {
                        ReadPlan::Ready(FeedRead::Idle)
                    } else {
                        let latest_source = state.source_rx.borrow().clone();
                        match state.current.as_ref() {
                            Some(active) => {
                                let same = latest_source
                                    .as_ref()
                                    .is_some_and(|candidate| candidate.ptr_eq(&active.source));
                                if active.source.is_closed() || !same {
                                    let through = *active.committed.borrow();
                                    let next = latest_source.filter(|candidate| {
                                        !candidate.ptr_eq(&active.source) && !candidate.is_closed()
                                    });
                                    ReadPlan::Drain {
                                        through,
                                        detach_to: Some(next),
                                    }
                                } else {
                                    let through = state
                                        .pending_through
                                        .unwrap_or(0)
                                        .max(*active.committed.borrow());
                                    ReadPlan::Drain {
                                        through,
                                        detach_to: None,
                                    }
                                }
                            }
                            None => match latest_source.filter(|source| !source.is_closed()) {
                                Some(source) => ReadPlan::Ready(FeedRead::CheckWatches {
                                    attach: Some(source),
                                }),
                                None => ReadPlan::Ready(FeedRead::Idle),
                            },
                        }
                    };
                    let read_inner = Arc::clone(inner);
                    async move {
                        match plan {
                            ReadPlan::Ready(ready) => Ok(ready),
                            ReadPlan::Drain { through, detach_to } => {
                                let outcome = drain_committed_page(&read_inner, through).await;
                                Ok(FeedRead::Drain { outcome, detach_to })
                            }
                        }
                    }
                },
                |state, read| match read {
                    FeedRead::Reset(event) => {
                        if state.should_continue(inner) {
                            inner.wake_pull();
                        }
                        PullStep::Deliver(*event)
                    }
                    FeedRead::PopStaged => {
                        let event = state
                            .staged
                            .pop_front()
                            .expect("checked non-empty staged queue");
                        if state.should_continue(inner) {
                            inner.wake_pull();
                        }
                        PullStep::Deliver(event)
                    }
                    FeedRead::Drain { outcome, detach_to } => match outcome {
                        Ok(DrainOutcome::Closed) => PullStep::WaitAgain,
                        Ok(DrainOutcome::Emitted { events, through }) => {
                            state.pending_through = Some(through);
                            state.staged.extend(events);
                            if detach_to.is_none() {
                                state.stage_watches(inner);
                            }
                            if let Some(event) = state.staged.pop_front() {
                                if state.should_continue(inner) {
                                    inner.wake_pull();
                                }
                                PullStep::Deliver(event)
                            } else {
                                PullStep::WaitAgain
                            }
                        }
                        Ok(DrainOutcome::More { through }) => {
                            state.pending_through = Some(through);
                            inner.wake_pull();
                            PullStep::WaitAgain
                        }
                        Ok(DrainOutcome::CaughtUp) => {
                            state.pending_through = None;
                            if let Some(next) = detach_to {
                                state.reset_attachment(next, inner);
                                if let Some(active) = state.current.as_ref() {
                                    state.pending_through = Some(*active.committed.borrow());
                                    inner.wake_pull();
                                }
                            } else {
                                state.stage_watches(inner);
                            }
                            if let Some(event) = state.staged.pop_front() {
                                if state.should_continue(inner) {
                                    inner.wake_pull();
                                }
                                PullStep::Deliver(event)
                            } else {
                                PullStep::WaitAgain
                            }
                        }
                        Err(error) => {
                            state.drain_failed = true;
                            state.pending_through = None;
                            PullStep::Deliver(ConversationEvent::ResyncRequired {
                                reason: format!(
                                    "cannot read committed conversation history: {error:#}"
                                ),
                            })
                        }
                    },
                    FeedRead::CheckWatches { attach } => {
                        if let Some(source) = attach {
                            state.reset_attachment(Some(source), inner);
                            if let Some(active) = state.current.as_ref() {
                                state.pending_through = Some(*active.committed.borrow());
                                inner.wake_pull();
                                return PullStep::WaitAgain;
                            }
                        }
                        PullStep::WaitAgain
                    }
                    FeedRead::Idle => PullStep::WaitAgain,
                },
            )
            .await;

        result.unwrap_or_default()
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
        // Keep the rebuilt cut and its staged reset patch ordered without a bounded queue failure.
        let mut timeline = self.inner.lock_timeline().await?;
        let reader = self.history_reader()?;
        let patch = timeline.load_initial_page(&reader, limit).await?;
        self.ensure_active()?;
        *self
            .inner
            .staged_reset
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(ConversationEvent::Timeline(patch.clone()));
        self.inner.wake_pull();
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

fn stage_live_status(inner: &FeedInner, mut snapshot: LiveStatusSnapshot) -> ConversationEvent {
    let mut current = inner
        .live_status
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    snapshot.revision = current.revision.saturating_add(1);
    *current = snapshot.clone();
    ConversationEvent::LiveStatus(snapshot)
}

async fn drain_committed_page(inner: &FeedInner, through: u64) -> Result<DrainOutcome> {
    let Some(reader) = inner.reader().clone() else {
        return Ok(DrainOutcome::Closed);
    };
    let Ok(timeline) = inner.lock_timeline().await else {
        return Ok(DrainOutcome::Closed);
    };
    let after = timeline.cut_seq();
    drop(timeline);
    if after >= through {
        return Ok(DrainOutcome::CaughtUp);
    }
    let records = reader
        .committed_events_after(after, through, COMMITTED_PAGE_ROWS)
        .await?;
    anyhow::ensure!(
        records
            .first()
            .is_some_and(|record| record.seq == after + 1),
        "committed history is missing a row after sequence {after}"
    );
    let mut last_seq = after;
    for record in records {
        let input_id = match &record.source {
            Some(crate::ChatSourceId::Input { input_id }) => Some(input_id.as_str()),
            _ => None,
        };
        let recovery_covered =
            super::timeline_layer::covers_model_recovery(&reader, &record).await?;
        let Ok(mut timeline) = inner.lock_timeline().await else {
            return Ok(DrainOutcome::Closed);
        };
        if record.seq <= timeline.cut_seq() {
            last_seq = timeline.cut_seq();
            continue;
        }
        anyhow::ensure!(
            record.seq == timeline.cut_seq() + 1,
            "committed history has a gap before sequence {}",
            record.seq
        );
        let events = timeline.on_history_record(&record, input_id, recovery_covered);
        last_seq = timeline.cut_seq();
        if !events.is_empty() {
            return Ok(DrainOutcome::Emitted { events, through });
        }
    }
    if last_seq < through {
        Ok(DrainOutcome::More { through })
    } else {
        Ok(DrainOutcome::CaughtUp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{HistoryLimits, HistoryStore};
    use any_agent::thread::{ActiveExecution, ExecutionPhase, ThreadSnapshot};
    use std::time::Duration;

    fn snapshot_with_execution(id: &str, phase: ExecutionPhase) -> ThreadSnapshot {
        ThreadSnapshot {
            execution: Some(ActiveExecution {
                id: id.into(),
                phase,
                turn_id: Some(format!("turn-{id}")),
            }),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn new_live_execution_waits_for_its_own_stop_identity_in_the_feed() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let id = "stop-identity-feed";
        let store = HistoryStore::open(
            &temp.path().join("history.sqlite"),
            id,
            HistoryLimits::default(),
        )
        .await?;
        let source = ThreadPresentationSource::open(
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
        source.update_session_meta(meta.clone());
        let feed = crate::timeline::tests::open_test_feed(
            id,
            store.reader(),
            Some(source.clone()),
            meta.clone(),
            1,
        )
        .await?;
        let result = tokio::time::timeout(Duration::from_secs(4), async {
            anyhow::ensure!(
                matches!(
                    feed.next_event().await,
                    Some(ConversationEvent::Timeline(_))
                ),
                "the initial history frame must remain first"
            );
            anyhow::ensure!(
                matches!(
                    feed.next_event().await,
                    Some(ConversationEvent::SessionMeta(value))
                        if value.runtime.as_ref()
                            .and_then(|runtime| runtime.execution.as_ref())
                            .is_some_and(|run| run.id() == "old")
                ),
                "the initial control frame must identify the running execution"
            );
            anyhow::ensure!(
                matches!(
                    feed.next_event().await,
                    Some(ConversationEvent::LiveStatus(_))
                ),
                "the initial live frame must follow its control identity"
            );
            source.update_from_snapshot(&snapshot_with_execution("new", ExecutionPhase::Running));
            // Let the feed make real progress, but deliberately withhold the new
            // execution from the slower metadata publisher until after that cut.
            meta.revision = 2;
            source.update_session_meta(meta.clone());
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
            source.update_session_meta(meta);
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
        source.close();
        store.close().await?;
        result?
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
        let source = ThreadPresentationSource::open(
            store.clone(),
            any_agent::thread::current::RuntimeEpoch::new(),
        );
        let meta = SessionMetaLayer::empty(id).snapshot();
        let feed = crate::timeline::tests::open_test_feed(
            id,
            store.reader(),
            Some(source.clone()),
            meta.clone(),
            1,
        )
        .await?;
        let result = tokio::time::timeout(Duration::from_secs(4), async {
            for _ in 0..3 {
                anyhow::ensure!(feed.next_event().await.is_some());
            }
            source.update_from_snapshot(&snapshot_with_execution(
                "not-in-meta",
                ExecutionPhase::Running,
            ));
            source.update_session_meta(SessionMetaSnapshot {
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
            feed.close().await;
            anyhow::ensure!(feed.next_event().await.is_none());
            Ok::<_, anyhow::Error>(())
        })
        .await;
        source.close();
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
        let old = ThreadPresentationSource::open(
            store.clone(),
            any_agent::thread::current::RuntimeEpoch::new(),
        );
        let new = ThreadPresentationSource::open(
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
        let (source_tx, updates) = watch::channel(Some(old.clone()));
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
            old.update_from_snapshot(&snapshot_with_execution("old", ExecutionPhase::Running));
            anyhow::ensure!(matches!(
                feed.next_event().await,
                Some(ConversationEvent::LiveStatus(LiveStatusSnapshot {
                    phase: LiveStatusPhase::Working { .. },
                    ..
                }))
            ));
            old.update_from_snapshot(&snapshot_with_execution(
                "unmatched-old",
                ExecutionPhase::Running,
            ));
            old.update_session_meta(SessionMetaSnapshot {
                revision: 51,
                ..meta.clone()
            });
            anyhow::ensure!(matches!(
                feed.next_event().await,
                Some(ConversationEvent::SessionMeta(value)) if value.revision == 51
            ));

            // This new source's revision starts at 1, below the old metadata watermark.
            let epoch = new.runtime_epoch().to_string();
            new.update_session_meta(SessionMetaSnapshot {
                revision: 1,
                owner_epoch: epoch.clone(),
                runtime: None,
                execution_present: false,
                ..meta.clone()
            });
            new.update_from_snapshot(&snapshot_with_execution("new", ExecutionPhase::Running));
            source_tx.send(Some(new.clone()))?;
            anyhow::ensure!(matches!(
                feed.next_event().await,
                Some(ConversationEvent::SessionMeta(value))
                    if value.owner_epoch == epoch && value.revision == 1
            ));

            // Retired source updates must never leak through.
            old.update_from_snapshot(&snapshot_with_execution(
                "late-old",
                ExecutionPhase::Running,
            ));
            old.update_session_meta(SessionMetaSnapshot {
                revision: 99,
                ..meta.clone()
            });
            meta.revision = 2;
            meta.owner_epoch = epoch.clone();
            meta.runtime.as_mut().unwrap().execution = Some(crate::AgentExecution::new(
                "new",
                crate::AgentExecutionPhase::Running,
                Some("turn-new".into()),
            ));
            new.update_session_meta(meta);
            anyhow::ensure!(
                matches!(
                    feed.next_event().await,
                    Some(ConversationEvent::SessionMeta(value))
                        if value.owner_epoch == epoch
                            && value.revision == 2
                            && value.runtime.as_ref()
                                .and_then(|r| r.execution.as_ref())
                                .is_some_and(|execution| execution.id() == "new")
                ),
                "the new canonical execution must pass the retired watermark"
            );
            anyhow::ensure!(
                matches!(
                    feed.next_event().await,
                    Some(ConversationEvent::LiveStatus(LiveStatusSnapshot {
                        phase: LiveStatusPhase::Working { .. },
                        ..
                    }))
                ),
                "the new source's initially unmatched cut must not remain held"
            );
            Ok::<_, anyhow::Error>(())
        })
        .await;
        feed.close().await;
        old.close();
        new.close();
        store.close().await?;
        result?
    }

    #[tokio::test]
    async fn slow_feed_skips_intermediate_meta_and_catches_up_to_committed_history() -> Result<()> {
        use crate::history::{HistoryEvent, HistoryEventKind, HistoryTimelineRole};

        let temp = tempfile::tempdir()?;
        let id = "lagged-feed";
        let store = HistoryStore::open(
            &temp.path().join("history.sqlite"),
            id,
            HistoryLimits::default(),
        )
        .await?;
        let source = ThreadPresentationSource::open(
            store.clone(),
            any_agent::thread::current::RuntimeEpoch::new(),
        );
        let mut meta = SessionMetaLayer::empty(id).snapshot();
        let feed = crate::timeline::tests::open_test_feed(
            id,
            store.reader(),
            Some(source.clone()),
            meta.clone(),
            64,
        )
        .await?;
        for _ in 0..3 {
            assert!(feed.next_event().await.is_some());
        }

        // Write 5000 committed hidden rows and 4096 metadata revisions without pulling.
        let mut through = 0;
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
        for revision in 1..=4096 {
            meta.revision = revision;
            source.update_session_meta(meta.clone());
        }

        tokio::time::timeout(Duration::from_secs(2), async {
            match feed.next_event().await {
                Some(ConversationEvent::SessionMeta(latest)) => {
                    assert_eq!(latest.revision, meta.revision);
                }
                other => anyhow::bail!("expected latest skipped metadata cut, got {other:?}"),
            }
            assert_eq!(feed.inner.timeline.lock().await.cut_seq(), through);
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        feed.close().await;
        source.close();
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn reset_to_latest_delivers_without_bounded_queue_busy_error() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = HistoryStore::open(
            temp.path().join("history.sqlite"),
            "reset-feed",
            HistoryLimits::default(),
        )
        .await?;
        let source = ThreadPresentationSource::open(
            store.clone(),
            any_agent::thread::current::RuntimeEpoch::new(),
        );
        let meta = SessionMetaLayer::empty("reset-feed").snapshot();
        let feed = crate::timeline::tests::open_test_feed(
            "reset-feed",
            store.reader(),
            Some(source.clone()),
            meta.clone(),
            64,
        )
        .await?;
        let mut updated = meta;
        for rev in 1..=1000 {
            updated.revision = rev;
            source.update_session_meta(updated.clone());
        }
        let reset =
            tokio::time::timeout(Duration::from_secs(2), feed.reset_to_latest(64)).await??;
        assert!(matches!(reset, TimelinePatch::Reset { .. }));
        let next = tokio::time::timeout(Duration::from_secs(2), feed.next_event()).await?;
        assert!(matches!(
            next,
            Some(ConversationEvent::Timeline(TimelinePatch::Reset { .. }))
        ));
        feed.close().await;
        source.close();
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
        let first = tokio::spawn({
            let feed = feed.clone();
            async move { feed.next_event().await }
        });
        let second = tokio::spawn({
            let feed = feed.clone();
            async move { feed.next_event().await }
        });
        tokio::task::yield_now().await;
        tokio::time::timeout(Duration::from_secs(2), feed.close()).await?;
        assert!(
            tokio::time::timeout(Duration::from_secs(2), first)
                .await??
                .is_none()
        );
        assert!(
            tokio::time::timeout(Duration::from_secs(2), second)
                .await??
                .is_none()
        );
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn source_close_emits_idle_and_keeps_feed_open_unlike_feed_close() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let id = "source-retire-vs-feed-close";
        let store = HistoryStore::open(
            &temp.path().join("history.sqlite"),
            id,
            HistoryLimits::default(),
        )
        .await?;
        let source = ThreadPresentationSource::open(
            store.clone(),
            any_agent::thread::current::RuntimeEpoch::new(),
        );
        let mut meta = SessionMetaLayer::empty(id).snapshot();
        meta.execution_present = true;
        meta.runtime = Some(serde_json::from_value(serde_json::json!({
            "threadId": id, "updatedAt": 0,
            "usage": {
                "diagnostics": crate::ThreadUsageDiagnostics::default(),
                "modelId": "fixture", "latestContextTokens": 0, "promptTokens": 0,
                "completionTokens": 0, "cachedPromptTokens": 0, "totalTokens": 0, "updatedAt": 0
            },
            "execution": {"id": "run-1", "phase": "running"}
        }))?);
        source.update_session_meta(meta.clone());
        source.update_from_snapshot(&snapshot_with_execution("run-1", ExecutionPhase::Running));
        let (source_tx, updates) = watch::channel(Some(source.clone()));
        let feed = ConversationFeed::open(
            id,
            store.reader(),
            updates,
            meta,
            16,
            crate::timeline::tests::unavailable_resource(),
        )
        .await?;
        for _ in 0..2 {
            assert!(feed.next_event().await.is_some());
        }
        assert!(matches!(
            feed.next_event().await,
            Some(ConversationEvent::LiveStatus(LiveStatusSnapshot {
                phase: LiveStatusPhase::Working { .. },
                ..
            }))
        ));

        // Retiring the source moves the feed back to Idle without terminating the feed.
        source_tx.send(None)?;
        source.close();
        let idle = tokio::time::timeout(Duration::from_secs(2), feed.next_event()).await?;
        assert!(matches!(
            idle,
            Some(ConversationEvent::LiveStatus(LiveStatusSnapshot {
                phase: LiveStatusPhase::Idle,
                ..
            }))
        ));

        // Explicit feed close wakes and terminates waiting next_event() promptly with None.
        let waiting = tokio::spawn({
            let feed = feed.clone();
            async move { feed.next_event().await }
        });
        tokio::task::yield_now().await;
        tokio::time::timeout(Duration::from_secs(2), feed.close()).await?;
        assert!(
            tokio::time::timeout(Duration::from_secs(2), waiting)
                .await??
                .is_none()
        );
        store.close().await?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_committed_and_meta_settlement_never_drops_latest_activity() -> Result<()> {
        use crate::history::{HistoryEvent, HistoryEventKind, HistoryTimelineRole};

        let temp = tempfile::tempdir()?;
        let id = "meta-settlement-stress";
        let store = HistoryStore::open(
            &temp.path().join("history.sqlite"),
            id,
            HistoryLimits::default(),
        )
        .await?;
        let source = ThreadPresentationSource::open(
            store.clone(),
            any_agent::thread::current::RuntimeEpoch::new(),
        );
        let base_meta = SessionMetaLayer::empty(id).snapshot();
        let feed = crate::timeline::tests::open_test_feed(
            id,
            store.reader(),
            Some(source.clone()),
            base_meta.clone(),
            32,
        )
        .await?;
        for _ in 0..3 {
            assert!(feed.next_event().await.is_some());
        }

        for round in 1u64..=40 {
            let busy_rev = round * 2 - 1;
            let settled_rev = round * 2;
            let mut busy = base_meta.clone();
            busy.revision = busy_rev;
            busy.execution_present = true;
            let mut settled = base_meta.clone();
            settled.revision = settled_rev;
            settled.execution_present = false;

            let ev = HistoryEvent::new(
                format!("stress-b-{round}"),
                HistoryEventKind::TextCompleted,
                HistoryTimelineRole::Boundary,
                i64::try_from(round).unwrap_or(0),
            );
            let store_task = store.clone();
            let source_task = source.clone();
            let writer = tokio::spawn(async move {
                source_task.update_session_meta(busy);
                source_task.update_from_snapshot(&snapshot_with_execution(
                    &format!("exec-{round}"),
                    ExecutionPhase::Running,
                ));
                let _ = store_task.accept_batch(&[ev]).await?;
                store_task.flush().await?;
                source_task.update_from_snapshot(&any_agent::thread::ThreadSnapshot::default());
                source_task.update_session_meta(settled);
                Ok::<_, anyhow::Error>(())
            });

            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    match feed.next_event().await {
                        Some(ConversationEvent::SessionMeta(meta))
                            if meta.revision == settled_rev && !meta.execution_present =>
                        {
                            break Ok::<_, anyhow::Error>(());
                        }
                        Some(_) => {}
                        None => anyhow::bail!("feed closed unexpectedly at round {round}"),
                    }
                }
            })
            .await??;
            writer.await??;
        }

        feed.close().await;
        source.close();
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn simultaneous_committed_boundary_and_meta_publish_delivers_both_without_extra_wake()
    -> Result<()> {
        use crate::history::{HistoryEvent, HistoryEventKind, HistoryTimelineRole};

        let temp = tempfile::tempdir()?;
        let id = "simultaneous-boundary-meta";
        let store = HistoryStore::open(
            &temp.path().join("history.sqlite"),
            id,
            HistoryLimits::default(),
        )
        .await?;
        let source = ThreadPresentationSource::open(
            store.clone(),
            any_agent::thread::current::RuntimeEpoch::new(),
        );
        let mut meta = SessionMetaLayer::empty(id).snapshot();
        meta.revision = 1;
        meta.execution_present = true;
        source.update_session_meta(meta.clone());
        let feed = crate::timeline::tests::open_test_feed(
            id,
            store.reader(),
            Some(source.clone()),
            meta.clone(),
            32,
        )
        .await?;
        for _ in 0..3 {
            assert!(feed.next_event().await.is_some());
        }

        // Publish both a committed Boundary row AND a newer SessionMeta before polling next_event().
        let boundary = HistoryEvent::new(
            "b-simultaneous",
            HistoryEventKind::TextCompleted,
            HistoryTimelineRole::Boundary,
            10,
        );
        let _ = store.accept_batch(&[boundary]).await?;
        store.flush().await?;
        meta.revision = 2;
        meta.execution_present = false;
        source.update_session_meta(meta);

        // First pull yields the TimelinePatch; the immediately following pull MUST yield
        // the new SessionMeta within 1s with NO further backend publish.
        let first = tokio::time::timeout(Duration::from_secs(1), feed.next_event()).await?;
        assert!(
            matches!(
                first,
                Some(ConversationEvent::Timeline(TimelinePatch::Append { .. }))
            ),
            "expected Timeline Append first, got {first:?}"
        );
        let second = tokio::time::timeout(Duration::from_secs(1), feed.next_event()).await?;
        assert!(
            matches!(
                second,
                Some(ConversationEvent::SessionMeta(ref snapshot))
                    if snapshot.revision == 2 && !snapshot.execution_present
            ),
            "expected new SessionMeta immediately after Timeline Append, got {second:?}"
        );

        feed.close().await;
        source.close();
        store.close().await?;
        Ok(())
    }
}
