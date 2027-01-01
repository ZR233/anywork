//! 按 Agent 身份的只读查询：只读 `calls.sqlite` 的已提交材料，不读 JSONL。
//!
//! 历史使用与排序一致的账本身份索引。普通统计查询读取智能体已提交的累计主键行和最近终态。
//! Native 回执与 ACP 归一化终态在这里转换为 [`TerminalObservation`]，供历史、迁移与显式分析使用。

use super::*;
use crate::{
    AgentUsageTotals, CostAssessment, CostUnknownReason, Evidence, HistoryCursor, ObservationUnit,
    Outcome, RunCorrelation, Source, StatisticsRecordKind, TerminalObservation, TimingObservation,
    UsageCosts, UsageCounters, UsageReportStatus,
};
use any_agent::context::OpaquePayload;
use pl_model::completion::{InferenceAttemptMetadata, InferenceAttemptOutcome};

/// 用于一次性回填的 Native 线程摘要与 ACP 账本终态。
#[derive(Debug, Default)]
#[cfg(test)]
pub(super) struct AgentTotalsRow {
    /// 账本中每条 ACP 终态的最新 observation（文本估算或 AGY 补全后）。
    pub(crate) acp_terminals: Vec<TerminalObservation>,
}

/// 账本中一行已归一化的终态。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AgentLedgerRow {
    /// 入库 UTC 秒；历史排序键，不是完成时间。
    pub(crate) recorded_at: i64,
    pub(crate) kind: StatisticsRecordKind,
    /// 写入该终态的执行实例；旧记录为 `None`。
    pub(crate) instance_id: Option<String>,
    pub(crate) observation: TerminalObservation,
}

/// 最近一条终态；用于 `last_completed`。
pub(crate) type AgentLatestRow = AgentLedgerRow;

/// 一条历史记录：账本终态或只在性能样本里遗留的旧 ACP 文本估算。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AgentHistoryRow {
    pub(crate) recorded_at: i64,
    pub(crate) kind: StatisticsRecordKind,
    pub(crate) observation: TerminalObservation,
}

/// 一次快照读取的全部材料；同一读事务内得到，身份不存在时 `exists == false`。
#[derive(Debug)]
pub(crate) struct AgentMaterial {
    pub(crate) exists: bool,
    pub(crate) totals: AgentUsageTotals,
    pub(crate) usage_overflow: bool,
    pub(crate) cost_source_gap: bool,
    pub(crate) committed_revision: u64,
    pub(crate) native_thread_usage: Option<Arc<any_agent::thread::UsageSummary>>,
    pub(crate) cost: crate::CostSummary,
    pub(crate) completed: Option<AgentLatestRow>,
    pub(crate) latest_acp_generation: Option<crate::CompletedStatistics>,
    pub(crate) gaps_stale: bool,
    pub(crate) admission_gaps: Vec<crate::AdmissionGapSummary>,
}

/// 账本历史严格位于游标之后的三元组谓词：`(recorded_at DESC, kind ASC, record_id DESC)`。
///
/// 返回 SQL 片段与其绑定值；`kind` 只有三个稳定标签，所以同一秒内的余量只是一个很小的
/// 索引区间，其余是 `recorded_at` 的纯范围读取。
fn after_cursor(cursor: &HistoryCursor) -> (&'static str, Vec<Value>) {
    (
        "(recorded_at<? OR (recorded_at=? AND (kind>? OR (kind=? AND inference_id<?))))",
        vec![
            cursor.recorded_at.into(),
            cursor.recorded_at.into(),
            cursor.kind.label().into(),
            cursor.kind.label().into(),
            cursor.record_id.clone().into(),
        ],
    )
}

/// 该 Agent 在四张身份表与费用状态里是否有任何一行；身份不存在的 Agent 与"存在但无数据"
/// 由此区分。复合查询的 `LIMIT 1` 在首个命中行后停止，每张表都只按身份索引探测。
pub(super) async fn exists(db: &impl ConnectionTrait, agent: &CallAgentKey) -> Result<bool> {
    let row = db
        .query_one_raw(statement(
            "SELECT 1 AS present FROM api_call_ledger WHERE session_id=? AND agent_id=?
             UNION ALL SELECT 1 FROM legacy_call_usage_summary WHERE session_id=? AND agent_id=?
             UNION ALL SELECT 1 FROM legacy_usage_carry WHERE session_id=? AND agent_id=?
             UNION ALL SELECT 1 FROM legacy_performance_evidence WHERE session_id=? AND agent_id=?
             UNION ALL SELECT 1 FROM acp_cost_owners WHERE session_id=? AND agent_id=?
             LIMIT 1",
            [
                agent.session_id.clone().into(),
                agent.agent_id.clone().into(),
                agent.session_id.clone().into(),
                agent.agent_id.clone().into(),
                agent.session_id.clone().into(),
                agent.agent_id.clone().into(),
                agent.session_id.clone().into(),
                agent.agent_id.clone().into(),
                agent.session_id.clone().into(),
                agent.agent_id.clone().into(),
            ]
            .to_vec(),
        ))
        .await?;
    Ok(row.is_some())
}

/// 仅在升级数据库时回放既有事实。
#[cfg(test)]
pub(super) async fn read_agent_totals(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
) -> Result<AgentTotalsRow> {
    let acp_terminals = db
        .query_all_raw(statement(
            "SELECT COALESCE(effective_observation_json,observation_json) AS observation_json FROM api_call_ledger
             WHERE kind='acp' AND session_id=? AND agent_id=?",
            agent_values(agent),
        ))
        .await?
        .iter()
        .map(|row| {
            serde_json::from_str(&row.try_get::<String>("", "observation_json")?)
                .map_err(Into::into)
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(AgentTotalsRow { acp_terminals })
}

/// Rebuild one Agent's selection from indexed facts.
pub(super) async fn agent_cost_reducer_for_query(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    query: &crate::CostQuery<'_>,
) -> Result<(crate::AgentKey, crate::CostReducer)> {
    let state = AgentCostState::load(db, agent, query).await?;
    Ok((state.key, state.reducer))
}

#[cfg(test)]
pub(super) async fn agent_cost_reducer(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
) -> Result<(crate::AgentKey, crate::CostReducer)> {
    agent_cost_reducer_for_query(db, agent, &crate::CostQuery::default()).await
}

pub(super) const COVERAGE_SUFFIX_SQL: &str =
    "SELECT recorded_at,kind,inference_id,run_id,instance_id,
            COALESCE(effective_observation_json,observation_json) AS observation_json
     FROM api_call_ledger WHERE kind='acp' AND session_id=? AND agent_id=?
       AND acp_remote_account=? AND acp_remote_id=?
       AND acp_prompt_start>=? AND acp_prompt_start<?";

const LEDGER_LEASE: &str = "calls-ledger-projection";

/// The execution is the current report lease, if there is one. Ledger facts are
/// already admitted and only need a current lease for their Agent when replayed.
pub(super) struct AgentCostState {
    pub(super) key: crate::AgentKey,
    pub(super) reducer: crate::CostReducer,
    execution: Option<crate::AgentExecutionKey>,
}

impl AgentCostState {
    fn new(key: crate::AgentKey) -> Self {
        Self {
            key,
            reducer: Default::default(),
            execution: None,
        }
    }

    async fn load(
        db: &impl ConnectionTrait,
        agent: &CallAgentKey,
        query: &crate::CostQuery<'_>,
    ) -> Result<Self> {
        let mut state = if agent.agent_id.is_empty() {
            // This synthetic lease never appears as an Agent DTO or in identity columns.
            Self::new(crate::AgentKey {
                session_id: pl_protocol::SessionId::new(&agent.session_id)?,
                agent_id: pl_protocol::AgentId::new("unattributed-calls")?,
            })
        } else {
            Self::load_reports(db, agent).await?
        };
        apply_ledger_terminals(db, agent, query, &mut state).await?;
        Ok(state)
    }

    pub(super) async fn load_reports(
        db: &impl ConnectionTrait,
        agent: &CallAgentKey,
    ) -> Result<Self> {
        let mut state = Self::new(crate::AgentKey {
            session_id: pl_protocol::SessionId::new(&agent.session_id)?,
            agent_id: pl_protocol::AgentId::new(&agent.agent_id)?,
        });
        acp::replay_cost_reports(db, agent, &mut state).await?;
        Ok(state)
    }

    pub(super) async fn load_remote_reports(
        db: &impl ConnectionTrait,
        agent: &CallAgentKey,
        remote: &crate::AcpRemoteSession,
    ) -> Result<Self> {
        let mut state = Self::new(crate::AgentKey {
            session_id: pl_protocol::SessionId::new(&agent.session_id)?,
            agent_id: pl_protocol::AgentId::new(&agent.agent_id)?,
        });
        let mut values = agent_values(agent);
        values.extend([
            remote.account_id.clone().into(),
            remote.external_session_id.clone().into(),
        ]);
        let row = db
            .query_one_raw(statement(
                "SELECT report_head_json FROM acp_cost_owners WHERE session_id=? AND agent_id=?
             AND account_id=? AND external_session_id=?",
                values,
            ))
            .await?;
        if let Some(row) = row {
            let head = serde_json::from_str(&row.try_get::<String>("", "report_head_json")?)?;
            state.reducer = crate::CostReducer::from_report_head(&state.key, remote, head)?;
        }
        Ok(state)
    }

    pub(super) async fn migrate_remote_head(
        db: &impl ConnectionTrait,
        agent: &CallAgentKey,
        remote: &crate::AcpRemoteSession,
    ) -> Result<()> {
        let mut state = Self::new(crate::AgentKey {
            session_id: pl_protocol::SessionId::new(&agent.session_id)?,
            agent_id: pl_protocol::AgentId::new(&agent.agent_id)?,
        });
        acp::replay_remote_reports(db, agent, remote, &mut state).await?;
        acp::write_remote_head(
            db,
            agent,
            remote,
            &state.reducer.report_head(&state.key, remote),
        )
        .await
    }

    pub(super) async fn load_remote_selection(
        db: &impl ConnectionTrait,
        agent: &CallAgentKey,
        remote: &crate::AcpRemoteSession,
        reason: &'static str,
    ) -> Result<cost_material::RemoteCosts> {
        let state = Self::load_remote_reports(db, agent, remote).await?;
        let mut values = agent_values(agent);
        values.extend([
            remote.account_id.clone().into(),
            remote.external_session_id.clone().into(),
        ]);
        let mut blockers = agent_values(agent);
        blockers.push(remote.account_id.clone().into());
        values.extend(blockers);
        values.push(i64::from(!state.reducer.prompt_coverage().is_empty()).into());
        let rows = db
            .query_all_raw(statement(
                "SELECT recorded_at,kind,inference_id,run_id,instance_id,
                    COALESCE(effective_observation_json,observation_json) AS observation_json
             FROM api_call_ledger WHERE kind='acp' AND session_id=? AND agent_id=?
               AND acp_remote_account=? AND acp_remote_id=?
             UNION ALL
             SELECT recorded_at,kind,inference_id,run_id,instance_id,
                    COALESCE(effective_observation_json,observation_json) AS observation_json
             FROM api_call_ledger WHERE kind='acp' AND session_id=? AND agent_id=?
               AND acp_remote_id IS NULL AND (acp_prompt_account=? OR acp_prompt_account IS NULL) AND ?=1",
                values,
            ))
            .await?;
        tracing::debug!(
            operation = "acp_cost_reselect",
            reason,
            returned_rows = rows.len()
        );
        cost_material::RemoteCosts::rebuild(state, remote, &rows)
    }

    pub(super) async fn read_coverage_suffix(
        db: &impl ConnectionTrait,
        agent: &CallAgentKey,
        remote: &crate::AcpRemoteSession,
        suffix: crate::AcpCostInterval,
    ) -> Result<Vec<TerminalObservation>> {
        let mut values = agent_values(agent);
        values.extend([
            remote.account_id.clone().into(),
            remote.external_session_id.clone().into(),
            i64::try_from(suffix.start)?.into(),
            i64::try_from(suffix.end)?.into(),
        ]);
        let rows = db
            .query_all_raw(statement(COVERAGE_SUFFIX_SQL, values))
            .await?;
        tracing::debug!(
            operation = "acp_cost_reselect",
            reason = "extended coverage",
            returned_rows = rows.len()
        );
        rows.iter()
            .map(|row| Ok(ledger_row(row)?.observation))
            .collect()
    }

    pub(super) fn apply_scoped_report(
        &mut self,
        thread_id: pl_protocol::ThreadId,
        report: crate::AcpCostObservation,
        lease_current: bool,
    ) -> Result<bool, crate::StatisticsAdmissionError> {
        let execution = crate::AgentExecutionKey {
            agent: self.key.clone(),
            thread_id,
            instance_id: report.instance_id.clone(),
        };
        self.reducer
            .apply_report_with_lease(&execution, report, lease_current)
    }

    pub(super) fn apply_report(
        &mut self,
        thread_id: pl_protocol::ThreadId,
        report: crate::AcpCostObservation,
    ) -> Result<bool, crate::StatisticsAdmissionError> {
        use crate::{AgentExecutionKey, StatisticsFact};
        let execution = AgentExecutionKey {
            agent: self.key.clone(),
            thread_id,
            instance_id: report.instance_id.clone(),
        };
        // Trying a retired lease still records a stale-execution gap, just as on cold replay.
        if self.reducer.bind_execution(execution.clone()).is_ok() {
            self.execution = Some(execution.clone());
        }
        self.reducer
            .apply(&execution, StatisticsFact::AcpCost(report))
    }

    pub(super) fn apply_terminal(&mut self, terminal: TerminalObservation) -> Result<()> {
        use crate::{AgentExecutionKey, StatisticsFact};
        if self.execution.is_none() {
            let lease = AgentExecutionKey {
                agent: self.key.clone(),
                thread_id: pl_protocol::ThreadId::new(LEDGER_LEASE)?,
                instance_id: LEDGER_LEASE.into(),
            };
            self.reducer.bind_execution(lease.clone())?;
            self.execution = Some(lease);
        }
        self.reducer.apply(
            self.execution
                .as_ref()
                .expect("terminal replay has a lease"),
            StatisticsFact::AcpTerminal(Box::new(terminal)),
        )?;
        Ok(())
    }
}

/// Index the effective account using the same decoder as explicit historical analysis.
pub(super) async fn migrate_cost_accounts(db: &impl ConnectionTrait) -> Result<()> {
    db.execute_unprepared(
        "ALTER TABLE api_call_ledger ADD COLUMN effective_cost_account TEXT;
         ALTER TABLE api_call_ledger ADD COLUMN effective_cost_at INTEGER;
         UPDATE api_call_ledger SET effective_cost_account=COALESCE(acp_prompt_account,acp_remote_account),
             effective_cost_at=json_extract(COALESCE(effective_observation_json,observation_json),'$.completedAt')
             WHERE kind='acp';
         CREATE INDEX api_call_ledger_by_cost_account
             ON api_call_ledger(effective_cost_account,session_id,agent_id,root_thread_id);
         CREATE INDEX api_call_ledger_by_cost_time
             ON api_call_ledger(effective_cost_at,session_id,agent_id,root_thread_id);
         CREATE INDEX acp_cost_reports_by_account ON acp_cost_reports(account_id,session_id,agent_id);
         CREATE INDEX acp_cost_reports_by_time
             ON acp_cost_reports(CAST(json_extract(body,'$.observedAt') AS INTEGER),session_id,agent_id);
         CREATE INDEX acp_cost_reports_rejected_scopes
             ON acp_cost_reports(session_id,agent_id) WHERE rejection IS NOT NULL;",
    ).await?;
    let mut cursor: Option<String> = None;
    loop {
        let rows = db.query_all_raw(statement(
            "SELECT recorded_at,kind,inference_id,run_id,instance_id,billing_json,observation_json
             FROM api_call_ledger WHERE kind='native' AND inference_id>? ORDER BY inference_id LIMIT 512",
            vec![cursor.clone().unwrap_or_default().into()],
        )).await?;
        for row in &rows {
            let terminal = ledger_row(row)?.observation;
            db.execute_raw(statement(
                "UPDATE api_call_ledger SET effective_cost_account=?,effective_cost_at=?
                 WHERE kind='native' AND inference_id=?",
                vec![
                    terminal.account_id.into(),
                    terminal.completed_at.into(),
                    terminal.record_id.clone().into(),
                ],
            ))
            .await?;
            cursor = Some(terminal.record_id);
        }
        if rows.len() < 512 {
            return Ok(());
        }
    }
}

/// Rebuild only direct terminal contributions. Scoped ACP prompts are selected per remote.
pub(super) async fn migration_uncovered_costs(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
) -> Result<Vec<TerminalObservation>> {
    read_uncovered_from(db, agent, "api_call_ledger").await
}

async fn read_uncovered_from(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    relation: &str,
) -> Result<Vec<TerminalObservation>> {
    let (predicate, params) = if agent.agent_id.is_empty() {
        (
            "root_thread_id=? AND session_id IS NULL AND agent_id IS NULL",
            vec![agent.session_id.clone().into()],
        )
    } else {
        (
            "session_id=? AND agent_id=? AND acp_remote_id IS NULL",
            agent_values(agent),
        )
    };
    db.query_all_raw(statement(
        &format!(
            "SELECT recorded_at,kind,inference_id,run_id,instance_id,billing_json,
                    COALESCE(effective_observation_json,observation_json) AS observation_json
             FROM {relation} WHERE {predicate}"
        ),
        params,
    ))
    .await?
    .iter()
    .filter_map(|row| {
        let observation = match ledger_row(row) {
            Ok(row) => row.observation,
            Err(error) => return Some(Err(error)),
        };
        // 生成明细不参与费用归属。
        if observation.unit == crate::ObservationUnit::AcpGeneration {
            return None;
        }
        Some((|| -> Result<TerminalObservation> {
            observation.validate()?;
            Ok(observation)
        })())
    })
    .collect()
}

async fn apply_ledger_terminals(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    query: &crate::CostQuery<'_>,
    state: &mut AgentCostState,
) -> Result<()> {
    // Admission already checked receipt identities; this private lease merely reads them.
    let (predicate, mut values) = if agent.agent_id.is_empty() {
        (
            "root_thread_id=? AND session_id IS NULL AND agent_id IS NULL",
            vec![agent.session_id.clone().into()],
        )
    } else {
        ("session_id=? AND agent_id=?", agent_values(agent))
    };
    // Only ACP prompts can establish or block report coverage. They must
    // participate even outside the selected date/account slice. Native and
    // independent generation charges have no such dependency.
    let mut contribution = String::from("TRUE");
    if let crate::CostScope::Account(account) = query.scope {
        contribution.push_str(" AND effective_cost_account=?");
        values.push(account.into());
    }
    if let Some(time) = &query.time_range {
        contribution.push_str(" AND effective_cost_at>=? AND effective_cost_at<?");
        values.extend([time.start.into(), time.end.into()]);
    }
    let ledger = db
        .query_all_raw(statement(
            &format!(
                "SELECT recorded_at,kind,inference_id,run_id,instance_id,billing_json,compact_receipt,
                COALESCE(effective_observation_json,observation_json) AS observation_json
             FROM call_terminal_read WHERE {predicate}
               AND ((kind='acp' AND agy_generation_index IS NULL) OR ({contribution}))
             ORDER BY recorded_at,kind,inference_id"
            ),
            values,
        ))
        .await?;
    tracing::debug!(operation = "cost_query_ledger", ledger_rows = ledger.len());
    for row in ledger {
        let observation = current_ledger_row(&row)?.observation;
        state.apply_terminal(observation)?;
    }
    Ok(())
}

/// Facts touched by permanent removal or explicit identity backfill of one Thread.
pub(super) async fn read_thread_prompts(
    db: &impl ConnectionTrait,
    thread: &str,
) -> Result<Vec<(CallAgentKey, TerminalObservation)>> {
    db.query_all_raw(statement(
        "SELECT session_id,agent_id,COALESCE(effective_observation_json,observation_json) AS observation_json
         FROM api_call_ledger WHERE kind='acp' AND thread_id=? AND session_id IS NOT NULL
           AND agy_generation_index IS NULL",
        vec![thread.into()],
    )).await?.iter().map(|row| {
        Ok((CallAgentKey::new(
            row.try_get::<String>("", "session_id")?,
            row.try_get::<String>("", "agent_id")?,
        )?, serde_json::from_str(&row.try_get::<String>("", "observation_json")?)?))
    }).collect()
}

/// 最近一条入库的终态；同一记录的迟到补全会原地替换 observation。
///
/// 有已归属生成明细的 ACP 轮次在入账时撤回整轮正文估算，轮次行自身不再带实测速度。展示因此在
/// 同一读事务内按最近 prompt 的 parent 身份取该轮最新一条有效生成明细：源、证据与速率成组来自
/// 同一条明细，输出词元与总响应时长不跨明细配对；轮次的 record id、run、完成时间、结果与费用
/// 保持不变，账本事实与累计用量也不受这次只读投影影响。生成明细按生成索引取最新，不依赖可被
/// 裁剪的性能样本；旧轮次迟到写入的明细只属于旧轮次，不会回退最近完成轮次的展示。
pub(super) async fn read_agent_completed_sample(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
) -> Result<Option<AgentLatestRow>> {
    let Some(mut latest) = latest_round_row(db, agent).await? else {
        return Ok(None);
    };
    let generation = if latest.kind == StatisticsRecordKind::Acp
        && latest.observation.unit == ObservationUnit::AcpPrompt
    {
        latest_valid_generation(db, agent, Some(&latest.observation.record_id)).await?
    } else {
        None
    };
    if let Some(generation) = generation {
        let measured = measured_round(&latest.observation, &generation);
        // 源、证据与速率成组升级；成组后仍给不出有效速率样本时保留轮次原样，
        // 不把实测来源展示成没有速度的读数。
        if crate::terminal_throughput_sample(&measured).is_some() {
            latest.observation = measured;
        }
    }
    Ok(Some(latest))
}

/// 单独读取 ACP 会话的最新实测生成，不等待所属轮次结束。
pub(super) async fn read_latest_acp_generation(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
) -> Result<Option<crate::CompletedStatistics>> {
    Ok(latest_valid_generation(db, agent, None)
        .await?
        .as_ref()
        .map(crate::CompletedStatistics::from_terminal))
}

/// 单批读取的生成明细条数；常规首批即命中有效明细，无效时才按索引降序继续翻页。
const GENERATION_PAGE: i64 = 4;

/// 该轮次或会话最新一条能成对给出实测速率的生成明细；按生成索引降序 keyset 有界分页，
/// 不读可裁剪的性能样本，也不整轮拉回全部明细正文。
async fn latest_valid_generation(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    parent_record_id: Option<&str>,
) -> Result<Option<TerminalObservation>> {
    let mut scope_values = agent_values(agent);
    let scope = if let Some(parent) = parent_record_id {
        scope_values.push(parent.into());
        "acp_parent_record_id=?"
    } else {
        // 先用 Agent 索引定位最近的外部会话，再按会话内的生成序号倒序查询。
        // 修订和迟写顺序都不能让较旧的生成覆盖新读数。
        scope_values.extend(agent_values(agent));
        "(agy_account_id,agy_conversation_id)=(
            SELECT agy_account_id,agy_conversation_id FROM api_call_ledger
            WHERE session_id=? AND agent_id=? AND kind='acp' AND agy_generation_index IS NOT NULL
            ORDER BY recorded_at DESC, inference_id DESC LIMIT 1
        )"
    };
    // 首批不设上界，索引恰为 i64::MAX 的明细不会漏；之后严格小于本批最小索引，不重复也不跳行。
    let mut upper: Option<i64> = None;
    loop {
        let predicate = if upper.is_some() {
            " AND agy_generation_index<?"
        } else {
            ""
        };
        let mut values = scope_values.clone();
        if let Some(upper) = upper {
            values.push(upper.into());
        }
        values.push(GENERATION_PAGE.into());
        let rows = db
            .query_all_raw(statement(
                &format!(
                    "SELECT agy_generation_index,
                            COALESCE(effective_observation_json,observation_json) AS observation_json
                     FROM api_call_ledger WHERE kind='acp' AND session_id=? AND agent_id=?
                       AND {scope} AND agy_generation_index IS NOT NULL{predicate}
                     ORDER BY agy_generation_index DESC LIMIT ?"
                ),
                values,
            ))
            .await?;
        if rows.is_empty() {
            return Ok(None);
        }
        let mut next: Option<i64> = None;
        for row in &rows {
            let index: i64 = row.try_get("", "agy_generation_index")?;
            next = Some(next.map_or(index, |current| current.min(index)));
            let observation: TerminalObservation =
                serde_json::from_str(&row.try_get::<String>("", "observation_json")?)?;
            if is_measured_generation(&observation) {
                return Ok(Some(observation));
            }
        }
        if i64::try_from(rows.len())? < GENERATION_PAGE {
            // 本批已是最后一页：没有更早的明细可退回。
            return Ok(None);
        }
        let Some(next) = next else {
            return Ok(None);
        };
        upper = Some(next);
    }
}

fn is_measured_generation(observation: &TerminalObservation) -> bool {
    observation.unit == ObservationUnit::AcpGeneration
        && observation.source == Source::AgYLog
        && observation.evidence == Evidence::Measured
        && crate::terminal_throughput_sample(observation).is_some()
}

/// 轮次的展示投影：身份、run、时间、结果与费用沿用轮次，源、证据与速率成组取自同一条明细。
fn measured_round(
    round: &TerminalObservation,
    generation: &TerminalObservation,
) -> TerminalObservation {
    TerminalObservation {
        source: generation.source,
        evidence: generation.evidence,
        usage_status: generation.usage_status,
        usage: generation.usage,
        timing: generation.timing,
        ..round.clone()
    }
}

/// 最近一条入库的轮次终态；同秒轮次按数值顺序取最大序号，生成明细不参与轮次选择。
async fn latest_round_row(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
) -> Result<Option<AgentLedgerRow>> {
    // 生成明细是轮次的内部调用，不是「最近完成的 prompt」；但同秒轮次仍按数值顺序取最大序号。
    const NOT_GENERATION: &str = " AND NOT (kind='acp' AND COALESCE(json_extract(
            COALESCE(effective_observation_json,observation_json),'$.unit'),'')='acpGeneration')";
    let row = db
        .query_one_raw(statement(
            &format!(
                "SELECT recorded_at,kind,inference_id,run_id,instance_id,COALESCE(effective_observation_json,observation_json) AS observation_json,billing_json,compact_receipt
                 FROM call_terminal_read WHERE session_id=? AND agent_id=?{NOT_GENERATION}
                 ORDER BY recorded_at DESC,kind,inference_id DESC LIMIT 1"
            ),
            agent_values(agent),
        ))
        .await?;
    let Some(latest) = row.as_ref().map(current_ledger_row).transpose()? else {
        return Ok(None);
    };
    let Some(instance) = latest.instance_id.as_deref() else {
        return Ok(Some(latest));
    };
    let prefix = format!("acp:{instance}:");
    if latest.kind != StatisticsRecordKind::Acp
        || latest
            .observation
            .record_id
            .strip_prefix(&prefix)
            .and_then(|sequence| sequence.parse::<u64>().ok())
            .is_none()
    {
        return Ok(Some(latest));
    }
    // 十进制轮次按位数再按字节排序，覆盖完整 u64 范围。只查该 Agent 在同秒同
    // 执行实例的索引段，历史游标仍沿用原排序。
    let mut values = agent_values(agent);
    values.extend([
        latest.recorded_at.into(),
        prefix.into(),
        format!("acp:{instance};").into(),
        instance.to_owned().into(),
    ]);
    let row = db
        .query_one_raw(statement(
            &format!(
                "SELECT recorded_at,kind,inference_id,run_id,instance_id,COALESCE(effective_observation_json,observation_json) AS observation_json,billing_json,compact_receipt
                 FROM call_terminal_read WHERE session_id=? AND agent_id=? AND recorded_at=?
                   AND kind='acp' AND inference_id>=? AND inference_id<? AND instance_id=?{NOT_GENERATION}
                 ORDER BY length(inference_id) DESC,inference_id DESC LIMIT 1"
            ),
            values,
        ))
        .await?;
    Ok(Some(
        row.as_ref()
            .map(current_ledger_row)
            .transpose()?
            .unwrap_or(latest),
    ))
}

/// Keyset 历史：`(recorded_at DESC, kind ASC, record_id DESC)`，每页最多 `limit` 条。
///
/// 账本行与遗留的 ACP 文本估算样本各取最多 `limit` 条后归并；遗留样本只在不存在同 key
/// 账本记录时出现，标为 `legacy`，且永远不计入真实调用数。游标两侧都是索引范围读取，
/// 不扫描其他 Agent 的行，也不读取 JSONL。
#[cfg(test)]
pub(super) async fn read_agent_history(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    cursor: Option<&HistoryCursor>,
    limit: u32,
) -> Result<Vec<AgentHistoryRow>> {
    Ok(
        read_agent_history_filtered(db, agent, cursor, limit, false, None)
            .await?
            .0,
    )
}

/// Keyset history query with optional `missing_only` and `field` diagnostic filters.
///
/// Uses the existing `api_call_ledger_by_agent` keyset index in bounded pages so callers can
/// drill straight to offending calls without adding any offset scan or payload copy.
pub(super) async fn read_agent_history_filtered(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    cursor: Option<&HistoryCursor>,
    limit: u32,
    missing_only: bool,
    field: Option<crate::UsageField>,
) -> Result<(Vec<AgentHistoryRow>, bool)> {
    let filtering = missing_only || field.is_some();
    let target = limit as usize;
    let mut matched = Vec::with_capacity(target);
    let mut current_cursor = cursor.cloned();
    // Bounded page size prevents unbounded memory while draining through clean rows.
    let batch_limit = if filtering {
        crate::MAX_HISTORY_LIMIT
    } else {
        limit
            .saturating_add(1)
            .min(crate::MAX_HISTORY_LIMIT.saturating_add(1))
    };
    loop {
        let page = read_history_page(db, agent, current_cursor.as_ref(), batch_limit).await?;
        let exhausted = page.len() < batch_limit as usize;
        if page.is_empty() {
            return Ok((matched, false));
        }
        let mut last_scanned: Option<HistoryCursor> = None;
        for row in page {
            last_scanned = Some(HistoryCursor {
                recorded_at: row.recorded_at,
                kind: row.kind,
                record_id: row.observation.record_id.clone(),
            });
            let keep = if !filtering {
                true
            } else {
                let issues = &row.observation.field_issues;
                match field {
                    Some(target_field) => issues.iter().any(|issue| issue.field == target_field),
                    None => !issues.is_empty(),
                }
            };
            if keep {
                if matched.len() >= target {
                    return Ok((matched, true));
                }
                matched.push(row);
            }
        }
        if exhausted {
            return Ok((matched, false));
        }
        current_cursor = last_scanned;
    }
}

async fn read_history_page(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    cursor: Option<&HistoryCursor>,
    limit: u32,
) -> Result<Vec<AgentHistoryRow>> {
    let (ledger_sql, ledger_values) = ledger_history_query(agent, cursor, limit);
    let ledger = db
        .query_all_raw(statement(&ledger_sql, ledger_values))
        .await?
        .iter()
        .map(|row| current_ledger_row(row).map(AgentHistoryRow::from))
        .collect::<Result<Vec<_>>>()?;
    let (legacy_sql, legacy_values) = legacy_history_query(agent, cursor, limit);
    let legacy = db
        .query_all_raw(statement(&legacy_sql, legacy_values))
        .await?
        .iter()
        .map(legacy_estimate_row)
        .collect::<Result<Vec<_>>>()?;
    let mut rows = ledger;
    rows.extend(legacy);
    // 两个来源各自有序；归并后按同一键排序并截断，稳定且无重复。
    rows.sort_by(|left, right| {
        right
            .recorded_at
            .cmp(&left.recorded_at)
            .then(left.kind.cmp(&right.kind))
            .then_with(|| right.observation.record_id.cmp(&left.observation.record_id))
    });
    rows.truncate(limit as usize);
    Ok(rows)
}

const LEDGER_HISTORY: &str =
    "SELECT recorded_at,kind,inference_id,run_id,instance_id,COALESCE(effective_observation_json,observation_json) AS observation_json,billing_json,compact_receipt
     FROM call_terminal_read WHERE session_id=? AND agent_id=?";
const LEDGER_ORDER: &str = "
     ORDER BY recorded_at DESC,kind,inference_id DESC LIMIT ?";

/// 账本历史页的 SQL 与绑定值；与 `api_call_ledger_by_agent` 的列序一致。
fn ledger_history_query(
    agent: &CallAgentKey,
    cursor: Option<&HistoryCursor>,
    limit: u32,
) -> (String, Vec<Value>) {
    let (predicate, cursor_values) = match cursor {
        Some(cursor) => {
            let (predicate, values) = after_cursor(cursor);
            (format!(" AND {predicate}"), values)
        }
        None => (String::new(), Vec::new()),
    };
    let mut values = agent_values(agent);
    values.extend(cursor_values);
    values.push(i64::from(limit).into());
    (format!("{LEDGER_HISTORY}{predicate}{LEDGER_ORDER}"), values)
}

/// 遗留估算页的 SQL 与绑定值；`performance_samples_by_agent` 覆盖过滤与排序。
fn legacy_history_query(
    agent: &CallAgentKey,
    cursor: Option<&HistoryCursor>,
    limit: u32,
) -> (String, Vec<Value>) {
    let (predicate, cursor_values) = match cursor {
        Some(cursor) => legacy_after_cursor(cursor),
        None => (String::new(), Vec::new()),
    };
    let mut values = agent_values(agent);
    values.extend(cursor_values);
    values.push(i64::from(limit).into());
    (
        format!(
            "SELECT s.completed_at,s.thread_id,s.call_id,s.account_id,s.account_display_name,s.model_id,
                    s.effort,s.output_tokens,s.response_millis,s.usage_status
             FROM legacy_performance_evidence s
             WHERE s.session_id=? AND s.agent_id=? AND s.source='{}'
               AND NOT EXISTS (SELECT 1 FROM api_call_ledger l
                               WHERE l.kind IN ('acp','native') AND l.inference_id=s.call_id){}
             ORDER BY s.completed_at DESC,s.call_id DESC LIMIT ?",
            performance::SOURCE_ACP_TEXT_ESTIMATE,
            predicate
        ),
        values,
    )
}

/// 遗留估算固定排在 `legacy`：游标为 `acp` 时同秒的估算仍在之后，游标为 `native` 时同秒
/// 的估算已在之前。
fn legacy_after_cursor(cursor: &HistoryCursor) -> (String, Vec<Value>) {
    match cursor.kind {
        StatisticsRecordKind::Acp => (
            " AND (s.completed_at<=?)".to_owned(),
            vec![cursor.recorded_at.into()],
        ),
        StatisticsRecordKind::LegacyEstimate => (
            " AND (s.completed_at<? OR (s.completed_at=? AND s.call_id<?))".to_owned(),
            vec![
                cursor.recorded_at.into(),
                cursor.recorded_at.into(),
                cursor.record_id.clone().into(),
            ],
        ),
        StatisticsRecordKind::Native => (
            " AND (s.completed_at<?)".to_owned(),
            vec![cursor.recorded_at.into()],
        ),
    }
}

pub(super) use crate::ledger::identity::agent_values;

/// 四张身份表中仍无归属的 thread；启动时由目录 owner 的明确映射回填。
pub(super) async fn read_unattributed_threads(db: &impl ConnectionTrait) -> Result<Vec<String>> {
    let rows = db
        .query_all_raw(statement(
            "SELECT DISTINCT thread_id FROM api_call_ledger WHERE session_id IS NULL
             UNION SELECT DISTINCT thread_id FROM legacy_call_usage_summary WHERE session_id IS NULL
             UNION SELECT DISTINCT thread_id FROM legacy_usage_carry WHERE session_id IS NULL
             UNION SELECT DISTINCT thread_id FROM legacy_usage_carry WHERE session_id IS NULL
             UNION SELECT DISTINCT thread_id FROM legacy_performance_evidence WHERE session_id IS NULL",
            vec![],
        ))
        .await?;
    rows.iter()
        .map(|row| row.try_get("", "thread_id").map_err(Into::into))
        .collect()
}

type DecodedNative = (
    TerminalObservation,
    Option<bool>,
    Option<pl_model::runtime::ModelSubAttemptReceipt>,
);

/// Historical opaque originals may be from a producer we can no longer
/// decode. Preserve that lack of evidence instead of guessing its contents.
pub(super) fn native_row_decoded(row: &QueryResult) -> Result<DecodedNative> {
    let inference_id: String = row.try_get("", "inference_id")?;
    let run_id: Option<String> = row.try_get("", "run_id")?;
    let recorded_at: i64 = row.try_get("", "recorded_at")?;
    let billing_json: Option<String> = row.try_get("", "billing_json")?;
    let receipt = billing_json
        .as_deref()
        .and_then(|json| serde_json::from_str::<OpaquePayload>(json).ok());
    let Some(payload) = receipt else {
        return Ok((
            legacy_unknown_terminal(inference_id, run_id, recorded_at),
            None,
            None,
        ));
    };
    if matches!(payload.version(), 1 | 2) {
        return match legacy_native_terminal_with_flag(
            &payload,
            &inference_id,
            run_id.clone(),
            recorded_at,
        ) {
            Ok((obs, is_terminal)) => Ok((obs, is_terminal, None)),
            Err(error) => {
                tracing::warn!(
                    %error,
                    record = %inference_id,
                    "legacy native ledger row is not decodable"
                );
                Ok((
                    legacy_unknown_terminal(inference_id, run_id, recorded_at),
                    None,
                    None,
                ))
            }
        };
    }
    match pl_model::runtime::model_saved_sub_attempt_receipt(&payload) {
        Ok(receipt) if receipt.billing.inference_id == inference_id => {
            let is_terminal = receipt
                .billing
                .attempt
                .as_ref()
                .map(|attempt| attempt.usage_is_terminal);
            let mut obs = native_receipt_terminal(&receipt, run_id);
            obs.populate_field_issues(is_terminal);
            Ok((obs, is_terminal, Some(receipt)))
        }
        Ok(_) => {
            tracing::warn!(
                record = %inference_id,
                "ledger receipt identity does not match its payload"
            );
            Ok((
                legacy_unknown_terminal(inference_id, run_id, recorded_at),
                None,
                None,
            ))
        }
        Err(error) => {
            tracing::warn!(
                %error,
                record = %inference_id,
                "native ledger row is not a decodable receipt"
            );
            Ok((
                legacy_unknown_terminal(inference_id, run_id, recorded_at),
                None,
                None,
            ))
        }
    }
}

/// Current compact rows must be reconstructible. An invalid view or corrupt
/// current row is a read failure, not an apparently successful zero-usage read.
pub(super) fn current_native_row_decoded(row: &QueryResult) -> Result<DecodedNative> {
    if !row.try_get::<bool>("", "compact_receipt")? {
        return native_row_decoded(row);
    }
    let inference_id: String = row.try_get("", "inference_id")?;
    let payload = serde_json::from_str(&row.try_get::<String>("", "billing_json")?)
        .with_context(|| format!("invalid compact Native receipt envelope for {inference_id}"))?;
    let receipt = pl_model::runtime::model_saved_sub_attempt_receipt(&payload)?;
    ensure!(
        receipt.billing.inference_id == inference_id,
        "compact Native receipt identity differs from its ledger key"
    );
    let terminal = native_receipt_terminal(&receipt, row.try_get("", "run_id")?);
    let is_terminal = receipt
        .billing
        .attempt
        .as_ref()
        .map(|attempt| attempt.usage_is_terminal);
    Ok((terminal, is_terminal, Some(receipt)))
}

pub(super) fn native_row_with_terminal(
    row: &QueryResult,
) -> Result<(TerminalObservation, Option<bool>)> {
    let (obs, is_terminal, _) = native_row_decoded(row)?;
    Ok((obs, is_terminal))
}

/// 账本行 → 归一化终态。ACP 行直接解码已版本化的 observation；Native 行从原始回执派生，
/// 不重复持久化第二份正文，并核对账本身份。
pub(super) fn ledger_row(row: &QueryResult) -> Result<AgentLedgerRow> {
    ledger_row_with(row, native_row_decoded)
}

fn current_ledger_row(row: &QueryResult) -> Result<AgentLedgerRow> {
    ledger_row_with(row, current_native_row_decoded)
}

fn ledger_row_with(
    row: &QueryResult,
    decode_native: fn(&QueryResult) -> Result<DecodedNative>,
) -> Result<AgentLedgerRow> {
    let kind: String = row.try_get("", "kind")?;
    let inference_id: String = row.try_get("", "inference_id")?;
    let recorded_at: i64 = row.try_get("", "recorded_at")?;
    let (kind, observation) = match kind.as_str() {
        "acp" => {
            let json: String = row
                .try_get::<Option<String>>("", "observation_json")?
                .context("ACP ledger row is missing its observation")?;
            let mut observation: TerminalObservation = serde_json::from_str(&json)?;
            ensure!(
                observation.record_id == inference_id,
                "ACP ledger row {inference_id} carries observation {}",
                observation.record_id
            );
            observation.populate_field_issues(None);
            (StatisticsRecordKind::Acp, observation)
        }
        "native" => {
            let (observation, _, _) = decode_native(row)?;
            (StatisticsRecordKind::Native, observation)
        }
        other => bail!("unsupported ledger kind {other}"),
    };
    Ok(AgentLedgerRow {
        recorded_at,
        kind,
        instance_id: row.try_get("", "instance_id")?,
        observation,
    })
}

impl From<AgentLedgerRow> for AgentHistoryRow {
    fn from(row: AgentLedgerRow) -> Self {
        Self {
            recorded_at: row.recorded_at,
            kind: row.kind,
            observation: row.observation,
        }
    }
}

/// Project frozen Native receipt facts without re-evaluating against today's tariffs.
pub(super) fn native_terminal(
    payload: &OpaquePayload,
    inference_id: &str,
    run_id: Option<String>,
    recorded_at: i64,
) -> Result<TerminalObservation> {
    if matches!(payload.version(), 1 | 2) {
        return legacy_native_terminal_with_flag(payload, inference_id, run_id, recorded_at)
            .map(|(obs, _)| obs);
    }
    let receipt = pl_model::runtime::model_saved_sub_attempt_receipt(payload)?;
    ensure!(
        receipt.billing.inference_id == inference_id,
        "ledger receipt identity {inference_id} does not match its payload"
    );
    Ok(native_receipt_terminal(&receipt, run_id))
}

pub(super) fn native_receipt_terminal(
    receipt: &pl_model::runtime::ModelSubAttemptReceipt,
    run_id: Option<String>,
) -> TerminalObservation {
    let billing = &receipt.billing;
    let (sent_model, reported_model) = match &billing.model_observation {
        Some(observation) => (
            Some(observation.sent_model.clone()),
            observation.reported_model.clone(),
        ),
        None => (None, None),
    };
    let usage = &billing.accounting.usage;
    let mut costs = billing.accounting.costs.clone();
    if billing
        .billing_context
        .as_ref()
        .is_some_and(|context| context.model_identity.provider_id() == "unresolved")
    {
        costs.standard = CostAssessment::unknown(CostUnknownReason::UnknownModel);
    }
    let mut terminal = TerminalObservation {
        record_id: billing.inference_id.clone(),
        unit: ObservationUnit::ApiAttempt,
        source: Source::NativeApi,
        outcome: attempt_outcome(billing.attempt.as_ref()),
        completed_at: billing.recorded_at,
        purpose: billing.purpose.clone(),
        account_id: (!billing.account_id.is_empty()).then(|| billing.account_id.clone()),
        account_name: billing.account_display_name.clone(),
        configured_model: billing.model_id.clone(),
        sent_model,
        reported_model,
        effort: billing.effort.clone(),
        requested_service_tier: billing.requested_service_tier.clone(),
        correlation: RunCorrelation {
            turn_id: receipt.turn_id.clone(),
            run_id,
        },
        call_count: None,
        usage: usage_counters(usage),
        timing: timing_observation(billing.timing),
        usage_status: crate::usage_report_status(pl_model::model::usage::analyze(usage).status),
        evidence: Evidence::Measured,
        costs,
        acp_cost_scope: None,
        field_issues: Vec::new(),
    };
    let is_terminal = billing
        .attempt
        .as_ref()
        .map(|attempt| attempt.usage_is_terminal);
    terminal.populate_field_issues(is_terminal);
    terminal
}

fn legacy_native_terminal_with_flag(
    payload: &OpaquePayload,
    inference_id: &str,
    run_id: Option<String>,
    recorded_at: i64,
) -> Result<(TerminalObservation, Option<bool>)> {
    use pl_model::runtime::decode_legacy_sub_attempt_receipt;

    let receipt = decode_legacy_sub_attempt_receipt(payload)?;
    let billing = receipt.billing;
    ensure!(
        billing.inference_id == inference_id,
        "ledger receipt identity {inference_id} does not match its legacy payload"
    );
    let mut terminal = legacy_unknown_terminal(billing.inference_id, run_id, recorded_at);
    terminal.correlation.turn_id = receipt.turn_id;
    terminal.source = Source::NativeApi;
    terminal.evidence = Evidence::Measured;
    let metadata = billing.metadata;
    let field = |name: &str| metadata.get(name).map(Box::as_ref);
    let attempt: Option<InferenceAttemptMetadata> = decode_field(field("attempt"))?;
    let is_terminal = attempt.as_ref().map(|attempt| attempt.usage_is_terminal);
    terminal.outcome = attempt_outcome(attempt.as_ref());
    terminal.completed_at = decode_field(field("recordedAt"))?.unwrap_or(recorded_at);
    terminal.purpose = decode_field(field("purpose"))?;
    terminal.account_id = decode_field::<String>(field("accountId"))?.filter(|id| !id.is_empty());
    terminal.account_name = decode_field(field("accountDisplayName"))?;
    terminal.configured_model = decode_field(field("modelId"))?;
    if let Some(observation) =
        decode_field::<crate::InferenceModelObservation>(field("modelObservation"))?
    {
        terminal.sent_model = Some(observation.sent_model);
        terminal.reported_model = observation.reported_model;
    }
    terminal.effort = decode_field(field("effort"))?;
    terminal.requested_service_tier = decode_field(field("requestedServiceTier"))?;
    terminal.timing = timing_observation(decode_field(field("timing"))?);
    terminal.usage = usage_counters(&billing.accounting.usage);
    terminal.usage_status = crate::usage_report_status(
        pl_model::model::usage::analyze(&billing.accounting.usage).status,
    );
    terminal.costs = pl_model_wire::completion::legacy_billing::legacy_receipt_costs(
        &billing.accounting.pricing,
    );
    terminal.populate_field_issues(is_terminal);
    Ok((terminal, is_terminal))
}

fn decode_field<T: serde::de::DeserializeOwned>(
    field: Option<&serde_json::value::RawValue>,
) -> Result<Option<T>> {
    match field {
        Some(field) => Ok(serde_json::from_str(field.get())?),
        None => Ok(None),
    }
}

fn attempt_outcome(attempt: Option<&InferenceAttemptMetadata>) -> Outcome {
    match attempt.map(|attempt| attempt.outcome) {
        Some(InferenceAttemptOutcome::Succeeded) => Outcome::Succeeded,
        Some(InferenceAttemptOutcome::Failed) => Outcome::Failed,
        Some(InferenceAttemptOutcome::Cancelled) => Outcome::Cancelled,
        None => Outcome::Unknown,
    }
}

fn usage_counters(usage: &crate::UsageReport) -> UsageCounters {
    UsageCounters {
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        cache_read_tokens: usage.cache_read_tokens,
        cache_write_tokens: usage.cache_write_tokens,
        reasoning_tokens: usage.reasoning_tokens,
        total_tokens: usage.total_tokens,
    }
}

fn timing_observation(timing: Option<crate::InferenceTiming>) -> TimingObservation {
    timing.map_or_else(TimingObservation::default, |timing| TimingObservation {
        ttft_millis: timing.ttft_millis,
        decode_millis: timing.decode_millis,
        response_millis: Some(timing.response_millis),
        first_output_source: timing.first_output_source,
    })
}

/// 无法解码的旧账本行：身份与入库时间保留，其余事实全部未知；用量状态沿用旧行的
/// `legacyUnknown` 口径，永远不进入性能或费用统计。
pub(super) fn legacy_unknown_terminal(
    record_id: String,
    run_id: Option<String>,
    recorded_at: i64,
) -> TerminalObservation {
    let mut terminal = TerminalObservation {
        record_id,
        unit: ObservationUnit::ApiAttempt,
        source: Source::LegacyUnknown,
        outcome: Outcome::Unknown,
        completed_at: recorded_at,
        purpose: None,
        account_id: None,
        account_name: None,
        configured_model: None,
        sent_model: None,
        reported_model: None,
        effort: None,
        requested_service_tier: None,
        correlation: RunCorrelation {
            turn_id: None,
            run_id,
        },
        call_count: None,
        usage: UsageCounters::default(),
        timing: TimingObservation {
            first_output_source: crate::FirstOutputSource::Unobserved,
            ..Default::default()
        },
        usage_status: UsageReportStatus::LegacyUnknown,
        evidence: Evidence::Unknown,
        costs: UsageCosts {
            standard: CostAssessment::unknown(CostUnknownReason::LegacyUnknown),
            actual: CostAssessment::unknown(CostUnknownReason::LegacyUnknown),
        },
        acp_cost_scope: None,
        field_issues: Vec::new(),
    };
    terminal.populate_field_issues(None);
    terminal
}

/// 旧 ACP 文本估算样本 → 终态：只是估算，用量状态沿用样本记录，来源与证据明确标为估算。
fn legacy_estimate_row(row: &QueryResult) -> Result<AgentHistoryRow> {
    let usage_status: any_agent::usage::UsageStatus =
        serde_json::from_value(serde_json::Value::String(row.try_get("", "usage_status")?))?;
    Ok(AgentHistoryRow {
        recorded_at: row.try_get("", "completed_at")?,
        kind: StatisticsRecordKind::LegacyEstimate,
        observation: TerminalObservation {
            record_id: row.try_get("", "call_id")?,
            unit: ObservationUnit::AcpPrompt,
            source: Source::AcpTextEstimate,
            outcome: Outcome::Succeeded,
            completed_at: row.try_get("", "completed_at")?,
            purpose: Some(performance::ACP_TEXT_ESTIMATE.into()),
            account_id: Some(
                row.try_get::<Option<String>>("", "account_id")?
                    .unwrap_or_default(),
            )
            .filter(|account| !account.is_empty()),
            account_name: row.try_get("", "account_display_name")?,
            configured_model: row.try_get("", "model_id")?,
            sent_model: None,
            reported_model: None,
            effort: row.try_get("", "effort")?,
            requested_service_tier: Some("notApplicable".into()),
            correlation: RunCorrelation::default(),
            call_count: None,
            usage: UsageCounters {
                output_tokens: row
                    .try_get::<Option<i64>>("", "output_tokens")?
                    .map(u64::try_from)
                    .transpose()?,
                ..Default::default()
            },
            timing: TimingObservation {
                response_millis: row
                    .try_get::<Option<i64>>("", "response_millis")?
                    .map(u64::try_from)
                    .transpose()?,
                first_output_source: crate::FirstOutputSource::Unobserved,
                ..Default::default()
            },
            usage_status: crate::usage_report_status(usage_status),
            evidence: Evidence::Estimated,
            costs: UsageCosts::default(),
            acp_cost_scope: None,
            field_issues: Vec::new(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_history_does_not_invent_a_dimension_for_legacy_money() -> Result<()> {
        use crate::{CostEvidence, CostUnknownReason, CostValue, ZeroCostReason};

        let legacy_id = "sub-attempt:7:attempt:0";
        for (pricing, actual) in [
            (
                r#"{"kind":"noCharge"}"#,
                CostValue::Zero {
                    currency: None,
                    reason: ZeroCostReason::NoCharge,
                    evidence: CostEvidence::BillingPolicy,
                },
            ),
            (
                r#"{"kind":"estimated","cost":{"currency":"USD","amount":0.1234567890123456789012345678}}"#,
                CostValue::Unknown {
                    reason: CostUnknownReason::LegacyUnknown,
                },
            ),
            (
                r#"{"kind":"disabled"}"#,
                CostValue::Unknown {
                    reason: CostUnknownReason::Disabled,
                },
            ),
            (
                r#"{"kind":"unpriced","reason":"missingCacheUsage"}"#,
                CostValue::Unknown {
                    reason: CostUnknownReason::MissingCacheUsage,
                },
            ),
        ] {
            let content = format!(
                r#"{{"turnId":"turn","attemptId":"attempt","logicalRequestId":"logical","generation":0,"retry":0,
                "billing":{{"inferenceId":"{legacy_id}","recordedAt":12,
                "attempt":{{"logicalRequestId":"logical","coreAttemptId":"attempt","generation":0,"stage":"stream","outcome":"failed","usageIsTerminal":false}},
                "accounting":{{"usage":{{"inputTokens":10,"outputTokens":2,"totalTokens":12}},"pricing":{pricing}}}}}}}"#
            );
            for version in [1, 2] {
                let payload = OpaquePayload::new(
                    "pl.model.sub-attempt-settlement",
                    version,
                    content.clone(),
                )?;
                let terminal = native_terminal(&payload, legacy_id, Some("run".into()), 99)?;
                match &actual {
                    CostValue::Zero { .. } => assert_eq!(
                        terminal.costs.standard.value,
                        CostValue::Unknown {
                            reason: CostUnknownReason::LegacyUnknown,
                        },
                    ),
                    _ => assert_eq!(terminal.costs.standard.value, actual),
                }
                assert_eq!(terminal.costs.actual.value, actual);
                assert_eq!(terminal.outcome, Outcome::Failed);
                assert_eq!(terminal.completed_at, 12);
                assert_eq!(terminal.usage.output_tokens, Some(2));
                assert_eq!(terminal.correlation.turn_id.as_deref(), Some("turn"));
                assert_eq!(terminal.correlation.run_id.as_deref(), Some("run"));
                assert!(native_terminal(&payload, "another-row", None, 12).is_err());
            }
        }
        Ok(())
    }

    fn agent() -> CallAgentKey {
        CallAgentKey::new("session-1", "agent-1").expect("agent identity")
    }

    async fn opened() -> Result<(tempfile::TempDir, CallsStore)> {
        let temp = tempfile::tempdir()?;
        let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
        Ok((temp, store))
    }

    async fn plan(db: &DatabaseConnection, sql: &str, values: Vec<Value>) -> Result<String> {
        let rows = db
            .query_all_raw(statement(&format!("EXPLAIN QUERY PLAN {sql}"), values))
            .await?;
        let mut details = Vec::new();
        for row in &rows {
            details.push(row.try_get::<String>("", "detail")?);
        }
        Ok(details.join("\n"))
    }

    #[tokio::test]
    async fn history_pages_seek_the_agent_index_without_a_temp_b_tree() -> Result<()> {
        let (_temp, store) = opened().await?;
        let db = &store.writer.db;
        let key = agent();
        let cursors = [
            None,
            Some(HistoryCursor {
                recorded_at: 100,
                kind: StatisticsRecordKind::Acp,
                record_id: "acp:gen:1".into(),
            }),
        ];
        for cursor in &cursors {
            let (sql, values) = ledger_history_query(&key, cursor.as_ref(), 64);
            let ledger_plan = plan(db, &sql, values).await?;
            assert!(
                ledger_plan.contains("SEARCH l USING INDEX api_call_ledger_by_agent"),
                "{ledger_plan}"
            );
            assert!(!ledger_plan.contains("TEMP B-TREE"), "{ledger_plan}");
            let (sql, values) = legacy_history_query(&key, cursor.as_ref(), 64);
            let legacy_plan = plan(db, &sql, values).await?;
            assert!(
                legacy_plan.contains("SEARCH s USING INDEX performance_samples_by_agent"),
                "{legacy_plan}"
            );
            assert!(!legacy_plan.contains("TEMP B-TREE"), "{legacy_plan}");
            // 同 key 账本记录的存在性只按主键探测，不扫描该 Agent 的账本范围。
            assert!(
                legacy_plan.contains(
                    "SEARCH l USING COVERING INDEX sqlite_autoindex_api_call_ledger_1 (kind=? AND inference_id=?)"
                ),
                "{legacy_plan}"
            );
        }
        store.close().await?;
        Ok(())
    }

    fn acp_observation(record: &str) -> String {
        serde_json::to_string(&TerminalObservation {
            record_id: record.into(),
            unit: ObservationUnit::AcpPrompt,
            source: Source::AcpTextEstimate,
            outcome: Outcome::Succeeded,
            completed_at: 100,
            purpose: None,
            account_id: Some("agy".into()),
            account_name: Some("Agy".into()),
            configured_model: Some("gemini".into()),
            sent_model: None,
            reported_model: None,
            effort: None,
            requested_service_tier: Some("notApplicable".into()),
            correlation: RunCorrelation::default(),
            call_count: None,
            usage: UsageCounters {
                output_tokens: Some(80),
                ..Default::default()
            },
            timing: TimingObservation::default(),
            usage_status: UsageReportStatus::Partial,
            evidence: Evidence::Estimated,
            costs: UsageCosts::default(),
            acp_cost_scope: None,
            field_issues: Vec::new(),
        })
        .expect("serializable terminal")
    }

    /// 同一秒内的账本行、遗留估算与无法解码的旧 Native 行：顺序稳定、分页不重不漏，
    /// 旧行保留为来源未知的终态而不是被猜成任何样本。
    #[tokio::test]
    async fn history_merges_every_kind_in_one_second_and_keeps_undecodable_rows() -> Result<()> {
        let (_temp, store) = opened().await?;
        let db = &store.writer.db;
        let key = agent();
        db.execute_raw(statement(
            "INSERT INTO api_call_ledger(kind,inference_id,root_thread_id,thread_id,run_id,recorded_at,
                content_hash,legacy_billing_evidence,session_id,agent_id,instance_id,observation_json) VALUES
             ('acp','acp:gen:2','root','thread-1','run-1',100,'hash-2',NULL,'session-1','agent-1','instance-1',?),
             ('acp','acp:gen:1','root','thread-1','run-1',100,'hash-1',NULL,'session-1','agent-1','instance-1',?),
             ('native','legacy-raw','root','thread-1',NULL,101,'hash-raw','{\"legacy\":\"raw bytes\"}',
              'session-1','agent-1','instance-1',NULL)",
            vec![
                acp_observation("acp:gen:2").into(),
                acp_observation("acp:gen:1").into(),
            ],
        ))
        .await?;
        db.execute_raw(statement(
            "INSERT INTO legacy_performance_evidence(thread_id,call_id,completed_at,account_id,account_display_name,
                model_id,output_tokens,response_millis,usage_status,first_output_source,throughput_valid,
                purpose,requested_service_tier,session_id,agent_id,source,evidence,unit)
             VALUES('thread-1','acp:gen:old',100,'agy','Agy','gemini',80,2000,'partial','unobserved',1,
                'acpTextEstimate','notApplicable','session-1','agent-1','acpTextEstimate','estimated','acpPrompt')",
            vec![],
        ))
        .await?;

        let expected = [
            (StatisticsRecordKind::Native, "legacy-raw"),
            (StatisticsRecordKind::Acp, "acp:gen:2"),
            (StatisticsRecordKind::Acp, "acp:gen:1"),
            (StatisticsRecordKind::LegacyEstimate, "acp:gen:old"),
        ];
        let rows = read_agent_history(db, &key, None, 10).await?;
        assert_eq!(
            rows.iter()
                .map(|row| (row.kind, row.observation.record_id.as_str()))
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            rows.iter().map(|row| row.recorded_at).collect::<Vec<_>>(),
            [101, 100, 100, 100]
        );
        let mut cursor = None;
        let mut seen = Vec::new();
        loop {
            let page = read_agent_history(db, &key, cursor.as_ref(), 1).await?;
            let Some(row) = page.first() else {
                break;
            };
            assert_eq!(page.len(), 1);
            seen.push((row.kind, row.observation.record_id.clone()));
            cursor = Some(HistoryCursor {
                recorded_at: row.recorded_at,
                kind: row.kind,
                record_id: row.observation.record_id.clone(),
            });
        }
        let seen: Vec<_> = seen
            .iter()
            .map(|(kind, record)| (*kind, record.as_str()))
            .collect();
        assert_eq!(seen, expected);

        // The test inserted physical ledger rows directly; the writer would build
        // this material in the same transaction as those inserts.
        let tx = db.begin().await?;
        let revision = summary::advance_projection_revision(&tx).await?;
        let mut cost_batch = cost_material::CostBatch::default();
        for record in ["acp:gen:1", "acp:gen:2"] {
            let prompt = serde_json::from_str(&acp_observation(record))?;
            cost_batch
                .update_prompt(&tx, &key, None, Some(&prompt))
                .await?;
        }
        cost_batch.touch_agent(&key);
        cost_batch.touch_session(&key.session_id);
        cost_batch.write(&tx, revision).await?;
        tx.commit().await?;
        let material = store.read_agent_material(&key).await?;
        assert!(material.exists);
        let latest = material.completed.expect("latest terminal");
        assert_eq!(latest.kind, StatisticsRecordKind::Native);
        assert_eq!(latest.observation.source, Source::LegacyUnknown);
        assert_eq!(latest.observation.evidence, Evidence::Unknown);
        assert_eq!(latest.observation.outcome, Outcome::Unknown);
        assert_eq!(
            latest.observation.usage_status,
            UsageReportStatus::LegacyUnknown
        );
        assert_eq!(latest.observation.usage, UsageCounters::default());
        assert_eq!(latest.observation.record_id, "legacy-raw");
        assert_eq!(latest.instance_id.as_deref(), Some("instance-1"));
        assert_eq!(read_agent_totals(db, &key).await?.acp_terminals.len(), 2);
        assert_eq!(material.cost.actual.coverage.acp_prompts.unknown_records, 2);

        // 未知身份与"存在但无数据"可区分：空库返回 `exists == false`。
        let stranger = CallAgentKey::new("session-1", "agent-2")?;
        let empty = store.read_agent_material(&stranger).await?;
        assert!(!empty.exists);
        assert!(
            read_agent_history(db, &stranger, None, 10)
                .await?
                .is_empty()
        );
        assert!(read_unattributed_threads(db).await?.is_empty());
        store.close().await?;
        Ok(())
    }
}
