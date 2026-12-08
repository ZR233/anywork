//! Per-agent statistics read entrance. Queries delegate to the canonical statistics service of
//! the active runtime; the feed is a managed latest-value subscription retained by the
//! observation scope until close confirms that its producer and sink tasks have stopped.

use crate::api::studio::types::cost::BridgeCostSummary;
use std::sync::atomic::{AtomicBool, Ordering};

use pl_lifecycle::{Managed, ManagedResource};
use tokio::sync::{Mutex, MutexGuard, mpsc};
use tokio_util::sync::CancellationToken;

use super::convert::{
    bridge_agent_history, bridge_agent_key, bridge_agent_snapshot, history_query,
};
use super::types::agent::{
    BridgeAgentKey, BridgeAgentStatisticsFeedEvent, BridgeAgentStatisticsPage,
    BridgeAgentStatisticsSnapshot, BridgeHistoryCursor,
};
use crate::api::studio::bridge_runtime::active_bridge;
use crate::api::studio::subscription::{
    close_failures::CloseFailures,
    error::{close_error, open_error},
    factory::BridgeObservationFactory,
    send_or_cancel,
    task::OwnedTaskSlot,
};
use crate::api::studio::types::BridgeError;
use crate::frb_generated::StreamSink;
use pl_studio_runtime::{AgentStatisticsEvent, AgentStatisticsFeed, StudioRuntime};

/// 按 Agent 的统计快照：已提交材料加可选的最新实时观测，同版本发布。
///
/// 未知 Agent 返回 `NotFound`；存在但无数据返回空快照（未知用量/费用，不伪造零消耗）。
/// 冷查询不激活 Agent、不启动进程。
pub async fn query_agent_statistics(
    agent: BridgeAgentKey,
) -> Result<BridgeAgentStatisticsSnapshot, BridgeError> {
    let bridge = active_bridge().await?;
    query_agent_statistics_on(&bridge.studio, agent).await
}

pub(crate) async fn query_agent_statistics_on(
    runtime: &StudioRuntime,
    agent: BridgeAgentKey,
) -> Result<BridgeAgentStatisticsSnapshot, BridgeError> {
    let snapshot = runtime.query_agent_statistics(agent.try_into()?).await?;
    Ok(bridge_agent_snapshot(&snapshot))
}

/// 只读已保存的费用事实，按币种分组；不访问供应商、不按当前价目表重算。
pub async fn query_agent_cost(agent: BridgeAgentKey) -> Result<BridgeCostSummary, BridgeError> {
    let bridge = active_bridge().await?;
    query_agent_cost_on(&bridge.studio, agent).await
}

pub(crate) async fn query_agent_cost_on(
    runtime: &StudioRuntime,
    agent: BridgeAgentKey,
) -> Result<BridgeCostSummary, BridgeError> {
    let cost = runtime.query_agent_cost(agent.try_into()?).await?;
    Ok((&cost).into())
}

/// 按 Agent 的 keyset 历史页：最新在前，`cursor` 为上一页最后一条，`limit` 默认 64、上限 128。
pub async fn query_agent_statistics_history(
    agent: BridgeAgentKey,
    cursor: Option<BridgeHistoryCursor>,
    limit: Option<u32>,
) -> Result<BridgeAgentStatisticsPage, BridgeError> {
    let bridge = active_bridge().await?;
    query_agent_statistics_history_on(&bridge.studio, agent, cursor, limit).await
}

pub(crate) async fn query_agent_statistics_history_on(
    runtime: &StudioRuntime,
    agent: BridgeAgentKey,
    cursor: Option<BridgeHistoryCursor>,
    limit: Option<u32>,
) -> Result<BridgeAgentStatisticsPage, BridgeError> {
    let query = history_query(cursor, limit)?;
    let page = runtime
        .query_agent_statistics_history(agent.try_into()?, query)
        .await?;
    Ok(bridge_agent_history(&page))
}

/// 打开一个 Agent 的 latest-value 只读订阅：首帧是注册时同 revision 的完整基线，之后只推送
/// 更新的快照；永久删除以 `Deleted` 结束。关闭订阅不取消 Agent、采集或其他订阅。
pub async fn open_agent_statistics_feed(
    agent: BridgeAgentKey,
) -> Result<BridgeAgentStatisticsFeed, BridgeError> {
    let bridge = active_bridge().await?;
    open_agent_statistics_feed_on(&bridge.observation_factory, agent).await
}

pub(crate) async fn open_agent_statistics_feed_on(
    factory: &BridgeObservationFactory,
    agent: BridgeAgentKey,
) -> Result<BridgeAgentStatisticsFeed, BridgeError> {
    let key = agent.try_into()?;
    factory.open_agent_statistics(key).await
}

impl BridgeObservationFactory {
    pub(crate) async fn open_agent_statistics(
        &self,
        agent: pl_studio_statistics::AgentKey,
    ) -> Result<BridgeAgentStatisticsFeed, BridgeError> {
        let source = self.source.clone();
        let key = agent.clone();
        let inner = self
            .scope
            .open("agentStatisticsFeeds", move |shutdown| async move {
                let feed = source.open_agent_statistics_feed(key).await?;
                Ok(BridgeAgentStatisticsFeedInner {
                    agent,
                    feed,
                    shutdown,
                    close_requested: AtomicBool::new(false),
                    events_started: AtomicBool::new(false),
                    producer_cancellation: CancellationToken::new(),
                    event_start: Mutex::new(()),
                    producer: Mutex::new(OwnedTaskSlot::default()),
                    sink: Mutex::new(OwnedTaskSlot::default()),
                    terminal_failures: std::sync::Mutex::new(CloseFailures::default()),
                })
            })
            .await
            .map_err(open_error)?;
        Ok(BridgeAgentStatisticsFeed { inner })
    }
}

/// Managed opaque feed handle. The observation scope retains it until close is confirmed.
pub struct BridgeAgentStatisticsFeed {
    inner: Managed<BridgeAgentStatisticsFeedInner>,
}

pub(crate) struct BridgeAgentStatisticsFeedInner {
    agent: pl_studio_statistics::AgentKey,
    feed: AgentStatisticsFeed,
    shutdown: CancellationToken,
    close_requested: AtomicBool,
    events_started: AtomicBool,
    producer_cancellation: CancellationToken,
    event_start: Mutex<()>,
    producer: Mutex<OwnedTaskSlot>,
    sink: Mutex<OwnedTaskSlot>,
    terminal_failures: std::sync::Mutex<CloseFailures>,
}

struct EventSlots<'a> {
    _event_start: MutexGuard<'a, ()>,
    sink: MutexGuard<'a, OwnedTaskSlot>,
    producer: MutexGuard<'a, OwnedTaskSlot>,
}

impl BridgeAgentStatisticsFeedInner {
    fn ensure_event_admission(&self) -> Result<(), BridgeError> {
        if self.close_requested.load(Ordering::Acquire) || self.shutdown.is_cancelled() {
            self.request_close();
            Err(BridgeError::runtime_stopped())
        } else {
            Ok(())
        }
    }

    async fn reserve_event_slots(&self) -> Result<EventSlots<'_>, BridgeError> {
        let event_start = self.event_start.lock().await;
        self.ensure_event_admission()?;
        // 先取得两个槽，之后启动和登记之间不能再等待或失去 owner。
        let sink = self.sink.lock().await;
        let producer = self.producer.lock().await;
        self.ensure_event_admission()?;
        if self.events_started.swap(true, Ordering::AcqRel) {
            return Err(BridgeError::invalid_argument(
                "agent statistics event stream can only be opened once",
            ));
        }
        Ok(EventSlots {
            _event_start: event_start,
            sink,
            producer,
        })
    }
}

impl ManagedResource for BridgeAgentStatisticsFeedInner {
    type Error = BridgeError;

    fn request_close(&self) {
        if self.close_requested.swap(true, Ordering::AcqRel) {
            return;
        }
        self.producer_cancellation.cancel();
        self.feed.request_close();
    }

    async fn close(&self) -> Result<(), BridgeError> {
        self.request_close();
        // 串行化流的创建与关闭：通过此门后不再安装新任务。
        let event_start = self.event_start.lock().await;
        drop(event_start);
        let (feed, producer, sink) = tokio::join!(
            self.feed.close(),
            async {
                self.producer
                    .lock()
                    .await
                    .join("agent statistics producer task failed")
                    .await
            },
            async {
                self.sink
                    .lock()
                    .await
                    .join("agent statistics sink task failed")
                    .await
            },
        );
        let mut failures = self
            .terminal_failures
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if let Err(error) = feed {
            let error = BridgeError::from(error);
            failures.record("feed", error);
        }
        if let Err(error) = producer {
            failures.record("producer", error);
        }
        if let Err(error) = sink {
            failures.record("sink", error);
        }
        failures.outcome().map_or(Ok(()), Err)
    }
}

impl BridgeAgentStatisticsFeed {
    /// 本订阅观察的 Agent。
    pub fn agent(&self) -> BridgeAgentKey {
        bridge_agent_key(&self.inner.get().agent)
    }

    /// 打开该订阅的有序推送流；每个订阅只能打开一次。producer 与 sink 由观察作用域保留，
    /// 直到 close 确认两个任务都已结束。
    pub async fn events(
        &self,
        sink: StreamSink<BridgeAgentStatisticsFeedEvent>,
    ) -> Result<(), BridgeError> {
        let inner = self.inner.get();
        let mut slots = inner.reserve_event_slots().await?;

        let (sender, mut receiver) = mpsc::channel(1);
        let feed = inner.feed.clone();
        let shutdown = inner.shutdown.clone();
        let cancellation = inner.producer_cancellation.clone();
        let sink_cancellation = cancellation.clone();
        slots.sink.task = Some(tokio::spawn(async move {
            while let Some(event) = receiver.recv().await {
                if sink.add(event).is_err() {
                    // Dart 可能先取消订阅再请求原生关闭。
                    sink_cancellation.cancel();
                    break;
                }
            }
            Ok(())
        }));

        slots.producer.task = Some(tokio::spawn(async move {
            loop {
                let event = tokio::select! {
                    _ = cancellation.cancelled() => None,
                    _ = shutdown.cancelled() => {
                        feed.request_close();
                        cancellation.cancel();
                        None
                    }
                    result = feed.next() => match result {
                        Ok(Some(AgentStatisticsEvent::Snapshot(snapshot))) => {
                            Some(BridgeAgentStatisticsFeedEvent::Snapshot {
                                snapshot: Box::new(bridge_agent_snapshot(&snapshot)),
                            })
                        }
                        Ok(Some(AgentStatisticsEvent::Deleted { agent, revision })) => {
                            Some(BridgeAgentStatisticsFeedEvent::Deleted {
                                agent: bridge_agent_key(&agent),
                                revision,
                            })
                        }
                        Ok(None) => None,
                        Err(error) => {
                            let event = BridgeAgentStatisticsFeedEvent::Failure {
                                error: BridgeError::from(error),
                            };
                            if !send_or_cancel(&cancellation, &sender, event).await
                                && !cancellation.is_cancelled()
                            {
                                return Err(agent_statistics_sink_stopped());
                            }
                            return Ok(());
                        }
                    },
                };
                let Some(event) = event else {
                    let _ = send_or_cancel(
                        &cancellation,
                        &sender,
                        BridgeAgentStatisticsFeedEvent::Closed,
                    )
                    .await;
                    return Ok(());
                };
                if !send_or_cancel(&cancellation, &sender, event).await {
                    return if cancellation.is_cancelled() {
                        Ok(())
                    } else {
                        Err(agent_statistics_sink_stopped())
                    };
                }
            }
        }));
        Ok(())
    }

    /// 同步封闭本订阅，随后由 `close` 等待任务结束并释放受管 owner。
    pub fn request_close(&self) {
        self.inner.request_close();
    }

    /// 封闭准入、取消等待、join 在途任务，再释放受管 owner。失败时保留原句柄以供重试。
    pub async fn close(&self) -> Result<(), BridgeError> {
        self.inner.retry_close().await.map_err(close_error)
    }
}

fn agent_statistics_sink_stopped() -> BridgeError {
    use pl_studio_runtime::{StudioError, StudioErrorCode};
    let mut failure = BridgeError::from(StudioError::new(
        StudioErrorCode::Unavailable,
        "agent statistics sink stopped",
        false,
    ));
    failure.details_json =
        Some(serde_json::json!({"statisticsCloseError": "sinkStopped"}).to_string());
    failure
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::studio::statistics::types::agent::{
        BridgeStatisticsEvidence, BridgeStatisticsRecordKind, BridgeStatisticsSource,
        BridgeStatisticsUnit,
    };
    use crate::api::studio::subscription::factory::tests::Environment;
    use crate::api::studio::types::BridgeErrorCode;
    use anyhow::{Context, Result, ensure};
    use pl_lifecycle::ScopeOwner;
    use std::time::Duration;

    async fn root_agent(env: &Environment) -> Result<BridgeAgentKey> {
        let metadata = env.runtime.observe_thread(env.thread_id.clone())?;
        let frame = metadata.next().await;
        metadata.close().await?;
        let row = frame?
            .and_then(|frame| frame.row)
            .context("fixture root is missing from the thread directory")?;
        Ok(BridgeAgentKey {
            session_id: row.session_id,
            agent_id: row.agent_id,
        })
    }

    #[tokio::test]
    async fn agent_queries_return_the_runtime_statistics_and_reject_unknown_identities()
    -> Result<()> {
        let env = Environment::new().await?;
        let result = async {
            let agent = root_agent(&env).await?;
            let snapshot = query_agent_statistics_on(&env.runtime, agent.clone()).await?;
            ensure!(snapshot.agent == agent);
            ensure!(!snapshot.owner_epoch.is_empty());
            let succeeded = snapshot.totals.native_api_attempts.succeeded;
            ensure!(
                succeeded >= 1,
                "the completed fixture turn left no native attempt"
            );
            let completed = snapshot
                .last_completed
                .as_ref()
                .context("the completed turn left no terminal")?;
            ensure!(completed.unit == BridgeStatisticsUnit::ApiAttempt);
            ensure!(completed.source == BridgeStatisticsSource::NativeApi);
            ensure!(completed.evidence == BridgeStatisticsEvidence::Measured);

            let cost = query_agent_cost_on(&env.runtime, agent.clone()).await?;
            ensure!(cost.standard.coverage.native_attempts.unknown_records <= succeeded);

            use super::super::costs::{
                BridgeCostGroupBy, BridgeCostScope, BridgeCostTimeRange, query_usage_costs_on,
            };
            use crate::api::studio::types::cost::BridgeCostGroupKey;
            let read_costs = |start_utc, end_utc| {
                query_usage_costs_on(
                    &env.runtime,
                    BridgeCostScope::Agent {
                        agent: agent.clone(),
                    },
                    Some(BridgeCostTimeRange { start_utc, end_utc }),
                    Some(BridgeCostGroupBy::Agent),
                )
            };
            let completed_at = completed.completed_at;
            let included = read_costs(completed_at, completed_at + 1).await?;
            assert_eq!(included.groups.len(), 1);
            assert_eq!(
                included.groups[0].key,
                BridgeCostGroupKey::Agent {
                    agent: agent.clone()
                }
            );
            assert_eq!(included.groups[0].costs, included.costs);
            let excluded = read_costs(completed_at - 60, completed_at).await?;
            assert!(excluded.groups.is_empty());
            let invalid = read_costs(completed_at, completed_at).await.unwrap_err();
            assert_eq!(invalid.code, BridgeErrorCode::InvalidArgument);

            // keyset 分页：limit 1 逐页读完，页与页之间无重复；满页总带下一游标，游标之后
            // 没有记录时以空页结束。
            let mut cursor = None;
            let mut seen = std::collections::BTreeSet::new();
            loop {
                let page = query_agent_statistics_history_on(
                    &env.runtime,
                    agent.clone(),
                    cursor.clone(),
                    Some(1),
                )
                .await?;
                if page.items.is_empty() {
                    ensure!(cursor.is_some(), "the first page is never empty");
                    ensure!(page.next_cursor.is_none(), "an empty page ends the history");
                    break;
                }
                ensure!(page.items.len() == 1);
                let item = &page.items[0];
                ensure!(item.kind == BridgeStatisticsRecordKind::Native);
                ensure!(item.observation.unit == BridgeStatisticsUnit::ApiAttempt);
                ensure!(item.observation.source == BridgeStatisticsSource::NativeApi);
                ensure!(seen.insert(item.observation.record_id.clone()));
                match page.next_cursor {
                    Some(next) => cursor = Some(next),
                    None => break,
                }
            }
            ensure!(seen.len() as u64 == succeeded);

            let unknown = query_agent_statistics_on(
                &env.runtime,
                BridgeAgentKey {
                    session_id: agent.session_id.clone(),
                    agent_id: "unknown-agent".into(),
                },
            )
            .await
            .err()
            .context("an unknown agent resolved to statistics")?;
            ensure!(unknown.code == BridgeErrorCode::NotFound);
            let blank = query_agent_statistics_on(
                &env.runtime,
                BridgeAgentKey {
                    session_id: " ".into(),
                    agent_id: agent.agent_id.clone(),
                },
            )
            .await
            .err()
            .context("a blank identity was admitted")?;
            ensure!(blank.code == BridgeErrorCode::InvalidArgument);
            for limit in [0, 129] {
                let invalid = query_agent_statistics_history_on(
                    &env.runtime,
                    agent.clone(),
                    None,
                    Some(limit),
                )
                .await
                .err()
                .context("an out-of-range page limit was admitted")?;
                ensure!(invalid.code == BridgeErrorCode::InvalidArgument);
            }
            Ok(())
        }
        .await;
        env.finish(result).await
    }

    #[tokio::test]
    async fn agent_feed_starts_from_a_baseline_and_close_releases_only_this_subscription()
    -> Result<()> {
        let env = Environment::new().await?;
        let result = async {
            let scope = ScopeOwner::new("bridge", tokio::runtime::Handle::current());
            let factory = BridgeObservationFactory::new(env.runtime.clone(), scope.handle());
            let agent = root_agent(&env).await?;
            let feed = open_agent_statistics_feed_on(&factory, agent.clone()).await?;
            ensure!(feed.agent() == agent);
            let queried = env
                .runtime
                .query_agent_statistics(agent.clone().try_into()?)
                .await?;

            // 首帧是注册时同 revision 的完整基线，而不是增量或空快照。
            let first = tokio::time::timeout(Duration::from_secs(5), feed.inner.get().feed.next())
                .await
                .context("the agent feed did not deliver its baseline")?
                .context("agent statistics feed failed")?
                .context("the agent feed closed before its baseline")?;
            let AgentStatisticsEvent::Snapshot(snapshot) = first else {
                anyhow::bail!("the first agent feed frame was not a snapshot");
            };
            ensure!(snapshot.agent == pl_studio_statistics::AgentKey::try_from(agent.clone())?);
            ensure!(snapshot.totals == queried.totals);
            ensure!(snapshot.revision >= queried.revision);

            // 未知 Agent 不建立订阅；关闭的作用域拒绝新订阅。
            let unknown = match open_agent_statistics_feed_on(
                &factory,
                BridgeAgentKey {
                    session_id: agent.session_id.clone(),
                    agent_id: "unknown-agent".into(),
                },
            )
            .await
            {
                Err(error) => error,
                Ok(_) => anyhow::bail!("an unknown agent received a statistics feed"),
            };
            ensure!(unknown.code == BridgeErrorCode::NotFound);
            let other = open_agent_statistics_feed_on(&factory, agent.clone()).await?;

            // 关闭一个订阅不影响另一个订阅，也不停止业务运行时。
            feed.request_close();
            ensure!(feed.inner.get().feed.next().await?.is_none());
            feed.close().await?;
            let still_open =
                tokio::time::timeout(Duration::from_secs(5), other.inner.get().feed.next())
                    .await
                    .context("the sibling subscription stopped with the closed one")?
                    .context("sibling agent statistics feed failed")?;
            ensure!(matches!(
                still_open,
                Some(AgentStatisticsEvent::Snapshot(_))
            ));
            other.close().await?;
            ensure!(
                env.runtime.runtime_snapshot().await?.state.kind()
                    == pl_studio_runtime::StudioRuntimeStateKind::Ready
            );
            let report = scope
                .close(tokio::time::Instant::now() + Duration::from_secs(5))
                .await;
            ensure!(report.is_clean(), "scope did not close: {report:?}");
            Ok(())
        }
        .await;
        env.finish(result).await
    }
}
