//! typed 产品 topic 订阅：登记接收者、读取领域基线与帧交付。

use anyhow::Result;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::{
    ProductTopicReceiver, ProductTopicRecvError, StudioError, StudioErrorCode,
    StudioProductBaseline, StudioProductBaselineState, StudioProductEventKind, StudioProductFrame,
    StudioProductTopic,
};

use super::StudioRuntime;
use super::acp_accounts::AcpAccountRuntime;
use super::pull_observation::{PullObservation, PullSignal, PullStep};
use super::settings_api::{
    model_catalog_snapshot, model_catalog_state, read_settings_config_state,
};
use super::statistics::SessionCostsObservation;
use crate::config::ConfigRuntime;
use crate::studio::product_event_bus::{ProductEventBus, ProductTopicSignal};
use crate::studio::storage::calls::CallsStore;
use crate::studio::storage::coordinator::{
    ThreadPersistenceCoordinator, ThreadPersistenceProgress,
};
use crate::studio::storage::write_behind::ThreadWriteBehindWriter;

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
    async fn changed(&mut self) -> Result<(), watch::error::RecvError> {
        tokio::select! {
            result = self.thread.changed() => result,
            result = async {
                match &mut self.source {
                    PersistenceSignalSource::Health(signal) => signal.changed().await,
                    PersistenceSignalSource::Queue(signal) => signal.changed().await,
                }
            } => result,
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
    Topic(ProductTopicSignal),
    Revision(watch::Receiver<u64>),
    Persistence(PersistenceSignal),
}

impl PullSignal for OwnerSignal {
    async fn changed(&mut self) -> Result<(), watch::error::RecvError> {
        match self {
            Self::Topic(signal) => signal.changed().await,
            Self::Revision(signal) => signal.changed().await,
            Self::Persistence(signal) => signal.changed().await,
        }
    }

    fn mark_current(&mut self) {
        match self {
            Self::Topic(signal) => signal.mark_current(),
            Self::Revision(signal) => {
                signal.borrow_and_update();
            }
            Self::Persistence(signal) => signal.mark_current(),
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
    pull: PullObservation<OwnerSignal, LastOwnerCut>,
}

impl OwnerObservation {
    async fn next(&self, topic: &StudioProductTopic) -> Result<Option<StudioProductBaseline>> {
        tokio::select! {
            biased;
            () = self.runtime_closed.cancelled() => Ok(None),
            frame = self.pull.next_async(
                StudioError::new(StudioErrorCode::Busy, "An owner query is already in flight", true),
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
    pull: PullObservation<watch::Receiver<u64>, Option<u64>>,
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
                ),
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

fn cancelled_error(message: &str) -> StudioError {
    StudioError::new(StudioErrorCode::Cancelled, message, false)
}

impl StudioRuntime {
    async fn owner_observation(
        &self,
        topic: &StudioProductTopic,
    ) -> Result<Option<(OwnerQuery, OwnerSignal)>> {
        let events = &self.agent_facility.product_events;
        Ok(match topic {
            StudioProductTopic::AgentDirectory => Some((
                OwnerQuery::AgentDirectory(events.clone()),
                OwnerSignal::Topic(events.subscribe_topic_signal(topic)),
            )),
            StudioProductTopic::SessionAgents { session_id } => Some((
                OwnerQuery::SessionAgents(events.clone(), session_id.clone()),
                OwnerSignal::Topic(events.subscribe_topic_signal(topic)),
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
                OwnerSignal::Topic(events.subscribe_topic_signal(topic)),
            )),
            StudioProductTopic::Skills { workspace_id } => Some((
                OwnerQuery::Skills(self.skills.clone(), workspace_id.clone()),
                OwnerSignal::Topic(events.subscribe_topic_signal(topic)),
            )),
            StudioProductTopic::Recovery => Some((
                OwnerQuery::Recovery(self.recovery.clone()),
                OwnerSignal::Revision(self.recovery.subscribe()),
            )),
            StudioProductTopic::ThreadModeCatalog => Some((
                OwnerQuery::Mode(self.config_runtime.clone()),
                OwnerSignal::Topic(events.subscribe_topic_signal(topic)),
            )),
            StudioProductTopic::Updater => Some((
                OwnerQuery::Updater(self.updater.clone()),
                OwnerSignal::Revision(self.updater.subscribe()),
            )),
            StudioProductTopic::ChildInteractions { host_thread_id } => {
                let signal = events.subscribe_topic_signal(topic);
                self.ensure_root_host(host_thread_id).await?;
                Some((
                    OwnerQuery::ChildInteractions(events.clone(), host_thread_id.clone()),
                    OwnerSignal::Topic(signal),
                ))
            }
            _ => None,
        })
    }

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
                pull: PullObservation::open(signal, None, cancellation.clone()),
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
            let state = read
                .next()
                .await?
                .ok_or_else(|| cancelled_error("Session costs observation closed"))?;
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
        if let Some((query, signal)) = self.owner_observation(&topic).await? {
            let read = Box::new(OwnerObservation {
                query,
                delivery: events.clone(),
                runtime_closed: self.observations.readers_cancellation(),
                pull: PullObservation::open(signal, LastOwnerCut::default(), cancellation.clone()),
            });
            let baseline = read
                .next(&topic)
                .await?
                .ok_or_else(|| cancelled_error("Resource observation closed"))?;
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
            StudioProductTopic::McpCatalog { .. }
            | StudioProductTopic::Lsp
            | StudioProductTopic::Skills { .. }
            | StudioProductTopic::Recovery
            | StudioProductTopic::ThreadModeCatalog
            | StudioProductTopic::Updater
            | StudioProductTopic::Persistence
            | StudioProductTopic::ChildInteractions { .. } => {
                let (query, _) = self
                    .owner_observation(topic)
                    .await?
                    .expect("owner topic produces an observation query");
                query
                    .read(None)
                    .await?
                    .expect("owner topic baseline without previous revision")
            }
            StudioProductTopic::ThreadMcp { thread_id } => StudioProductBaselineState::ThreadMcp(
                Box::new(self.read_thread_mcp(thread_id).await?),
            ),
            StudioProductTopic::ThreadLsp { thread_id } => StudioProductBaselineState::ThreadLsp(
                Box::new(self.read_thread_lsp_state(thread_id).await?),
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
            StudioProductTopic::PersistenceQueue => StudioProductBaselineState::PersistenceQueue(
                Box::new(self.read_persistence_queue_state()),
            ),
            StudioProductTopic::Bots => {
                StudioProductBaselineState::Bots(Box::new(self.bots.snapshot().await))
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
#[path = "product_subscription_tests.rs"]
mod tests;
