//! Owner-backed product observations. Opening registers immediately; `next` reads on demand.

use std::future::Future;
use std::pin::Pin;

use pl_observation::{ObservationGate, PullSignal, PullStep, SignalClosed};
use pl_studio_statistics::StudioModelPerformanceSnapshot;
use tokio_util::sync::CancellationToken;

use super::StudioRuntime;
use super::persistence_projection::{queue_shape, read_persistence_state};
use crate::{
    AcpAuthSnapshot, AcpInstallSnapshot, AcpLocalDetectionSnapshot, BotsStateSnapshot,
    PersistenceStateSnapshot, StudioAgentDirectoryState, StudioChildInteractionsState, StudioError,
    StudioErrorCode, StudioLspStateSnapshot, StudioPersistenceQueueStateSnapshot,
    StudioProjectDirectoryState, StudioResult, StudioSessionAgentsState,
    StudioThreadLspStateSnapshot, ThreadMcpStateSnapshot, mode::ThreadModeCatalogSnapshot,
    studio_error_from_anyhow,
};

/// A canonical resource revision in this lifetime of the Studio owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservationStamp {
    pub owner_epoch: String,
    pub revision: u64,
}

/// A complete latest-value frame. Revisions need not be consecutive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LatestObservationFrame<T> {
    pub stamp: ObservationStamp,
    pub value: T,
}

pub type LspObservation = LatestObservation<StudioLspStateSnapshot>;
pub type ThreadLspObservation = LatestObservation<StudioThreadLspStateSnapshot>;
pub type ThreadMcpObservation = LatestObservation<ThreadMcpStateSnapshot>;
pub type ThreadModeCatalogObservation = LatestObservation<ThreadModeCatalogSnapshot>;
pub type PersistenceObservation = LatestObservation<PersistenceStateSnapshot>;
pub type PersistenceQueueObservation = LatestObservation<StudioPersistenceQueueStateSnapshot>;
pub type AgentDirectoryObservation = LatestObservation<StudioAgentDirectoryState>;
pub type SessionAgentsObservation = LatestObservation<StudioSessionAgentsState>;
pub type ChildInteractionsObservation = LatestObservation<StudioChildInteractionsState>;
pub type ProjectDirectoryObservation = LatestObservation<StudioProjectDirectoryState>;
pub type AcpAuthObservation = LatestObservation<AcpAuthSnapshot>;
pub type AcpInstallObservation = LatestObservation<AcpInstallSnapshot>;
pub type AcpLocalDetectionObservation = LatestObservation<AcpLocalDetectionSnapshot>;
pub type ModelPerformanceObservation = LatestObservation<StudioModelPerformanceSnapshot>;
pub type BotsObservation = LatestObservation<BotsStateSnapshot>;

type ReadResult<T> = StudioResult<Option<T>>;
type ReadFuture<T> = Pin<Box<dyn Future<Output = ReadResult<T>> + Send>>;
type Read<T> = dyn Fn(Option<u64>) -> ReadFuture<T> + Send + Sync;

trait ErasedSignal: Send {
    fn wait(&mut self) -> Pin<Box<dyn Future<Output = Result<(), SignalClosed>> + Send + '_>>;
    fn mark_current(&mut self);
}

impl<S: PullSignal> ErasedSignal for S {
    fn wait(&mut self) -> Pin<Box<dyn Future<Output = Result<(), SignalClosed>> + Send + '_>> {
        Box::pin(self.changed())
    }

    fn mark_current(&mut self) {
        PullSignal::mark_current(self);
    }
}

struct Signal(Box<dyn ErasedSignal>);

impl PullSignal for Signal {
    async fn changed(&mut self) -> Result<(), SignalClosed> {
        self.0.wait().await
    }

    fn mark_current(&mut self) {
        self.0.mark_current();
    }
}

/// Wake on either owner watch, without a forwarding task.
pub(super) struct EitherSignal<A, B>(pub A, pub B);

impl<A: PullSignal, B: PullSignal> PullSignal for EitherSignal<A, B> {
    async fn changed(&mut self) -> Result<(), SignalClosed> {
        tokio::select! {
            result = self.0.changed() => result,
            result = self.1.changed() => result,
        }
    }

    fn mark_current(&mut self) {
        self.0.mark_current();
        self.1.mark_current();
    }
}

pub(super) fn busy() -> StudioError {
    StudioError::new(
        StudioErrorCode::Busy,
        "An observation read is already in flight",
        true,
    )
}

pub(super) fn validate_scope(key: &str, field: &str) -> StudioResult<()> {
    if key.trim().is_empty() {
        return Err(StudioError::invalid_argument(format!(
            "{field} is required"
        )));
    }
    Ok(())
}

/// A demand-scoped, single-in-flight subscription to authoritative latest values.
///
/// The initial read returns the baseline; later reads coalesce owner invalidations.
/// `Ok(None)` means closed, not that the resource has no value. Closing joins
/// any admitted read and unregisters this reader, without stopping the owner.
pub struct LatestObservation<T> {
    gate: ObservationGate<Signal, LatestCut>,
    read: Box<Read<T>>,
    stamp: Box<dyn Fn(&T) -> u64 + Send + Sync>,
    owner_epoch: String,
    material: Option<Box<MaterialKey<T>>>,
}

type MaterialKey<T> = dyn Fn(&T) -> Material + Send + Sync;

#[derive(PartialEq)]
enum Material {
    Health(crate::PersistenceState, bool, bool),
    Queue([u8; 32]),
}

#[derive(Default)]
struct LatestCut {
    revision: Option<u64>,
    material: Option<Material>,
}

impl<T: Send + 'static> LatestObservation<T> {
    pub async fn next(&self) -> StudioResult<Option<LatestObservationFrame<T>>> {
        self.gate
            .next_async(
                busy(),
                |last| (self.read)(last.revision),
                |last, value| {
                    let Some(value) = value else {
                        return PullStep::WaitAgain;
                    };
                    let revision = (self.stamp)(&value);
                    if last.revision == Some(revision) {
                        return PullStep::WaitAgain;
                    }
                    last.revision = Some(revision);
                    if let Some(key) = &self.material {
                        let material = key(&value);
                        if last.material.as_ref() == Some(&material) {
                            return PullStep::WaitAgain;
                        }
                        last.material = Some(material);
                    }
                    PullStep::Deliver(LatestObservationFrame {
                        stamp: ObservationStamp {
                            owner_epoch: self.owner_epoch.clone(),
                            revision,
                        },
                        value,
                    })
                },
            )
            .await
    }

    pub fn request_close(&self) {
        self.gate.request_close();
    }

    pub async fn close(&self) -> StudioResult<()> {
        self.gate.close().await;
        Ok(())
    }
}

impl StudioRuntime {
    fn observe_latest<T, S, F>(
        &self,
        signal: S,
        cancellation: CancellationToken,
        read: impl Fn(Option<u64>) -> F + Send + Sync + 'static,
        stamp: impl Fn(&T) -> u64 + Send + Sync + 'static,
    ) -> LatestObservation<T>
    where
        S: PullSignal + 'static,
        F: Future<Output = ReadResult<T>> + Send + 'static,
    {
        LatestObservation {
            gate: ObservationGate::open(
                Signal(Box::new(signal)),
                LatestCut::default(),
                cancellation.child_token(),
            )
            .with_runtime_cancellation(self.observations.readers_cancellation()),
            read: Box::new(move |last| Box::pin(read(last))),
            stamp: Box::new(stamp),
            material: None,
            owner_epoch: self.owner_epoch.clone(),
        }
    }

    pub fn open_lsp_observation(&self, cancellation: CancellationToken) -> LspObservation {
        let owner = self.external_runtimes.lsp_state.clone();
        self.observe_latest(
            owner.subscribe_state(),
            cancellation,
            move |_| {
                let owner = owner.clone();
                async move { Ok(Some(owner.read().await)) }
            },
            |value| value.state.revision(),
        )
    }

    pub async fn open_thread_lsp_observation(
        &self,
        thread_id: String,
        cancellation: CancellationToken,
    ) -> StudioResult<ThreadLspObservation> {
        validate_scope(&thread_id, "thread_id")?;
        let owner = self.external_runtimes.lsp_state.clone();
        let signal = owner.subscribe_thread(thread_id.clone());
        // Same identity check as read_thread_lsp_state, without a second lookup per update.
        self.read_protocol_thread(&thread_id)
            .await
            .map_err(studio_error_from_anyhow)?;
        Ok(self.observe_latest(
            signal,
            cancellation,
            move |_| std::future::ready(Ok(Some(owner.read_thread(&thread_id)))),
            |value| value.revision,
        ))
    }

    pub fn open_thread_mcp_observation(
        &self,
        thread_id: String,
        cancellation: CancellationToken,
    ) -> StudioResult<ThreadMcpObservation> {
        validate_scope(&thread_id, "thread_id")?;
        let owner = self.thread_factory.clone();
        let signal = owner.subscribe_thread_mcp(thread_id.clone());
        Ok(self.observe_latest(
            signal,
            cancellation,
            move |_| {
                let (owner, thread_id) = (owner.clone(), thread_id.clone());
                async move {
                    owner
                        .read_thread_mcp(&thread_id)
                        .await
                        .map(Some)
                        .map_err(studio_error_from_anyhow)
                }
            },
            |value| value.generation,
        ))
    }

    pub fn open_thread_mode_catalog_observation(
        &self,
        cancellation: CancellationToken,
    ) -> ThreadModeCatalogObservation {
        let owner = self.config_runtime.clone();
        self.observe_latest(
            owner.subscribe_thread_modes(),
            cancellation,
            move |_| std::future::ready(Ok(Some(owner.read_thread_mode_catalog()))),
            |value| value.revision,
        )
    }

    pub fn open_persistence_observation(
        &self,
        cancellation: CancellationToken,
    ) -> PersistenceObservation {
        let writer = self
            .agent_facility
            .directory_state
            .persistence_writer()
            .clone();
        let coordinator = self.store.thread_persistence().clone();
        let signal = EitherSignal(writer.subscribe_state(), coordinator.subscribe());
        self.observe_latest(
            signal,
            cancellation,
            move |_| std::future::ready(Ok(Some(read_persistence_state(&writer, &coordinator)))),
            |value| value.revision,
        )
        .deduplicate(|value| {
            Material::Health(
                value.state.clone(),
                value.pressure_paused,
                value.history_fault,
            )
        })
    }

    pub fn open_persistence_queue_observation(
        &self,
        cancellation: CancellationToken,
    ) -> PersistenceQueueObservation {
        let calls = self.store.calls().clone();
        let coordinator = self.store.thread_persistence().clone();
        let signal = EitherSignal(calls.subscribe_queue(), coordinator.subscribe());
        self.observe_latest(
            signal,
            cancellation,
            move |last| std::future::ready(Ok(coordinator.queue_state_if_changed(&calls, last))),
            |value| value.revision,
        )
        .deduplicate(|value| Material::Queue(queue_shape(value)))
    }

    pub fn open_agent_directory_observation(
        &self,
        cancellation: CancellationToken,
    ) -> AgentDirectoryObservation {
        let owner = self.agent_facility.directory_state.clone();
        self.observe_latest(
            owner.subscribe_agent_directory(),
            cancellation,
            move |last| std::future::ready(Ok(owner.read_agent_directory_if_changed(last))),
            |value| value.state.revision(),
        )
    }

    pub fn open_session_agents_observation(
        &self,
        session_id: String,
        cancellation: CancellationToken,
    ) -> StudioResult<SessionAgentsObservation> {
        validate_scope(&session_id, "session_id")?;
        let owner = self.agent_facility.directory_state.clone();
        let signal = owner.subscribe_session_agents(session_id.clone());
        Ok(self.observe_latest(
            signal,
            cancellation,
            move |last| std::future::ready(Ok(owner.read_session_agents(&session_id, last))),
            |value| value.directory.state.revision(),
        ))
    }

    pub async fn open_child_interactions_observation(
        &self,
        host_thread_id: String,
        cancellation: CancellationToken,
    ) -> StudioResult<ChildInteractionsObservation> {
        validate_scope(&host_thread_id, "host_thread_id")?;
        let owner = self.agent_facility.directory_state.clone();
        let signal = owner.subscribe_child_interactions(host_thread_id.clone());
        self.ensure_root_host(&host_thread_id)
            .await
            .map_err(studio_error_from_anyhow)?;
        Ok(self.observe_latest(
            signal,
            cancellation,
            move |_| {
                std::future::ready(Ok(Some(
                    owner.read_child_interactions_state(&host_thread_id),
                )))
            },
            |value| value.state.revision(),
        ))
    }

    pub fn open_project_directory_observation(
        &self,
        cancellation: CancellationToken,
    ) -> ProjectDirectoryObservation {
        let owner = self.agent_facility.directory_state.clone();
        self.observe_latest(
            owner.subscribe_project_directory(),
            cancellation,
            move |_| {
                let owner = owner.clone();
                async move {
                    owner
                        .read_project_directory()
                        .await
                        .map(Some)
                        .map_err(studio_error_from_anyhow)
                }
            },
            |value| value.state.revision(),
        )
    }

    pub fn open_acp_auth_observation(&self, cancellation: CancellationToken) -> AcpAuthObservation {
        let owner = self.acp_accounts.clone();
        self.observe_latest(
            owner.subscribe_state(),
            cancellation,
            move |_| std::future::ready(Ok(Some(owner.read_state()))),
            |value| value.revision,
        )
    }

    pub fn open_acp_install_observation(
        &self,
        cancellation: CancellationToken,
    ) -> AcpInstallObservation {
        let owner = self.acp_install.clone();
        self.observe_latest(
            owner.subscribe_state(),
            cancellation,
            move |_| std::future::ready(Ok(Some(owner.read_state()))),
            |value| value.revision,
        )
    }

    pub fn open_acp_local_detection_observation(
        &self,
        cancellation: CancellationToken,
    ) -> AcpLocalDetectionObservation {
        let owner = self.acp_detection.clone();
        self.observe_latest(
            owner.subscribe_state(),
            cancellation,
            move |_| std::future::ready(Ok(Some(owner.read_state()))),
            |value| value.revision,
        )
    }

    /// Observes the published snapshot; this does not open or acknowledge a statistics page lease.
    pub fn open_model_performance_observation(
        &self,
        cancellation: CancellationToken,
    ) -> ModelPerformanceObservation {
        let owner = self.statistics.global().clone();
        self.observe_latest(
            owner.subscribe_state(),
            cancellation,
            move |_| {
                let owner = owner.clone();
                async move { Ok(Some(owner.snapshot().await)) }
            },
            |value| value.revision,
        )
    }

    pub fn open_bots_observation(&self, cancellation: CancellationToken) -> BotsObservation {
        let owner = self.bots.clone();
        self.observe_latest(
            owner.subscribe_state(),
            cancellation,
            move |_| {
                let owner = owner.clone();
                async move { Ok(Some(owner.snapshot().await)) }
            },
            |value| value.revision,
        )
    }
}

impl<T> LatestObservation<T> {
    fn deduplicate(mut self, key: impl Fn(&T) -> Material + Send + Sync + 'static) -> Self {
        self.material = Some(Box::new(key));
        self
    }
}
