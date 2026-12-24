//! ACP prompt 终态、AGY 测量补全与对端累计费用状态的 writer mutation。
//!
//! 三者都是幂等事实：终态按 `(kind,inference_id)` 去重；测量只补全已有终态并替换同一
//! 性能样本；费用是对端累计快照的最新状态，重复通知不相加。归属冲突与非法金额显式失败，
//! 由唯一 writer 记为统计缺口，不悄悄覆盖已结算事实。

use super::*;
use crate::ledger::terminal::{
    AcpGenerationEntry, AcpTerminalEntry, agy_generation_is_attributed_elsewhere,
    delete_performance_sample, has_generation_for_parent, insert_acp_generation,
    insert_acp_terminal, read_acp_generation, read_acp_terminal, replace_acp_terminal_observation,
    update_acp_generation_observation, write_cost_assessments,
};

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

#[derive(Debug, Clone)]
pub(crate) struct AcpCostFact {
    pub(crate) agent: CallAgentKey,
    pub(crate) thread_id: String,
    pub(crate) observation: crate::AcpCostObservation,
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

pub(super) fn terminal_cost_account(terminal: &crate::TerminalObservation) -> Option<String> {
    terminal.account_id.clone().or_else(|| {
        terminal
            .acp_cost_scope
            .as_ref()
            .map(|scope| scope.session.account_id.clone())
    })
}

/// 一条已归属的 AGY 生成明细；计数的最小单位，身份由外部证据唯一确定。
#[derive(Debug, Clone)]
pub(crate) struct AcpGenerationFact {
    pub(crate) agent: CallAgentKey,
    pub(crate) instance_id: String,
    pub(crate) root_thread_id: String,
    pub(crate) thread_id: String,
    pub(crate) run_id: Option<String>,
    /// 稳定调用身份；由 `(account, conversation, generation_index)` 派生。
    pub(crate) record_id: String,
    /// 所属 prompt 终态的 record id。
    pub(crate) parent_record_id: String,
    /// 原观测 UTC 秒，不是入库时间。
    pub(crate) completed_at: i64,
    /// 版本化的归一化 Terminal JSON（`unit = acpGeneration`）。
    pub(crate) observation_json: String,
    pub(crate) account_id: String,
    pub(crate) conversation_id: String,
    pub(crate) generation_index: i64,
    pub(crate) sample: AcpGenerationSample,
}

/// 生成明细的性能样本展示身份；配置模型只是配置身份，不冒充实际调用模型。
#[derive(Debug, Clone)]
pub(crate) struct AcpGenerationSample {
    pub(crate) account_display_name: String,
    pub(crate) reported_model: Option<String>,
    pub(crate) configured_model: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) output_tokens: i64,
    pub(crate) ttft_millis: Option<i64>,
    pub(crate) decode_millis: Option<i64>,
    pub(crate) response_millis: i64,
}

impl AcpGenerationFact {
    pub(crate) fn validate(&self) -> Result<()> {
        self.agent.validate()?;
        ensure!(
            !self.instance_id.is_empty()
                && !self.root_thread_id.is_empty()
                && !self.thread_id.is_empty()
                && !self.record_id.is_empty()
                && !self.parent_record_id.is_empty()
                && !self.observation_json.is_empty()
                && !self.account_id.is_empty()
                && !self.conversation_id.is_empty()
                && self.completed_at >= 0
                && self.generation_index >= 0,
            "ACP generation fact is missing identity or observation"
        );
        ensure!(
            self.sample.output_tokens > 0 && self.sample.response_millis > 0,
            "ACP generation sample has no positive output or response time"
        );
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
            + self.parent_record_id.len()
            + self.observation_json.len()
            + self.account_id.len()
            + self.conversation_id.len()
            + self.sample.account_display_name.len()
            + self.sample.reported_model.as_ref().map_or(0, String::len)
            + self.sample.configured_model.as_ref().map_or(0, String::len)
            + self.sample.effort.as_ref().map_or(0, String::len)
    }
}

/// 有已归属生成明细的轮次不再贡献整轮正文估算：估算与明细的时间基准不同，叠加会重复计量。
fn strip_estimate(terminal: &mut crate::TerminalObservation) {
    terminal.usage = crate::UsageCounters::default();
    terminal.evidence = crate::Evidence::Unknown;
    terminal.usage_status = crate::UsageReportStatus::Missing;
}

/// 迟到的同源字段只能补齐未知值；任何已结算字段的变化都是冲突。
fn completes_only(
    previous: &crate::TerminalObservation,
    next: &crate::TerminalObservation,
) -> bool {
    fn counter(previous: Option<u64>, next: Option<u64>) -> bool {
        previous.is_none() || previous == next
    }
    fn text(previous: &Option<String>, next: &Option<String>) -> bool {
        previous.is_none() || previous == next
    }
    previous.unit == next.unit
        && previous.source == next.source
        && previous.outcome == next.outcome
        && previous.evidence == next.evidence
        && previous.completed_at == next.completed_at
        && previous.account_id == next.account_id
        && previous.correlation == next.correlation
        && [crate::CostKind::Standard, crate::CostKind::Actual]
            .into_iter()
            .all(|kind| {
                let prior = previous.costs.get(kind);
                let updated = next.costs.get(kind);
                prior == updated
                    || (matches!(prior.value, crate::CostValue::Unknown { .. })
                        && !matches!(updated.value, crate::CostValue::Unknown { .. }))
            })
        && previous.purpose == next.purpose
        && counter(previous.usage.input_tokens, next.usage.input_tokens)
        && counter(previous.usage.output_tokens, next.usage.output_tokens)
        && counter(
            previous.usage.cache_read_tokens,
            next.usage.cache_read_tokens,
        )
        && counter(
            previous.usage.cache_write_tokens,
            next.usage.cache_write_tokens,
        )
        && counter(previous.usage.reasoning_tokens, next.usage.reasoning_tokens)
        && counter(previous.usage.total_tokens, next.usage.total_tokens)
        && counter(previous.timing.ttft_millis, next.timing.ttft_millis)
        && counter(previous.timing.decode_millis, next.timing.decode_millis)
        && counter(previous.timing.response_millis, next.timing.response_millis)
        && text(&previous.reported_model, &next.reported_model)
        && text(&previous.configured_model, &next.configured_model)
        && text(&previous.account_name, &next.account_name)
        && text(&previous.effort, &next.effort)
}

/// 写入一个 ACP 终态；同一事实重放为 no-op，不同事实冲突且不覆盖已结算账本。
pub(super) async fn apply_terminal(
    db: &DatabaseTransaction,
    fact: &AcpTerminalFact,
) -> Result<MaterialChanges> {
    fact.validate()?;
    ensure_thread_owner(db, &fact.thread_id, &fact.agent).await?;
    let mut terminal: crate::TerminalObservation = serde_json::from_str(&fact.observation_json)?;
    terminal.validate()?;
    ensure!(
        terminal.unit == crate::ObservationUnit::AcpPrompt
            && terminal.record_id == fact.record_id
            && terminal.completed_at == fact.completed_at
            && terminal.correlation.run_id == fact.run_id,
        "ACP terminal differs from its durable identity"
    );
    let original = serde_json::to_string(&terminal)?;
    let original_hash = any_agent::context::content_hash(original.as_bytes());
    // 生成明细可以先于终态提交；已有明细的轮次不再叠加整轮正文估算。
    let has_details = has_generation_for_parent(db, &fact.record_id).await?;
    if has_details {
        // 先到的明细必须与本终态同 run、同账号；错位明细不得静默接受。
        for row in db
            .query_all_raw(statement(
                "SELECT run_id, COALESCE(effective_observation_json,observation_json) AS observation_json
                 FROM api_call_ledger WHERE kind='acp' AND acp_parent_record_id=?",
                vec![fact.record_id.clone().into()],
            ))
            .await?
        {
            let detail_run: Option<String> = row.try_get("", "run_id")?;
            let detail: crate::TerminalObservation =
                serde_json::from_str(&row.try_get::<String>("", "observation_json")?)?;
            ensure!(
                detail_run.as_deref() == fact.run_id.as_deref(),
                "ACP terminal {} conflicts with the run of its generation details",
                fact.record_id
            );
            ensure!(
                detail.account_id.is_none() || detail.account_id == terminal.account_id,
                "ACP terminal {} conflicts with the account of its generation details",
                fact.record_id
            );
        }
        strip_estimate(&mut terminal);
    }
    if let Some(scope) = &terminal.acp_cost_scope {
        bind_cost_owner(db, &scope.session, &fact.agent).await?;
    }
    let observation_json = serde_json::to_string(&terminal)?;
    // Earlier releases hashed the effective (stripped) prompt when its
    // generations arrived first. Preserve that one historical replay form.
    let effective_hash = any_agent::context::content_hash(observation_json.as_bytes());
    let inserted = insert_acp_terminal(
        db,
        &AcpTerminalEntry {
            record_id: &fact.record_id,
            agent: &fact.agent,
            instance_id: &fact.instance_id,
            root_thread_id: &fact.root_thread_id,
            thread_id: &fact.thread_id,
            run_id: fact.run_id.as_deref(),
            completed_at: fact.completed_at,
            content_hash: &original_hash,
            historical_effective_hash: has_details.then_some(effective_hash.as_str()),
            observation_json: &original,
            effective_cost_account: terminal_cost_account(&terminal).as_deref(),
            effective_cost_at: terminal.completed_at,
        },
    )
    .await?;
    if !inserted {
        // 重放不得把已被生成明细取代的估算重新写回。
        return Ok(MaterialChanges::default());
    }
    if has_details {
        replace_acp_terminal_observation(db, &fact.record_id, &observation_json).await?;
    }
    write_cost_assessments(db, "acp", &fact.record_id, 0, &terminal.costs).await?;
    let acp_cost = Some(cost_material::AcpCostChange::Prompt {
        before: None,
        after: Box::new(terminal.clone()),
    });
    let Some(estimate) = fact.estimate.as_ref().filter(|_| !has_details) else {
        return Ok(MaterialChanges {
            agent_ledger: true,
            costs: true,
            acp_cost,
            ..Default::default()
        });
    };
    performance::record(
        db,
        "acp",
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
        acp_cost,
        ..Default::default()
    })
}

/// 写入或补齐一条已归属的 AGY 生成明细；明细、性能样本、用量与轮次估算撤回在同一事务完成。
///
/// 生成明细可以先于所属 prompt 终态提交。同一证据重放为 no-op；同一证据只允许补齐未知字段；
/// 证据已归属另一记录、身份不符或已结算字段变化都是显式失败，绝不覆盖已结算账本。
pub(super) async fn apply_generation(
    db: &DatabaseTransaction,
    fact: &AcpGenerationFact,
) -> Result<MaterialChanges> {
    fact.validate()?;
    ensure_thread_owner(db, &fact.thread_id, &fact.agent).await?;
    let observation: crate::TerminalObservation = serde_json::from_str(&fact.observation_json)?;
    observation.validate()?;
    ensure!(
        observation.unit == crate::ObservationUnit::AcpGeneration
            && observation.record_id == fact.record_id
            && observation.completed_at == fact.completed_at
            && observation.correlation.run_id == fact.run_id
            && observation.account_id.as_deref() == Some(fact.account_id.as_str()),
        "ACP generation differs from its durable identity"
    );
    let mut changes = MaterialChanges {
        agent_ledger: true,
        ..Default::default()
    };
    match read_acp_generation(db, &fact.record_id).await? {
        Some(existing) => {
            ensure!(
                existing.session_id.as_deref() == Some(fact.agent.session_id.as_str())
                    && existing.agent_id.as_deref() == Some(fact.agent.agent_id.as_str())
                    && existing.parent_record_id.as_deref() == Some(fact.parent_record_id.as_str())
                    && existing.agy_account_id.as_deref() == Some(fact.account_id.as_str())
                    && existing.agy_conversation_id.as_deref()
                        == Some(fact.conversation_id.as_str())
                    && existing.agy_generation_index == Some(fact.generation_index),
                "ACP generation {} conflicts with its durable evidence",
                fact.record_id
            );
            let previous: crate::TerminalObservation =
                serde_json::from_str(&existing.observation_json)?;
            if previous == observation || completes_only(&observation, &previous) {
                return Ok(MaterialChanges::default());
            }
            ensure!(
                completes_only(&previous, &observation),
                "ACP generation {} conflicts with settled evidence",
                fact.record_id
            );
            update_acp_generation_observation(db, &fact.record_id, &fact.observation_json).await?;
            if previous.costs != observation.costs {
                let row = db
                    .query_one_raw(statement(
                        "SELECT COALESCE(MAX(evidence_revision),-1) AS evidence_revision
                     FROM cost_assessments WHERE ledger_kind='acp' AND inference_id=?",
                        vec![fact.record_id.clone().into()],
                    ))
                    .await?
                    .context("missing ACP assessment revision query")?;
                let revision = row
                    .try_get::<i64>("", "evidence_revision")?
                    .checked_add(1)
                    .context("ACP assessment revisions exhausted")?;
                write_cost_assessments(db, "acp", &fact.record_id, revision, &observation.costs)
                    .await?;
                changes.costs = true;
                changes.acp_cost = Some(cost_material::AcpCostChange::Stamp);
            }
        }
        None => {
            ensure!(
                !agy_generation_is_attributed_elsewhere(
                    db,
                    &fact.account_id,
                    &fact.conversation_id,
                    fact.generation_index,
                    &fact.record_id,
                )
                .await?,
                "AGY generation {}/{}#{} is already attributed to another record",
                fact.account_id,
                fact.conversation_id,
                fact.generation_index
            );
            let hash = any_agent::context::content_hash(fact.observation_json.as_bytes());
            insert_acp_generation(
                db,
                &AcpGenerationEntry {
                    record_id: &fact.record_id,
                    agent: &fact.agent,
                    instance_id: &fact.instance_id,
                    root_thread_id: &fact.root_thread_id,
                    thread_id: &fact.thread_id,
                    run_id: fact.run_id.as_deref(),
                    parent_record_id: &fact.parent_record_id,
                    completed_at: fact.completed_at,
                    content_hash: &hash,
                    observation_json: &fact.observation_json,
                    agy_account_id: &fact.account_id,
                    agy_conversation_id: &fact.conversation_id,
                    agy_generation_index: fact.generation_index,
                },
            )
            .await?;
            write_cost_assessments(db, "acp", &fact.record_id, 0, &observation.costs).await?;
            if [crate::CostKind::Standard, crate::CostKind::Actual]
                .into_iter()
                .any(|kind| {
                    !matches!(
                        observation.costs.get(kind).value,
                        crate::CostValue::Unknown { .. }
                    )
                })
            {
                changes.costs = true;
                changes.acp_cost = Some(cost_material::AcpCostChange::Stamp);
            }
        }
    }

    performance::record(
        db,
        "acp",
        &performance::PerformanceSample {
            thread_id: fact.thread_id.clone(),
            call_id: fact.record_id.clone(),
            purpose: None,
            usage_status: match observation.usage_status {
                crate::UsageReportStatus::Reported => any_agent::usage::UsageStatus::Reported,
                crate::UsageReportStatus::Invalid => any_agent::usage::UsageStatus::Invalid,
                crate::UsageReportStatus::Missing => any_agent::usage::UsageStatus::Missing,
                crate::UsageReportStatus::LegacyUnknown => {
                    any_agent::usage::UsageStatus::LegacyUnknown
                }
                crate::UsageReportStatus::Partial => any_agent::usage::UsageStatus::Partial,
            },
            first_output_source: observation.timing.first_output_source,
            throughput_valid: observation.timing.has_throughput_sample(),
            completed_at: fact.completed_at,
            account_id: Some(fact.account_id.clone()),
            account_display_name: Some(fact.sample.account_display_name.clone()),
            model_id: fact.sample.configured_model.clone(),
            sent_model: None,
            reported_model: fact.sample.reported_model.clone(),
            effort: fact.sample.effort.clone(),
            requested_service_tier: Some("notApplicable".into()),
            output_tokens: Some(fact.sample.output_tokens),
            ttft_millis: fact.sample.ttft_millis,
            decode_millis: fact.sample.decode_millis,
            response_millis: Some(fact.sample.response_millis),
            session_id: Some(fact.agent.session_id.clone()),
            agent_id: Some(fact.agent.agent_id.clone()),
            source: performance::SOURCE_AGY_LOG,
            evidence: performance::EVIDENCE_MEASURED,
            unit: performance::UNIT_ACP_GENERATION,
            call_count: None,
        },
    )
    .await?;
    changes.performance = true;

    // 迟到的明细归回原调用：撤回该轮次此前写入的整轮正文估算，避免与明细重复计量。
    if let Some(parent) = read_acp_terminal(db, &fact.parent_record_id).await? {
        ensure!(
            parent.session_id.as_deref() == Some(fact.agent.session_id.as_str())
                && parent.agent_id.as_deref() == Some(fact.agent.agent_id.as_str()),
            "ACP generation belongs to another agent's prompt"
        );
        // 归属不只看 session/agent：run 与账号也必须与所属 prompt 一致。
        ensure!(
            parent.run_id.as_deref() == fact.run_id.as_deref(),
            "ACP generation belongs to another run of prompt {}",
            fact.parent_record_id
        );
        ensure!(
            parent.agy_prompt_index.is_none(),
            "ACP prompt {} already carries turn-level evidence",
            fact.parent_record_id
        );
        let before: crate::TerminalObservation = serde_json::from_str(&parent.observation_json)?;
        ensure!(
            before
                .account_id
                .as_deref()
                .is_none_or(|account| account == fact.account_id.as_str())
                && before
                    .acp_cost_scope
                    .as_ref()
                    .is_none_or(|scope| scope.session.account_id == fact.account_id),
            "ACP generation account differs from its prompt {}",
            fact.parent_record_id
        );
        if before.unit == crate::ObservationUnit::AcpPrompt
            && before.evidence != crate::Evidence::Unknown
        {
            let mut after = before.clone();
            strip_estimate(&mut after);
            replace_acp_terminal_observation(
                db,
                &fact.parent_record_id,
                &serde_json::to_string(&after)?,
            )
            .await?;
            delete_performance_sample(db, &fact.thread_id, &fact.parent_record_id).await?;
            changes.performance = true;
        }
    }
    Ok(changes)
}

/// A remote cumulative stream belongs to one local Agent, independently of
/// dimension, currency, or execution epoch.
async fn bind_cost_owner(
    db: &impl ConnectionTrait,
    remote: &crate::AcpRemoteSession,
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
    remote: &crate::AcpRemoteSession,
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
    remote: &crate::AcpRemoteSession,
    head: &crate::AcpReportHead,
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
         CREATE INDEX acp_ledger_by_remote
             ON api_call_ledger(session_id,agent_id,acp_remote_account,acp_remote_id,acp_prompt_start)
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
        let remote = crate::AcpRemoteSession {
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
        crate::ReportedCostKind::Standard => "standard",
        crate::ReportedCostKind::Actual => "actual",
        crate::ReportedCostKind::Unclassified => "unclassified",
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
        use crate::AcpCostCoverageScope::Unspecified;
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
