//! Agent usage material, maintained by the calls writer alongside its source facts.

use pl_studio_statistics::{
    AgentUsageAccumulator, AgentUsageTotals, Completeness, KnownCounter, NativeCacheUsage,
    TerminalObservation,
};

use super::*;

pub(super) struct UsageChange {
    pub(super) before: Option<AgentUsageTotals>,
    pub(super) after: Option<AgentUsageTotals>,
}

impl UsageChange {
    pub(super) fn terminal(
        before: Option<&TerminalObservation>,
        after: &TerminalObservation,
    ) -> Result<Self> {
        Ok(Self {
            before: before.map(terminal_contribution).transpose()?,
            after: Some(terminal_contribution(after)?),
        })
    }
}

#[derive(Default)]
pub(super) struct UsageBatch(BTreeMap<CallAgentKey, AgentState>);

#[derive(Default)]
pub(super) struct AgentState {
    pub(super) usage: AgentUsageAccumulator,
    pub(super) costs: cost_material::GroupedCosts,
}

impl UsageBatch {
    pub(super) async fn apply(
        &mut self,
        db: &impl ConnectionTrait,
        agent: &CallAgentKey,
        change: UsageChange,
    ) -> Result<()> {
        let aggregate = self.load(db, agent).await?;
        aggregate
            .usage
            .apply_change(change.before.as_ref(), change.after.as_ref())?;
        Ok(())
    }

    pub(super) async fn touch(
        &mut self,
        db: &impl ConnectionTrait,
        agent: &CallAgentKey,
    ) -> Result<()> {
        self.load(db, agent).await?;
        Ok(())
    }

    pub(super) async fn load(
        &mut self,
        db: &impl ConnectionTrait,
        agent: &CallAgentKey,
    ) -> Result<&mut AgentState> {
        use std::collections::btree_map::Entry;
        Ok(match self.0.entry(agent.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(read_state(db, agent).await?.0),
        })
    }

    pub(super) fn agents(&self) -> impl Iterator<Item = &CallAgentKey> {
        self.0.keys()
    }

    pub(super) fn into_entries(self) -> impl Iterator<Item = (CallAgentKey, AgentState)> {
        self.0.into_iter()
    }

    pub(super) async fn remove_thread(
        &mut self,
        db: &impl ConnectionTrait,
        thread_id: &str,
    ) -> Result<Vec<(CallAgentKey, TerminalObservation)>> {
        let thread_values = || vec![thread_id.into()];
        if let Some(row) = db
            .query_one_raw(statement(
                "SELECT session_id,agent_id,summary_json FROM call_usage_totals
             WHERE thread_id=? AND session_id IS NOT NULL",
                thread_values(),
            ))
            .await?
        {
            let agent = row_agent(&row)?;
            let before = thread_contribution(&serde_json::from_str(
                &row.try_get::<String>("", "summary_json")?,
            )?)?;
            self.apply(
                db,
                &agent,
                UsageChange {
                    before: Some(before),
                    after: None,
                },
            )
            .await?;
        }
        let mut acp = Vec::new();
        for row in db
            .query_all_raw(statement(
                "SELECT session_id,agent_id,
                COALESCE(effective_observation_json,observation_json) AS observation_json
             FROM api_call_ledger WHERE thread_id=? AND kind='acp' AND session_id IS NOT NULL",
                thread_values(),
            ))
            .await?
        {
            let agent = row_agent(&row)?;
            let terminal = serde_json::from_str(&row.try_get::<String>("", "observation_json")?)?;
            let before = terminal_contribution(&terminal)?;
            self.apply(
                db,
                &agent,
                UsageChange {
                    before: Some(before),
                    after: None,
                },
            )
            .await?;
            acp.push((agent, terminal));
        }
        Ok(acp)
    }
}

fn row_agent(row: &sea_orm::QueryResult) -> Result<CallAgentKey> {
    CallAgentKey::new(
        row.try_get::<String>("", "session_id")?,
        row.try_get::<String>("", "agent_id")?,
    )
}

fn terminal_contribution(terminal: &TerminalObservation) -> Result<AgentUsageTotals> {
    let mut contribution = AgentUsageTotals::default();
    contribution.record(terminal)?;
    Ok(contribution)
}

pub(super) fn thread_contribution(
    summary: &any_agent::thread::UsageSummary,
) -> Result<AgentUsageTotals> {
    let mut contribution = AgentUsageTotals::default();
    let mut overflow = false;
    record_native_thread(&mut contribution, summary, &mut overflow);
    ensure!(
        !overflow,
        "Native thread outcome contribution exceeds its counter range"
    );
    Ok(contribution)
}

async fn read_state(db: &impl ConnectionTrait, agent: &CallAgentKey) -> Result<(AgentState, u64)> {
    let row = db
        .query_one_raw(statement(
            "SELECT usage_json,cost_json,committed_revision FROM agent_statistics WHERE session_id=? AND agent_id=?",
            agent_read::agent_values(agent),
        ))
        .await?;
    row.map(|row| {
        Ok((
            AgentState {
                usage: serde_json::from_str(&row.try_get::<String>("", "usage_json")?)?,
                costs: serde_json::from_str(&row.try_get::<String>("", "cost_json")?)?,
            },
            u64::try_from(row.try_get::<i64>("", "committed_revision")?)?,
        ))
    })
    .transpose()
    .map(Option::unwrap_or_default)
}

pub(super) async fn write(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    state: &AgentUsageAccumulator,
    revision: i64,
) -> Result<()> {
    let mut values = agent_read::agent_values(agent);
    values.extend([serde_json::to_string(state)?.into(), revision.into()]);
    db.execute_raw(statement(
        "INSERT INTO agent_statistics(session_id,agent_id,usage_json,committed_revision)
         VALUES(?,?,?,?) ON CONFLICT(session_id,agent_id) DO UPDATE SET
         usage_json=excluded.usage_json, committed_revision=excluded.committed_revision",
        values,
    ))
    .await?;
    Ok(())
}

pub(super) async fn migrate(db: &impl ConnectionTrait) -> Result<()> {
    db.execute_unprepared(
        "CREATE TABLE agent_statistics (
            session_id TEXT NOT NULL, agent_id TEXT NOT NULL,
            usage_json TEXT NOT NULL, cost_json TEXT NOT NULL DEFAULT '{}',
            acp_selection_json TEXT,
            committed_revision INTEGER NOT NULL,
            PRIMARY KEY(session_id, agent_id)
        ) WITHOUT ROWID",
    )
    .await?;
    let version = summary::projection_revision(db).await?;
    for row in db
        .query_all_raw(statement(
            "SELECT session_id, agent_id FROM call_usage_totals WHERE session_id IS NOT NULL
         UNION SELECT session_id, agent_id FROM api_call_ledger
         WHERE kind='acp' AND session_id IS NOT NULL",
            vec![],
        ))
        .await?
    {
        let agent = row_agent(&row)?;
        let old = agent_read::read_agent_totals(db, &agent).await?;
        let mut state = AgentUsageAccumulator::default();
        for thread in &old.native_threads {
            state.apply_change(None, Some(&thread_contribution(thread)?))?;
        }
        for terminal in &old.acp_terminals {
            state.apply_change(None, Some(&terminal_contribution(terminal)?))?;
        }
        write(db, &agent, &state, version).await?;
    }
    Ok(())
}

/// Native 线程累计用量：全部是实测 API 报告；用量不完整的调用让计数成为已知部分。
fn record_native_thread(
    usage: &mut AgentUsageTotals,
    thread: &any_agent::thread::UsageSummary,
    overflow: &mut bool,
) {
    let totals = &thread.totals;
    let calls = totals.inference_count;
    if calls > 0 || totals.prompt_tokens > 0 || totals.completion_tokens > 0 {
        usage.native_inference_calls = KnownCounter::new(
            calls,
            if thread.diagnostics.counts_overflowed {
                Completeness::Partial
            } else {
                Completeness::Complete
            },
        );
    }
    usage.native_cache_usage = NativeCacheUsage {
        sample_count: thread.cache.sample_count,
        input_tokens: thread.cache.input_tokens,
        read_tokens: thread.cache.read_tokens,
        incomplete: thread.cache.incomplete,
    };
    let complete = !thread.diagnostics.legacy_unknown
        && !thread.diagnostics.legacy_incomplete
        && !thread.diagnostics.counts_overflowed
        && thread.diagnostics.incomplete_calls == 0
        && thread.diagnostics.missing_calls == 0
        && thread.diagnostics.partial_calls == 0
        && thread.diagnostics.invalid_calls == 0;
    let measured = &mut usage.measured;
    let mut record = |counter: &mut pl_studio_statistics::KnownCounter,
                      value: u64,
                      name: pl_studio_statistics::StatisticsCounter| {
        let result = counter.record((calls > 0).then_some(value), name);
        if result.is_err() {
            *overflow = true;
        } else if calls > 0 && !complete {
            counter.completeness = pl_studio_statistics::Completeness::Partial;
        }
    };
    record(
        &mut measured.input_tokens,
        totals.prompt_tokens,
        pl_studio_statistics::StatisticsCounter::InputTokens,
    );
    record(
        &mut measured.output_tokens,
        totals.completion_tokens,
        pl_studio_statistics::StatisticsCounter::OutputTokens,
    );
    record(
        &mut measured.cache_read_tokens,
        totals.cached_prompt_tokens,
        pl_studio_statistics::StatisticsCounter::CacheReadTokens,
    );
    record(
        &mut measured.cache_write_tokens,
        totals.cache_write_tokens,
        pl_studio_statistics::StatisticsCounter::CacheWriteTokens,
    );
    record(
        &mut measured.reasoning_tokens,
        totals.reasoning_tokens,
        pl_studio_statistics::StatisticsCounter::ReasoningTokens,
    );
    for outcome in &thread.diagnostics.by_outcome {
        let target = match outcome.outcome {
            any_agent::usage::UsageOutcome::Succeeded => &mut usage.native_api_attempts.succeeded,
            any_agent::usage::UsageOutcome::Failed => &mut usage.native_api_attempts.failed,
            any_agent::usage::UsageOutcome::Cancelled => &mut usage.native_api_attempts.cancelled,
            any_agent::usage::UsageOutcome::Rejected
            | any_agent::usage::UsageOutcome::Interrupted => &mut usage.native_api_attempts.unknown,
        };
        match target.checked_add(outcome.calls) {
            Some(sum) => *target = sum,
            None => *overflow = true,
        }
    }
}
