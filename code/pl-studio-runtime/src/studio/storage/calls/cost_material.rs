//! Compact cost material shared by Agent and Session aggregate rows.

use pl_studio_statistics::{
    AcpPromptCoverage, AcpPromptMatch, AcpRemoteSession, CommittedCosts, CostSummary,
    SelectedCosts, TerminalObservation,
};

use super::*;

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(default)]
pub(super) struct GroupedCosts {
    pub(super) overall: CommittedCosts,
    // A JSON tuple preserves the distinction between an unattributed group and a named purpose.
    pub(super) by_purpose: Vec<(Option<String>, CommittedCosts)>,
}

impl GroupedCosts {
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
        self.apply_contribution(
            &observation.purpose,
            &SelectedCosts::from_uncovered_terminal(observation),
            retract,
        )
    }

    fn apply_contribution(
        &mut self,
        purpose: &Option<String>,
        selected: &SelectedCosts,
        retract: bool,
    ) -> Result<()> {
        if retract {
            self.overall.replace(Some(selected), None)?;
        } else {
            self.overall.replace(None, Some(selected))?;
        }
        self.apply_purpose(purpose, selected, retract)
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

/// Compact state for one remote. Prompts carry no duplicated report diagnostics.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct RemoteCosts {
    prompts: GroupedCosts,
    reports: SelectedCosts,
    rules: Vec<(AcpPromptCoverage, u64)>,
}

impl RemoteCosts {
    pub(super) fn rebuild(
        state: agent_read::AgentCostState,
        remote: &AcpRemoteSession,
        rows: &[sea_orm::QueryResult],
    ) -> Result<Self> {
        let mut result = Self {
            rules: state
                .reducer
                .prompt_coverage()
                .into_iter()
                .map(|rule| (rule, 0))
                .collect(),
            ..Default::default()
        };
        let mut prompts = Vec::with_capacity(rows.len());
        for row in rows {
            let prompt = agent_read::ledger_row(row)?.observation;
            prompt.validate()?;
            result.adjust_blockers(remote, Some(&prompt), 1)?;
            prompts.push(prompt);
        }
        result.reselect_reports(&state);
        for prompt in &prompts {
            result.adjust_prompt(remote, Some(prompt), false)?;
        }
        Ok(result)
    }

    fn reselect_reports(&mut self, state: &agent_read::AgentCostState) {
        let blocked = self
            .rules
            .iter()
            .filter_map(|(rule, count)| (*count != 0).then_some(rule.kind))
            .collect();
        self.reports = state.reducer.selected_reports(&state.key, blocked);
    }

    fn rules_match(&self, state: &agent_read::AgentCostState) -> bool {
        self.rules
            .iter()
            .map(|(rule, _)| rule)
            .eq(state.reducer.prompt_coverage().iter())
    }

    async fn extend_coverage(
        &mut self,
        db: &impl ConnectionTrait,
        agent: &CallAgentKey,
        remote: &AcpRemoteSession,
        state: &agent_read::AgentCostState,
    ) -> Result<bool> {
        let rules = state.reducer.prompt_coverage();
        if self.rules.len() != rules.len() {
            return Ok(false);
        }
        let mut changed = self
            .rules
            .iter()
            .zip(&rules)
            .enumerate()
            .filter(|(_, ((old, _), new))| old != *new);
        let Some((index, ((old, 0), new))) = changed.next() else {
            return Ok(false);
        };
        let Some(suffix) = new.extended_suffix(old) else {
            return Ok(false);
        };
        if changed.next().is_some() {
            return Ok(false);
        }
        if i64::try_from(suffix.end).is_err() {
            return Ok(false);
        }
        // With zero blockers, a matching prompt that starts before the old end cannot
        // cross it: that overlap would already have blocked the old rule. Prompts that start
        // in the suffix can cross the new end and must still reach the ambiguity check.
        let prompts =
            agent_read::AgentCostState::read_coverage_suffix(db, agent, remote, suffix).await?;
        // A newly ambiguous prompt can invalidate the entire prior covered prefix.
        if prompts
            .iter()
            .any(|prompt| new.classify(remote, prompt) == AcpPromptMatch::Ambiguous)
        {
            return Ok(false);
        }
        for prompt in &prompts {
            self.adjust_prompt(remote, Some(prompt), true)?;
        }
        self.rules[index].0 = new.clone();
        for prompt in &prompts {
            self.adjust_prompt(remote, Some(prompt), false)?;
        }
        self.reselect_reports(state);
        Ok(true)
    }

    fn adjust_blockers(
        &mut self,
        remote: &AcpRemoteSession,
        terminal: Option<&TerminalObservation>,
        delta: i8,
    ) -> Result<()> {
        if let Some(terminal) = terminal {
            for (rule, count) in &mut self.rules {
                if rule.classify(remote, terminal) == AcpPromptMatch::Ambiguous {
                    *count = count
                        .checked_add_signed(i64::from(delta))
                        .context("invalid ACP overlap count")?;
                }
            }
        }
        Ok(())
    }

    fn adjust_prompt(
        &mut self,
        remote: &AcpRemoteSession,
        terminal: Option<&TerminalObservation>,
        retract: bool,
    ) -> Result<()> {
        if let Some(terminal) = terminal
            && terminal
                .acp_cost_scope
                .as_ref()
                .is_some_and(|scope| scope.session == *remote)
        {
            let selected = SelectedCosts::from_terminal_selection(terminal, |kind| {
                self.rules.iter().any(|(rule, count)| {
                    *count == 0
                        && rule.kind == kind
                        && rule.classify(remote, terminal) == AcpPromptMatch::Covered
                })
            });
            self.prompts
                .apply_contribution(&terminal.purpose, &selected, retract)?;
        }
        Ok(())
    }

    fn apply(&self, target: &mut GroupedCosts, retract: bool) -> Result<()> {
        if retract {
            target.replace_aggregate(Some(&self.prompts), None)?;
        } else {
            target.replace_aggregate(None, Some(&self.prompts))?;
        }
        if self.reports != SelectedCosts::default() {
            target.apply_contribution(&None, &self.reports, retract)?;
        }
        Ok(())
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
    dirty_remotes: BTreeSet<(CallAgentKey, AcpRemoteSession)>,
    remotes: BTreeMap<(CallAgentKey, AcpRemoteSession), (RemoteCosts, RemoteCosts)>,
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
                self.update_prompt(db, agent, before.as_deref(), Some(&after))
                    .await?;
            }
            AcpCostChange::Report(remote) => {
                let state =
                    agent_read::AgentCostState::load_remote_reports(db, agent, &remote).await?;
                let material = self.remote(db, agent, &remote).await?;
                if material.rules_match(&state) {
                    material.reselect_reports(&state);
                } else if !material.extend_coverage(db, agent, &remote, &state).await? {
                    *material = agent_read::AgentCostState::load_remote_selection(
                        db,
                        agent,
                        &remote,
                        "report coverage",
                    )
                    .await?;
                }
            }
            AcpCostChange::Stamp => {}
        }
        Ok(())
    }

    async fn remote(
        &mut self,
        db: &impl ConnectionTrait,
        agent: &CallAgentKey,
        remote: &AcpRemoteSession,
    ) -> Result<&mut RemoteCosts> {
        use std::collections::btree_map::Entry;
        Ok(
            &mut match self.remotes.entry((agent.clone(), remote.clone())) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let material = read_remote_selection(db, agent, remote)
                        .await?
                        .unwrap_or_default();
                    entry.insert((material.clone(), material))
                }
            }
            .1,
        )
    }

    pub(super) async fn update_prompt(
        &mut self,
        db: &impl ConnectionTrait,
        agent: &CallAgentKey,
        before: Option<&TerminalObservation>,
        after: Option<&TerminalObservation>,
    ) -> Result<()> {
        let mut remotes = BTreeSet::new();
        for (prompt, retract) in [(before, true), (after, false)] {
            let Some(prompt) = prompt else { continue };
            if let Some(scope) = &prompt.acp_cost_scope {
                remotes.insert(scope.session.clone());
                continue;
            }
            self.apply_uncovered(db, agent, prompt, retract).await?;
            remotes.extend(coverage_remotes(db, agent, prompt.account_id.as_deref()).await?);
            // Material changed earlier in this transaction may not have been written yet.
            for ((owner, remote), (_, current)) in &self.remotes {
                if owner == agent
                    && !current.rules.is_empty()
                    && prompt
                        .account_id
                        .as_deref()
                        .is_none_or(|account| account == remote.account_id)
                {
                    remotes.insert(remote.clone());
                }
            }
        }
        for remote in remotes {
            let material = self.remote(db, agent, &remote).await?;
            let mut next = material.clone();
            next.adjust_blockers(&remote, before, -1)?;
            next.adjust_blockers(&remote, after, 1)?;
            let eligibility_changed = material
                .rules
                .iter()
                .zip(&next.rules)
                .any(|((_, before), (_, after))| (*before == 0) != (*after == 0));
            if eligibility_changed {
                next = agent_read::AgentCostState::load_remote_selection(
                    db,
                    agent,
                    &remote,
                    "prompt overlap",
                )
                .await?;
            } else {
                next.adjust_prompt(&remote, before, true)?;
                next.adjust_prompt(&remote, after, false)?;
            }
            *self.remote(db, agent, &remote).await? = next;
        }
        Ok(())
    }

    /// Deletion removes its ledger rows after collecting their effective observations.
    /// Reselect affected sessions after the DELETE statements, using the final transaction view.
    pub(super) async fn remove_prompt(
        &mut self,
        db: &impl ConnectionTrait,
        agent: &CallAgentKey,
        prompt: &TerminalObservation,
    ) -> Result<()> {
        if let Some(scope) = &prompt.acp_cost_scope {
            self.dirty_remotes
                .insert((agent.clone(), scope.session.clone()));
        } else {
            self.apply_uncovered(db, agent, prompt, true).await?;
            for remote in coverage_remotes(db, agent, prompt.account_id.as_deref()).await? {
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
            let rebuilt =
                agent_read::AgentCostState::load_remote_selection(db, &agent, &remote, "deletion")
                    .await?;
            *self.remote(db, &agent, &remote).await? = rebuilt;
        }
        for ((agent, remote), (before, after)) in std::mem::take(&mut self.remotes) {
            if before == after {
                continue;
            }
            let aggregate = self.agent(db, &agent).await?;
            before.apply(aggregate, true)?;
            after.apply(aggregate, false)?;
            let aggregate = self.session(db, &agent.session_id).await?;
            before.apply(aggregate, true)?;
            after.apply(aggregate, false)?;
            write_remote_selection(db, &agent, &remote, &after).await?;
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
                revision,
            )
            .await?;
        }
        for (session, aggregate) in self.sessions {
            write_session_costs(db, &session, &aggregate, revision).await?;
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
    bool,
)> {
    let row = db.query_one_raw(statement(
        "SELECT usage_json,cost_json,committed_revision FROM agent_statistics WHERE session_id=? AND agent_id=?",
        agent_read::agent_values(agent),
    )).await?;
    let Some(row) = row else {
        return Ok(Default::default());
    };
    let aggregate: GroupedCosts = serde_json::from_str(&row.try_get::<String>("", "cost_json")?)?;
    Ok((
        serde_json::from_str(&row.try_get::<String>("", "usage_json")?)?,
        aggregate.snapshot(),
        u64::try_from(row.try_get::<i64>("", "committed_revision")?)?,
        aggregate.overall.has_source_gap(),
    ))
}

/// Detailed coverage is read only when a caller explicitly requests it.
pub(super) async fn read_report_details(
    db: &impl ConnectionTrait,
    scope: pl_studio_statistics::CostScope<'_>,
) -> Result<Vec<(CallAgentKey, SelectedCosts)>> {
    use pl_studio_statistics::CostScope;
    let (predicate, values) = match scope {
        CostScope::Agent(agent) => (
            "session_id=? AND agent_id=?",
            vec![
                agent.session_id.as_str().into(),
                agent.agent_id.as_str().into(),
            ],
        ),
        CostScope::Session(session) => ("session_id=?", vec![session.as_str().into()]),
        CostScope::Global => ("TRUE", vec![]),
        CostScope::Account(_) => unreachable!("queried from the ledger with effective attribution"),
    };
    db.query_all_raw(statement(
        &format!("SELECT session_id,agent_id,selection_json FROM acp_cost_selections
              WHERE has_reports=1 AND {predicate} ORDER BY session_id,agent_id,account_id,external_session_id"),
        values,
    )).await?.iter().map(|row| {
        let material: RemoteCosts = serde_json::from_str(&row.try_get::<String>("", "selection_json")?)?;
        Ok((CallAgentKey { session_id: row.try_get("", "session_id")?, agent_id: row.try_get("", "agent_id")? }, material.reports))
    }).collect()
}

async fn read_remote_selection(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    remote: &AcpRemoteSession,
) -> Result<Option<RemoteCosts>> {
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
    selected: &RemoteCosts,
) -> Result<()> {
    let mut values = remote_values(agent, remote);
    if *selected == RemoteCosts::default() {
        db.execute_raw(statement(
            "DELETE FROM acp_cost_selections WHERE session_id=? AND agent_id=? AND account_id=? AND external_session_id=?",
            values,
        )).await?;
    } else {
        values.extend([
            serde_json::to_string(selected)?.into(),
            i64::from(!selected.rules.is_empty()).into(),
            i64::from(selected.reports != SelectedCosts::default()).into(),
        ]);
        db.execute_raw(statement(
            "INSERT INTO acp_cost_selections(session_id,agent_id,account_id,external_session_id,selection_json,has_coverage,has_reports)
             VALUES(?,?,?,?,?,?,?) ON CONFLICT(session_id,agent_id,account_id,external_session_id)
             DO UPDATE SET selection_json=excluded.selection_json,has_coverage=excluded.has_coverage,has_reports=excluded.has_reports",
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

async fn coverage_remotes(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    account: Option<&str>,
) -> Result<Vec<AcpRemoteSession>> {
    let mut values = agent_read::agent_values(agent);
    let sql = if let Some(account) = account {
        values.push(account.into());
        "SELECT account_id,external_session_id FROM acp_cost_selections
         WHERE session_id=? AND agent_id=? AND has_coverage=1 AND account_id=?"
    } else {
        "SELECT account_id,external_session_id FROM acp_cost_selections
         WHERE session_id=? AND agent_id=? AND has_coverage=1"
    };
    db.query_all_raw(statement(sql, values))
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

/// Seed exact states using the existing committed source-selection reducer during schema upgrade.
pub(super) async fn migrate(db: &impl ConnectionTrait) -> Result<()> {
    db.execute_unprepared(
        "ALTER TABLE session_cost_rollups ADD COLUMN aggregate_json TEXT NOT NULL DEFAULT '{}'",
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
    for identity in identities {
        let agent = CallAgentKey {
            session_id: identity.try_get("", "session_id")?,
            agent_id: identity.try_get("", "agent_id")?,
        };
        let mut aggregate = GroupedCosts::default();
        for observation in agent_read::migration_uncovered_costs(db, &agent).await? {
            aggregate.apply_terminal(&observation, false)?;
        }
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
                let part = agent_read::AgentCostState::load_remote_selection(
                    db,
                    &agent,
                    &remote,
                    "migration",
                )
                .await?;
                part.apply(&mut aggregate, false)?;
                write_remote_selection(db, &agent, &remote, &part).await?;
            }
        }
        if aggregate != GroupedCosts::default() {
            sessions
                .entry(agent.session_id.clone())
                .or_default()
                .replace_aggregate(None, Some(&aggregate))?;
            write_agent_costs(db, &agent, &aggregate, None, version).await?;
        }
    }
    for (session, aggregate) in sessions {
        write_session_costs(db, &session, &aggregate, version).await?;
    }
    Ok(())
}

async fn write_agent_costs(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    aggregate: &GroupedCosts,
    usage: Option<&pl_studio_statistics::AgentUsageAccumulator>,
    revision: i64,
) -> Result<()> {
    let mut values = agent_read::agent_values(agent);
    values.extend([
        usage.map(serde_json::to_string).transpose()?.into(),
        aggregate.encode()?.into(),
        revision.into(),
        serde_json::to_string(&pl_studio_statistics::AgentUsageAccumulator::default())?.into(),
    ]);
    db.execute_raw(statement(
        "INSERT INTO agent_statistics(session_id,agent_id,usage_json,cost_json,committed_revision)
         VALUES(?1,?2,COALESCE(?3,?6),?4,?5) ON CONFLICT(session_id,agent_id) DO UPDATE SET
            usage_json=COALESCE(?3,agent_statistics.usage_json),cost_json=excluded.cost_json,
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
    revision: i64,
) -> Result<()> {
    db.execute_raw(statement(
        "INSERT INTO session_cost_rollups(session_id,aggregate_json,committed_revision)
         VALUES(?1,?2,?3) ON CONFLICT(session_id) DO UPDATE SET
           aggregate_json=excluded.aggregate_json,
           committed_revision=excluded.committed_revision",
        vec![session.into(), aggregate.encode()?.into(), revision.into()],
    ))
    .await?;
    Ok(())
}
