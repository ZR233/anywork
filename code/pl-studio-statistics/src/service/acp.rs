//! ACP 输入事实 → 存储层 writer mutation。
//!
//! 这里只做身份绑定与字段搬运：不解释 ACP 协议、不重新估算 token、不判断价格。
//! `Terminal` 落账本（含可选正文估算样本），`AcpGeneration` 落一条已归属的生成明细，
//! `AcpCost` 的 baseline/增量判定由持久化状态在唯一 writer 内完成，这里只交付
//! "远端会话是否为本次新建"的事实。

use crate::{
    AcpCostObservation, AcpGeneration, ObservationUnit, Outcome, StatisticsAdmissionError,
    TerminalObservation, acp_generation_record_id,
};

use crate::ledger::calls::{
    AcpCostFact, AcpEstimateSample, AcpGenerationFact, AcpGenerationSample, AcpTerminalFact,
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

/// 已验证的 AGY 生成明细 → 账本事实。
///
/// 调用身份只能由外部证据派生，归属必须与绑定写端一致；writer 再按
/// `(account, conversation, generation_index)` 唯一性与已结算字段比对。
pub(super) fn generation_fact(
    lease: &Lease,
    generation: &AcpGeneration,
) -> Result<AcpGenerationFact, StatisticsAdmissionError> {
    if generation.agent != lease.execution().agent {
        return Err(StatisticsAdmissionError::Conflict {
            reason: "generation agent differs from the bound sink",
        });
    }
    if generation.record_id
        != acp_generation_record_id(
            &generation.account_id,
            &generation.conversation_id,
            generation.generation_index,
        )
    {
        return Err(StatisticsAdmissionError::Invalid {
            reason: "generation record id is not derived from its evidence",
        });
    }
    let observation = generation.observation()?;
    let observation_json =
        serde_json::to_string(&observation).map_err(|_| StatisticsAdmissionError::Invalid {
            reason: "generation observation could not be serialized",
        })?;
    let narrow = |value: u64, reason: &'static str| {
        i64::try_from(value).map_err(|_| StatisticsAdmissionError::Invalid { reason })
    };
    let output_tokens =
        observation
            .usage
            .output_tokens
            .ok_or(StatisticsAdmissionError::Invalid {
                reason: "generation is missing measured output tokens",
            })?;
    let response_millis =
        observation
            .timing
            .response_millis
            .ok_or(StatisticsAdmissionError::Invalid {
                reason: "generation is missing its response time",
            })?;
    let optional = |value: Option<u64>, reason: &'static str| {
        value.map(|value| narrow(value, reason)).transpose()
    };
    Ok(AcpGenerationFact {
        agent: call_agent_key(&lease.execution().agent)?,
        instance_id: lease.execution().instance_id.clone(),
        root_thread_id: lease.root_thread_id().as_str().to_owned(),
        thread_id: lease.execution().thread_id.as_str().to_owned(),
        run_id: Some(generation.run_id.clone()),
        record_id: generation.record_id.clone(),
        parent_record_id: generation.prompt_record_id.clone(),
        completed_at: generation.completed_at,
        observation_json,
        account_id: generation.account_id.clone(),
        conversation_id: generation.conversation_id.clone(),
        generation_index: narrow(
            generation.generation_index,
            "generation index exceeds SQLite range",
        )?,
        sample: AcpGenerationSample {
            account_display_name: generation
                .account_name
                .clone()
                .unwrap_or_else(|| generation.account_id.clone()),
            reported_model: generation.reported_model.clone(),
            configured_model: generation.configured_model.clone(),
            effort: generation.effort.clone(),
            output_tokens: narrow(output_tokens, "generation output exceeds SQLite range")?,
            ttft_millis: optional(
                observation.timing.ttft_millis,
                "generation first token exceeds SQLite range",
            )?,
            decode_millis: optional(
                observation.timing.decode_millis,
                "generation decode time exceeds SQLite range",
            )?,
            response_millis: narrow(
                response_millis,
                "generation response time exceeds SQLite range",
            )?,
        },
    })
}

/// Copy the admitted source and lease to the calls writer without interpreting money.
pub(super) fn cost_fact(
    lease: &Lease,
    observation: &AcpCostObservation,
) -> Result<AcpCostFact, StatisticsAdmissionError> {
    if observation.instance_id != lease.execution().instance_id {
        return Err(StatisticsAdmissionError::Invalid {
            reason: "cost report belongs to another execution instance",
        });
    }
    i64::try_from(observation.source_sequence).map_err(|_| StatisticsAdmissionError::Invalid {
        reason: "cost report sequence exceeds SQLite range",
    })?;
    Ok(AcpCostFact {
        agent: call_agent_key(&lease.execution().agent)?,
        thread_id: lease.execution().thread_id.as_str().to_owned(),
        observation: observation.clone(),
    })
}
