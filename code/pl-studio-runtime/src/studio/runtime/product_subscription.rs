//! typed 产品 topic 订阅：登记接收者、读取领域基线与帧交付。

use anyhow::Result;
use pl_bus::{Signal, Subscription};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::{
    ProductTopicReceiver, ProductTopicRecvError, StudioError, StudioErrorCode,
    StudioProductBaseline, StudioProductBaselineState, StudioProductEventKind, StudioProductFrame,
    StudioProductTopic,
};

use super::StudioRuntime;
use super::acp_accounts::AcpAccountRuntime;
use super::settings_api::{
    model_catalog_snapshot, model_catalog_state, read_settings_config_state,
};
use super::statistics::SessionCostsObservation;
use crate::config::ConfigRuntime;
use crate::studio::product_event_bus::ProductEventBus;
use crate::studio::storage::calls::CallsStore;
use crate::studio::storage::coordinator::{
    ThreadPersistenceCoordinator, ThreadPersistenceProgress,
};
use crate::studio::storage::write_behind::ThreadWriteBehindWriter;
use pl_observation::{ObservationGate, PullSignal, PullStep, SignalClosed};

const BASELINE_THREAD_PAGE_LIMIT: usize = 50;

/// 一个 typed 产品 topic 订阅句柄。
///
/// 订阅在构造时先登记 topic 接收者，再读取该领域 canonical 基线；`recv` 首帧返回
/// 基线，之后只交付该领域事件。全局 `sequence` 允许不连续，只有
/// [`StudioProductFrame::Lagged`] 表示无法证明连续，需要仅重读该 topic 的基线。查询不
/// activation、不扫描、不 mutation；订阅本身不创建新的 owner。
pub struct StudioProductTopicSubscription {
    topic: StudioProductTopic,
    source: TopicSource,
    baseline: Option<StudioProductBaseline>,
    cancellation: CancellationToken,
}

enum TopicSource {
    Events(ProductTopicReceiver),
    Configuration(Box<ConfigurationObservation>),
    Owner(Box<OwnerObservation>),
    SessionCosts {
        read: Box<SessionCostsObservation>,
        delivery: Box<ProductEventBus>,
    },
}

struct PersistenceSignal {
    thread: watch::Receiver<()>,
    source: PersistenceSignalSource,
}

enum PersistenceSignalSource {
    Health(watch::Receiver<crate::PersistenceStateSnapshot>),
    Queue(watch::Receiver<(u64, i64)>),
}

impl PullSignal for PersistenceSignal {
    async fn changed(&mut self) -> Result<(), SignalClosed> {
        tokio::select! {
            result = self.thread.changed() => result.map_err(|_| SignalClosed),
            result = async {
                match &mut self.source {
                    PersistenceSignalSource::Health(signal) => signal.changed().await,
                    PersistenceSignalSource::Queue(signal) => signal.changed().await,
                }
            } => result.map_err(|_| SignalClosed),
        }
    }

    fn mark_current(&mut self) {
        self.thread.borrow_and_update();
        match &mut self.source {
            PersistenceSignalSource::Health(signal) => {
                signal.borrow_and_update();
            }
            PersistenceSignalSource::Queue(signal) => {
                signal.borrow_and_update();
            }
        }
    }
}

enum OwnerSignal {
    Topic(Subscription<(), Signal>),
    Revision(watch::Receiver<u64>),
    Persistence(PersistenceSignal),
}

impl PullSignal for OwnerSignal {
    async fn changed(&mut self) -> Result<(), SignalClosed> {
        match self {
            Self::Topic(signal) => PullSignal::changed(signal).await,
            Self::Revision(signal) => PullSignal::changed(signal).await,
            Self::Persistence(signal) => PullSignal::changed(signal).await,
        }
    }

    fn mark_current(&mut self) {
        match self {
            Self::Topic(signal) => PullSignal::mark_current(signal),
            Self::Revision(signal) => PullSignal::mark_current(signal),
            Self::Persistence(signal) => PullSignal::mark_current(signal),
        }
    }
}

enum OwnerQuery {
    AgentDirectory(ProductEventBus),
    SessionAgents(ProductEventBus, String),
    Persistence(ThreadWriteBehindWriter, ThreadPersistenceCoordinator),
    PersistenceQueue(CallsStore, ThreadPersistenceCoordinator),
    McpCatalog(ConfigRuntime, crate::McpScope),
    Lsp(super::lsp::LspStateRuntime),
    Skills(super::skill_catalog::SkillCatalogRuntime, String),
    Recovery(crate::studio::StudioRecoveryRegistry),
    Mode(ConfigRuntime),
    Updater(super::updater::StudioUpdateRuntime),
    ChildInteractions(ProductEventBus, String),
}

impl OwnerQuery {
    async fn read(&self, previous: Option<u64>) -> Result<Option<StudioProductBaselineState>> {
        use StudioProductBaselineState as State;
        Ok(Some(match self {
            Self::AgentDirectory(events) => {
                let Some(state) = events.read_agent_directory_if_changed(previous) else {
                    return Ok(None);
                };
                State::AgentDirectory(Box::new(state))
            }
            Self::SessionAgents(events, session_id) => {
                let Some(state) = events.read_session_agents(session_id, previous) else {
                    return Ok(None);
                };
                State::SessionAgents(Box::new(state))
            }
            Self::Persistence(writer, coordinator) => {
                State::Persistence(Box::new(read_persistence_state(writer, coordinator)))
            }
            Self::PersistenceQueue(calls, coordinator) => {
                let Some(state) = coordinator.queue_state_if_changed(calls, previous) else {
                    return Ok(None);
                };
                State::PersistenceQueue(Box::new(state))
            }
            Self::McpCatalog(config, scope) => {
                State::McpCatalog(Box::new(config.mcp_catalog_snapshot(scope)?))
            }
            Self::Lsp(owner) => State::Lsp(Box::new(owner.read().await)),
            Self::Skills(owner, workspace_id) => {
                State::Skills(Box::new(owner.read(workspace_id).await.into()))
            }
            Self::Recovery(owner) => {
                State::Recovery(Box::new(crate::StudioRecoveryStateSnapshot {
                    state: owner.state(),
                }))
            }
            Self::Mode(config) => {
                State::ThreadModeCatalog(Box::new(config.read_thread_mode_catalog()))
            }
            Self::Updater(owner) => State::Updater(Box::new(owner.read().await)),
            Self::ChildInteractions(owner, host_thread_id) => State::ChildInteractions(Box::new(
                owner.read_child_interactions_state(host_thread_id),
            )),
        }))
    }
}

#[derive(Default)]
struct LastOwnerCut {
    revision: Option<u64>,
    health: Option<(crate::PersistenceState, bool, bool)>,
    queue_shape: Option<[u8; 32]>,
}

struct OwnerObservation {
    query: OwnerQuery,
    delivery: ProductEventBus,
    runtime_closed: CancellationToken,
    pull: ObservationGate<OwnerSignal, LastOwnerCut>,
}

impl OwnerObservation {
    async fn next(&self, topic: &StudioProductTopic) -> Result<Option<StudioProductBaseline>> {
        tokio::select! {
            biased;
            () = self.runtime_closed.cancelled() => Ok(None),
            frame = self.pull.next_async(
                StudioError::new(StudioErrorCode::Busy, "An owner query is already in flight", true).into(),
                |last| self.query.read(last.revision),
                |last, state| {
                    let Some(state) = state else {
                        return PullStep::WaitAgain;
                    };
                    let revision = state.revision();
                    if last.revision == Some(revision) {
                        return PullStep::WaitAgain;
                    }
                    last.revision = Some(revision);
                    match &state {
                        StudioProductBaselineState::Persistence(health) => {
                            let material = (health.state.clone(), health.pressure_paused, health.history_fault);
                            if last.health.as_ref() == Some(&material) {
                                return PullStep::WaitAgain;
                            }
                            last.health = Some(material);
                        }
                        StudioProductBaselineState::PersistenceQueue(queue) => {
                            let material = queue_shape(queue);
                            if last.queue_shape == Some(material) {
                                return PullStep::WaitAgain;
                            }
                            last.queue_shape = Some(material);
                        }
                        _ => {}
                    }
                    PullStep::Deliver(StudioProductBaseline {
                        topic: topic.clone(),
                        revision,
                        state,
                    })
                },
            ) => {
                if self.runtime_closed.is_cancelled() {
                    return Ok(None);
                }
                frame
            },
        }
    }
}

/// Keep only a digest per reader. Compare the queued time behind each displayed age,
/// so changes to the sampled clock alone do not create another frame.
fn queue_shape(snapshot: &crate::StudioPersistenceQueueStateSnapshot) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let queue = &snapshot.queue;
    let oldest_at = |age: Option<u64>| {
        age.map(|value| {
            snapshot
                .updated_at
                .saturating_mul(1000)
                .saturating_sub(i64::try_from(value).unwrap_or(i64::MAX))
        })
    };
    struct DigestWriter(Sha256);
    impl std::io::Write for DigestWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.update(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut digest = DigestWriter(Sha256::new());
    serde_json::to_writer(
        &mut digest,
        &(
            queue.statistics_gap,
            queue.pending_operations,
            queue.pending_bytes,
            queue.in_flight_bytes,
            queue.pressure_paused,
            oldest_at(queue.oldest_pending_age_millis),
            &queue.last_error,
        ),
    )
    .expect("queue material only has infallible JSON fields");
    for thread in &queue.threads {
        serde_json::to_writer(
            &mut digest,
            &(
                &thread.thread_id,
                thread.fault_generation,
                thread.fault,
                thread.history_admitted_sequence,
                thread.history_durable_sequence,
                thread.pending_operations,
                thread.pending_bytes,
                thread.in_flight_bytes,
                &thread.last_error,
                thread.pressure_paused,
                oldest_at(thread.oldest_pending_age_millis),
                thread.current.as_ref().map(|view| {
                    (
                        &view.runtime_epoch,
                        view.dirty,
                        view.in_flight,
                        &view.saved_runtime_epoch,
                        view.saved_revision,
                        view.last_successful_save_at,
                        view.last_successful_capture_at,
                        &view.last_error,
                    )
                }),
            ),
        )
        .expect("Thread queue material only has infallible JSON fields");
    }
    digest.0.finalize().into()
}

pub(super) fn read_persistence_state(
    writer: &ThreadWriteBehindWriter,
    coordinator: &ThreadPersistenceCoordinator,
) -> crate::PersistenceStateSnapshot {
    writer.with_state_snapshot(|snapshot| {
        persistence_health(snapshot.clone(), coordinator.progress())
    })
}

pub(super) fn persistence_health(
    mut snapshot: crate::PersistenceStateSnapshot,
    thread: ThreadPersistenceProgress,
) -> crate::PersistenceStateSnapshot {
    use crate::studio::{BlockedPersistence, FlushingPersistence, PersistenceState};
    snapshot.revision = snapshot.revision.saturating_add(thread.health_revision);
    snapshot.pressure_paused = thread.pressure_paused;
    snapshot.history_fault = thread.history_fault;
    let pending = snapshot
        .state
        .pending_commits()
        .saturating_add(thread.pending_commits);
    if let Some(error) = thread.error {
        let first_failed_at = thread
            .first_failed_at
            .expect("failed coordinator records the first failure");
        snapshot.state = PersistenceState::Blocked(BlockedPersistence {
            pending_commits: pending,
            oldest_pending_revision: thread.oldest_pending_revision,
            first_failed_at: match snapshot.state {
                PersistenceState::Blocked(state) => first_failed_at.min(state.first_failed_at),
                PersistenceState::Degraded(state) => first_failed_at.min(state.first_failed_at),
                PersistenceState::Recovering(state) => first_failed_at.min(state.first_failed_at),
                _ => first_failed_at,
            },
            error: crate::StateError {
                code: "threadPersistenceFailed".into(),
                message: error,
                retryable: true,
            },
        });
    } else {
        match &mut snapshot.state {
            PersistenceState::Ready(_) if pending > 0 => {
                snapshot.state = PersistenceState::Flushing(FlushingPersistence {
                    pending_commits: pending,
                    oldest_pending_revision: thread.oldest_pending_revision,
                });
            }
            PersistenceState::Ready(value) => value.pending_commits = pending,
            PersistenceState::Flushing(value) => value.pending_commits = pending,
            PersistenceState::Degraded(value) => value.pending_commits = pending,
            PersistenceState::Recovering(value) => value.pending_commits = pending,
            PersistenceState::Blocked(value) => value.pending_commits = pending,
        }
    }
    snapshot
}

struct ConfigurationObservation {
    config: ConfigRuntime,
    acp: AcpAccountRuntime,
    delivery: ProductEventBus,
    runtime_closed: CancellationToken,
    pull: ObservationGate<watch::Receiver<u64>, Option<u64>>,
}

impl ConfigurationObservation {
    async fn next(
        &self,
        topic: &StudioProductTopic,
        transport: &CancellationToken,
    ) -> Result<Option<StudioProductBaseline>> {
        tokio::select! {
            biased;
            () = self.runtime_closed.cancelled() => Ok(None),
            frame = self.pull.next(
                StudioError::new(
                    StudioErrorCode::Busy,
                    "A configuration topic read is already in flight",
                    true,
                )
                .into(),
                |last| {
                    let Some(baseline) = Self::read(&self.config, &self.acp, topic, *last, &[&self.runtime_closed, transport])? else {
                        return Ok(PullStep::WaitAgain);
                    };
                    *last = Some(baseline.revision);
                    Ok(PullStep::Deliver(baseline))
                },
            ) => {
                if self.runtime_closed.is_cancelled() {
                    return Ok(None);
                }
                frame
            }
        }
    }

    fn read(
        config: &ConfigRuntime,
        acp: &AcpAccountRuntime,
        topic: &StudioProductTopic,
        last: Option<u64>,
        cancellation: &[&CancellationToken],
    ) -> Result<Option<StudioProductBaseline>> {
        config.with_observed_snapshot(cancellation, |settings, catalog| {
            // Test eligibility on the same owner cut used to assemble the frame.
            let state = match topic {
                StudioProductTopic::SettingsConfig if last != Some(settings.revision) => {
                    StudioProductBaselineState::SettingsConfig(Box::new(
                        read_settings_config_state(acp, settings)?,
                    ))
                }
                StudioProductTopic::ModelCatalog if last != Some(catalog.revision) => {
                    StudioProductBaselineState::ModelCatalog(Box::new(model_catalog_state(
                        model_catalog_snapshot(settings, catalog)?,
                    )))
                }
                StudioProductTopic::AgentProfiles => {
                    let snapshot: crate::StudioAgentProfilesStateSnapshot =
                        config.agent_profiles_snapshot()?.into();
                    if last == Some(snapshot.state.revision()) {
                        return Ok(None);
                    }
                    StudioProductBaselineState::AgentProfiles(Box::new(snapshot))
                }
                _ => return Ok(None),
            };
            Ok(Some(StudioProductBaseline {
                topic: topic.clone(),
                revision: state.revision(),
                state,
            }))
        })
    }
}

fn configuration_observation_closed() -> StudioError {
    StudioError::new(
        StudioErrorCode::Cancelled,
        "Configuration observation closed",
        false,
    )
}

impl StudioProductTopicSubscription {
    async fn open(
        events: &ProductEventBus,
        topic: &StudioProductTopic,
        baseline: impl std::future::Future<Output = Result<StudioProductBaseline>>,
    ) -> Result<Self> {
        // Polling the baseline may fail or be cancelled. The local credential owns registration
        // throughout that wait and reclaims it automatically if it cannot be handed off.
        let receiver = events.subscribe_topic(topic);
        let baseline = baseline.await?;
        Ok(Self {
            topic: topic.clone(),
            source: TopicSource::Events(receiver),
            baseline: Some(baseline),
            cancellation: CancellationToken::new(),
        })
    }

    /// 订阅的 topic。
    pub fn topic(&self) -> &StudioProductTopic {
        &self.topic
    }

    /// 交付下一帧：首帧为基线，其后为该领域事件；`None` 表示通道已关闭。
    pub async fn recv(&mut self) -> Result<Option<StudioProductFrame>> {
        if self.cancellation.is_cancelled() {
            return Ok(None);
        }
        if let TopicSource::Configuration(read) = &self.source
            && read.runtime_closed.is_cancelled()
        {
            return Ok(None);
        }
        if let TopicSource::Owner(read) = &self.source
            && read.runtime_closed.is_cancelled()
        {
            return Ok(None);
        }
        if let Some(baseline) = self.baseline.take() {
            return Ok(Some(StudioProductFrame::Baseline(Box::new(baseline))));
        }
        let result = match &mut self.source {
            TopicSource::Events(receiver) => tokio::select! {
                biased;
                () = self.cancellation.cancelled() => return Ok(None),
                event = receiver.recv() => event,
            },
            TopicSource::Configuration(read) => {
                return Ok(read
                    .next(&self.topic, &self.cancellation)
                    .await?
                    .map(|frame| {
                        let kind = match frame.state {
                            StudioProductBaselineState::SettingsConfig(state) => {
                                StudioProductEventKind::SettingsConfigStateChanged(state)
                            }
                            StudioProductBaselineState::ModelCatalog(state) => {
                                StudioProductEventKind::ModelCatalogStateChanged(state)
                            }
                            StudioProductBaselineState::AgentProfiles(state) => {
                                StudioProductEventKind::AgentProfilesStateChanged(state)
                            }
                            _ => unreachable!(
                                "configuration observation only reads configuration topics"
                            ),
                        };
                        StudioProductFrame::Event(Box::new(read.delivery.event_envelope(kind)))
                    }));
            }
            TopicSource::Owner(read) => {
                return Ok(read.next(&self.topic).await?.map(|frame| {
                    let kind = match frame.state {
                        StudioProductBaselineState::SessionAgents(state) => {
                            StudioProductEventKind::SessionAgentsChanged(*state)
                        }
                        StudioProductBaselineState::AgentDirectory(state) => {
                            StudioProductEventKind::AgentDirectoryChanged(*state)
                        }
                        StudioProductBaselineState::Persistence(state) => {
                            StudioProductEventKind::PersistenceStateChanged(*state)
                        }
                        StudioProductBaselineState::PersistenceQueue(state) => {
                            StudioProductEventKind::PersistenceQueueStateChanged(*state)
                        }
                        StudioProductBaselineState::McpCatalog(state) => {
                            StudioProductEventKind::McpCatalogChanged(*state)
                        }
                        StudioProductBaselineState::Lsp(state) => {
                            StudioProductEventKind::LspStateChanged(*state)
                        }
                        StudioProductBaselineState::Skills(state) => {
                            StudioProductEventKind::SkillsStateChanged(*state)
                        }
                        StudioProductBaselineState::Recovery(state) => {
                            StudioProductEventKind::RecoveryStateChanged(*state)
                        }
                        StudioProductBaselineState::ThreadModeCatalog(state) => {
                            StudioProductEventKind::ThreadModeCatalogChanged(*state)
                        }
                        StudioProductBaselineState::Updater(state) => {
                            StudioProductEventKind::UpdaterStateChanged(*state)
                        }
                        StudioProductBaselineState::ChildInteractions(state) => {
                            StudioProductEventKind::ChildInteractionsChanged(*state)
                        }
                        _ => unreachable!("owner observation only reads owner topics"),
                    };
                    StudioProductFrame::Event(Box::new(read.delivery.event_envelope(kind)))
                }));
            }
            TopicSource::SessionCosts { read, delivery } => {
                return Ok(read.next().await?.map(|state| {
                    StudioProductFrame::Event(Box::new(
                        delivery.event_envelope(StudioProductEventKind::SessionCostsChanged(state)),
                    ))
                }));
            }
        };
        match result {
            Ok(event) => Ok(Some(StudioProductFrame::Event(Box::new(event)))),
            Err(ProductTopicRecvError::Lagged(dropped)) => Ok(Some(StudioProductFrame::Lagged {
                topic: self.topic.clone(),
                dropped,
            })),
            Err(ProductTopicRecvError::Closed) => Ok(None),
        }
    }
}

impl StudioRuntime {
    /// 订阅一个 typed 产品 topic。
    ///
    /// 先登记接收者再读取基线：登记与基线之间发布的事件仍留在通道缓冲里，消费端按
    /// payload 的领域 revision 合并，旧基线不会覆盖较新事件。带作用域 topic 的身份
    /// 为空时返回类型化错误。
    pub async fn subscribe_product_topic(
        &self,
        topic: StudioProductTopic,
    ) -> Result<StudioProductTopicSubscription> {
        self.subscribe_product_topic_until(topic, CancellationToken::new())
            .await
    }

    /// Bind delivery to the transport lifetime. Cancellation wakes idle receivers and admitted
    /// reads settle before the transport releases their observation.
    pub async fn subscribe_product_topic_until(
        &self,
        topic: StudioProductTopic,
        cancellation: CancellationToken,
    ) -> Result<StudioProductTopicSubscription> {
        topic.validate()?;
        let signal = match &topic {
            StudioProductTopic::SettingsConfig => Some(self.config_runtime.subscribe_settings()),
            StudioProductTopic::ModelCatalog => {
                Some(self.config_runtime.subscribe_model_catalogs())
            }
            StudioProductTopic::AgentProfiles => {
                Some(self.config_runtime.subscribe_agent_profiles())
            }
            _ => None,
        };
        if let Some(signal) = signal {
            let read = Box::new(ConfigurationObservation {
                config: self.config_runtime.clone(),
                acp: self.acp_accounts.clone(),
                delivery: self.agent_facility.product_events.clone(),
                runtime_closed: self.observations.readers_cancellation(),
                pull: ObservationGate::open(signal, None, cancellation.clone()),
            });
            let baseline = read
                .next(&topic, &cancellation)
                .await?
                .ok_or_else(configuration_observation_closed)?;
            return Ok(StudioProductTopicSubscription {
                baseline: Some(baseline),
                topic,
                source: TopicSource::Configuration(read),
                cancellation,
            });
        }
        if let StudioProductTopic::SessionCosts {
            root_thread_id: session_id,
        } = &topic
        {
            let read = Box::new(self.observe_session_costs(
                pl_protocol::SessionId::new(session_id)?,
                cancellation.clone(),
            ));
            let state = read.next().await?.ok_or_else(|| {
                StudioError::new(
                    StudioErrorCode::Cancelled,
                    "Session costs observation closed",
                    false,
                )
            })?;
            return Ok(StudioProductTopicSubscription {
                baseline: Some(StudioProductBaseline {
                    topic: topic.clone(),
                    revision: state.revision,
                    state: StudioProductBaselineState::SessionCosts(Box::new(state)),
                }),
                topic,
                source: TopicSource::SessionCosts {
                    read,
                    delivery: Box::new(self.agent_facility.product_events.clone()),
                },
                cancellation,
            });
        }
        let events = &self.agent_facility.product_events;
        let owner = match &topic {
            StudioProductTopic::AgentDirectory => Some((
                OwnerQuery::AgentDirectory(events.clone()),
                OwnerSignal::Topic(events.subscribe_topic_signal(&topic)?),
            )),
            StudioProductTopic::SessionAgents { session_id } => Some((
                OwnerQuery::SessionAgents(events.clone(), session_id.clone()),
                OwnerSignal::Topic(events.subscribe_topic_signal(&topic)?),
            )),
            StudioProductTopic::Persistence => {
                let writer = events.persistence_writer();
                let coordinator = self.store.thread_persistence();
                Some((
                    OwnerQuery::Persistence(writer.clone(), coordinator.clone()),
                    OwnerSignal::Persistence(PersistenceSignal {
                        thread: coordinator.subscribe(),
                        source: PersistenceSignalSource::Health(writer.subscribe_state()),
                    }),
                ))
            }
            StudioProductTopic::PersistenceQueue => {
                let calls = self.store.calls();
                let coordinator = self.store.thread_persistence();
                Some((
                    OwnerQuery::PersistenceQueue(calls.clone(), coordinator.clone()),
                    OwnerSignal::Persistence(PersistenceSignal {
                        thread: coordinator.subscribe(),
                        source: PersistenceSignalSource::Queue(calls.subscribe_queue()),
                    }),
                ))
            }
            StudioProductTopic::McpCatalog { scope } => Some((
                OwnerQuery::McpCatalog(self.config_runtime.clone(), scope.clone()),
                OwnerSignal::Revision(self.config_runtime.watch_mcp_catalog(scope)?),
            )),
            StudioProductTopic::Lsp => Some((
                OwnerQuery::Lsp(self.external_runtimes.lsp_state.clone()),
                OwnerSignal::Topic(events.subscribe_topic_signal(&topic)?),
            )),
            StudioProductTopic::Skills { workspace_id } => Some((
                OwnerQuery::Skills(self.skills.clone(), workspace_id.clone()),
                OwnerSignal::Topic(events.subscribe_topic_signal(&topic)?),
            )),
            StudioProductTopic::Recovery => Some((
                OwnerQuery::Recovery(self.recovery.clone()),
                OwnerSignal::Revision(self.recovery.subscribe()),
            )),
            StudioProductTopic::ThreadModeCatalog => Some((
                OwnerQuery::Mode(self.config_runtime.clone()),
                OwnerSignal::Topic(events.subscribe_topic_signal(&topic)?),
            )),
            StudioProductTopic::Updater => Some((
                OwnerQuery::Updater(self.updater.clone()),
                OwnerSignal::Revision(self.updater.subscribe()),
            )),
            StudioProductTopic::ChildInteractions { host_thread_id } => {
                let signal = events.subscribe_topic_signal(&topic)?;
                self.ensure_root_host(host_thread_id).await?;
                Some((
                    OwnerQuery::ChildInteractions(events.clone(), host_thread_id.clone()),
                    OwnerSignal::Topic(signal),
                ))
            }
            _ => None,
        };
        if let Some((query, signal)) = owner {
            let read = Box::new(OwnerObservation {
                query,
                delivery: events.clone(),
                runtime_closed: self.observations.readers_cancellation(),
                pull: ObservationGate::open(signal, LastOwnerCut::default(), cancellation.clone()),
            });
            let baseline = read.next(&topic).await?.ok_or_else(|| {
                StudioError::new(
                    StudioErrorCode::Cancelled,
                    "Resource observation closed",
                    false,
                )
            })?;
            return Ok(StudioProductTopicSubscription {
                topic,
                source: TopicSource::Owner(read),
                baseline: Some(baseline),
                cancellation,
            });
        }
        let mut subscription = StudioProductTopicSubscription::open(
            &self.agent_facility.product_events,
            &topic,
            self.read_product_baseline(&topic),
        )
        .await?;
        subscription.cancellation = cancellation;
        Ok(subscription)
    }

    /// 读取一个 topic 的当前 canonical 基线；纯查询，不产生副作用。
    pub async fn read_product_baseline(
        &self,
        topic: &StudioProductTopic,
    ) -> Result<StudioProductBaseline> {
        topic.validate()?;
        let state = match topic {
            StudioProductTopic::ProjectDirectory => {
                StudioProductBaselineState::ProjectDirectory(Box::new(
                    self.agent_facility
                        .product_events
                        .read_project_directory()
                        .await?,
                ))
            }
            StudioProductTopic::ThreadDirectory => {
                StudioProductBaselineState::ThreadDirectory(Box::new(
                    self.agent_facility
                        .product_events
                        .read_thread_directory_page(None, BASELINE_THREAD_PAGE_LIMIT)
                        .await?,
                ))
            }
            StudioProductTopic::SessionAgents { session_id } => {
                StudioProductBaselineState::SessionAgents(Box::new(
                    self.agent_facility
                        .product_events
                        .read_session_agents(session_id, None)
                        .expect("no prior session member revision"),
                ))
            }
            StudioProductTopic::AgentDirectory => {
                StudioProductBaselineState::AgentDirectory(Box::new(
                    self.agent_facility
                        .product_events
                        .read_agent_directory()
                        .await,
                ))
            }
            StudioProductTopic::SettingsConfig
            | StudioProductTopic::ModelCatalog
            | StudioProductTopic::AgentProfiles => {
                return Ok(ConfigurationObservation::read(
                    &self.config_runtime,
                    &self.acp_accounts,
                    topic,
                    None,
                    &[],
                )?
                .expect("configuration topic without a previous revision always has a baseline"));
            }
            StudioProductTopic::Recovery => {
                StudioProductBaselineState::Recovery(Box::new(crate::StudioRecoveryStateSnapshot {
                    state: self.recovery.state(),
                }))
            }
            StudioProductTopic::McpCatalog { scope } => {
                StudioProductBaselineState::McpCatalog(Box::new(self.read_mcp_catalog(scope)?))
            }
            StudioProductTopic::ThreadMcp { thread_id } => StudioProductBaselineState::ThreadMcp(
                Box::new(self.read_thread_mcp(thread_id).await?),
            ),
            StudioProductTopic::ThreadLsp { thread_id } => StudioProductBaselineState::ThreadLsp(
                Box::new(self.read_thread_lsp_state(thread_id).await?),
            ),
            StudioProductTopic::Lsp => {
                StudioProductBaselineState::Lsp(Box::new(self.read_lsp_state().await))
            }
            StudioProductTopic::Skills { workspace_id } => StudioProductBaselineState::Skills(
                Box::new(self.read_skills_state(workspace_id).await),
            ),
            StudioProductTopic::ThreadModeCatalog => StudioProductBaselineState::ThreadModeCatalog(
                Box::new(self.read_thread_mode_catalog()),
            ),
            StudioProductTopic::AcpAuth => {
                StudioProductBaselineState::AcpAuth(Box::new(self.acp_accounts.read_state()))
            }
            StudioProductTopic::AcpInstall => {
                StudioProductBaselineState::AcpInstall(Box::new(self.acp_install.read_state()))
            }
            StudioProductTopic::AcpLocalDetection => StudioProductBaselineState::AcpLocalDetection(
                Box::new(self.read_acp_local_detection_state()),
            ),
            StudioProductTopic::ModelPerformance => StudioProductBaselineState::ModelPerformance(
                Box::new(self.statistics.global().snapshot().await),
            ),
            StudioProductTopic::SessionCosts {
                root_thread_id: session_id,
            } => StudioProductBaselineState::SessionCosts(Box::new(
                self.read_session_costs(&pl_protocol::SessionId::new(session_id)?)
                    .await?,
            )),
            StudioProductTopic::Updater => {
                StudioProductBaselineState::Updater(Box::new(self.read_update_state().await))
            }
            StudioProductTopic::Persistence => {
                StudioProductBaselineState::Persistence(Box::new(self.read_persistence_state()))
            }
            StudioProductTopic::PersistenceQueue => StudioProductBaselineState::PersistenceQueue(
                Box::new(self.read_persistence_queue_state()),
            ),
            StudioProductTopic::Bots => {
                StudioProductBaselineState::Bots(Box::new(self.bots.snapshot().await))
            }
            StudioProductTopic::ChildInteractions { host_thread_id } => {
                self.ensure_root_host(host_thread_id).await?;
                StudioProductBaselineState::ChildInteractions(Box::new(
                    self.agent_facility
                        .product_events
                        .read_child_interactions_state(host_thread_id),
                ))
            }
        };
        let revision = state.revision();
        Ok(StudioProductBaseline {
            topic: topic.clone(),
            revision,
            state,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use crate::{MessagePresentation, UserInputAnswer, UserInputResolution, UserQuestion};
    use any_agent::context::OpaquePayload;
    use any_agent::thread::interactions::{
        InteractionRecord, InteractionRequest, InteractionResponse, InteractionState,
    };
    use any_agent::thread::permissions::{PermissionRecord, PermissionState};
    use any_agent::thread::{ThreadLifecycle, ThreadSnapshot};
    use anyhow::{Context, Result};
    use tokio::sync::Barrier;

    use super::*;
    use crate::studio::store::directory::DirectoryDelta;
    use crate::{StudioHostKind, StudioProductEventKind, StudioRuntimeOptions};

    async fn topic_fixture() -> Result<(tempfile::TempDir, ProductEventBus)> {
        let temp = tempfile::tempdir()?;
        let store = crate::StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        let writer =
            crate::studio::storage::write_behind::ThreadWriteBehindWriter::new(store.clone());
        let events = ProductEventBus::new(store, writer);
        events.initialize_directories().await?;
        Ok((temp, events))
    }

    #[tokio::test]
    async fn persistence_pulls_owner_fault_and_queue_without_starting_a_relay() -> Result<()> {
        use super::super::bot_archive_test_host::BotArchiveTestHost;
        use crate::studio::PersistenceState;
        use crate::studio::storage::coordinator::{
            PendingSequenceRange, ThreadPersistenceMetrics, ThreadPersistenceReport,
        };

        let temp = tempfile::tempdir()?;
        let host = BotArchiveTestHost::new(temp.path()).await?;
        let runtime = &host.runtime;
        let events = &runtime.agent_facility.product_events;
        let coordinator = runtime.store.thread_persistence();
        let writer = events.persistence_writer();
        let counts = || {
            (
                writer.state_subscriber_count_for_test(),
                coordinator.state_subscriber_count_for_test(),
            )
        };
        assert_eq!(counts(), (0, 0));
        assert_eq!(coordinator.queue_queries_for_test(), 0);
        runtime.read_bootstrap_state().await?;
        assert_eq!(coordinator.queue_queries_for_test(), 0);

        let owner = coordinator.claim("diagnostic-thread", 1)?;
        let report = || ThreadPersistenceReport {
            pending: Some(PendingSequenceRange { first: 7, last: 7 }),
            error: Some("History failed".into()),
            metrics: ThreadPersistenceMetrics {
                history_admitted_sequence: 7,
                history_durable_sequence: 6,
                pending_bytes: 48,
                in_flight_bytes: 16,
                pressure_paused: true,
                fault: Some(crate::HistoryFault::WriteFailed),
                ..Default::default()
            },
        };
        coordinator.report("diagnostic-thread", 1, report());
        let health = runtime.read_persistence_state();
        assert!(health.pressure_paused);
        assert!(health.history_fault);
        let PersistenceState::Blocked(blocked) = &health.state else {
            anyhow::bail!("expected real History failure");
        };
        assert_eq!(blocked.pending_commits, 1);
        assert_eq!(blocked.oldest_pending_revision, Some(7));
        assert_eq!(blocked.error.message, "History failed");
        assert_eq!(counts(), (0, 0));
        assert_eq!(coordinator.queue_queries_for_test(), 0);

        let cancellation = CancellationToken::new();
        let mut queue = runtime
            .subscribe_product_topic_until(
                StudioProductTopic::PersistenceQueue,
                cancellation.clone(),
            )
            .await?;
        assert_eq!(counts(), (0, 1));
        let Some(StudioProductFrame::Baseline(frame)) = queue.recv().await? else {
            anyhow::bail!("expected queue baseline");
        };
        let StudioProductBaselineState::PersistenceQueue(baseline) = frame.state else {
            anyhow::bail!("expected queue projection");
        };
        assert_eq!(baseline.queue.pending_operations, 1);
        assert_eq!(baseline.queue.pending_bytes, 48);
        assert_eq!(baseline.queue.in_flight_bytes, 16);
        assert!(baseline.queue.pressure_paused);
        assert_eq!(coordinator.queue_queries_for_test(), 1);

        coordinator.report("diagnostic-thread", 1, report());
        assert_eq!(runtime.read_persistence_state(), health);
        assert!(futures::poll!(Box::pin(queue.recv())).is_pending());
        assert_eq!(coordinator.queue_queries_for_test(), 1);

        coordinator.report(
            "diagnostic-thread",
            1,
            ThreadPersistenceReport {
                pending: None,
                error: None,
                metrics: ThreadPersistenceMetrics {
                    history_admitted_sequence: 7,
                    history_durable_sequence: 7,
                    ..Default::default()
                },
            },
        );
        let Some(StudioProductFrame::Event(event)) = queue.recv().await? else {
            anyhow::bail!("expected durable queue update");
        };
        let StudioProductEventKind::PersistenceQueueStateChanged(saved) = event.kind else {
            anyhow::bail!("expected durable queue payload");
        };
        assert!(saved.revision > baseline.revision);
        assert_eq!(saved.queue.pending_operations, 0);
        assert_eq!(saved.queue.threads[0].history_durable_sequence, Some(7));
        assert!(saved.queue.last_error.is_none());
        assert_eq!(coordinator.queue_queries_for_test(), 2);

        cancellation.cancel();
        assert!(queue.recv().await?.is_none());
        drop(queue);
        assert_eq!(counts(), (0, 0));
        drop(owner);
        runtime.shutdown_runtime().await?;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn queue_queries_use_the_committed_history_and_current_cuts_before_notification()
    -> Result<()> {
        use super::super::bot_archive_test_host::BotArchiveTestHost;
        use crate::agent_host::current_writer::CurrentSource;
        use crate::studio::storage::coordinator::{
            PendingSequenceRange, ThreadPersistenceMetrics, ThreadPersistenceReport,
        };
        use any_agent::thread::current::{RuntimeEpoch, ThreadCurrent};

        let temp = tempfile::tempdir()?;
        let host = BotArchiveTestHost::new(temp.path()).await?;
        let runtime = &host.runtime;
        let coordinator = runtime.store.thread_persistence();
        let history = coordinator.claim("history", 1)?;
        let writer = coordinator
            .current_writer("current", temp.path().join("current"))
            .await?;
        let mut queue = runtime
            .subscribe_product_topic(StudioProductTopic::PersistenceQueue)
            .await?;
        assert!(matches!(
            queue.recv().await?,
            Some(StudioProductFrame::Baseline(_))
        ));
        let mut health = runtime
            .subscribe_product_topic(StudioProductTopic::Persistence)
            .await?;
        assert!(matches!(
            health.recv().await?,
            Some(StudioProductFrame::Baseline(_))
        ));
        let ready = runtime.read_persistence_state();
        let before = runtime.read_persistence_queue_state();
        let (entered, release) = coordinator.pause_next_refresh();
        let report = tokio::task::spawn_blocking({
            let coordinator = coordinator.clone();
            move || {
                coordinator.report(
                    "history",
                    1,
                    ThreadPersistenceReport {
                        pending: Some(PendingSequenceRange { first: 1, last: 1 }),
                        error: Some("fixture History write failed".into()),
                        metrics: ThreadPersistenceMetrics {
                            pending_bytes: 23,
                            fault: Some(crate::HistoryFault::WriteFailed),
                            pressure_paused: true,
                            ..Default::default()
                        },
                    },
                )
            }
        });
        entered.await?;
        let written = runtime.read_persistence_queue_state();
        assert!(written.revision > before.revision);
        assert_eq!(written.queue.pending_operations, 1);
        assert_eq!(written.queue.pending_bytes, 23);
        assert_eq!(runtime.read_persistence_queue_state(), written);
        let queue_queries = coordinator.queue_queries_for_test();
        let blocked = runtime.read_persistence_state();
        assert_eq!(coordinator.queue_queries_for_test(), queue_queries);
        assert!(blocked.revision > ready.revision);
        assert!(blocked.pressure_paused);
        assert!(blocked.history_fault);
        assert_eq!(blocked.state.pending_commits(), 1);
        assert_error_matches_queue(&blocked, &written);
        let full = runtime.read_state().await?;
        assert_eq!(full.persistence, blocked);
        assert_eq!(full.persistence_queue.as_ref(), Some(&written));
        assert!(futures::poll!(Box::pin(health.recv())).is_pending());
        assert!(futures::poll!(Box::pin(queue.recv())).is_pending());
        release.send(())?;
        report.await?;
        let Some(StudioProductFrame::Event(update)) = queue.recv().await? else {
            anyhow::bail!("History update missing");
        };
        assert_eq!(
            update.kind,
            StudioProductEventKind::PersistenceQueueStateChanged(written.clone())
        );

        let Some(StudioProductFrame::Event(update)) = health.recv().await? else {
            anyhow::bail!("History health update missing");
        };
        assert_eq!(
            update.kind,
            StudioProductEventKind::PersistenceStateChanged(blocked)
        );

        let capture_entered = Arc::new(tokio::sync::Notify::new());
        let release_capture = Arc::new(tokio::sync::Notify::new());
        let (entered, release) = coordinator.pause_next_refresh();
        let epoch = RuntimeEpoch::new();
        let activation = tokio::spawn({
            let writer = writer.clone();
            let capture_entered = capture_entered.clone();
            let release_capture = release_capture.clone();
            async move {
                writer
                    .activate(
                        None,
                        epoch,
                        CurrentSource::new(
                            move |_, _| {
                                let capture_entered = capture_entered.clone();
                                let release_capture = release_capture.clone();
                                Box::pin(async move {
                                    capture_entered.notify_one();
                                    release_capture.notified().await;
                                    Err(anyhow::anyhow!("fixture Current save failed"))
                                })
                            },
                            |epoch| {
                                Box::pin(
                                    async move { Ok(ThreadCurrent::new("current".into(), epoch)) },
                                )
                            },
                        ),
                    )
                    .await
            }
        });
        entered.await?;
        let activated = runtime.read_persistence_queue_state();
        assert!(activated.revision > written.revision);
        let current = activated
            .queue
            .threads
            .iter()
            .find(|thread| thread.thread_id == "current")
            .and_then(|thread| thread.current.as_ref())
            .context("Current writer row")?;
        assert_eq!(
            current.runtime_epoch.as_deref(),
            Some(epoch.to_string().as_str())
        );
        assert!(current.dirty);
        assert_eq!(runtime.read_persistence_queue_state(), activated);
        assert!(futures::poll!(Box::pin(queue.recv())).is_pending());
        release.send(())?;
        activation.await??;
        let Some(StudioProductFrame::Event(update)) = queue.recv().await? else {
            anyhow::bail!("Current update missing");
        };
        assert_eq!(
            update.kind,
            StudioProductEventKind::PersistenceQueueStateChanged(activated.clone())
        );

        coordinator.report(
            "history",
            1,
            ThreadPersistenceReport {
                pending: None,
                error: None,
                metrics: ThreadPersistenceMetrics::default(),
            },
        );
        let settled = runtime.read_persistence_state();
        let Some(StudioProductFrame::Event(update)) = health.recv().await? else {
            anyhow::bail!("History recovery update missing");
        };
        assert_eq!(
            update.kind,
            StudioProductEventKind::PersistenceStateChanged(settled.clone())
        );
        let save = tokio::spawn({
            let writer = writer.clone();
            async move { writer.flush(epoch).await }
        });
        capture_entered.notified().await;
        // Consume the already published in-flight signal before delaying the failure signal.
        assert!(futures::poll!(Box::pin(health.recv())).is_pending());
        let in_flight = runtime.read_persistence_queue_state();
        let Some(StudioProductFrame::Event(update)) = queue.recv().await? else {
            anyhow::bail!("Current in-flight update missing");
        };
        assert_eq!(
            update.kind,
            StudioProductEventKind::PersistenceQueueStateChanged(in_flight)
        );
        let (entered, release) = coordinator.pause_next_refresh();
        release_capture.notify_one();
        entered.await?;
        let failed = runtime.read_persistence_state();
        let failed_queue = runtime.read_persistence_queue_state();
        assert!(failed.revision > settled.revision);
        assert!(!failed.history_fault);
        assert!(!failed.pressure_paused);
        assert_eq!(failed.state.pending_commits(), 0);
        assert_eq!(
            failed_queue.queue.last_error.as_deref(),
            Some("fixture Current save failed")
        );
        assert_error_matches_queue(&failed, &failed_queue);
        let full = runtime.read_state().await?;
        assert_eq!(full.persistence, failed);
        assert_eq!(full.persistence_queue.as_ref(), Some(&failed_queue));
        assert!(coordinator.wait_for_drain().await.is_err());
        assert!(futures::poll!(Box::pin(health.recv())).is_pending());
        release.send(())?;
        assert!(save.await?.is_err());
        let Some(StudioProductFrame::Event(update)) = health.recv().await? else {
            anyhow::bail!("Current health update missing");
        };
        assert_eq!(
            update.kind,
            StudioProductEventKind::PersistenceStateChanged(failed)
        );
        let Some(StudioProductFrame::Event(update)) = queue.recv().await? else {
            anyhow::bail!("Current queue update missing");
        };
        assert_eq!(
            update.kind,
            StudioProductEventKind::PersistenceQueueStateChanged(failed_queue)
        );
        drop(health);
        drop(queue);
        writer
            .close(epoch, crate::thread_assembler::ClosePurpose::Preserve)
            .await?;
        coordinator.release_current_writer("current", &writer);
        let removed = runtime.read_persistence_queue_state();
        assert!(removed.revision > activated.revision);
        assert!(
            !removed
                .queue
                .threads
                .iter()
                .any(|thread| thread.thread_id == "current")
        );
        drop(history);
        coordinator.wait_for_drain().await?;
        runtime.shutdown_runtime().await?;
        Ok(())
    }

    #[test]
    fn queue_shape_tracks_the_oldest_admission_instead_of_elapsed_time() {
        let mut state = crate::StudioPersistenceQueueStateSnapshot {
            revision: 5,
            updated_at: 20,
            queue: crate::PersistenceQueueSnapshot {
                pending_operations: 1,
                oldest_pending_age_millis: Some(3000),
                ..Default::default()
            },
        };
        let original = queue_shape(&state);
        state.revision += 1;
        state.updated_at += 1;
        state.queue.oldest_pending_age_millis = Some(4000);
        assert_eq!(queue_shape(&state), original);
        state.queue.oldest_pending_age_millis = Some(1000);
        assert_ne!(queue_shape(&state), original);
    }

    fn assert_error_matches_queue(
        health: &crate::PersistenceStateSnapshot,
        queue: &crate::StudioPersistenceQueueStateSnapshot,
    ) {
        let crate::studio::PersistenceState::Blocked(blocked) = &health.state else {
            panic!("expected blocked persistence health");
        };
        assert_eq!(
            Some(&blocked.error.message),
            queue.queue.last_error.as_ref()
        );
        assert_eq!(health.pressure_paused, queue.queue.pressure_paused);
    }

    #[tokio::test]
    async fn configuration_topics_pull_the_latest_committed_cut_and_close_with_the_runtime()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = crate::ConfigStore::new(crate::ConfigPaths::from_config_dir(temp.path()));
        store.save(&crate::StudioConfig::default_config()?)?;
        let runtime = StudioRuntime::initialize_acp_cli(StudioRuntimeOptions {
            studio_home: Some(temp.path().to_owned()),
            host: StudioHostKind::Cli,
            ..StudioRuntimeOptions::desktop()
        })
        .await?;
        let owner = &runtime.config_runtime;
        let before = owner.read()?;
        let settings_topic = StudioProductTopic::SettingsConfig;
        let catalog_topic = StudioProductTopic::ModelCatalog;
        owner.update(before.revision, |desired| {
            let mut config = desired.clone();
            config.instructions.user = "first".into();
            Ok(config)
        })?;

        let mut settings = runtime
            .subscribe_product_topic(settings_topic.clone())
            .await?;
        let mut catalogs = runtime
            .subscribe_product_topic(catalog_topic.clone())
            .await?;
        let Some(StudioProductFrame::Baseline(settings_baseline)) = settings.recv().await? else {
            anyhow::bail!("settings baseline is required");
        };
        assert_eq!(settings_baseline.revision, before.revision + 1);
        assert!(matches!(
            catalogs.recv().await?,
            Some(StudioProductFrame::Baseline(_))
        ));

        // A -> B -> A while the receiver is idle covers both commits with one complete frame.
        for value in ["second", "first"] {
            owner.update(owner.read()?.revision, |desired| {
                let mut config = desired.clone();
                config.instructions.user = value.into();
                Ok(config)
            })?;
        }
        let expected = runtime.read_product_baseline(&settings_topic).await?;
        let Some(StudioProductFrame::Event(event)) = settings.recv().await? else {
            anyhow::bail!("settings update is required");
        };
        let StudioProductBaselineState::SettingsConfig(state) = expected.state else {
            anyhow::bail!("wrong queried settings state");
        };
        assert_eq!(state.state.revision(), before.revision + 3);
        assert_eq!(
            event.kind,
            StudioProductEventKind::SettingsConfigStateChanged(state)
        );
        assert!(futures::poll!(Box::pin(settings.recv())).is_pending());
        assert!(futures::poll!(Box::pin(catalogs.recv())).is_pending());

        let reloaded = runtime.reload_settings(before.revision + 3).await?;
        let Some(StudioProductFrame::Event(event)) = catalogs.recv().await? else {
            anyhow::bail!("catalog reload is required");
        };
        assert_eq!(
            event.kind,
            StudioProductEventKind::ModelCatalogStateChanged(Box::new(model_catalog_state(
                reloaded.catalog
            )))
        );
        assert!(futures::poll!(Box::pin(catalogs.recv())).is_pending());
        let cancel = CancellationToken::new();
        let mut reopened = runtime
            .subscribe_product_topic_until(catalog_topic, cancel.clone())
            .await?;
        let Some(StudioProductFrame::Baseline(baseline)) = reopened.recv().await? else {
            anyhow::bail!("reconnection must read a fresh baseline");
        };
        assert_eq!(baseline.revision, owner.read_catalog()?.revision);
        cancel.cancel();
        assert!(reopened.recv().await?.is_none());
        let mut waiting = Box::pin(catalogs.recv());
        assert!(futures::poll!(&mut waiting).is_pending());
        runtime.shutdown_runtime().await?;
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(5), waiting)
                .await??
                .is_none()
        );
        Ok(())
    }

    fn directory_event(revision: u64) -> StudioProductEventKind {
        StudioProductEventKind::ThreadDirectoryChanged(crate::StudioThreadDirectoryDelta {
            revision,
            updated_at: 1,
            upserted: vec![],
            removed: vec![],
        })
    }

    fn directory_baseline(revision: u64) -> StudioProductBaseline {
        StudioProductBaseline {
            topic: StudioProductTopic::ThreadDirectory,
            revision,
            state: StudioProductBaselineState::ThreadDirectory(Box::new(
                crate::StudioThreadDirectoryPage {
                    state: crate::ObservedResource::ready(
                        revision,
                        1,
                        crate::StudioThreadDirectoryPageData {
                            rows: vec![],
                            next_cursor: None,
                        },
                    ),
                },
            )),
        }
    }

    #[tokio::test]
    async fn failed_or_cancelled_baseline_reclaims_its_registered_topic() -> Result<()> {
        let (_temp, events) = topic_fixture().await?;
        let topic = StudioProductTopic::ThreadDirectory;
        let counts = events.topic_value_channel_count();
        let failed = StudioProductTopicSubscription::open(&events, &topic, async {
            assert_eq!(events.topic_value_channel_count(), counts + 1);
            assert!(!events.topic_signal_registered(&topic));
            anyhow::bail!("baseline read failed");
        })
        .await;
        assert_eq!(
            failed
                .err()
                .context("expected baseline failure")?
                .to_string(),
            "baseline read failed"
        );
        assert_eq!(events.topic_value_channel_count(), counts);
        assert!(!events.topic_signal_registered(&topic));

        let (entered, mut started) = tokio::sync::oneshot::channel();
        let mut opening = Box::pin(StudioProductTopicSubscription::open(
            &events,
            &topic,
            async {
                entered.send(()).unwrap();
                std::future::pending::<Result<StudioProductBaseline>>().await
            },
        ));
        assert!(futures::poll!(opening.as_mut()).is_pending());
        started
            .try_recv()
            .expect("baseline was polled only after registration");
        assert_eq!(events.topic_value_channel_count(), counts + 1);
        assert!(!events.topic_signal_registered(&topic));
        drop(opening);
        assert_eq!(events.topic_value_channel_count(), counts);
        assert!(!events.topic_signal_registered(&topic));
        Ok(())
    }

    #[tokio::test]
    async fn topic_frames_preserve_registration_baseline_lag_and_closed_mapping() -> Result<()> {
        let (_temp, events) = topic_fixture().await?;
        let topic = StudioProductTopic::ThreadDirectory;
        let mut subscription = StudioProductTopicSubscription::open(&events, &topic, async {
            assert_eq!(events.topic_value_channel_count(), 1);
            assert!(!events.topic_signal_registered(&topic));
            // A domain publication occurs while the baseline is being read.
            events.emit(directory_event(2));
            Ok(directory_baseline(1))
        })
        .await?;
        let Some(StudioProductFrame::Baseline(baseline)) = subscription.recv().await? else {
            anyhow::bail!("baseline must be delivered first");
        };
        assert_eq!(baseline.revision, 1);
        let Some(StudioProductFrame::Event(event)) = subscription.recv().await? else {
            anyhow::bail!("publication during baseline read must be retained");
        };
        assert_eq!(event.kind, directory_event(2));
        for revision in 3..=259 {
            events.emit(directory_event(revision));
        }
        assert!(matches!(
            subscription.recv().await?,
            Some(StudioProductFrame::Lagged { topic: actual, dropped: 1 }) if actual == topic
        ));
        for revision in 4..=259 {
            let Some(StudioProductFrame::Event(event)) = subscription.recv().await? else {
                anyhow::bail!("expected retained event");
            };
            assert_eq!(event.kind, directory_event(revision));
        }
        drop(events);
        assert!(
            subscription.recv().await?.is_none(),
            "Closed remains Ok(None)"
        );
        Ok(())
    }

    #[tokio::test]
    async fn child_interactions_topic_tracks_projection_without_activating_child() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let workspace = temp.path().join("workspace");
        tokio::fs::create_dir_all(&workspace).await?;
        let runtime = StudioRuntime::initialize(StudioRuntimeOptions {
            studio_home: Some(home),
            host: StudioHostKind::Test,
            ..StudioRuntimeOptions::desktop()
        })
        .await?;
        let project = runtime.open_project(&workspace).await?;
        let (root_delta, root_session, _) = DirectoryDelta::register_session(
            crate::studio::store::directory::SessionDirectoryUpsert {
                session_id: "interaction-root".into(),
                workspace_id: &project.id,
                title: "root",
                mode: crate::mode::ThreadModeId::auto(),
                workspace_mode: crate::ThreadWorkspaceMode::Local,
                workspace_path: workspace.to_string_lossy().into_owned(),
                role: crate::config::ROOT_AGENT_ROUTE_KEY,
            },
        );
        runtime
            .agent_facility
            .product_events
            .commit_directory(root_delta)
            .await?;
        let root_id = root_session.session_id.clone();
        let topic = StudioProductTopic::ChildInteractions {
            host_thread_id: root_id.clone(),
        };
        let mut subscription = runtime.subscribe_product_topic(topic.clone()).await?;
        let empty = baseline_state(subscription.recv().await?)?;
        assert_eq!(empty.host_thread_id, root_id);
        assert_eq!(empty.state.revision(), 0);
        assert!(matches!(
            &empty.state,
            crate::ObservedResource::Uninitialized(_)
        ));
        assert!(
            empty.state.value().is_none(),
            "directory registration alone cannot publish a committed empty collection"
        );

        let child_id: String = "interaction-child".into();
        runtime
            .agent_facility
            .product_events
            .commit_directory(DirectoryDelta::register_child_agent(
                crate::studio::store::directory::RegisteredChildAgent {
                    agent_id: child_id.clone(),
                    parent_agent_id: root_id.clone(),
                    session_id: root_id.clone(),
                    role: "executor".into(),
                    title: "child".into(),
                    frozen_model: None,
                },
            ))
            .await?;
        assert!(
            runtime
                .session_of(&child_id)
                .and_then(|session| session.thread(&child_id))
                .is_none()
        );
        assert!(
            runtime
                .read_product_baseline(&StudioProductTopic::ChildInteractions {
                    host_thread_id: child_id.clone(),
                })
                .await
                .is_err(),
            "a child cannot masquerade as an interaction host"
        );
        assert!(
            StudioProductTopic::ChildInteractions {
                host_thread_id: " ".into()
            }
            .validate()
            .is_err()
        );

        let mut pending = ThreadSnapshot {
            commit_sequence: 1,
            lifecycle: ThreadLifecycle::Open,
            ..Default::default()
        };
        pending.interactions.insert(
            "question".into(),
            question_record(InteractionState::Pending, 1)?,
        );
        pending.interactions.insert("plan".into(), plan_record()?);
        pending
            .permissions
            .insert("approval".into(), permission_record()?);
        assert!(
            runtime
                .agent_facility
                .product_events
                .update_child_interactions(&child_id, &pending)?
        );
        let published = event_state(subscription.recv().await?)?;
        let pending_interactions = published.state.value().context("pending event")?;
        assert_eq!(pending_interactions.len(), 2);
        assert!(
            pending_interactions
                .iter()
                .all(|interaction| interaction.child_thread_id == child_id)
        );
        assert!(
            pending_interactions
                .iter()
                .any(|interaction| interaction.kind == crate::InteractionKind::UserInput)
        );
        assert!(
            pending_interactions
                .iter()
                .any(|interaction| { interaction.kind == crate::InteractionKind::ToolApproval })
        );
        assert!(
            runtime
                .session_of(&child_id)
                .and_then(|session| session.thread(&child_id))
                .is_none()
        );

        let nonempty = baseline_state(
            runtime
                .subscribe_product_topic(topic.clone())
                .await?
                .recv()
                .await?,
        )?;
        assert_eq!(nonempty.state.value().context("ready baseline")?.len(), 2);
        assert_eq!(nonempty.state.revision(), published.state.revision());

        let mut resolved = pending.clone();
        resolved.commit_sequence = 2;
        resolved
            .interactions
            .insert("question".into(), question_record(resolved_state()?, 2)?);
        resolved.permissions.clear();
        assert!(
            runtime
                .agent_facility
                .product_events
                .update_child_interactions(&child_id, &resolved)?
        );
        let decided = event_state(subscription.recv().await?)?;
        assert!(decided.state.value().context("decision event")?.is_empty());

        let mut pending_again = pending.clone();
        pending_again.commit_sequence = 3;
        assert!(
            runtime
                .agent_facility
                .product_events
                .update_child_interactions(&child_id, &pending_again)?
        );
        let republished = event_state(subscription.recv().await?)?;
        assert_eq!(republished.state.value().context("pending again")?.len(), 2);

        let barrier = Arc::new(Barrier::new(3));
        let bus = runtime.agent_facility.product_events.clone();
        let newer_child = child_id.clone();
        let mut newer = resolved.clone();
        newer.commit_sequence = 4;
        let newer_barrier = barrier.clone();
        let newer_task = tokio::spawn(async move {
            newer_barrier.wait().await;
            bus.update_child_interactions(&newer_child, &newer)
        });
        let bus = runtime.agent_facility.product_events.clone();
        let stale_child = child_id.clone();
        let stale = resolved.clone();
        let stale_barrier = barrier.clone();
        let stale_task = tokio::spawn(async move {
            stale_barrier.wait().await;
            bus.update_child_interactions(&stale_child, &stale)
        });
        barrier.wait().await;
        assert!(newer_task.await??);
        assert!(!stale_task.await??);
        let current = runtime.read_product_baseline(&topic).await?;
        let StudioProductBaselineState::ChildInteractions(current) = current.state else {
            unreachable!("child interaction baseline")
        };
        assert!(
            current
                .state
                .value()
                .context("current projection")?
                .is_empty()
        );
        let raced = event_state(subscription.recv().await?)?;
        assert!(raced.state.value().context("raced event")?.is_empty());

        let mut removable = pending.clone();
        removable.commit_sequence = 5;
        assert!(
            runtime
                .agent_facility
                .product_events
                .update_child_interactions(&child_id, &removable)?
        );
        let _ = event_state(subscription.recv().await?)?;
        // 成员级移除与重新注册经观察侧目录 delta 表达（归档在目录中是会话级终态）。
        runtime
            .agent_facility
            .product_events
            .apply_thread_delta(Vec::new(), vec![child_id.clone()])
            .await?;
        let removed = event_state(subscription.recv().await?)?;
        assert!(
            removed
                .state
                .value()
                .context("member removal event")?
                .is_empty()
        );
        assert!(removed.state.revision() > republished.state.revision());
        assert!(
            runtime
                .session_of(&child_id)
                .and_then(|session| session.thread(&child_id))
                .is_none()
        );

        let child_row = {
            let catalog = runtime.store.catalog();
            let agent = catalog.get_agent(&child_id).context("seeded child row")?;
            let session = catalog
                .get_session(&agent.session_id)
                .context("seeded child session")?;
            crate::studio::records::row_projection(&session, &agent)
        };
        runtime
            .agent_facility
            .product_events
            .apply_thread_delta(vec![child_row], Vec::new())
            .await?;
        let mut before_root_archive = pending;
        before_root_archive.commit_sequence = 6;
        assert!(
            runtime
                .agent_facility
                .product_events
                .update_child_interactions(&child_id, &before_root_archive)?
        );
        let restored = event_state(subscription.recv().await?)?;
        runtime
            .agent_facility
            .product_events
            .commit_directory(DirectoryDelta::archive_sessions(vec![root_id.clone()]))
            .await?;
        let root_archived = event_state(subscription.recv().await?)?;
        assert!(
            root_archived
                .state
                .value()
                .context("root archive event")?
                .is_empty()
        );
        assert!(root_archived.state.revision() > restored.state.revision());
        let retained = runtime
            .agent_facility
            .product_events
            .read_child_interactions_state(&root_id);
        assert_eq!(retained.state.revision(), root_archived.state.revision());

        runtime.shutdown_runtime().await?;
        Ok(())
    }

    fn baseline_state(
        frame: Option<StudioProductFrame>,
    ) -> Result<crate::StudioChildInteractionsState> {
        let StudioProductFrame::Baseline(baseline) = frame.context("missing baseline")? else {
            anyhow::bail!("expected baseline frame")
        };
        let StudioProductBaselineState::ChildInteractions(state) = baseline.state else {
            anyhow::bail!("expected child interaction baseline")
        };
        Ok(*state)
    }

    fn event_state(
        frame: Option<StudioProductFrame>,
    ) -> Result<crate::StudioChildInteractionsState> {
        let StudioProductFrame::Event(event) = frame.context("missing event")? else {
            anyhow::bail!("expected event frame")
        };
        let StudioProductEventKind::ChildInteractionsChanged(state) = event.kind else {
            anyhow::bail!("expected child interaction event")
        };
        Ok(state)
    }

    fn question_record(state: InteractionState, revision: u64) -> Result<InteractionRecord> {
        let questions = vec![UserQuestion {
            id: "provider".into(),
            header: "Provider".into(),
            question: "Which provider should be used?".into(),
            options: None,
        }];
        Ok(InteractionRecord {
            created_at: 10,
            updated_at: 10 + i64::try_from(revision)?,
            continuation_id: None,
            request: InteractionRequest {
                id: "question".into(),
                turn_id: "turn-question".into(),
                payload: OpaquePayload::new(
                    "pl.tool.user-input",
                    1,
                    serde_json::to_string(&questions)?,
                )?,
            },
            revision,
            state,
            extension_mutations: Vec::new(),
        })
    }

    fn resolved_state() -> Result<InteractionState> {
        let resolution = UserInputResolution {
            answers: HashMap::from([(
                "provider".into(),
                UserInputAnswer {
                    answers: vec!["DeepSeek".into()],
                },
            )]),
        };
        Ok(InteractionState::Resolved(InteractionResponse {
            payload: OpaquePayload::new(
                "pl.studio.user-answer",
                1,
                serde_json::to_string(&resolution)?,
            )?,
            context: Vec::new(),
        }))
    }

    fn plan_record() -> Result<InteractionRecord> {
        let plan = "Verify the root-scoped projection.";
        let prompt = crate::plan_tool::PlanConfirmationPrompt {
            question: UserQuestion {
                id: crate::AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID.into(),
                header: "Plan".into(),
                question: plan.into(),
                options: None,
            },
            expected_plan_revision: 1,
            plan_hash: any_agent::context::content_hash(plan.as_bytes()),
            document_version: None,
            created_at: 10,
            presentation: MessagePresentation::Hidden,
        };
        Ok(InteractionRecord {
            created_at: 10,
            updated_at: 10,
            continuation_id: None,
            request: InteractionRequest {
                id: "plan".into(),
                turn_id: "turn-plan".into(),
                payload: OpaquePayload::new(
                    crate::plan_tool::PLAN_CONFIRMATION_FORMAT,
                    1,
                    serde_json::to_string(&prompt)?,
                )?,
            },
            revision: 1,
            state: InteractionState::Pending,
            extension_mutations: Vec::new(),
        })
    }

    fn permission_record() -> Result<PermissionRecord> {
        let arguments = OpaquePayload::new("pl.tool.input", 1, r#"{"path":"/outside"}"#)?;
        Ok(PermissionRecord {
            created_at: 10,
            updated_at: 10,
            response: None,
            id: "approval".into(),
            task_id: "task-approval".into(),
            call_id: "call-approval".into(),
            turn_id: "turn-approval".into(),
            tool_id: "exec".into(),
            revision: 1,
            payload: OpaquePayload::new(
                "pl.studio.tool-approval",
                1,
                serde_json::to_string(&serde_json::json!({
                    "name": "exec",
                    "arguments": arguments,
                    "workingDirectory": "/workspace",
                }))?,
            )?,
            state: PermissionState::Pending,
        })
    }
}
