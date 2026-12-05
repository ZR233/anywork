//! Compact cost material shared by Agent and Session aggregate rows.

use pl_studio_statistics::{
    AcpCostScopeCoverage, AcpRemoteSession, CommittedCosts, CostSummary, SelectedAgentCosts,
    SelectedCosts, TerminalObservation,
};

use super::*;

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(default)]
pub(super) struct GroupedCosts {
    overall: CommittedCosts,
    // A JSON tuple preserves the distinction between an unattributed group and a named purpose.
    by_purpose: Vec<(Option<String>, CommittedCosts)>,
}

impl GroupedCosts {
    pub(super) fn from_selection(selection: &SelectedAgentCosts) -> Result<Self> {
        let mut costs = Self::default();
        costs.replace_selection(None, Some(selection))?;
        Ok(costs)
    }

    pub(super) fn replace_selection(
        &mut self,
        before: Option<&SelectedAgentCosts>,
        after: Option<&SelectedAgentCosts>,
    ) -> Result<()> {
        self.overall.replace(
            before.map(|part| &part.overall),
            after.map(|part| &part.overall),
        )?;
        for (selection, retract) in [(before, true), (after, false)] {
            if let Some(selection) = selection {
                for (purpose, contribution) in &selection.by_purpose {
                    self.apply_purpose(purpose, contribution, retract)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn replace_aggregate(
        &mut self,
        before: Option<&Self>,
        after: Option<&Self>,
    ) -> Result<()> {
        self.overall.replace_aggregate(
            before.map(|part| &part.overall),
            after.map(|part| &part.overall),
        )?;
        for (material, retract) in [(before, true), (after, false)] {
            if let Some(material) = material {
                for (purpose, contribution) in &material.by_purpose {
                    let index = self.purpose_index(purpose, retract)?;
                    let costs = &mut self.by_purpose[index].1;
                    if retract {
                        costs.replace_aggregate(Some(contribution), None)?;
                    } else {
                        costs.replace_aggregate(None, Some(contribution))?;
                    }
                    self.clean_purpose(index);
                }
            }
        }
        Ok(())
    }

    pub(super) fn apply_terminal(
        &mut self,
        observation: &TerminalObservation,
        retract: bool,
    ) -> Result<()> {
        let selected = SelectedCosts::from_uncovered_terminal(observation);
        if retract {
            self.overall.replace(Some(&selected), None)?;
        } else {
            self.overall.replace(None, Some(&selected))?;
        }
        self.apply_purpose(&observation.purpose, &selected, retract)
    }

    fn apply_purpose(
        &mut self,
        purpose: &Option<String>,
        contribution: &SelectedCosts,
        retract: bool,
    ) -> Result<()> {
        let index = self.purpose_index(purpose, retract)?;
        let costs = &mut self.by_purpose[index].1;
        if retract {
            costs.replace(Some(contribution), None)?;
        } else {
            costs.replace(None, Some(contribution))?;
        }
        self.clean_purpose(index);
        Ok(())
    }

    fn purpose_index(&mut self, purpose: &Option<String>, retract: bool) -> Result<usize> {
        match self
            .by_purpose
            .binary_search_by(|(key, _)| key.cmp(purpose))
        {
            Ok(index) => Ok(index),
            Err(_) if retract => anyhow::bail!("cost contribution has no recorded purpose group"),
            Err(index) => {
                self.by_purpose
                    .insert(index, (purpose.clone(), CommittedCosts::default()));
                Ok(index)
            }
        }
    }

    fn clean_purpose(&mut self, index: usize) {
        if self.by_purpose[index].1 == CommittedCosts::default() {
            self.by_purpose.remove(index);
        }
    }

    fn encode(&self) -> Result<String> {
        if *self == Self::default() {
            Ok("{}".into())
        } else {
            Ok(serde_json::to_string(self)?)
        }
    }

    pub(super) fn snapshot(&self) -> pl_studio_statistics::CostSummary {
        self.overall.snapshot()
    }

    pub(super) fn session_rollup(&self, session_id: &str) -> Option<SessionCostRollup> {
        (*self != Self::default()).then(|| SessionCostRollup {
            session_id: session_id.to_owned(),
            costs: self.snapshot(),
            purpose_costs: self
                .by_purpose
                .iter()
                .map(|(purpose, costs)| PurposeCostRollup {
                    purpose: purpose.clone(),
                    costs: costs.snapshot(),
                })
                .collect(),
        })
    }
}

/// Current remote coverage evidence kept apart from Native sums. It changes only when an ACP
/// selection changes and can be attached to the existing summary response without reading facts.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct CoverageByAgent(BTreeMap<String, CoverageByRemote>);

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct AgentCoverage {
    overall: CostReportCoverage,
    by_purpose: Vec<(Option<String>, CostReportCoverage)>,
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct CostReportCoverage {
    standard: Vec<AcpCostScopeCoverage>,
    actual: Vec<AcpCostScopeCoverage>,
}

impl CostReportCoverage {
    fn from_selected(costs: &SelectedCosts) -> Self {
        Self {
            standard: costs.standard.coverage.session_reports.clone(),
            actual: costs.actual.coverage.session_reports.clone(),
        }
    }

    fn is_empty(&self) -> bool {
        self.standard.is_empty() && self.actual.is_empty()
    }

    fn extend(&self, summary: &mut CostSummary) {
        summary
            .standard
            .coverage
            .session_reports
            .extend(self.standard.iter().cloned());
        summary
            .actual
            .coverage
            .session_reports
            .extend(self.actual.iter().cloned());
    }
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct CoverageByRemote(Vec<(AcpRemoteSession, AgentCoverage)>);

impl CoverageByRemote {
    fn replace(&mut self, remote: &AcpRemoteSession, selection: &SelectedAgentCosts) {
        let overall = CostReportCoverage::from_selected(&selection.overall);
        let by_purpose: Vec<_> = selection
            .by_purpose
            .iter()
            .filter_map(|(purpose, costs)| {
                let coverage = CostReportCoverage::from_selected(costs);
                (!coverage.is_empty()).then(|| (purpose.clone(), coverage))
            })
            .collect();
        let index = self.0.binary_search_by(|(key, _)| key.cmp(remote));
        if overall.is_empty() && by_purpose.is_empty() {
            if let Ok(index) = index {
                self.0.remove(index);
            }
        } else {
            let coverage = AgentCoverage {
                overall,
                by_purpose,
            };
            match index {
                Ok(index) => self.0[index].1 = coverage,
                Err(index) => self.0.insert(index, (remote.clone(), coverage)),
            }
        }
    }

    fn attach_overall(&self, summary: &mut CostSummary) {
        for (_, coverage) in &self.0 {
            coverage.overall.extend(summary);
        }
    }

    pub(super) fn attach(&self, rollup: &mut SessionCostRollup) {
        self.attach_overall(&mut rollup.costs);
        for (_, scope) in &self.0 {
            for (purpose, coverage) in &scope.by_purpose {
                if let Ok(index) = rollup
                    .purpose_costs
                    .binary_search_by(|group| group.purpose.cmp(purpose))
                {
                    coverage.extend(&mut rollup.purpose_costs[index].costs);
                }
            }
        }
    }
}

impl CoverageByAgent {
    fn replace(&mut self, agent: &str, coverage: &CoverageByRemote) {
        if coverage.0.is_empty() {
            self.0.remove(agent);
        } else {
            self.0.insert(agent.to_owned(), coverage.clone());
        }
    }

    pub(super) fn attach(&self, rollup: &mut SessionCostRollup) {
        for coverage in self.0.values() {
            coverage.attach(rollup);
        }
    }
}

pub(super) enum AcpCostChange {
    Prompt {
        before: Option<Box<TerminalObservation>>,
        after: Box<TerminalObservation>,
    },
    Report(AcpRemoteSession),
    Stamp,
}

/// Cost state loaded at most once per affected Agent and Session in a writer batch.
#[derive(Default)]
pub(super) struct CostBatch {
    pub(super) agents: usage::UsageBatch,
    sessions: BTreeMap<String, GroupedCosts>,
    acp: BTreeMap<CallAgentKey, CoverageByRemote>,
    dirty_remotes: BTreeSet<(CallAgentKey, AcpRemoteSession)>,
    coverage: BTreeMap<String, CoverageByAgent>,
}

impl CostBatch {
    pub(super) async fn apply_uncovered(
        &mut self,
        db: &impl ConnectionTrait,
        agent: &CallAgentKey,
        observation: &TerminalObservation,
        retract: bool,
    ) -> Result<()> {
        self.agent(db, agent)
            .await?
            .apply_terminal(observation, retract)?;
        self.session(db, &agent.session_id)
            .await?
            .apply_terminal(observation, retract)
    }

    pub(super) async fn touch_session(
        &mut self,
        db: &impl ConnectionTrait,
        session: &str,
    ) -> Result<()> {
        self.session(db, session).await?;
        Ok(())
    }

    pub(super) async fn apply_acp(
        &mut self,
        db: &impl ConnectionTrait,
        agent: &CallAgentKey,
        change: AcpCostChange,
    ) -> Result<()> {
        // An account attribution change can affect explicit analysis even if totals are equal.
        self.touch_session(db, &agent.session_id).await?;
        match change {
            AcpCostChange::Prompt { before, after } => {
                if let Some(before) = before {
                    self.apply_prompt(db, agent, &before, true).await?;
                }
                self.apply_prompt(db, agent, &after, false).await?;
            }
            AcpCostChange::Report(remote) => {
                self.dirty_remotes.insert((agent.clone(), remote));
            }
            AcpCostChange::Stamp => {}
        }
        Ok(())
    }

    pub(super) async fn apply_prompt(
        &mut self,
        db: &impl ConnectionTrait,
        agent: &CallAgentKey,
        prompt: &TerminalObservation,
        retract: bool,
    ) -> Result<()> {
        if let Some(scope) = &prompt.acp_cost_scope {
            self.dirty_remotes
                .insert((agent.clone(), scope.session.clone()));
        } else {
            self.apply_uncovered(db, agent, prompt, retract).await?;
            // Unbound prompts retain their own contribution once. They may block coverage
            // for remote streams of the same account, or all accounts if ownership is unknown.
            for remote in report_remotes(db, agent, prompt.account_id.as_deref()).await? {
                self.dirty_remotes.insert((agent.clone(), remote));
            }
        }
        Ok(())
    }

    pub(super) async fn remove_reports(
        &mut self,
        db: &impl ConnectionTrait,
        agent: &CallAgentKey,
    ) -> Result<()> {
        for remote in report_remotes(db, agent, None).await? {
            self.dirty_remotes.insert((agent.clone(), remote));
        }
        Ok(())
    }

    async fn refresh_remotes(&mut self, db: &impl ConnectionTrait) -> Result<()> {
        for (agent, remote) in std::mem::take(&mut self.dirty_remotes) {
            let before = read_remote_selection(db, &agent, &remote).await?;
            let after =
                agent_read::AgentCostState::load_remote_selection(db, &agent, &remote).await?;
            if before.as_ref() == Some(&after)
                || before.is_none() && after == SelectedAgentCosts::default()
            {
                continue;
            }
            self.agent(db, &agent)
                .await?
                .replace_selection(before.as_ref(), Some(&after))?;
            self.session(db, &agent.session_id)
                .await?
                .replace_selection(before.as_ref(), Some(&after))?;
            write_remote_selection(db, &agent, &remote, &after).await?;
            use std::collections::btree_map::Entry;
            let coverage = match self.acp.entry(agent.clone()) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    entry.insert(read_acp_coverage(db, &agent).await?.unwrap_or_default())
                }
            };
            coverage.replace(&remote, &after);
        }
        for (agent, details) in &self.acp {
            use std::collections::btree_map::Entry;
            let coverage = match self.coverage.entry(agent.session_id.clone()) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    entry.insert(read_session_coverage(db, &agent.session_id).await?)
                }
            };
            coverage.replace(&agent.agent_id, details);
        }
        Ok(())
    }

    async fn agent(
        &mut self,
        db: &impl ConnectionTrait,
        agent: &CallAgentKey,
    ) -> Result<&mut GroupedCosts> {
        Ok(&mut self.agents.load(db, agent).await?.costs)
    }

    async fn session(
        &mut self,
        db: &impl ConnectionTrait,
        session: &str,
    ) -> Result<&mut GroupedCosts> {
        use std::collections::btree_map::Entry;
        Ok(match self.sessions.entry(session.to_owned()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(read_session_costs(db, session).await?),
        })
    }

    pub(super) async fn write(mut self, db: &impl ConnectionTrait, revision: i64) -> Result<()> {
        self.refresh_remotes(db).await?;
        for (agent, aggregate) in self.agents.into_entries() {
            write_agent_costs(
                db,
                &agent,
                &aggregate.costs,
                Some(&aggregate.usage),
                self.acp.get(&agent),
                revision,
            )
            .await?;
        }
        for (session, aggregate) in self.sessions {
            write_session_costs(
                db,
                &session,
                &aggregate,
                self.coverage.get(&session),
                revision,
            )
            .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
pub(super) async fn read_agent_costs(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
) -> Result<GroupedCosts> {
    let row = db
        .query_one_raw(statement(
            "SELECT cost_json FROM agent_statistics WHERE session_id=? AND agent_id=?",
            agent_read::agent_values(agent),
        ))
        .await?;
    row.map(|row| {
        Ok(serde_json::from_str(
            &row.try_get::<String>("", "cost_json")?,
        )?)
    })
    .transpose()
    .map(Option::unwrap_or_default)
}

pub(super) async fn read_agent_aggregate(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
) -> Result<(
    pl_studio_statistics::AgentUsageAccumulator,
    CostSummary,
    u64,
)> {
    let row = db.query_one_raw(statement(
        "SELECT usage_json,cost_json,acp_selection_json,committed_revision FROM agent_statistics WHERE session_id=? AND agent_id=?",
        agent_read::agent_values(agent),
    )).await?;
    let Some(row) = row else {
        return Ok(Default::default());
    };
    let aggregate: GroupedCosts = serde_json::from_str(&row.try_get::<String>("", "cost_json")?)?;
    let mut summary = aggregate.snapshot();
    if let Some(details) = row.try_get::<Option<String>>("", "acp_selection_json")? {
        let coverage: CoverageByRemote = serde_json::from_str(&details)?;
        coverage.attach_overall(&mut summary);
    }
    Ok((
        serde_json::from_str(&row.try_get::<String>("", "usage_json")?)?,
        summary,
        u64::try_from(row.try_get::<i64>("", "committed_revision")?)?,
    ))
}

pub(super) async fn read_acp_coverage(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
) -> Result<Option<CoverageByRemote>> {
    let row = db
        .query_one_raw(statement(
            "SELECT acp_selection_json FROM agent_statistics WHERE session_id=? AND agent_id=?",
            agent_read::agent_values(agent),
        ))
        .await?;
    let Some(row) = row else { return Ok(None) };
    row.try_get::<Option<String>>("", "acp_selection_json")?
        .map(|json| Ok(serde_json::from_str(&json)?))
        .transpose()
}

async fn read_remote_selection(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    remote: &AcpRemoteSession,
) -> Result<Option<SelectedAgentCosts>> {
    let row = db
        .query_one_raw(statement(
            "SELECT selection_json FROM acp_cost_selections
         WHERE session_id=? AND agent_id=? AND account_id=? AND external_session_id=?",
            remote_values(agent, remote),
        ))
        .await?;
    row.map(|row| {
        Ok(serde_json::from_str(
            &row.try_get::<String>("", "selection_json")?,
        )?)
    })
    .transpose()
}

async fn write_remote_selection(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    remote: &AcpRemoteSession,
    selected: &SelectedAgentCosts,
) -> Result<()> {
    let mut values = remote_values(agent, remote);
    if *selected == SelectedAgentCosts::default() {
        db.execute_raw(statement(
            "DELETE FROM acp_cost_selections WHERE session_id=? AND agent_id=? AND account_id=? AND external_session_id=?",
            values,
        )).await?;
    } else {
        values.push(serde_json::to_string(selected)?.into());
        db.execute_raw(statement(
            "INSERT INTO acp_cost_selections(session_id,agent_id,account_id,external_session_id,selection_json)
             VALUES(?,?,?,?,?) ON CONFLICT(session_id,agent_id,account_id,external_session_id)
             DO UPDATE SET selection_json=excluded.selection_json",
            values,
        )).await?;
    }
    Ok(())
}

fn remote_values(agent: &CallAgentKey, remote: &AcpRemoteSession) -> Vec<Value> {
    let mut values = agent_read::agent_values(agent);
    values.extend([
        remote.account_id.clone().into(),
        remote.external_session_id.clone().into(),
    ]);
    values
}

async fn report_remotes(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    account: Option<&str>,
) -> Result<Vec<AcpRemoteSession>> {
    let mut values = agent_read::agent_values(agent);
    let filter = if let Some(account) = account {
        values.push(account.into());
        "AND account_id=?"
    } else {
        ""
    };
    db.query_all_raw(statement(
        &format!(
            "SELECT account_id,external_session_id FROM acp_cost_owners
                  WHERE session_id=? AND agent_id=? {filter}"
        ),
        values,
    ))
    .await?
    .iter()
    .map(row_remote)
    .collect()
}

fn row_remote(row: &sea_orm::QueryResult) -> Result<AcpRemoteSession> {
    Ok(AcpRemoteSession {
        account_id: row.try_get("", "account_id")?,
        external_session_id: row.try_get("", "external_session_id")?,
    })
}

async fn read_session_costs(db: &impl ConnectionTrait, session: &str) -> Result<GroupedCosts> {
    let row = db
        .query_one_raw(statement(
            "SELECT aggregate_json FROM session_cost_rollups WHERE session_id=?",
            vec![session.into()],
        ))
        .await?;
    row.map(|row| {
        Ok(serde_json::from_str(
            &row.try_get::<String>("", "aggregate_json")?,
        )?)
    })
    .transpose()
    .map(Option::unwrap_or_default)
}

async fn read_session_coverage(
    db: &impl ConnectionTrait,
    session: &str,
) -> Result<CoverageByAgent> {
    let row = db
        .query_one_raw(statement(
            "SELECT acp_coverage_json FROM session_cost_rollups WHERE session_id=?",
            vec![session.into()],
        ))
        .await?;
    row.map(|row| {
        Ok(serde_json::from_str(
            &row.try_get::<String>("", "acp_coverage_json")?,
        )?)
    })
    .transpose()
    .map(Option::unwrap_or_default)
}

/// Seed exact states using the existing committed source-selection reducer during schema upgrade.
pub(super) async fn migrate(db: &impl ConnectionTrait) -> Result<()> {
    db.execute_unprepared(
        "ALTER TABLE session_cost_rollups ADD COLUMN aggregate_json TEXT NOT NULL DEFAULT '{}';
         ALTER TABLE session_cost_rollups ADD COLUMN acp_coverage_json TEXT NOT NULL DEFAULT '{}'",
    )
    .await?;
    let identities = db.query_all_raw(statement(
        "SELECT session_id,agent_id FROM api_call_ledger WHERE session_id IS NOT NULL
         UNION SELECT root_thread_id AS session_id,'' AS agent_id FROM api_call_ledger WHERE session_id IS NULL
         UNION SELECT session_id,agent_id FROM acp_cost_reports",
        vec![],
    )).await?;
    let version = summary::projection_revision(db).await?;
    db.execute_unprepared(
        "DROP TABLE IF EXISTS call_usage_summary;
         ALTER TABLE session_cost_rollups DROP COLUMN rollup_json",
    )
    .await?;
    let mut sessions = BTreeMap::<String, GroupedCosts>::new();
    let mut coverage = BTreeMap::<String, CoverageByAgent>::new();
    for identity in identities {
        let agent = CallAgentKey {
            session_id: identity.try_get("", "session_id")?,
            agent_id: identity.try_get("", "agent_id")?,
        };
        let (key, reducer) = agent_read::agent_cost_reducer(db, &agent).await?;
        let selected = reducer.selected_agent_costs(&key);
        let aggregate = GroupedCosts::from_selection(&selected)?;
        if aggregate != GroupedCosts::default() {
            sessions
                .entry(agent.session_id.clone())
                .or_default()
                .replace_aggregate(None, Some(&aggregate))?;
            let mut acp = CoverageByRemote::default();
            if !agent.agent_id.is_empty() {
                let mut remotes: BTreeSet<_> = report_remotes(db, &agent, None)
                    .await?
                    .into_iter()
                    .collect();
                for row in db.query_all_raw(statement(
                    "SELECT DISTINCT acp_remote_account AS account_id,acp_remote_id AS external_session_id
                     FROM api_call_ledger WHERE kind='acp' AND session_id=? AND agent_id=?
                       AND acp_remote_id IS NOT NULL",
                    agent_read::agent_values(&agent),
                )).await? {
                    remotes.insert(row_remote(&row)?);
                }
                for remote in remotes {
                    let part =
                        agent_read::AgentCostState::load_remote_selection(db, &agent, &remote)
                            .await?;
                    write_remote_selection(db, &agent, &remote, &part).await?;
                    acp.replace(&remote, &part);
                }
            }
            coverage
                .entry(agent.session_id.clone())
                .or_default()
                .replace(&agent.agent_id, &acp);
            write_agent_costs(db, &agent, &aggregate, None, Some(&acp), version).await?;
        }
    }
    for (session, aggregate) in sessions {
        write_session_costs(db, &session, &aggregate, coverage.get(&session), version).await?;
    }
    Ok(())
}

async fn write_agent_costs(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    aggregate: &GroupedCosts,
    usage: Option<&pl_studio_statistics::AgentUsageAccumulator>,
    acp_selection: Option<&CoverageByRemote>,
    revision: i64,
) -> Result<()> {
    let mut values = agent_read::agent_values(agent);
    values.extend([
        usage.map(serde_json::to_string).transpose()?.into(),
        aggregate.encode()?.into(),
        acp_selection.map(serde_json::to_string).transpose()?.into(),
        revision.into(),
        serde_json::to_string(&pl_studio_statistics::AgentUsageAccumulator::default())?.into(),
    ]);
    db.execute_raw(statement(
        "INSERT INTO agent_statistics(session_id,agent_id,usage_json,cost_json,acp_selection_json,committed_revision)
         VALUES(?1,?2,COALESCE(?3,?7),?4,?5,?6) ON CONFLICT(session_id,agent_id) DO UPDATE SET
            usage_json=COALESCE(?3,agent_statistics.usage_json),cost_json=excluded.cost_json,
            acp_selection_json=COALESCE(excluded.acp_selection_json,agent_statistics.acp_selection_json),
            committed_revision=excluded.committed_revision",
        values,
    ))
    .await?;
    Ok(())
}

pub(super) async fn write_session_costs(
    db: &impl ConnectionTrait,
    session: &str,
    aggregate: &GroupedCosts,
    coverage: Option<&CoverageByAgent>,
    revision: i64,
) -> Result<()> {
    db.execute_raw(statement(
        "INSERT INTO session_cost_rollups(session_id,aggregate_json,committed_revision,acp_coverage_json)
         VALUES(?1,?2,?3,COALESCE(?4,'{}')) ON CONFLICT(session_id) DO UPDATE SET
           aggregate_json=excluded.aggregate_json,
           acp_coverage_json=COALESCE(?4,session_cost_rollups.acp_coverage_json),
           committed_revision=excluded.committed_revision",
        vec![
            session.into(),
            aggregate.encode()?.into(),
            revision.into(),
            coverage.map(serde_json::to_string).transpose()?.into(),
        ],
    )).await?;
    Ok(())
}
