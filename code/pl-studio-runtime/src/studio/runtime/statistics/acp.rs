//! ACP 输入事实 → 存储层 writer mutation。
//!
//! 这里只做身份绑定与字段搬运：不解释 ACP 协议、不重新估算 token、不判断价格。
//! `Terminal` 落账本（含可选正文估算样本），`AcpMeasurement` 原地补全同一终态，
//! `AcpCost` 的 baseline/增量判定由持久化状态在唯一 writer 内完成，这里只交付
//! "远端会话是否为本次新建"的事实。

use pl_studio_statistics::{
    AcpCostObservation, AcpMeasurement, ObservationUnit, Outcome, StatisticsAdmissionError,
    TerminalObservation,
};

use crate::studio::storage::calls::{
    AcpCostFact, AcpCostSessionOrigin, AcpEstimateSample, AcpMeasuredIdentity, AcpMeasurementFact,
    AcpTerminalFact,
};

use super::{native::call_agent_key, sink::Lease};

/// 归一化 ACP 终态 → 账本事实；`observation_json` 是版本化 serde 的归一化 Terminal，
/// `inference_id` 使用 `record_id`，成功且有正文估算时附带性能样本。
pub(super) fn terminal_fact(
    lease: &Lease,
    observation: &TerminalObservation,
) -> Result<AcpTerminalFact, StatisticsAdmissionError> {
    if observation.unit != ObservationUnit::AcpPrompt {
        // Native 终态只经原生回执通道进入账本，不能伪装成 ACP prompt 行。
        return Err(StatisticsAdmissionError::Invalid {
            reason: "native terminals enter the ledger through the native receipt adapter",
        });
    }
    let observation_json =
        serde_json::to_string(observation).map_err(|_| StatisticsAdmissionError::Invalid {
            reason: "terminal observation could not be serialized",
        })?;
    let estimate = match (
        observation.outcome,
        &observation.account_id,
        observation.usage.output_tokens,
        observation.timing.response_millis,
    ) {
        (Outcome::Succeeded, Some(account_id), Some(output_tokens), Some(response_millis))
            if !account_id.is_empty() =>
        {
            Some(AcpEstimateSample {
                account_id: account_id.clone(),
                account_display_name: observation.account_name.clone().unwrap_or_default(),
                model_id: observation.configured_model.clone(),
                effort: observation.effort.clone(),
                output_tokens,
                response_millis,
            })
        }
        _ => None,
    };
    Ok(AcpTerminalFact {
        agent: call_agent_key(&lease.execution().agent)?,
        instance_id: lease.execution().instance_id.clone(),
        root_thread_id: lease.root_thread_id().as_str().to_owned(),
        thread_id: lease.execution().thread_id.as_str().to_owned(),
        run_id: observation.correlation.run_id.clone(),
        record_id: observation.record_id.clone(),
        completed_at: observation.completed_at,
        observation_json,
        estimate,
    })
}

/// 是否值得为这条终态保留 AGY 补全所需的冻结副本（有界）。
pub(super) fn measurement_candidate(observation: &TerminalObservation) -> bool {
    observation.unit == ObservationUnit::AcpPrompt && observation.outcome == Outcome::Succeeded
}

/// AGY 实测 → 同一终态的补全事实：先按合同 `upgrade` 从本执行实例保留的冻结终态派生
/// 补全后的 observation，再交给 writer 比对证据身份。终态不在此实例的保留窗口内时拒绝，
/// 由生产者标记测量缺口，文本估算保持不变。
pub(super) fn measurement_fact(
    lease: &Lease,
    measurement: &AcpMeasurement,
) -> Result<AcpMeasurementFact, StatisticsAdmissionError> {
    if measurement.agent != lease.execution().agent {
        return Err(StatisticsAdmissionError::Conflict {
            reason: "measurement agent differs from the bound sink",
        });
    }
    let terminal = lease
        .state()
        .measurement_candidate(&measurement.record_id)
        .ok_or(StatisticsAdmissionError::Conflict {
            reason: "measurement has no admitted terminal retained by this execution",
        })?;
    let upgraded = measurement.upgrade(&terminal)?;
    let observation_json =
        serde_json::to_string(&upgraded).map_err(|_| StatisticsAdmissionError::Invalid {
            reason: "upgraded terminal could not be serialized",
        })?;
    let prompt_index =
        i64::try_from(measurement.prompt_index).map_err(|_| StatisticsAdmissionError::Invalid {
            reason: "measurement prompt index exceeds SQLite range",
        })?;
    Ok(AcpMeasurementFact {
        agent: call_agent_key(&lease.execution().agent)?,
        thread_id: lease.execution().thread_id.as_str().to_owned(),
        run_id: Some(measurement.run_id.clone()),
        record_id: measurement.record_id.clone(),
        account_id: measurement.account_id.clone(),
        conversation_id: measurement.conversation_id.clone(),
        prompt_index,
        output_tokens: measurement.output_tokens,
        response_millis: measurement.response_millis,
        call_count: Some(measurement.calls),
        observation_json,
        sample: (terminal.outcome == Outcome::Succeeded).then(|| AcpMeasuredIdentity {
            account_display_name: terminal
                .account_name
                .clone()
                .or_else(|| terminal.account_id.clone())
                .unwrap_or_default(),
            reported_model: upgraded.reported_model.clone(),
            effort: terminal.effort.clone(),
        }),
    })
}

/// 对端累计费用 → 最新状态事实。
///
/// `first_report` 表示该报告来自加载或接管的远端会话；写入器只在对应币种无先前状态时建立基线：
/// 此时该金额成为 baseline，之前的费用留给对端；本次新建的远端会话从不置位，
/// 全部报告归本 Agent。本地已有状态时 writer 忽略该判定，继续同一累计流。
pub(super) fn cost_fact(
    lease: &Lease,
    observation: &AcpCostObservation,
) -> Result<AcpCostFact, StatisticsAdmissionError> {
    if observation.instance_id != lease.execution().instance_id {
        return Err(StatisticsAdmissionError::Invalid {
            reason: "cost report belongs to another execution instance",
        });
    }
    let source_sequence = i64::try_from(observation.source_sequence).map_err(|_| {
        StatisticsAdmissionError::Invalid {
            reason: "cost report sequence exceeds SQLite range",
        }
    })?;
    Ok(AcpCostFact {
        agent: call_agent_key(&lease.execution().agent)?,
        instance_id: observation.instance_id.clone(),
        account_id: observation.account_id.clone(),
        external_session_id: observation.external_session_id.clone(),
        currency: observation.currency.clone(),
        reported_amount: observation.reported_amount,
        source_sequence,
        observed_at: observation.observed_at,
        session_origin: if observation.first_report {
            AcpCostSessionOrigin::Adopted
        } else {
            AcpCostSessionOrigin::Fresh
        },
    })
}
