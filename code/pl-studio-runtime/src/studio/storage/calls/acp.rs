//! ACP prompt 终态、AGY 测量补全与对端累计费用状态的 writer mutation。
//!
//! 三者都是幂等事实：终态按 `(kind,inference_id)` 去重；测量只补全已有终态并替换同一
//! 性能样本；费用是对端累计快照的最新状态，重复通知不相加。归属冲突与非法金额显式失败，
//! 由唯一 writer 记为统计缺口，不悄悄覆盖已结算事实。

use super::*;

/// ACP prompt 成功且有正文估算时的性能样本；估算与 prompt wall time 绑定。
#[derive(Debug, Clone)]
pub(crate) struct AcpEstimateSample {
    pub(crate) account_id: String,
    pub(crate) account_display_name: String,
    /// ACP 选择的模型只是配置身份，不是已验证的实际调用模型。
    pub(crate) model_id: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) output_tokens: u64,
    pub(crate) response_millis: u64,
}

/// 一个 ACP prompt 的终态事实；每个 prompt 只产生一条，包括无正文、失败与取消。
#[derive(Debug, Clone)]
pub(crate) struct AcpTerminalFact {
    pub(crate) agent: CallAgentKey,
    pub(crate) instance_id: String,
    pub(crate) root_thread_id: String,
    pub(crate) thread_id: String,
    pub(crate) run_id: Option<String>,
    /// 现有 `acp:{generation}:{sequence}`；generation 全局唯一且实例内稳定。
    pub(crate) record_id: String,
    /// 原观测 UTC 秒，不是入库时间。
    pub(crate) completed_at: i64,
    /// 版本化的归一化 Terminal JSON；其内容哈希成为账本里不变的 Terminal 身份。
    pub(crate) observation_json: String,
    pub(crate) estimate: Option<AcpEstimateSample>,
}

impl AcpTerminalFact {
    pub(crate) fn validate(&self) -> Result<()> {
        self.agent.validate()?;
        ensure!(
            !self.instance_id.is_empty()
                && !self.root_thread_id.is_empty()
                && !self.thread_id.is_empty()
                && !self.record_id.is_empty()
                && !self.observation_json.is_empty()
                && self.completed_at >= 0,
            "ACP terminal fact is missing identity or observation"
        );
        if let Some(estimate) = &self.estimate {
            ensure!(
                !estimate.account_id.is_empty(),
                "ACP text estimate is missing its account"
            );
        }
        Ok(())
    }

    pub(super) fn retained_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.agent.session_id.len()
            + self.agent.agent_id.len()
            + self.instance_id.len()
            + self.root_thread_id.len()
            + self.thread_id.len()
            + self.run_id.as_ref().map_or(0, String::len)
            + self.record_id.len()
            + self.observation_json.len()
            + self.estimate.as_ref().map_or(0, |estimate| {
                estimate.account_id.len()
                    + estimate.account_display_name.len()
                    + estimate.model_id.as_ref().map_or(0, String::len)
                    + estimate.effort.as_ref().map_or(0, String::len)
            })
    }
}

/// 已验证的 AGY 实测；是同一 ACP record 的补充，不是另一轮或另一笔费用。
#[derive(Debug, Clone)]
pub(crate) struct AcpMeasurementFact {
    pub(crate) agent: CallAgentKey,
    pub(crate) thread_id: String,
    /// 补全前与账本终态比对；无法证明同一 run 的测量不得归属。
    pub(crate) run_id: Option<String>,
    pub(crate) record_id: String,
    /// 三者共同构成外部证据身份：同一日志事实跨恢复/重复扫描只能归属一个终态。
    pub(crate) account_id: String,
    pub(crate) conversation_id: String,
    pub(crate) prompt_index: i64,
    pub(crate) output_tokens: u64,
    pub(crate) response_millis: u64,
    /// 实际已验证的模型 step 数；未证明时保持 `None`。
    pub(crate) call_count: Option<u64>,
    /// 补全后的归一化 observation JSON；Terminal 部分与首次写入完全相同。
    pub(crate) observation_json: String,
    /// 终态成功时生成/替换性能样本所需的展示身份；非成功终态为 `None`。
    pub(crate) sample: Option<AcpMeasuredIdentity>,
}

#[derive(Debug, Clone)]
pub(crate) struct AcpMeasuredIdentity {
    pub(crate) account_display_name: String,
    pub(crate) reported_model: Option<String>,
    pub(crate) effort: Option<String>,
}

impl AcpMeasurementFact {
    pub(crate) fn validate(&self) -> Result<()> {
        self.agent.validate()?;
        ensure!(
            !self.thread_id.is_empty()
                && !self.record_id.is_empty()
                && !self.account_id.is_empty()
                && !self.conversation_id.is_empty()
                && !self.observation_json.is_empty()
                && self.prompt_index >= 0,
            "ACP measurement is missing its identity or evidence"
        );
        ensure!(
            i64::try_from(self.output_tokens).is_ok()
                && i64::try_from(self.response_millis).is_ok()
                && self
                    .call_count
                    .is_none_or(|calls| i64::try_from(calls).is_ok()),
            "ACP measurement exceeds SQLite integer range"
        );
        Ok(())
    }

    pub(super) fn retained_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.agent.session_id.len()
            + self.agent.agent_id.len()
            + self.thread_id.len()
            + self.run_id.as_ref().map_or(0, String::len)
            + self.record_id.len()
            + self.account_id.len()
            + self.conversation_id.len()
            + self.observation_json.len()
            + self.sample.as_ref().map_or(0, |sample| {
                sample.account_display_name.len()
                    + sample.reported_model.as_ref().map_or(0, String::len)
                    + sample.effort.as_ref().map_or(0, String::len)
            })
    }
}

pub(crate) use pl_studio_statistics::AcpCostSessionOrigin;

#[derive(Debug, Clone)]
pub(crate) struct AcpCostFact {
    pub(crate) agent: CallAgentKey,
    pub(crate) thread_id: String,
    pub(crate) observation: pl_studio_statistics::AcpCostObservation,
}

impl AcpCostFact {
    pub(crate) fn validate(&self) -> Result<()> {
        self.agent.validate()?;
        ensure!(
            !self.thread_id.is_empty(),
            "ACP cost report is missing its thread"
        );
        self.observation.validate()?;
        i64::try_from(self.observation.source_sequence)?;
        Ok(())
    }

    pub(super) fn retained_bytes(&self) -> usize {
        let report = &self.observation;
        std::mem::size_of::<Self>()
            + self.agent.session_id.len()
            + self.agent.agent_id.len()
            + self.thread_id.len()
            + report.instance_id.len()
            + report.session.account_id.len()
            + report.session.external_session_id.len()
            + report.currency.as_str().len()
            + report.classification.source.len()
            + report.classification.basis.as_ref().map_or(0, String::len)
    }
}

pub(super) fn terminal_cost_account(
    terminal: &pl_studio_statistics::TerminalObservation,
) -> Option<String> {
    terminal.account_id.clone().or_else(|| {
        terminal
            .acp_cost_scope
            .as_ref()
            .map(|scope| scope.session.account_id.clone())
    })
}

/// 写入一个 ACP 终态；同一事实重放为 no-op，不同事实冲突且不覆盖已结算账本。
pub(super) async fn apply_terminal(
    db: &DatabaseTransaction,
    fact: &AcpTerminalFact,
) -> Result<MaterialChanges> {
    fact.validate()?;
    ensure_thread_owner(db, &fact.thread_id, &fact.agent).await?;
    let terminal: pl_studio_statistics::TerminalObservation =
        serde_json::from_str(&fact.observation_json)?;
    terminal.validate()?;
    ensure!(
        terminal.unit == pl_studio_statistics::ObservationUnit::AcpPrompt
            && terminal.record_id == fact.record_id
            && terminal.completed_at == fact.completed_at
            && terminal.correlation.run_id == fact.run_id,
        "ACP terminal differs from its durable identity"
    );
    if let Some(scope) = &terminal.acp_cost_scope {
        bind_cost_owner(db, &scope.session, &fact.agent).await?;
    }
    let hash = any_agent::context::content_hash(fact.observation_json.as_bytes());
    let inserted = db
        .execute_raw(statement(
            "INSERT INTO api_call_ledger(
                kind,inference_id,root_thread_id,thread_id,run_id,recorded_at,content_hash,billing_json,
                session_id,agent_id,instance_id,observation_json,effective_cost_account,effective_cost_at)
             VALUES('acp',?,?,?,?,?,?,NULL,?,?,?,?,?,?)
             ON CONFLICT(kind,inference_id) DO NOTHING",
            vec![
                fact.record_id.clone().into(),
                fact.root_thread_id.clone().into(),
                fact.thread_id.clone().into(),
                fact.run_id.clone().into(),
                fact.completed_at.into(),
                hash.clone().into(),
                fact.agent.session_id.clone().into(),
                fact.agent.agent_id.clone().into(),
                fact.instance_id.clone().into(),
                fact.observation_json.clone().into(),
                terminal_cost_account(&terminal).into(),
                terminal.completed_at.into(),
            ],
        ))
        .await?;
    if inserted.rows_affected() == 0 {
        let existing = db
            .query_one_raw(statement(
                "SELECT content_hash,root_thread_id,thread_id,run_id,session_id,agent_id
                 FROM api_call_ledger WHERE kind='acp' AND inference_id=?",
                vec![fact.record_id.clone().into()],
            ))
            .await?
            .context("conflicting ACP terminal is missing from the ledger")?;
        ensure!(
            existing.try_get::<String>("", "content_hash")? == hash
                && existing.try_get::<String>("", "root_thread_id")? == fact.root_thread_id
                && existing.try_get::<String>("", "thread_id")? == fact.thread_id
                && existing.try_get::<Option<String>>("", "run_id")? == fact.run_id
                && existing
                    .try_get::<Option<String>>("", "session_id")?
                    .as_deref()
                    == Some(fact.agent.session_id.as_str())
                && existing
                    .try_get::<Option<String>>("", "agent_id")?
                    .as_deref()
                    == Some(fact.agent.agent_id.as_str()),
            "ACP terminal {} conflicts with the durable ledger record",
            fact.record_id
        );
        // 重放不得把已被 AGY 实测替换的样本降回估算。
        return Ok(MaterialChanges::default());
    }
    ensure!(
        terminal.record_id == fact.record_id,
        "ACP terminal observation identity differs"
    );
    dual_costs::record(db, "acp", &fact.record_id, 0, &terminal.costs).await?;
    let usage = Some(usage::UsageChange::terminal(None, &terminal)?);
    let acp_cost = Some(cost_material::AcpCostChange::Prompt {
        before: None,
        after: Box::new(terminal),
    });
    let Some(estimate) = &fact.estimate else {
        return Ok(MaterialChanges {
            agent_ledger: true,
            costs: true,
            usage,
            acp_cost,
            ..Default::default()
        });
    };
    performance::record(
        db,
        &performance::PerformanceSample {
            thread_id: fact.thread_id.clone(),
            call_id: fact.record_id.clone(),
            purpose: Some(performance::ACP_TEXT_ESTIMATE.into()),
            usage_status: any_agent::usage::UsageStatus::Partial,
            first_output_source: crate::FirstOutputSource::Unobserved,
            throughput_valid: true,
            completed_at: fact.completed_at,
            account_id: Some(estimate.account_id.clone()),
            account_display_name: Some(estimate.account_display_name.clone()),
            model_id: estimate.model_id.clone(),
            sent_model: None,
            reported_model: None,
            effort: estimate.effort.clone(),
            requested_service_tier: Some("notApplicable".into()),
            output_tokens: opt_i64(estimate.output_tokens),
            ttft_millis: None,
            decode_millis: None,
            response_millis: opt_i64(estimate.response_millis),
            session_id: Some(fact.agent.session_id.clone()),
            agent_id: Some(fact.agent.agent_id.clone()),
            source: performance::SOURCE_ACP_TEXT_ESTIMATE,
            evidence: performance::EVIDENCE_ESTIMATED,
            unit: performance::UNIT_ACP_PROMPT,
            call_count: None,
        },
    )
    .await?;
    Ok(MaterialChanges {
        performance: true,
        costs: true,
        usage,
        acp_cost,
        ..Default::default()
    })
}

/// 以已验证的 AGY 实测补全终态；Terminal 哈希不变，测量证据独立比较。
///
/// 缺终态、归属不符、证据已属于另一终态或与已存证据不同都是显式失败，不创建伪成功。
pub(super) async fn apply_measurement(
    db: &DatabaseTransaction,
    fact: &AcpMeasurementFact,
) -> Result<MaterialChanges> {
    fact.validate()?;
    ensure_thread_owner(db, &fact.thread_id, &fact.agent).await?;
    let existing = db
        .query_one_raw(statement(
            "SELECT recorded_at,run_id,session_id,agent_id,
                    COALESCE(effective_observation_json,observation_json) AS observation_json,
                    agy_conversation_id,agy_prompt_index,agy_account_id
             FROM api_call_ledger WHERE kind='acp' AND inference_id=?",
            vec![fact.record_id.clone().into()],
        ))
        .await?
        .with_context(|| {
            format!(
                "ACP measurement for {} has no admitted terminal record",
                fact.record_id
            )
        })?;
    ensure!(
        existing
            .try_get::<Option<String>>("", "session_id")?
            .as_deref()
            == Some(fact.agent.session_id.as_str())
            && existing
                .try_get::<Option<String>>("", "agent_id")?
                .as_deref()
                == Some(fact.agent.agent_id.as_str())
            && existing.try_get::<Option<String>>("", "run_id")? == fact.run_id,
        "ACP measurement does not match the agent or run of terminal {}",
        fact.record_id
    );
    let other = db
        .query_one_raw(statement(
            "SELECT inference_id FROM api_call_ledger
             WHERE agy_account_id=? AND agy_conversation_id=? AND agy_prompt_index=?
               AND NOT (kind='acp' AND inference_id=?)",
            vec![
                fact.account_id.clone().into(),
                fact.conversation_id.clone().into(),
                fact.prompt_index.into(),
                fact.record_id.clone().into(),
            ],
        ))
        .await?;
    ensure!(
        other.is_none(),
        "AGY evidence {}/{}#{} is already attributed to another terminal record",
        fact.account_id,
        fact.conversation_id,
        fact.prompt_index
    );
    let known_evidence = (
        existing.try_get::<Option<String>>("", "agy_account_id")?,
        existing.try_get::<Option<String>>("", "agy_conversation_id")?,
        existing.try_get::<Option<i64>>("", "agy_prompt_index")?,
    );
    if known_evidence
        .0
        .as_deref()
        .is_some_and(|account| account == fact.account_id)
        && known_evidence.1.as_deref() == Some(fact.conversation_id.as_str())
        && known_evidence.2 == Some(fact.prompt_index)
    {
        ensure!(
            existing.try_get::<String>("", "observation_json")? == fact.observation_json,
            "ACP measurement {} conflicts with the durable evidence of terminal {}",
            fact.conversation_id,
            fact.record_id
        );
        return Ok(MaterialChanges::default());
    }
    ensure!(
        known_evidence.0.is_none() && known_evidence.1.is_none() && known_evidence.2.is_none(),
        "ACP terminal {} already carries a different AGY evidence",
        fact.record_id
    );
    let previous: pl_studio_statistics::TerminalObservation =
        serde_json::from_str(&existing.try_get::<String>("", "observation_json")?)?;
    let effective: pl_studio_statistics::TerminalObservation =
        serde_json::from_str(&fact.observation_json)?;
    ensure!(
        previous.record_id == fact.record_id && effective.record_id == fact.record_id,
        "ACP measurement observation identity differs from its original terminal"
    );
    effective.validate()?;
    ensure!(
        effective.unit == pl_studio_statistics::ObservationUnit::AcpPrompt
            && effective.correlation.run_id == fact.run_id
            && effective
                .account_id
                .as_deref()
                .is_none_or(|account| account == fact.account_id),
        "ACP measurement differs from its durable account, run or unit"
    );
    if let Some(scope) = &effective.acp_cost_scope {
        ensure!(
            scope.session.account_id == fact.account_id,
            "ACP measurement scope differs from its durable account"
        );
        bind_cost_owner(db, &scope.session, &fact.agent).await?;
    }
    if previous.costs != effective.costs {
        dual_costs::record(db, "acp", &fact.record_id, 1, &effective.costs).await?;
    }
    let costs_changed = previous.costs != effective.costs
        || previous.account_id != effective.account_id
        || previous.reported_model != effective.reported_model
        || previous.purpose != effective.purpose
        || previous.completed_at != effective.completed_at
        || previous.unit != effective.unit
        || previous.acp_cost_scope != effective.acp_cost_scope;
    db.execute_raw(statement(
        "UPDATE api_call_ledger
         SET effective_observation_json=?,agy_conversation_id=?,agy_prompt_index=?,agy_account_id=?,effective_cost_account=?,effective_cost_at=?
         WHERE kind='acp' AND inference_id=?",
        vec![
            fact.observation_json.clone().into(),
            fact.conversation_id.clone().into(),
            fact.prompt_index.into(),
            fact.account_id.clone().into(),
            terminal_cost_account(&effective).into(),
            effective.completed_at.into(),
            fact.record_id.clone().into(),
        ],
    ))
    .await?;
    let usage = Some(usage::UsageChange::terminal(Some(&previous), &effective)?);
    let acp_cost = costs_changed.then(|| cost_material::AcpCostChange::Prompt {
        before: Some(Box::new(previous)),
        after: Box::new(effective),
    });
    let Some(sample) = &fact.sample else {
        return Ok(MaterialChanges {
            agent_ledger: true,
            costs: costs_changed,
            usage,
            acp_cost,
            ..Default::default()
        });
    };
    performance::replace_with_measurement(
        db,
        &performance::MeasuredAcpSample {
            thread_id: fact.thread_id.clone(),
            call_id: fact.record_id.clone(),
            completed_at: existing.try_get("", "recorded_at")?,
            session_id: fact.agent.session_id.clone(),
            agent_id: fact.agent.agent_id.clone(),
            account_id: fact.account_id.clone(),
            account_display_name: sample.account_display_name.clone(),
            reported_model: sample.reported_model.clone(),
            effort: sample.effort.clone(),
            output_tokens: i64::try_from(fact.output_tokens)?,
            response_millis: i64::try_from(fact.response_millis)?,
            call_count: fact.call_count.map(i64::try_from).transpose()?,
        },
    )
    .await?;
    Ok(MaterialChanges {
        performance: true,
        costs: costs_changed,
        usage,
        acp_cost,
        ..Default::default()
    })
}

/// A remote cumulative stream belongs to one local Agent, independently of
/// dimension, currency, or execution epoch.
async fn bind_cost_owner(
    db: &impl ConnectionTrait,
    remote: &pl_studio_statistics::AcpRemoteSession,
    agent: &CallAgentKey,
) -> Result<()> {
    let remote_key = || {
        vec![
            remote.account_id.clone().into(),
            remote.external_session_id.clone().into(),
        ]
    };
    let owner = || {
        vec![
            agent.session_id.clone().into(),
            agent.agent_id.clone().into(),
        ]
    };
    ensure!(
        db.query_one_raw(statement(
            "SELECT 1 FROM legacy_acp_cost_state WHERE account_id=? AND external_session_id=?
             AND (session_id<>? OR agent_id<>?) LIMIT 1",
            [remote_key(), owner()].concat(),
        ))
        .await?
        .is_none(),
        "ACP remote session already belongs to another agent"
    );
    db.execute_raw(statement(
        "INSERT INTO acp_cost_owners(account_id,external_session_id,session_id,agent_id) VALUES(?,?,?,?)
         ON CONFLICT(account_id,external_session_id) DO NOTHING",
        [remote_key(), owner()].concat(),
    )).await?;
    ensure!(
        db.query_one_raw(statement(
            "SELECT 1 FROM acp_cost_owners WHERE account_id=? AND external_session_id=?
             AND session_id=? AND agent_id=?",
            [remote_key(), owner()].concat(),
        ))
        .await?
        .is_some(),
        "ACP remote session already belongs to another agent"
    );
    Ok(())
}

pub(super) async fn replay_cost_reports(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    state: &mut agent_read::AgentCostState,
) -> Result<()> {
    for row in db
        .query_all_raw(statement(
            "SELECT thread_id,body,rejection FROM acp_cost_reports
         WHERE session_id=? AND agent_id=? ORDER BY arrival",
            vec![
                agent.session_id.clone().into(),
                agent.agent_id.clone().into(),
            ],
        ))
        .await?
    {
        let observed = serde_json::from_str(&row.try_get::<String>("", "body")?)?;
        let thread_id = pl_protocol::ThreadId::new(row.try_get::<String>("", "thread_id")?)?;
        let rejected: Option<String> = row.try_get("", "rejection")?;
        let result = state.apply_report(thread_id, observed);
        ensure!(
            result.is_err() == rejected.is_some(),
            "ACP report replay disagrees with its recorded disposition: {result:?}"
        );
    }
    Ok(())
}

pub(super) async fn replay_remote_reports(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    remote: &pl_studio_statistics::AcpRemoteSession,
    state: &mut agent_read::AgentCostState,
) -> Result<()> {
    for row in db.query_all_raw(statement(
        "SELECT thread_id,body,rejection,lease_current FROM acp_cost_reports
         WHERE account_id=? AND external_session_id=? AND session_id=? AND agent_id=? ORDER BY arrival",
        vec![remote.account_id.clone().into(), remote.external_session_id.clone().into(),
            agent.session_id.clone().into(), agent.agent_id.clone().into()],
    )).await? {
        let report = serde_json::from_str(&row.try_get::<String>("", "body")?)?;
        let thread_id = pl_protocol::ThreadId::new(row.try_get::<String>("", "thread_id")?)?;
        let active = row.try_get::<i64>("", "lease_current")? != 0;
        let rejected: Option<String> = row.try_get("", "rejection")?;
        let result = state.apply_scoped_report(thread_id, report, active);
        ensure!(result.is_err() == rejected.is_some(),
            "ACP scoped report replay disagrees with its recorded disposition: {result:?}");
    }
    Ok(())
}

pub(super) async fn write_remote_head(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
    remote: &pl_studio_statistics::AcpRemoteSession,
    head: &pl_studio_statistics::AcpReportHead,
) -> Result<()> {
    let updated = db
        .execute_raw(statement(
            "UPDATE acp_cost_owners SET report_head_json=? WHERE session_id=? AND agent_id=?
         AND account_id=? AND external_session_id=?",
            vec![
                serde_json::to_string(head)?.into(),
                agent.session_id.clone().into(),
                agent.agent_id.clone().into(),
                remote.account_id.clone().into(),
                remote.external_session_id.clone().into(),
            ],
        ))
        .await?;
    ensure!(
        updated.rows_affected() == 1,
        "ACP report head has no durable owner"
    );
    Ok(())
}

async fn is_cost_report_lease_current(
    db: &impl ConnectionTrait,
    fact: &AcpCostFact,
) -> Result<bool> {
    let values = || agent_read::agent_values(&fact.agent);
    let active = db
        .query_one_raw(statement(
            "SELECT thread_id,instance_id FROM acp_cost_reports
         WHERE session_id=? AND agent_id=? AND lease_current=1 ORDER BY arrival DESC LIMIT 1",
            values(),
        ))
        .await?;
    let Some(active) = active else {
        return Ok(true);
    };
    if active.try_get::<String>("", "instance_id")? == fact.observation.instance_id {
        return Ok(active.try_get::<String>("", "thread_id")? == fact.thread_id);
    }
    let mut values = values();
    values.push(fact.observation.instance_id.clone().into());
    Ok(db.query_one_raw(statement(
        "SELECT 1 FROM acp_cost_reports WHERE session_id=? AND agent_id=? AND instance_id=? LIMIT 1",
        values,
    )).await?.is_none())
}

pub(super) async fn migrate_report_leases(db: &impl ConnectionTrait) -> Result<()> {
    db.execute_unprepared(
        "ALTER TABLE acp_cost_reports ADD COLUMN lease_current INTEGER NOT NULL DEFAULT 1
            CHECK(lease_current IN (0,1));
         WITH first_report AS (
             SELECT MIN(arrival) AS arrival
             FROM acp_cost_reports GROUP BY session_id,agent_id,instance_id
         ), active_at_report AS (
             SELECT r.arrival, MAX(f.arrival) OVER (
                 PARTITION BY r.session_id,r.agent_id ORDER BY r.arrival
                 ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW
             ) AS active
             FROM acp_cost_reports r LEFT JOIN first_report f ON r.arrival=f.arrival
         )
         UPDATE acp_cost_reports AS r SET lease_current=(
             SELECT r.thread_id=lease.thread_id AND r.instance_id=lease.instance_id
             FROM active_at_report a JOIN acp_cost_reports lease ON a.active=lease.arrival
             WHERE a.arrival=r.arrival
         );
         CREATE INDEX acp_cost_reports_current ON acp_cost_reports(session_id,agent_id,arrival)
            WHERE lease_current=1;
         CREATE INDEX acp_cost_reports_by_lease ON acp_cost_reports(session_id,agent_id,instance_id)",
    ).await?;
    db.execute_unprepared(
        "ALTER TABLE api_call_ledger ADD COLUMN acp_remote_account TEXT
             GENERATED ALWAYS AS (CASE WHEN kind='acp' THEN json_extract(
                 COALESCE(effective_observation_json,observation_json),'$.acpCostScope.session.accountId'
             ) END) VIRTUAL;
         ALTER TABLE api_call_ledger ADD COLUMN acp_remote_id TEXT
             GENERATED ALWAYS AS (CASE WHEN kind='acp' THEN json_extract(
                 COALESCE(effective_observation_json,observation_json),'$.acpCostScope.session.externalSessionId'
             ) END) VIRTUAL;
         ALTER TABLE api_call_ledger ADD COLUMN acp_prompt_account TEXT
             GENERATED ALWAYS AS (CASE WHEN kind='acp' THEN json_extract(
                 COALESCE(effective_observation_json,observation_json),'$.accountId'
             ) END) VIRTUAL;
         ALTER TABLE api_call_ledger ADD COLUMN acp_prompt_start INTEGER
             GENERATED ALWAYS AS (CASE WHEN kind='acp' THEN json_extract(
                 COALESCE(effective_observation_json,observation_json),'$.acpCostScope.interval.start'
             ) END) VIRTUAL;
         ALTER TABLE api_call_ledger ADD COLUMN acp_prompt_end INTEGER
             GENERATED ALWAYS AS (CASE WHEN kind='acp' THEN json_extract(
                 COALESCE(effective_observation_json,observation_json),'$.acpCostScope.interval.end'
             ) END) VIRTUAL;
         CREATE INDEX acp_ledger_by_remote
             ON api_call_ledger(session_id,agent_id,acp_remote_account,acp_remote_id,acp_prompt_end)
             WHERE kind='acp' AND acp_remote_id IS NOT NULL;
         CREATE INDEX acp_ledger_unbound_by_account
             ON api_call_ledger(session_id,agent_id,acp_prompt_account)
             WHERE kind='acp' AND acp_remote_id IS NULL;
         CREATE INDEX acp_cost_owners_by_account
             ON acp_cost_owners(session_id,agent_id,account_id,external_session_id);
         CREATE TABLE acp_cost_selections (
             session_id TEXT NOT NULL, agent_id TEXT NOT NULL,
             account_id TEXT NOT NULL, external_session_id TEXT NOT NULL,
             selection_json TEXT NOT NULL,
             has_coverage INTEGER NOT NULL,
             has_reports INTEGER NOT NULL,
             PRIMARY KEY(session_id,agent_id,account_id,external_session_id)
         );
         CREATE INDEX acp_cost_selections_coverage ON acp_cost_selections(session_id,agent_id,account_id)
             WHERE has_coverage=1;
         CREATE INDEX acp_cost_selections_details ON acp_cost_selections(session_id,agent_id)
             WHERE has_reports=1",
    ).await?;
    db.execute_unprepared(
        "ALTER TABLE acp_cost_owners ADD COLUMN report_head_json TEXT NOT NULL DEFAULT '{}'",
    )
    .await?;
    for row in db.query_all_raw(statement(
        "SELECT DISTINCT session_id,agent_id,account_id,external_session_id FROM acp_cost_reports",
        vec![],
    )).await? {
        let agent = CallAgentKey::new(row.try_get::<String>("", "session_id")?, row.try_get::<String>("", "agent_id")?)?;
        let remote = pl_studio_statistics::AcpRemoteSession {
            account_id: row.try_get("", "account_id")?,
            external_session_id: row.try_get("", "external_session_id")?,
        };
        agent_read::AgentCostState::migrate_remote_head(db, &agent, &remote).await?;
    }
    Ok(())
}

/// Persist the accepted order even when published totals do not change.
pub(super) async fn apply_cost(
    db: &DatabaseTransaction,
    fact: &AcpCostFact,
    staged: &mut Option<agent_read::AgentCostState>,
) -> Result<MaterialChanges> {
    fact.validate()?;
    ensure_thread_owner(db, &fact.thread_id, &fact.agent).await?;
    let report = &fact.observation;
    let session = &report.session;
    let kind = match report.kind {
        pl_studio_statistics::ReportedCostKind::Standard => "standard",
        pl_studio_statistics::ReportedCostKind::Actual => "actual",
        pl_studio_statistics::ReportedCostKind::Unclassified => "unclassified",
    };
    let currency = report.currency.as_str();
    let sequence = i64::try_from(report.source_sequence)?;
    bind_cost_owner(db, session, &fact.agent).await?;
    let body = serde_json::to_string(report)?;
    if db
        .query_one_raw(statement(
            "SELECT 1 FROM acp_cost_reports WHERE account_id=? AND external_session_id=?
         AND cost_kind=? AND currency=? AND instance_id=? AND source_sequence=? AND body=?",
            vec![
                session.account_id.clone().into(),
                session.external_session_id.clone().into(),
                kind.into(),
                currency.into(),
                report.instance_id.clone().into(),
                sequence.into(),
                body.clone().into(),
            ],
        ))
        .await?
        .is_some()
    {
        return Ok(MaterialChanges::default());
    }
    if staged.is_none() {
        *staged =
            Some(agent_read::AgentCostState::load_remote_reports(db, &fact.agent, session).await?);
    }
    let state = staged.as_mut().expect("cost report has a staged reducer");
    let previous = state.reducer.report_mutation(report);
    let previous_count = previous.as_ref().map_or(0, |stream| stream.total_movements);
    let previous_in_batch = previous
        .as_ref()
        .map_or(0, |stream| stream.new_movements.len());
    let unchanged_unspecified_coverage = previous.as_ref().is_some_and(|prior| {
        use pl_studio_statistics::AcpCostCoverageScope::Unspecified;
        prior.report.coverage_scope == Unspecified
            && report.coverage_scope == Unspecified
            && prior.report.classification == report.classification
            && (!prior.adopted
                || prior.report.reported_amount != prior.baseline
                || report.reported_amount == prior.baseline)
    });
    let before = state.reducer.revision();
    let lease_current = is_cost_report_lease_current(db, fact).await?;
    let result = state.apply_scoped_report(
        pl_protocol::ThreadId::new(&fact.thread_id)?,
        report.clone(),
        lease_current,
    );
    let rejection = result.as_ref().err().map(ToString::to_string);
    let arrival = db.query_one_raw(statement(
        "INSERT INTO acp_cost_reports(session_id,agent_id,thread_id,account_id,external_session_id,
                    instance_id,cost_kind,currency,source_sequence,body,rejection,lease_current)
         VALUES(?,?,?,?,?,?,?,?,?,?,?,?) RETURNING arrival",
        vec![fact.agent.session_id.clone().into(),fact.agent.agent_id.clone().into(),
             fact.thread_id.clone().into(),session.account_id.clone().into(),session.external_session_id.clone().into(),
             report.instance_id.clone().into(),kind.into(),currency.into(),sequence.into(),body.into(),rejection.clone().into(),i64::from(lease_current).into()],
    )).await?.context("missing ACP report arrival")?.try_get::<i64>("","arrival")?;
    write_remote_head(
        db,
        &fact.agent,
        session,
        &state.reducer.report_head(&state.key, session),
    )
    .await?;
    if rejection.is_some() {
        let costs = state.reducer.revision() != before;
        return Ok(MaterialChanges {
            costs,
            acp_cost: costs.then(|| cost_material::AcpCostChange::Report(session.clone())),
            rejection,
            ..Default::default()
        });
    }
    let changed = result?;
    let snapshot = state
        .reducer
        .report_mutation(report)
        .context("accepted ACP cost report has no stream")?;
    for (offset, delta) in snapshot
        .new_movements
        .iter()
        .skip(previous_in_batch)
        .enumerate()
    {
        let ordinal = previous_count
            .checked_add(u64::try_from(offset)?)
            .context("ACP movement ordinal overflow")?;
        db.execute_raw(statement(
            "INSERT INTO acp_cost_deltas(arrival,ordinal,observed_at,amount_decimal) VALUES(?,?,?,?)",
            vec![arrival.into(),i64::try_from(ordinal)?.into(),delta.observed_at.into(),delta.amount.normalize().to_string().into()],
        )).await?;
    }
    Ok(MaterialChanges {
        costs: changed,
        acp_cost: changed.then(|| {
            if unchanged_unspecified_coverage {
                cost_material::AcpCostChange::Stamp
            } else {
                cost_material::AcpCostChange::Report(session.clone())
            }
        }),
        ..Default::default()
    })
}

/// 永久删除 Agent 时移除其费用状态；账本与样本由 thread 维度的删除负责。
pub(super) async fn delete_cost_state(
    db: &DatabaseTransaction,
    agents: &[CallAgentKey],
) -> Result<BTreeSet<String>> {
    let mut changed_sessions = BTreeSet::new();
    for agent in agents {
        for table in [
            "legacy_acp_cost_state",
            "acp_cost_reports",
            "acp_cost_owners",
        ] {
            let removed = db
                .execute_raw(statement(
                    &format!("DELETE FROM {table} WHERE session_id=? AND agent_id=?"),
                    vec![
                        agent.session_id.clone().into(),
                        agent.agent_id.clone().into(),
                    ],
                ))
                .await?;
            if removed.rows_affected() != 0 && table != "acp_cost_owners" {
                changed_sessions.insert(agent.session_id.clone());
            }
        }
    }
    Ok(changed_sessions)
}
