//! Product observation registration; callbacks execute outside the registry lock.
use super::*;
use crate::studio::session_runtime::native_delivery::WeakNativeDelivery;
use futures::future::BoxFuture;
use pl_studio_session::{
    generation_observation::NativeAssemblyObserver, session_state::NativePreparationHost,
};

#[cfg(test)]
type Observe = dyn Fn(String, AgentHost, Arc<crate::session::NativeResources>) + Send + Sync;
#[cfg(test)]
type BeforeClose = dyn Fn(
        String,
        AgentHost,
        ClosePurpose,
    ) -> futures::future::BoxFuture<'static, Result<(), ThreadAssemblyError>>
    + Send
    + Sync;
#[cfg(test)]
type Drain = dyn Fn(String, ClosePurpose) -> futures::future::BoxFuture<'static, Result<(), ThreadAssemblyError>>
    + Send
    + Sync;
#[cfg(test)]
type Synchronize = dyn Fn(String) -> futures::future::BoxFuture<'static, Result<(), ThreadAssemblyError>>
    + Send
    + Sync;
/// The current parent owner returns the actual admission result; saving is a separate obligation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ParentMessageDelivery {
    Accepted { message_id: String, sequence: u64 },
    Skipped(ParentMessageSkip),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ParentMessageSkip {
    Closing,
    TargetUnavailable,
    ClosedDuringAdmission,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ParentReportAcknowledgement {
    Absent,
    Proven,
}

/// Current terminal fact published by the existing observation owner. No storage callback.
#[cfg(test)]
pub(crate) type CurrentTurnLookup = dyn Fn(&str) -> Option<Arc<crate::Turn>> + Send + Sync;

/// Outcome of matching a delivery against the current owner's accepted identities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DeliveryDisposition {
    /// The identity is already accepted with an identical body: answer with this original receipt.
    Receipt(u64),
    /// The same identity is accepted with a provably different body.
    Conflict,
    /// The Thread never accepted this identity: a normal admission may proceed.
    New,
}
#[cfg(test)]
#[derive(Clone)]
pub(crate) struct ObservationCallbacks {
    observe: Arc<Observe>,
    drain: Arc<Drain>,
    current_turn: Option<Arc<CurrentTurnLookup>>,
    before_close: Arc<BeforeClose>,
    synchronize: Arc<Synchronize>,
}
#[cfg(test)]
impl std::fmt::Debug for ObservationCallbacks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ObservationCallbacks")
    }
}
#[cfg(test)]
impl ObservationCallbacks {
    pub(crate) fn from_callbacks(
        observe: impl Fn(String, AgentHost, Arc<crate::session::NativeResources>)
        + Send
        + Sync
        + 'static,
        drain: impl Fn(
            String,
            ClosePurpose,
        ) -> futures::future::BoxFuture<'static, Result<(), ThreadAssemblyError>>
        + Send
        + Sync
        + 'static,
        current_turn: Option<Arc<CurrentTurnLookup>>,
        before_close: impl Fn(
            String,
            AgentHost,
            ClosePurpose,
        )
            -> futures::future::BoxFuture<'static, Result<(), ThreadAssemblyError>>
        + Send
        + Sync
        + 'static,
        synchronize: impl Fn(
            String,
        )
            -> futures::future::BoxFuture<'static, Result<(), ThreadAssemblyError>>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            observe: Arc::new(observe),
            drain: Arc::new(drain),
            current_turn,
            before_close: Arc::new(before_close),
            synchronize: Arc::new(synchronize),
        }
    }
}
impl super::SessionAssignment {
    pub(crate) fn native_delivery(delivery: WeakNativeDelivery) -> Self {
        Self(super::AssignmentKind::Observation(Arc::new(delivery)))
    }

    #[cfg(test)]
    pub(crate) fn observation(
        observe: impl Fn(String, AgentHost, Arc<crate::session::NativeResources>)
        + Send
        + Sync
        + 'static,
        drain: impl Fn(
            String,
            ClosePurpose,
        ) -> futures::future::BoxFuture<'static, Result<(), ThreadAssemblyError>>
        + Send
        + Sync
        + 'static,
        current_turn: Option<Arc<CurrentTurnLookup>>,
        before_close: impl Fn(
            String,
            AgentHost,
            ClosePurpose,
        )
            -> futures::future::BoxFuture<'static, Result<(), ThreadAssemblyError>>
        + Send
        + Sync
        + 'static,
        synchronize: impl Fn(
            String,
        )
            -> futures::future::BoxFuture<'static, Result<(), ThreadAssemblyError>>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self(super::AssignmentKind::Observation(Arc::new(
            ObservationCallbacks::from_callbacks(
                observe,
                drain,
                current_turn,
                before_close,
                synchronize,
            ),
        )))
    }
}
impl SessionRuntime {
    #[cfg(test)]
    pub(crate) fn observe_assembly(
        &self,
        observe: impl Fn(String, AgentHost, Arc<crate::session::NativeResources>)
        + Send
        + Sync
        + 'static,
        drain: impl Fn(
            String,
            ClosePurpose,
        ) -> futures::future::BoxFuture<'static, Result<(), ThreadAssemblyError>>
        + Send
        + Sync
        + 'static,
        current_turn: Option<Arc<CurrentTurnLookup>>,
        before_close: impl Fn(
            String,
            AgentHost,
            ClosePurpose,
        )
            -> futures::future::BoxFuture<'static, Result<(), ThreadAssemblyError>>
        + Send
        + Sync
        + 'static,
        synchronize: impl Fn(
            String,
        )
            -> futures::future::BoxFuture<'static, Result<(), ThreadAssemblyError>>
        + Send
        + Sync
        + 'static,
    ) -> Result<(), ThreadAssemblyError> {
        self.0
            .install_observer_for_test(Arc::new(ObservationCallbacks::from_callbacks(
                observe,
                drain,
                current_turn,
                before_close,
                synchronize,
            )))
    }

    pub(crate) fn publish_observation(&self, id: &str, thread: &AgentHost) {
        self.0.publish_observation(id, thread);
    }

    pub(crate) async fn drain_observation(&self, id: &str) -> Result<(), ThreadAssemblyError> {
        self.drain_observation_for_purpose(id, ClosePurpose::Preserve)
            .await
    }

    pub(crate) async fn drain_observation_for_purpose(
        &self,
        id: &str,
        purpose: ClosePurpose,
    ) -> Result<(), ThreadAssemblyError> {
        self.0.drain_observation(id, purpose).await
    }

    /// Fixed product/history handoff ACK without stopping an active parent's observation or
    /// entering its core command mailbox (the caller may itself be that parent's close tool).
    pub(crate) async fn synchronize_observation(
        &self,
        id: &str,
    ) -> Result<(), ThreadAssemblyError> {
        self.0.synchronize_observation(id).await
    }

    /// Settle explicit recipient markers and source terminal obligations for this child and wait
    /// for the retained terminal operation. Ordinary History rows are never inferred as deliveries.
    pub(crate) fn prepare_close(
        &self,
        id: &str,
        thread: &AgentHost,
    ) -> futures::future::BoxFuture<'static, Result<(), ThreadAssemblyError>> {
        let purpose = if self.review_dispatcher().is_deleting(id) {
            ClosePurpose::Delete
        } else {
            ClosePurpose::Preserve
        };
        self.prepare_close_for_purpose(id, thread, purpose)
    }

    pub(crate) fn prepare_close_for_purpose(
        &self,
        id: &str,
        thread: &AgentHost,
        purpose: ClosePurpose,
    ) -> futures::future::BoxFuture<'static, Result<(), ThreadAssemblyError>> {
        let purpose = self.operation_close_purpose(id, purpose);
        let resources = self.native_resources(thread);
        let lifetime = resources.as_ref().ok().and_then(|scope| {
            scope.tool_binding.with_binding(
                |binding: Option<&crate::studio::thread_factory::tool_bindings::ToolBinding>| {
                    binding.map(|binding| binding.lifetime.clone())
                },
            )
        });
        if let Some(lifetime) = &lifetime {
            lifetime.cancel();
        }
        if purpose == ClosePurpose::Delete {
            thread.prepare_close_for_deletion();
        } else {
            // History preparation can fail and be retried on the still-open actor. Seal
            // physical admission immediately, but let Core join it during its own close.
            thread.begin_owned_resource_shutdown();
        }
        let observed = self.0.seal_observation(id, thread, purpose);
        let thread = thread.clone();
        Box::pin(async move {
            let scope = resources?;
            let _guard = match &lifetime {
                Some(lifetime) => Some(lifetime.gate.lock().await),
                None => None,
            };
            scope
                .candidates
                .retry(Some(&thread))
                .await
                .map_err(|source| ThreadAssemblyError::Resource {
                    operation: "close Native tool candidates",
                    source: source.into_boxed_dyn_error(),
                })?;
            if let Some(observed) = observed {
                observed.await?;
            }
            Ok(())
        })
    }

    /// Match only identities the current owner still retains. Absence is not a historical claim.
    pub(crate) fn adjudicate_message(
        &self,
        thread_id: &str,
        message: &any_agent::thread::inbox::ThreadMessage,
    ) -> DeliveryDisposition {
        let Some(thread) = self.observed_thread(thread_id) else {
            return DeliveryDisposition::New;
        };
        let snapshot = thread.snapshot();
        let known = snapshot
            .inbox
            .iter()
            .find(|record| record.message.id == message.id)
            .map(|record| (record.sequence, record.message.digest()))
            .or_else(|| {
                snapshot
                    .consumed_message_identities
                    .iter()
                    .find(|record| record.id == message.id)
                    .map(|record| (record.sequence, record.digest.clone()))
            });
        match known {
            Some((sequence, digest)) if digest == message.digest() => {
                DeliveryDisposition::Receipt(sequence)
            }
            Some(_) => DeliveryDisposition::Conflict,
            None => DeliveryDisposition::New,
        }
    }

    pub(crate) fn current_terminal_turn(&self, id: &str) -> Option<Arc<crate::Turn>> {
        self.0.current_terminal_turn(id)
    }
}

impl NativeAssemblyObserver for WeakNativeDelivery {
    fn attach(&self, id: String, thread: AgentHost, scope: Arc<dyn NativePreparationHost>) {
        self.attach(id, thread, crate::session::native_preparation_scope(&scope));
    }

    fn drain<'a>(
        &'a self,
        id: &'a str,
        purpose: ClosePurpose,
    ) -> BoxFuture<'a, Result<(), ThreadAssemblyError>> {
        Box::pin(self.drain(id, purpose))
    }

    fn synchronize<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<(), ThreadAssemblyError>> {
        Box::pin(self.synchronize(id))
    }

    fn begin_close(
        &self,
        id: &str,
        _thread: &AgentHost,
        purpose: ClosePurpose,
    ) -> Option<BoxFuture<'static, Result<(), ThreadAssemblyError>>> {
        self.seal(id, purpose);
        None
    }

    fn current_turn(&self, id: &str) -> Option<Arc<crate::Turn>> {
        self.current_turn(id)
    }
}

#[cfg(test)]
impl NativeAssemblyObserver for ObservationCallbacks {
    fn attach(&self, id: String, thread: AgentHost, scope: Arc<dyn NativePreparationHost>) {
        (self.observe)(id, thread, crate::session::native_preparation_scope(&scope));
    }

    fn drain<'a>(
        &'a self,
        id: &'a str,
        purpose: ClosePurpose,
    ) -> BoxFuture<'a, Result<(), ThreadAssemblyError>> {
        (self.drain)(id.to_owned(), purpose)
    }

    fn synchronize<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<(), ThreadAssemblyError>> {
        (self.synchronize)(id.to_owned())
    }

    fn begin_close(
        &self,
        id: &str,
        thread: &AgentHost,
        purpose: ClosePurpose,
    ) -> Option<BoxFuture<'static, Result<(), ThreadAssemblyError>>> {
        Some((self.before_close)(id.to_owned(), thread.clone(), purpose))
    }

    fn current_turn(&self, id: &str) -> Option<Arc<crate::Turn>> {
        self.current_turn.as_ref()?(id)
    }
}
