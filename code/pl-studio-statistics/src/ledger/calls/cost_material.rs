//! Per-remote attribution state and read-time cost selection.

use crate::{
    AcpPromptCoverage, AcpPromptMatch, AcpRemoteSession, CommittedCosts, CostEvidence, CostKind,
    CostUnknownReason, CostValue, Currency, Money, ObservationUnit, SelectedCosts,
    TerminalObservation, ZeroCostReason,
};

use super::*;

pub(super) use crate::ledger::GroupedCosts;
use crate::ledger::{write_agent_costs, write_session_costs};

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

/// Source selection and scope stamps changed by one committed writer batch.
#[derive(Default)]
pub(super) struct CostBatch {
    agents: BTreeSet<CallAgentKey>,
    sessions: BTreeSet<String>,
    dirty_remotes: BTreeSet<(CallAgentKey, AcpRemoteSession)>,
    remotes: BTreeMap<(CallAgentKey, AcpRemoteSession), (RemoteCosts, RemoteCosts)>,
}

impl CostBatch {
    pub(super) fn touch_agent(&mut self, agent: &CallAgentKey) {
        self.agents.insert(agent.clone());
    }

    pub(super) fn touch_session(&mut self, session: &str) {
        self.sessions.insert(session.to_owned());
    }

    pub(super) async fn apply_acp(
        &mut self,
        db: &impl ConnectionTrait,
        agent: &CallAgentKey,
        change: AcpCostChange,
    ) -> Result<()> {
        // An account attribution change can affect explicit analysis even if totals are equal.
        self.touch_session(&agent.session_id);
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
        for prompt in [before, after].into_iter().flatten() {
            if let Some(scope) = &prompt.acp_cost_scope {
                remotes.insert(scope.session.clone());
                continue;
            }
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
            if before != after {
                write_remote_selection(db, &agent, &remote, &after).await?;
            }
        }
        Ok(())
    }

    pub(super) async fn write(mut self, db: &impl ConnectionTrait, revision: i64) -> Result<()> {
        self.refresh_remotes(db).await?;
        for agent in self.agents {
            db.execute_raw(statement(
                "INSERT INTO call_agent_revisions(session_id,agent_id,revision) VALUES(?,?,?)
                 ON CONFLICT(session_id,agent_id) DO UPDATE SET revision=excluded.revision",
                vec![
                    agent.session_id.into(),
                    agent.agent_id.into(),
                    revision.into(),
                ],
            ))
            .await?;
        }
        for session in self.sessions {
            db.execute_raw(statement(
                "INSERT INTO call_session_revisions(session_id,revision) VALUES(?,?)
                 ON CONFLICT(session_id) DO UPDATE SET revision=excluded.revision",
                vec![session.into(), revision.into()],
            ))
            .await?;
        }
        Ok(())
    }
}

pub(super) async fn read_agent_costs(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
) -> Result<GroupedCosts> {
    read_one_scope(db, CostReadScope::Agent(agent)).await
}

pub(super) async fn read_session_costs(
    db: &impl ConnectionTrait,
    session: &str,
) -> Result<GroupedCosts> {
    read_one_scope(db, CostReadScope::Session(session)).await
}

pub(super) async fn read_global_costs(db: &impl ConnectionTrait) -> Result<GroupedCosts> {
    read_one_scope(db, CostReadScope::Global).await
}

pub(super) async fn read_committed_session_costs(
    db: &impl ConnectionTrait,
) -> Result<BTreeMap<String, GroupedCosts>> {
    read_costs(db, CostReadScope::CommittedSessions)
        .await?
        .into_iter()
        .map(|(scope, material)| {
            Ok((
                scope.context("missing session key in cost rollup")?,
                material.finish()?,
            ))
        })
        .collect()
}

async fn read_one_scope(
    db: &impl ConnectionTrait,
    scope: CostReadScope<'_>,
) -> Result<GroupedCosts> {
    read_costs(db, scope)
        .await?
        .remove(&None)
        .unwrap_or_default()
        .finish()
}

enum CostReadScope<'a> {
    Agent(&'a CallAgentKey),
    Session(&'a str),
    Global,
    CommittedSessions,
}

struct CostReadPlan {
    ledger: &'static str,
    filter: &'static str,
    bucket: &'static str,
    remote_filter: Option<&'static str>,
    remote_bucket: &'static str,
    values: Vec<Value>,
}

impl CostReadScope<'_> {
    fn plan(self) -> CostReadPlan {
        const LEDGER: &str = "api_call_ledger";
        // Bound sessions and unbound roots are disjoint populations. Each arm
        // has a separate index prefix; no OR across a table-sized ledger scan.
        const ONE_SESSION: &str = "(
            SELECT * FROM api_call_ledger INDEXED BY api_call_ledger_by_agent
                WHERE session_id=?1
            UNION ALL
            SELECT * FROM api_call_ledger INDEXED BY api_call_ledger_by_root
                WHERE root_thread_id=?1 AND session_id IS NULL AND agent_id IS NULL
        )";
        let (ledger, filter, remote_filter, values) = match self {
            Self::Agent(agent) if agent.agent_id.is_empty() => (
                LEDGER,
                "l.root_thread_id=?1 AND l.session_id IS NULL AND l.agent_id IS NULL",
                None,
                vec![agent.session_id.clone().into()],
            ),
            Self::Agent(agent) => (
                LEDGER,
                "l.session_id=?1 AND l.agent_id=?2",
                Some("r.session_id=?1 AND r.agent_id=?2"),
                agent_read::agent_values(agent),
            ),
            Self::Session(session) => (
                ONE_SESSION,
                "TRUE",
                Some("r.session_id=?1"),
                vec![session.into()],
            ),
            Self::Global => (LEDGER, "TRUE", Some("TRUE"), vec![]),
            Self::CommittedSessions => {
                return CostReadPlan {
                    ledger: LEDGER,
                    // A stamp is membership/revision only, never a source of money.
                    filter: "EXISTS (SELECT 1 FROM call_session_revisions s
                                     WHERE s.session_id=COALESCE(l.session_id,l.root_thread_id))",
                    bucket: "COALESCE(l.session_id,l.root_thread_id)",
                    remote_filter: Some(
                        "EXISTS (SELECT 1 FROM call_session_revisions s
                                                 WHERE s.session_id=r.session_id)",
                    ),
                    remote_bucket: "r.session_id",
                    values: vec![],
                };
            }
        };
        CostReadPlan {
            ledger,
            filter,
            bucket: "NULL",
            remote_filter,
            remote_bucket: "NULL",
            values,
        }
    }
}

impl CostReadPlan {
    fn direct_sql(&self) -> String {
        let Self {
            ledger,
            filter,
            bucket,
            ..
        } = self;
        // Native values are already frozen scalar columns. Return one counted
        // contribution per dimension, not JSON per physical row and not a REAL sum.
        // For ACP use the effective prompt/generation evidence; covered prompts
        // belong solely to the independent remote selection below.
        format!(
            "WITH dimensions(cost_kind) AS (VALUES ('standard'),('actual')),
             direct AS (
                 SELECT {bucket} AS scope_key, 'native' AS source, 'apiAttempt' AS unit,
                        l.call_purpose AS purpose, d.cost_kind,
                        c.value_status,c.currency,c.amount_decimal,c.evidence,c.reason,NULL AS acp_value
                 FROM {ledger} AS l CROSS JOIN dimensions d
                 LEFT JOIN cost_assessments c ON c.ledger_kind=l.kind AND c.inference_id=l.inference_id
                     AND c.cost_kind=d.cost_kind AND c.evidence_revision=0
                 WHERE {filter} AND l.kind='native' AND l.native_supplement_json IS NOT NULL
                 UNION ALL
                 SELECT {bucket}, 'acp',
                        json_extract(COALESCE(l.effective_observation_json,l.observation_json),'$.unit'),
                        json_extract(COALESCE(l.effective_observation_json,l.observation_json),'$.purpose'),
                        d.cost_kind,NULL,NULL,NULL,NULL,NULL,
                        json_extract(COALESCE(l.effective_observation_json,l.observation_json),
                                     '$.costs.' || d.cost_kind || '.value')
                 FROM {ledger} AS l CROSS JOIN dimensions d
                 WHERE {filter} AND l.kind='acp' AND l.acp_remote_id IS NULL
             )
             SELECT scope_key,source,unit,purpose,cost_kind,value_status,currency,amount_decimal,
                    evidence,reason,acp_value,COUNT(*) AS copies
             FROM direct GROUP BY scope_key,source,unit,purpose,cost_kind,value_status,currency,
                                  amount_decimal,evidence,reason,acp_value",
        )
    }
}

/// A read-private builder: accumulate directly into keyed purposes, then
/// merge each purpose once for the overall totals. Never clone the growing
/// scope or maintain a sorted Vec by inserting one call at a time.
#[derive(Default)]
struct ReadCosts(BTreeMap<Option<String>, CommittedCosts>);

/// Reads only the selected amounts. Writer-only rules and the redundant
/// per-remote overall (reconstructed from its purposes) are not decoded.
#[derive(serde::Deserialize)]
struct ReadRemoteCosts {
    prompts: ReadRemotePrompts,
    reports: SelectedCosts,
}

#[derive(serde::Deserialize)]
struct ReadRemotePrompts {
    by_purpose: Vec<(Option<String>, CommittedCosts)>,
}

impl ReadCosts {
    fn add(&mut self, purpose: Option<String>, selected: &SelectedCosts) -> Result<()> {
        self.0
            .entry(purpose)
            .or_default()
            .append_selected(selected)?;
        Ok(())
    }

    fn add_remote(&mut self, remote: ReadRemoteCosts) -> Result<()> {
        for (purpose, costs) in remote.prompts.by_purpose {
            self.0
                .entry(purpose)
                .or_default()
                .append_aggregate(&costs)?;
        }
        if remote.reports != SelectedCosts::default() {
            self.add(None, &remote.reports)?;
        }
        Ok(())
    }

    fn finish(self) -> Result<GroupedCosts> {
        let mut result = GroupedCosts::default();
        for (purpose, costs) in self.0 {
            if costs == CommittedCosts::default() {
                continue;
            }
            result.overall.append_aggregate(&costs)?;
            result.by_purpose.push((purpose, costs));
        }
        Ok(result)
    }
}

async fn read_costs(
    db: &impl ConnectionTrait,
    scope: CostReadScope<'_>,
) -> Result<BTreeMap<Option<String>, ReadCosts>> {
    let plan = scope.plan();
    let CostReadPlan {
        ledger,
        filter,
        bucket,
        remote_filter,
        remote_bucket,
        values,
    } = &plan;
    let mut costs = BTreeMap::<Option<String>, ReadCosts>::new();
    let direct = db
        .query_all_raw(statement(&plan.direct_sql(), values.clone()))
        .await?;
    let direct_groups = direct.len();
    for row in direct {
        let (unit, value) = if row.try_get::<String>("", "source")? == "native" {
            (ObservationUnit::ApiAttempt, frozen_native_value(&row)?)
        } else {
            let unit = serde_json::from_value(row.try_get::<String>("", "unit")?.into())?;
            let value = row
                .try_get::<Option<String>>("", "acp_value")?
                .map(|value| serde_json::from_str(&value))
                .transpose()?
                .unwrap_or_else(|| crate::CostAssessment::default().value);
            (unit, value)
        };
        let kind = match row.try_get::<String>("", "cost_kind")?.as_str() {
            "standard" => CostKind::Standard,
            "actual" => CostKind::Actual,
            other => bail!("invalid grouped cost dimension {other}"),
        };
        let selected = SelectedCosts::from_uncovered_assessment(
            unit,
            kind,
            &value,
            u64::try_from(row.try_get::<i64>("", "copies")?)?,
        );
        costs
            .entry(row.try_get("", "scope_key")?)
            .or_default()
            .add(row.try_get("", "purpose")?, &selected)?;
    }
    // V1/V2 and undecodable originals retain their old evidence classification.
    for row in db.query_all_raw(statement(
        &format!("SELECT {bucket} AS scope_key,l.recorded_at,l.inference_id,l.run_id,
                          l.legacy_billing_evidence AS billing_json
                 FROM {ledger} AS l WHERE {filter} AND l.kind='native' AND l.native_supplement_json IS NULL"),
        values.clone(),
    )).await? {
        let terminal = agent_read::native_row_with_terminal(&row)?.0;
        let selected = SelectedCosts::from_uncovered_terminal(&terminal);
        costs.entry(row.try_get("", "scope_key")?).or_default().add(terminal.purpose, &selected)?;
    }
    let selections = if let Some(predicate) = remote_filter {
        db.query_all_raw(statement(
            &format!("SELECT {remote_bucket} AS scope_key,selection_json FROM acp_cost_selections r WHERE {predicate}"),
            values.clone(),
        )).await?
    } else {
        Vec::new()
    };
    tracing::debug!(
        operation = "cost_scope_aggregate",
        partitioned = *bucket != "NULL",
        direct_groups,
        remote_selections = selections.len(),
    );
    for row in selections {
        let remote = serde_json::from_str(&row.try_get::<String>("", "selection_json")?)?;
        costs
            .entry(row.try_get("", "scope_key")?)
            .or_default()
            .add_remote(remote)?;
    }
    Ok(costs)
}

fn frozen_native_value(row: &sea_orm::QueryResult) -> Result<CostValue> {
    let evidence = || -> Result<CostEvidence> {
        Ok(serde_json::from_value(
            row.try_get::<String>("", "evidence")?.into(),
        )?)
    };
    Ok(match row.try_get::<String>("", "value_status")?.as_str() {
        "known" => CostValue::Known {
            amount: Money {
                currency: Currency::new(row.try_get::<String>("", "currency")?)?,
                amount: pl_model_types::model::parse_decimal(
                    &row.try_get::<String>("", "amount_decimal")?,
                )?,
            },
            evidence: evidence()?,
        },
        "zero" => CostValue::Zero {
            currency: row
                .try_get::<Option<String>>("", "currency")?
                .map(Currency::new)
                .transpose()?,
            reason: serde_json::from_value::<ZeroCostReason>(
                row.try_get::<String>("", "reason")?.into(),
            )?,
            evidence: evidence()?,
        },
        "unknown" => CostValue::Unknown {
            reason: serde_json::from_value::<CostUnknownReason>(
                row.try_get::<String>("", "reason")?.into(),
            )?,
        },
        other => bail!("invalid grouped Native cost value {other}"),
    })
}

pub(super) async fn read_agent_aggregate(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
) -> Result<(crate::AgentUsageAccumulator, crate::CostSummary, u64, bool)> {
    let revision = db
        .query_one_raw(statement(
            "SELECT revision FROM call_agent_revisions WHERE session_id=? AND agent_id=?",
            agent_read::agent_values(agent),
        ))
        .await?
        .map(|row| row.try_get::<i64>("", "revision"))
        .transpose()?
        .unwrap_or_default();
    let costs = read_agent_costs(db, agent).await?;
    Ok((
        usage::read_agent(db, agent).await?,
        costs.snapshot(),
        u64::try_from(revision)?,
        costs.overall.has_source_gap(),
    ))
}

/// Detailed coverage is read only when a caller explicitly requests it.
pub(super) async fn read_report_details(
    db: &impl ConnectionTrait,
    scope: crate::CostScope<'_>,
) -> Result<Vec<(CallAgentKey, SelectedCosts)>> {
    use crate::CostScope;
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

#[cfg(test)]
mod query_plan_tests {
    use anyhow::Result;
    use sea_orm::ConnectionTrait;

    use crate::ledger::calls::{CallsStore, statement};

    use super::CostReadScope;

    #[tokio::test]
    async fn cost_reads_seek_session_ownership_and_frozen_assessment_keys() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
        for scope in [
            CostReadScope::Session("one-root"),
            CostReadScope::CommittedSessions,
        ] {
            let plan = scope.plan();
            let keyed = !plan.values.is_empty();
            let rows = store
                .writer
                .db
                .query_all_raw(statement(
                    &format!("EXPLAIN QUERY PLAN {}", plan.direct_sql()),
                    plan.values,
                ))
                .await?;
            let details = rows
                .iter()
                .map(|row| row.try_get::<String>("", "detail"))
                .collect::<std::result::Result<Vec<_>, _>>()?
                .join("\n");
            assert!(
                details.contains("ledger_kind=? AND inference_id=? AND cost_kind=?"),
                "{details}"
            );
            if keyed {
                assert!(
                    details.contains("api_call_ledger_by_agent (session_id=?)"),
                    "{details}"
                );
                assert!(
                    details.contains("api_call_ledger_by_root (root_thread_id=?)"),
                    "{details}"
                );
            } else {
                assert!(
                    details.lines().any(|line| {
                        line.starts_with("SEARCH s ")
                            && line.ends_with("USING PRIMARY KEY (session_id=?)")
                    }),
                    "{details}"
                );
            }
        }
        store.close().await
    }
}
