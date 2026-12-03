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

/// 调用方对远端会话来源的判定；决定首个报告是否作为 baseline。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AcpCostSessionOrigin {
    /// 已确认新建的远端会话：全部对端报告归本 Agent。
    Fresh,
    /// 加载/接管的已存在远端会话：首个报告作 baseline，之前的费用不归本 Agent。
    Adopted,
}

/// 对端报告的累计费用快照；按 account、远端会话与币种分组。
#[derive(Debug, Clone)]
pub(crate) struct AcpCostFact {
    pub(crate) agent: CallAgentKey,
    pub(crate) instance_id: String,
    pub(crate) account_id: String,
    pub(crate) external_session_id: String,
    pub(crate) currency: String,
    pub(crate) reported_amount: f64,
    pub(crate) source_sequence: i64,
    pub(crate) observed_at: i64,
    pub(crate) session_origin: AcpCostSessionOrigin,
}

impl AcpCostFact {
    pub(crate) fn validate(&self) -> Result<()> {
        self.agent.validate()?;
        ensure!(
            !self.instance_id.is_empty()
                && !self.account_id.is_empty()
                && !self.external_session_id.is_empty()
                && !self.currency.is_empty(),
            "ACP cost report is missing its account, remote session or currency"
        );
        ensure!(
            self.reported_amount.is_finite() && self.reported_amount >= 0.0,
            "ACP cost report for remote session {} is not a finite non-negative amount",
            self.external_session_id
        );
        Ok(())
    }

    pub(super) fn retained_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.agent.session_id.len()
            + self.agent.agent_id.len()
            + self.instance_id.len()
            + self.account_id.len()
            + self.external_session_id.len()
            + self.currency.len()
    }
}

/// 写入一个 ACP 终态；同一事实重放为 no-op，不同事实冲突且不覆盖已结算账本。
pub(super) async fn apply_terminal(
    db: &DatabaseTransaction,
    fact: &AcpTerminalFact,
) -> Result<MaterialChanges> {
    fact.validate()?;
    ensure_thread_owner(db, &fact.thread_id, &fact.agent).await?;
    let hash = any_agent::context::content_hash(fact.observation_json.as_bytes());
    let inserted = db
        .execute_raw(statement(
            "INSERT INTO api_call_ledger(
                kind,inference_id,root_thread_id,thread_id,run_id,recorded_at,content_hash,billing_json,
                session_id,agent_id,instance_id,observation_json)
             VALUES('acp',?,?,?,?,?,?,NULL,?,?,?,?)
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
    // Only the first prompt without a report changes the session cost
    // projection from absent to incomplete. Subsequent prompts affect agent
    // history but do not invalidate all published session costs.
    let costs = db
        .query_one_raw(statement(
            "SELECT NOT EXISTS (SELECT 1 FROM acp_cost_state WHERE session_id=?1 AND agent_id=?2)
            AND NOT EXISTS (SELECT 1 FROM api_call_ledger WHERE kind='acp'
                 AND session_id=?1 AND agent_id=?2 AND inference_id<>?3) AS changed",
            vec![
                fact.agent.session_id.clone().into(),
                fact.agent.agent_id.clone().into(),
                fact.record_id.clone().into(),
            ],
        ))
        .await?
        .context("missing ACP cost projection change flag")?
        .try_get::<i64>("", "changed")?
        != 0;
    let Some(estimate) = &fact.estimate else {
        return Ok(MaterialChanges {
            agent_ledger: true,
            costs,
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
        costs,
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
            "SELECT recorded_at,run_id,session_id,agent_id,observation_json,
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
    db.execute_raw(statement(
        "UPDATE api_call_ledger
         SET observation_json=?,agy_conversation_id=?,agy_prompt_index=?,agy_account_id=?
         WHERE kind='acp' AND inference_id=?",
        vec![
            fact.observation_json.clone().into(),
            fact.conversation_id.clone().into(),
            fact.prompt_index.into(),
            fact.account_id.clone().into(),
            fact.record_id.clone().into(),
        ],
    ))
    .await?;
    let Some(sample) = &fact.sample else {
        return Ok(MaterialChanges {
            agent_ledger: true,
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
        ..Default::default()
    })
}

/// 记录对端累计费用的最新状态；重复/省略不增加，倒退保留上次有效并标记不完整。
pub(super) async fn apply_cost(
    db: &DatabaseTransaction,
    fact: &AcpCostFact,
) -> Result<MaterialChanges> {
    fact.validate()?;
    let owner = db
        .query_one_raw(statement(
            "SELECT session_id,agent_id FROM acp_cost_state
             WHERE account_id=? AND external_session_id=?
               AND (session_id<>? OR agent_id<>?)",
            vec![
                fact.account_id.clone().into(),
                fact.external_session_id.clone().into(),
                fact.agent.session_id.clone().into(),
                fact.agent.agent_id.clone().into(),
            ],
        ))
        .await?;
    ensure!(
        owner.is_none(),
        "ACP remote session {} is already attributed to another agent",
        fact.external_session_id
    );
    let existing = db
        .query_one_raw(statement(
            "SELECT baseline_amount,reported_amount,incomplete,instance_id,source_sequence,observed_at
             FROM acp_cost_state
             WHERE session_id=? AND agent_id=? AND account_id=? AND external_session_id=? AND currency=?",
            vec![
                fact.agent.session_id.clone().into(),
                fact.agent.agent_id.clone().into(),
                fact.account_id.clone().into(),
                fact.external_session_id.clone().into(),
                fact.currency.clone().into(),
            ],
        ))
        .await?;
    let Some(existing) = existing else {
        let (baseline_amount, incomplete) = match fact.session_origin {
            AcpCostSessionOrigin::Fresh => (0.0, 0),
            AcpCostSessionOrigin::Adopted => (fact.reported_amount, 1),
        };
        // 另一币种的累计无法判断是否与本次重叠：独立记录并显式标记不完整，绝不相加。
        let currency_switched = db.execute_raw(statement(
            "UPDATE acp_cost_state SET incomplete=1
             WHERE session_id=? AND agent_id=? AND account_id=? AND external_session_id=? AND currency<>?",
            vec![
                fact.agent.session_id.clone().into(),
                fact.agent.agent_id.clone().into(),
                fact.account_id.clone().into(),
                fact.external_session_id.clone().into(),
                fact.currency.clone().into(),
            ],
        )).await?.rows_affected() > 0;
        db.execute_raw(statement(
            "INSERT INTO acp_cost_state(
                session_id,agent_id,account_id,external_session_id,currency,baseline_amount,
                reported_amount,attributed_amount,incomplete,instance_id,source_sequence,observed_at)
             VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
            vec![
                fact.agent.session_id.clone().into(),
                fact.agent.agent_id.clone().into(),
                fact.account_id.clone().into(),
                fact.external_session_id.clone().into(),
                fact.currency.clone().into(),
                baseline_amount.into(),
                fact.reported_amount.into(),
                (fact.reported_amount - baseline_amount).into(),
                ((incomplete == 1) || currency_switched).into(),
                fact.instance_id.clone().into(),
                fact.source_sequence.into(),
                fact.observed_at.into(),
            ],
        ))
        .await?;
        return Ok(MaterialChanges {
            costs: true,
            ..Default::default()
        });
    };
    let stored_sequence: i64 = existing.try_get("", "source_sequence")?;
    let stored_observed_at: i64 = existing.try_get("", "observed_at")?;
    let same_instance = existing.try_get::<String>("", "instance_id")? == fact.instance_id;
    ensure!(
        fact.observed_at >= stored_observed_at
            && (!same_instance || fact.source_sequence >= stored_sequence),
        "ACP cost report for remote session {} arrived out of order",
        fact.external_session_id
    );
    let stored_reported: f64 = existing.try_get("", "reported_amount")?;
    let stored_incomplete: i64 = existing.try_get("", "incomplete")?;
    if fact.reported_amount < stored_reported {
        // 对端金额倒退不猜测重置：保留上次有效归属，标记此后无法判断完整费用。
        if stored_incomplete != 0 {
            return Ok(MaterialChanges::default());
        }
        db.execute_raw(statement(
            "UPDATE acp_cost_state SET incomplete=1
             WHERE session_id=? AND agent_id=? AND account_id=? AND external_session_id=? AND currency=?",
            vec![
                fact.agent.session_id.clone().into(),
                fact.agent.agent_id.clone().into(),
                fact.account_id.clone().into(),
                fact.external_session_id.clone().into(),
                fact.currency.clone().into(),
            ],
        ))
        .await?;
        return Ok(MaterialChanges {
            costs: true,
            ..Default::default()
        });
    }
    if fact.reported_amount == stored_reported {
        // 重复/省略不增加费用；只推进 owner 元数据，供后续迟到报告判定。
        db.execute_raw(statement(
            "UPDATE acp_cost_state SET instance_id=?,source_sequence=?,observed_at=?
             WHERE session_id=? AND agent_id=? AND account_id=? AND external_session_id=? AND currency=?",
            vec![
                fact.instance_id.clone().into(),
                fact.source_sequence.into(),
                fact.observed_at.into(),
                fact.agent.session_id.clone().into(),
                fact.agent.agent_id.clone().into(),
                fact.account_id.clone().into(),
                fact.external_session_id.clone().into(),
                fact.currency.clone().into(),
            ],
        ))
        .await?;
        return Ok(MaterialChanges::default());
    }
    let baseline: f64 = existing
        .try_get::<Option<f64>>("", "baseline_amount")?
        .context("ACP cost state is missing its baseline")?;
    db.execute_raw(statement(
        "UPDATE acp_cost_state
         SET reported_amount=?,attributed_amount=?,instance_id=?,source_sequence=?,observed_at=?
         WHERE session_id=? AND agent_id=? AND account_id=? AND external_session_id=? AND currency=?",
        vec![
            fact.reported_amount.into(),
            (fact.reported_amount - baseline).into(),
            fact.instance_id.clone().into(),
            fact.source_sequence.into(),
            fact.observed_at.into(),
            fact.agent.session_id.clone().into(),
            fact.agent.agent_id.clone().into(),
            fact.account_id.clone().into(),
            fact.external_session_id.clone().into(),
            fact.currency.clone().into(),
        ],
    ))
    .await?;
    Ok(MaterialChanges {
        costs: true,
        ..Default::default()
    })
}

/// 永久删除 Agent 时移除其费用状态；账本与样本由 thread 维度的删除负责。
pub(super) async fn delete_cost_state(
    db: &DatabaseTransaction,
    agents: &[CallAgentKey],
) -> Result<()> {
    for agent in agents {
        db.execute_raw(statement(
            "DELETE FROM acp_cost_state WHERE session_id=? AND agent_id=?",
            vec![
                agent.session_id.clone().into(),
                agent.agent_id.clone().into(),
            ],
        ))
        .await?;
    }
    Ok(())
}
