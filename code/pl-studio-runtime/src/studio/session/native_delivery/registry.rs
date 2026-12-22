//! Observation registration and incarnation lifecycle.

use super::directory;
use crate::studio::{StudioDirectoryState, StudioStore};
use any_agent::thread::AgentHost;
use anyhow::{Context, Result, bail};
use pl_studio_session::native_delivery::{NativeObservation, ObservationSlot};
use pl_studio_session::timeline::ThreadPresentationSource;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

#[cfg(test)]
struct SourceSelectionPause {
    selected: tokio_util::sync::CancellationToken,
    resume: tokio_util::sync::CancellationToken,
}

pub(crate) struct Observation {
    owner: std::sync::Weak<crate::session::NativeResources>,
    delivery: NativeObservation,
}
impl std::ops::Deref for Observation {
    type Target = NativeObservation;

    fn deref(&self) -> &NativeObservation {
        &self.delivery
    }
}

#[derive(Clone)]
pub(in crate::studio) struct ObservationServices {
    pub(in crate::studio) config: crate::config::ConfigRuntime,
    pub(in crate::studio) recovery: crate::studio::StudioRecoveryRegistry,
    /// 唯一统计服务：线程实时用量只从它的 Agent 快照映射，GUI 侧不再有第二个 reducer。
    pub(in crate::studio) statistics: crate::studio::runtime::StatisticsService,
    pub(in crate::studio) store: StudioStore,
    pub(in crate::studio) events: StudioDirectoryState,
    pub(in crate::studio) sessions: crate::session::WeakSessionTable,
    pub(in crate::studio) writer: pl_studio_storage::write_behind::ThreadWriteBehindWriter,
    pub(in crate::studio) run_export:
        Option<std::sync::Arc<dyn pl_studio_protocol::run_capture::RunCapture>>,
}
impl ObservationServices {
    pub(super) fn session_of(&self, id: &str) -> Option<crate::session::SessionRuntime> {
        super::ports::session_of(&self.events, &self.sessions, id)
    }

    pub(super) fn require_session(&self, id: &str) -> Result<crate::session::SessionRuntime> {
        self.session_of(id)
            .context("Thread has no resident session")
    }
}
struct Shared {
    delivery_closed: tokio_util::sync::CancellationToken,
    projector: ObservationServices,
    observations: Mutex<BTreeMap<String, Vec<std::sync::Weak<Observation>>>>,
    #[cfg(test)]
    source_selection_pause: Mutex<Option<SourceSelectionPause>>,
    /// Stable passive slots survive absent → live → absent transitions.
    live: Mutex<BTreeMap<String, Arc<ObservationSlot>>>,
}
#[derive(Clone)]
pub(in crate::studio) struct ThreadObservations(Arc<Shared>);

/// A generation leases the app's delivery services without keeping the Runtime alive.
#[derive(Clone)]
pub(crate) struct WeakNativeDelivery(std::sync::Weak<Shared>);

impl std::fmt::Debug for WeakNativeDelivery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WeakNativeDelivery")
    }
}

impl WeakNativeDelivery {
    fn require(&self) -> Result<ThreadObservations, crate::session::ThreadAssemblyError> {
        self.0
            .upgrade()
            .map(ThreadObservations)
            .ok_or(crate::session::ThreadAssemblyError::Closed)
    }

    pub(crate) fn attach(
        &self,
        id: String,
        thread: AgentHost,
        resources: Arc<crate::session::NativeResources>,
    ) {
        if let Some(owner) = self.0.upgrade() {
            ThreadObservations(owner).observe(id, thread, resources);
        }
    }

    pub(crate) fn seal(&self, id: &str, purpose: crate::session::ClosePurpose) {
        if let Some(owner) = self.0.upgrade().map(ThreadObservations) {
            owner.close_delivery(id);
            if purpose == crate::session::ClosePurpose::Delete {
                owner.cancel_for_deletion(id);
            }
        }
    }

    pub(crate) async fn drain(
        &self,
        id: &str,
        purpose: crate::session::ClosePurpose,
    ) -> Result<(), crate::session::ThreadAssemblyError> {
        use crate::session::{ClosePurpose, ThreadAssemblyError};
        let owner = self.require()?;
        if purpose == ClosePurpose::Preserve {
            owner
                .synchronize(Some(id))
                .await
                .map_err(|source| ThreadAssemblyError::Resource {
                    operation: "drain Thread product observation",
                    source: source.into_boxed_dyn_error(),
                })?;
        }
        owner
            .drain_for_purpose(id, purpose)
            .await
            .map_err(|source| ThreadAssemblyError::Resource {
                operation: "join Thread storage and observation workers",
                source: source.into_boxed_dyn_error(),
            })
    }

    pub(crate) async fn synchronize(
        &self,
        id: &str,
    ) -> Result<(), crate::session::ThreadAssemblyError> {
        self.require()?
            .synchronize(Some(id))
            .await
            .map_err(|source| crate::session::ThreadAssemblyError::Resource {
                operation: "acknowledge parent report handoff",
                source: source.into_boxed_dyn_error(),
            })
    }

    pub(crate) fn current_turn(&self, id: &str) -> Option<Arc<crate::Turn>> {
        ThreadObservations(self.0.upgrade()?)
            .observation_slot(id)
            .last_turn()
    }
}

/// Read-side handle for the existing display feed. Observers do not keep the
/// execution services alive and cannot request history or terminal reconciliation.
#[derive(Clone)]
pub(in crate::studio) struct ConversationSource(std::sync::Weak<Shared>);

impl ConversationSource {
    fn owner(&self) -> Result<ThreadObservations> {
        self.0
            .upgrade()
            .map(ThreadObservations)
            .context("Thread observation delivery closed")
    }

    pub(in crate::studio) fn observation_slot(&self, id: &str) -> Result<Arc<ObservationSlot>> {
        Ok(self.owner()?.observation_slot(id))
    }

    /// Borrows the registered projection's source without activating execution or waiting for disk.
    pub(in crate::studio) async fn ready_source(
        &self,
        id: &str,
        source: &mut watch::Receiver<Option<ThreadPresentationSource>>,
    ) -> Result<Option<ThreadPresentationSource>> {
        let owner = self.owner()?;
        let mut display_requested = None;
        loop {
            anyhow::ensure!(
                !owner.0.delivery_closed.is_cancelled(),
                "Thread observation delivery closed"
            );
            let observation = owner.observations(Some(id)).pop().map(|(_, owner)| owner);
            #[cfg(test)]
            {
                let pause = owner
                    .0
                    .source_selection_pause
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                if let Some(pause) = pause {
                    pause.selected.cancel();
                    pause.resume.cancelled().await;
                }
            }
            let current = source.borrow_and_update().clone();
            // A reader's old Arc does not prevent close and a new incarnation. Do not apply the
            // old owner's finished/error state to a source published while sampling the bus.
            let same_observation = {
                let all = owner
                    .0
                    .observations
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let registered = all
                    .get(id)
                    .and_then(|entries| entries.iter().rev().find_map(std::sync::Weak::upgrade));
                match (observation.as_ref(), registered.as_ref()) {
                    (Some(selected), Some(registered)) => Arc::ptr_eq(selected, registered),
                    (None, None) => true,
                    _ => false,
                }
            };
            if !same_observation {
                continue;
            }
            anyhow::ensure!(
                observation.as_ref().is_none_or(|owner| !owner.is_deleted()),
                "Thread observation deleted"
            );
            if let Some(current) = current
                && observation
                    .as_ref()
                    .is_none_or(|owner| owner.thread().runtime_epoch() == current.runtime_epoch())
            {
                return Ok(Some(current));
            }
            let Some(observation) = observation else {
                return Ok(None);
            };
            let mut progress = observation.progress();
            let current = progress.borrow_and_update().clone();
            if let Some(error) = current.error {
                bail!("Thread {id} product observation failed: {error:#}");
            }
            if current.finished {
                return Ok(None);
            }
            let epoch = observation.thread().runtime_epoch();
            if display_requested
                .as_ref()
                .is_none_or(|(requested, _)| *requested != epoch)
            {
                display_requested = Some((epoch, observation.request_display()));
            }
            let (_, request) = display_requested
                .as_mut()
                .expect("display attempt registered");
            if let Some((through, error)) = request.failure.borrow_and_update().as_ref()
                && *through >= request.attempt
            {
                bail!("Thread {id} display baseline failed: {error:#}");
            }
            tokio::select! {
                biased;
                () = owner.0.delivery_closed.cancelled() => bail!("Thread observation delivery closed"),
                () = observation.deleted() => bail!("Thread observation deleted"),
                changed = source.changed() => changed.context("Thread observation source closed")?,
                changed = request.failure.changed() => changed.context("Thread display attempts closed")?,
                changed = progress.changed() => changed.context("Thread observation progress closed")?,
                joined = observation.join() => joined?,
            }
        }
    }
}

impl ThreadObservations {
    #[cfg(test)]
    pub(in crate::studio) fn observations_for_test(
        &self,
        id: Option<&str>,
    ) -> Vec<(String, Arc<Observation>)> {
        self.observations(id)
    }

    #[cfg(test)]
    pub(in crate::studio) fn pause_source_selection_for_test(
        &self,
        selected: tokio_util::sync::CancellationToken,
        resume: tokio_util::sync::CancellationToken,
    ) {
        *self
            .0
            .source_selection_pause
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(SourceSelectionPause { selected, resume });
    }

    fn observations(&self, id: Option<&str>) -> Vec<(String, Arc<Observation>)> {
        self.0
            .observations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(key, _)| id.is_none_or(|id| key.as_str() == id))
            .flat_map(|(id, entries)| {
                entries
                    .iter()
                    .filter_map(std::sync::Weak::upgrade)
                    .map(|entry| (id.clone(), entry))
            })
            .collect()
    }

    pub(in crate::studio) fn new(projector: ObservationServices) -> Self {
        Self(Arc::new(Shared {
            delivery_closed: Default::default(),
            projector,
            observations: Mutex::new(BTreeMap::new()),
            #[cfg(test)]
            source_selection_pause: Mutex::default(),
            live: Mutex::new(BTreeMap::new()),
        }))
    }

    /// The live `ThreadPresentationSource` of one observed Thread, if its projection owner was installed.
    pub(in crate::studio) fn presentation_source(
        &self,
        id: &str,
    ) -> Option<ThreadPresentationSource> {
        self.0
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .and_then(|slot| slot.presentation_source())
    }

    pub(in crate::studio) fn conversation_source(&self) -> ConversationSource {
        ConversationSource(Arc::downgrade(&self.0))
    }

    /// End outward delivery before joining producers; their original save
    /// responsibility continues independently of an idle external receiver.
    pub(in crate::studio) fn close_deliveries(&self) {
        self.0.delivery_closed.cancel();
    }

    fn close_delivery(&self, id: &str) {
        if let Some(source) = self.presentation_source(id) {
            self.observation_slot(id).retire_source(&source);
        }
    }

    /// Register the passive source before asynchronous reads without activating execution.
    pub(in crate::studio) fn observation_slot(&self, id: &str) -> Arc<ObservationSlot> {
        self.0
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(id.to_owned())
            .or_default()
            .clone()
    }

    pub(in crate::studio) fn install(&self) -> Result<()> {
        self.0
            .projector
            .sessions
            .upgrade()
            .context("Session table closed")?
            .push_assignment(self.session_assignment())?;
        Ok(())
    }

    fn session_assignment(&self) -> crate::session::SessionAssignment {
        crate::session::SessionAssignment::native_delivery(WeakNativeDelivery(Arc::downgrade(
            &self.0,
        )))
    }

    fn cancel_for_deletion(&self, id: &str) {
        for (_, observation) in self.observations(Some(id)) {
            observation.request_deletion();
        }
    }

    async fn drain_for_purpose(
        &self,
        id: &str,
        purpose: crate::session::ClosePurpose,
    ) -> Result<()> {
        let observations = self
            .observations(Some(id))
            .into_iter()
            .map(|(_, observation)| observation)
            .collect::<Vec<_>>();
        let slot = self.observation_slot(id);
        for observation in &observations {
            observation.drain(purpose).await?;
        }
        for observation in &observations {
            if let Some(owner) = observation.owner.upgrade() {
                owner
                    .observations
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .retain(|current| !Arc::ptr_eq(current, observation));
            }
        }
        {
            let mut all = self
                .0
                .observations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(entries) = all.get_mut(id) {
                entries.retain(|entry| {
                    entry.upgrade().is_some_and(|entry| {
                        !observations.iter().any(|old| Arc::ptr_eq(&entry, old))
                    })
                });
                if entries.is_empty() {
                    all.remove(id);
                }
            }
        }
        if let Some(source) = slot.presentation_source() {
            slot.retire_source(&source);
            source.close();
        }
        for observation in &observations {
            observation.close_presentation();
        }
        Ok(())
    }

    /// Closes every live `ConversationFeed` registered for `id` and prunes its `ObservationSlot`
    /// entry so permanent deletion never leaks per-thread slots.
    pub(in crate::studio) async fn close_and_prune_readers(&self, id: &str) -> Result<()> {
        let slot = {
            let mut live = self
                .0
                .live
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            live.remove(id)
        };
        if let Some(slot) = slot {
            slot.close_readers().await?;
        }
        Ok(())
    }

    fn observe(
        &self,
        id: String,
        thread: AgentHost,
        resources: Arc<crate::session::NativeResources>,
    ) {
        let observed = thread.snapshot_shared();
        let projector = &self.0.projector;
        let channel = projector
            .store
            .product()
            .thread_persistence()
            .history_channel(&id);
        let delivery = projector.delivery_for(&id);
        let slot = self.observation_slot(&id);
        // Readers cannot observe a published source before its lifecycle is available to wait on.
        let mut all = self
            .0
            .observations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let observation = Arc::new(Observation {
            owner: Arc::downgrade(&resources),
            delivery: NativeObservation::start(
                delivery,
                id.clone(),
                thread,
                &observed,
                channel,
                slot,
            ),
        });
        resources
            .observations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(observation.clone());
        let previous = all.entry(id).or_default();
        previous.retain(|entry| entry.strong_count() > 0);
        previous.push(Arc::downgrade(&observation));
    }

    pub(in crate::studio) async fn synchronize(&self, id: Option<&str>) -> Result<()> {
        self.0.projector.writer.retry_now();
        let observations = self.observations(id);
        for (id, observation) in observations {
            observation.synchronize(&id).await?;
        }
        // The observation worker no longer waits on disk for each projected batch, so the explicit
        // sync barrier carries the durability: every product write admitted up to the watermark this
        // barrier just waited for is drained before the caller observes a settled terminal state.
        // The target is fixed at call time, so this never waits for unrelated later writes.
        let target = self.0.projector.writer.admitted_ticket();
        self.0.projector.writer.flush_through(target).await?;
        Ok(())
    }

    /// Explicit parent continuation repairs only Current-backed pending Native deliveries even for
    /// unloaded children. It may prepare storage, but opens no child model, tool or workspace.
    pub(in crate::studio) async fn reconcile_children(&self, parent: &str) -> Result<()> {
        let services = &self.0.projector;
        let parent_record = services
            .store
            .read_thread(parent)
            .await?
            .context("missing parent Thread record")?;
        // Session recovery retains its own saved-delivery state. Keep that owner's
        // future out of the directory coordinator, while awaiting it in this task.
        Box::pin(
            services
                .require_session(parent)?
                .recover_saved_review_deliveries(&crate::Thread::from(parent_record)),
        )
        .await?;
        for member in services.store.read_directory_tree(parent).await? {
            if !member.is_native() || member.parent_thread_id.as_deref() != Some(parent) {
                continue;
            }
            let child =
                crate::studio::records::thread_projection(&member.session, &member.agent, |id| {
                    services
                        .store
                        .product()
                        .catalog()
                        .get_agent(id)
                        .map(|agent| agent.thread_id)
                })?;
            if services
                .session_of(&child.id)
                .and_then(|session| session.thread(&child.id))
                .is_some()
            {
                self.synchronize(Some(&child.id)).await?;
                Box::pin(
                    services
                        .require_session(&child.id)?
                        .recover_saved_review_deliveries(&child),
                )
                .await?;
                continue;
            }
            // Parent recovery explicitly prepares its cold children's storage before projecting
            // their facts. It never activates a child, rebuilds its workspace or asks a model.
            // A complete Current can retain large domain state. Keep its
            // recovery result on the heap across directory/delivery awaits.
            let Some(current) = Box::pin(async {
                crate::studio::thread_factory::recovery::load_current_for_recovery(
                    &services.store,
                    &child,
                )
                .await
                .map(|current| current.map(Box::new))
            })
            .await?
            else {
                continue;
            };
            // A cold child's interruption is a fact the list must publish: a restart otherwise loses
            // "stopped, waiting for the main agent" for every member that is not loaded again. This
            // reads only the complete saved Current — no activation, no workspace, no model request.
            directory::publish_cold_scheduling_state(
                services,
                &child,
                &member.agent,
                &current.state.to_paused_snapshot(),
            )
            .await?;
            Box::pin(
                services
                    .require_session(&child.id)?
                    .recover_saved_review_deliveries(&child),
            )
            .await?;
        }
        Ok(())
    }

    pub(in crate::studio) async fn finish(&self) -> Result<()> {
        // 执行实例更换保留内容资格；整个运行时结束则封闭旧资格并等待在途读取。
        self.close_deliveries();
        let slots = self
            .0
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for slot in slots {
            slot.close_readers().await?;
        }
        self.synchronize(None).await?;
        let observations = self
            .observations(None)
            .into_iter()
            .map(|(_, observation)| observation);
        for observation in observations {
            observation.finish().await?;
        }
        Ok(())
    }
}
