//! 只还原旧日志中有提交证据的事实。保留的原始 effect 独立于投影。

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use pl_core::{
    context::ContextContent,
    model::{ModelError, ModelStepOutput},
    thread::{
        AttemptOutcome, ThreadEffectBatch, TurnOutcome, TurnState,
        input::{InputChange, InputRecord, InputState},
        journal::AttemptUpdate,
    },
};
use pl_model::{
    model::InferenceAccounting,
    runtime::{migration, model_failure_receipt, model_response_receipt},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    ThreadContextDisposition,
    history::{HistoryTurnHead, HistoryTurnState, milliseconds_from_seconds},
    studio::storage::{legacy_checkpoint::ThreadCheckpoint, saved_tools, tool_result_upgrade},
};

use super::resources::Assets;

/// 一个旧模型 attempt 保存的供应商计费证据。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeSessionImportedBilling {
    pub effect_sequence: u64,
    pub attempt_id: String,
    pub turn_id: String,
    pub account_id: String,
    pub purpose: String,
    pub model: String,
    /// 旧 effect 的提交时间，单位为 Unix 秒。
    pub committed_at: i64,
    pub accounting: InferenceAccounting,
}

#[derive(Default)]
pub(super) struct ValidatedFacts {
    pub(super) effect_times: Vec<i64>,
    pub(super) turns: BTreeMap<String, HistoryTurnHead>,
    pub(super) billing: Vec<NativeSessionImportedBilling>,
    pub(super) attempts_without_billing: usize,
}

pub(super) fn validate(
    thread_id: &str,
    effects: &[Vec<u8>],
    checkpoint: &ThreadCheckpoint,
    assets: &mut Assets,
) -> Result<ValidatedFacts> {
    let mut facts = ValidatedFacts::default();
    let mut inputs = BTreeMap::<String, InputRecord>::new();
    let mut attempts = BTreeMap::new();
    let mut terminal_attempts = BTreeSet::new();
    for (index, bytes) in effects.iter().enumerate() {
        let sequence = u64::try_from(index)? + 1;
        let effect =
            decode_effect(bytes, assets).with_context(|| format!("读取旧 effect {sequence}"))?;
        ensure!(
            effect.thread_id == thread_id && effect.sequence == sequence,
            "旧 effect {sequence} 的身份或序号不一致"
        );
        let at = milliseconds_from_seconds(effect.committed_at)?;
        ensure!(at >= 0, "旧 effect 时间为负数");
        facts.effect_times.push(at);
        for change in effect.inputs.iter() {
            match change {
                InputChange::Accepted(input) => {
                    ensure!(
                        !input.input.id.is_empty()
                            && input.accepted_sequence == sequence
                            && input.ordinal > 0
                            && input.revision > 0
                            && input.state == InputState::Pending
                            && inputs
                                .insert(input.input.id.clone(), input.clone())
                                .is_none(),
                        "旧输入受理身份或水位不一致"
                    );
                }
                InputChange::Transition {
                    id,
                    revision,
                    state,
                    ..
                } => {
                    let input = inputs.get_mut(id).context("旧输入终态缺少原始受理")?;
                    ensure!(
                        input.state == InputState::Pending
                            && *revision > input.revision
                            && *state != InputState::Pending,
                        "旧输入终态与受理不一致"
                    );
                    input.revision = *revision;
                    input.state = state.clone();
                }
            }
        }
        if let Some(turn) = &effect.turn {
            ensure!(!turn.turn_id.is_empty(), "旧 Turn 身份为空");
            let previous = facts.turns.get(&turn.turn_id);
            let state = match &turn.state {
                TurnState::Running => HistoryTurnState::Running,
                TurnState::Finished(TurnOutcome::Completed | TurnOutcome::WaitingInteraction) => {
                    HistoryTurnState::Completed
                }
                TurnState::Finished(TurnOutcome::StepLimit) => HistoryTurnState::BudgetLimited,
                TurnState::Interrupted | TurnState::Cancelled => HistoryTurnState::Cancelled,
                TurnState::Failed { .. } => HistoryTurnState::Failed,
            };
            ensure!(
                previous.is_none_or(|head| head.input_id == turn.input_id
                    && head.state == HistoryTurnState::Running),
                "旧 Turn 的身份或生命周期不一致"
            );
            facts.turns.insert(
                turn.turn_id.clone(),
                HistoryTurnHead {
                    turn_id: turn.turn_id.clone(),
                    input_id: turn.input_id.clone(),
                    run_id: None,
                    state,
                    phase: None,
                    context_disposition: ThreadContextDisposition::Active,
                    queued_at: None,
                    started_at: previous
                        .and_then(|head| head.started_at)
                        .or((state == HistoryTurnState::Running).then_some(at)),
                    finished_at: (state != HistoryTurnState::Running).then_some(at),
                    updated_at: at,
                    detail_event_id: None,
                },
            );
        }
        if let Some(attempt) = &effect.attempt {
            ensure!(
                !attempt.attempt_id.is_empty()
                    && !attempt.turn_id.is_empty()
                    && !terminal_attempts.contains(&attempt.attempt_id)
                    && attempts
                        .entry(attempt.attempt_id.clone())
                        .or_insert_with(|| attempt.turn_id.clone())
                        == &attempt.turn_id,
                "旧模型 attempt 的身份或状态不一致"
            );
            if !matches!(attempt.outcome, AttemptOutcome::Running) {
                terminal_attempts.insert(attempt.attempt_id.clone());
                match read_billing(attempt, &effect)? {
                    Some(report) => facts.billing.push(report),
                    None => facts.attempts_without_billing += 1,
                }
            }
        }
    }
    let pending = inputs
        .values()
        .filter(|record| record.state == InputState::Pending)
        .collect::<Vec<_>>();
    ensure!(
        pending.len() == checkpoint.state.inputs.len(),
        "旧 checkpoint 和 effect 的待处理输入数量不同"
    );
    for resident in checkpoint.state.inputs.iter() {
        let mut original = resident.clone();
        tool_result_upgrade::restore_opaque_for_digest(&mut original.input.context);
        ensure!(
            inputs.get(&original.input.id) == Some(&original),
            "旧 checkpoint 和 effect 的 pending 输入 {} 不一致",
            original.input.id
        );
    }
    for resident in checkpoint.state.terminal_inputs.iter() {
        let original = inputs
            .get(&resident.id)
            .context("旧输入终态身份缺少原始受理")?;
        ensure!(
            pl_core::thread::input::InputIdentity::from_record(original) == *resident,
            "旧 checkpoint 和 effect 的终态输入 {} 不一致",
            resident.id
        );
    }
    Ok(facts)
}

fn decode_effect(bytes: &[u8], assets: &mut Assets) -> Result<ThreadEffectBatch> {
    let mut value: Value = serde_json::from_slice(bytes)?;
    assets.observe(&value)?;
    if let Some(catalog) = value
        .get_mut("discoveredTools")
        .filter(|value| !value.is_null())
    {
        saved_tools::upgrade_catalog(catalog)?;
    }
    if let Some(catalog) = value.pointer_mut("/attempt/tools") {
        saved_tools::upgrade_catalog(catalog)?;
    }
    if let Some(deliveries) = value.get_mut("deliveries").and_then(Value::as_array_mut) {
        for delivery in deliveries {
            let upgraded = tool_result_upgrade::decode_delivery(&serde_json::to_vec(delivery)?)?;
            *delivery = serde_json::to_value(upgraded)?;
            assets.observe(delivery)?;
        }
    }
    Ok(serde_json::from_value(value)?)
}

fn read_billing(
    attempt: &AttemptUpdate,
    effect: &ThreadEffectBatch,
) -> Result<Option<NativeSessionImportedBilling>> {
    let receipt = match &attempt.outcome {
        AttemptOutcome::Committed(output)
        | AttemptOutcome::Rejected { output, .. }
        | AttemptOutcome::Cancelled { result: Ok(output) } => {
            response(output, &attempt.attempt_id)?
        }
        AttemptOutcome::Failed(error) | AttemptOutcome::Cancelled { result: Err(error) } => {
            failure(error)?
        }
        AttemptOutcome::Running | AttemptOutcome::Interrupted => None,
    };
    let Some((binding, model, accounting)) = receipt else {
        return Ok(None);
    };
    ensure!(
        !binding.account_id.is_empty() && !binding.purpose.is_empty() && !model.is_empty(),
        "旧模型计费收据身份不完整"
    );
    ensure!(
        accounting
            .estimated_costs()
            .into_iter()
            .chain(accounting.estimated_cache_savings())
            .all(|cost| {
                !cost.currency.is_empty() && cost.amount.is_finite() && cost.amount >= 0.0
            }),
        "旧模型计费收据金额无效"
    );
    Ok(Some(NativeSessionImportedBilling {
        effect_sequence: effect.sequence,
        attempt_id: attempt.attempt_id.clone(),
        turn_id: attempt.turn_id.clone(),
        account_id: binding.account_id,
        purpose: binding.purpose,
        model,
        committed_at: effect.committed_at,
        accounting,
    }))
}

type Billing = (
    pl_model::runtime::ModelCallBinding,
    String,
    InferenceAccounting,
);

fn response(output: &ModelStepOutput, attempt_id: &str) -> Result<Option<Billing>> {
    ensure!(output.attempt_id == attempt_id, "模型收据属于其他 attempt");
    let mut output = output.clone();
    for item in &mut output.content {
        if let ContextContent::Opaque { payload } = item
            && payload.format() == "pl.model.assistant"
        {
            let upgraded =
                migration::upgrade_assistant_frame(payload, attempt_id, &output.tool_calls)?;
            *payload = upgraded.payload;
            for call in &mut output.tool_calls {
                if let Some(id) = upgraded.call_ids.get(&call.call_id) {
                    call.call_id.clone_from(id);
                }
            }
        }
    }
    Ok(model_response_receipt(&output)?.map(|receipt| {
        let model = if receipt.response.model.is_empty() {
            receipt.binding.model_id.clone()
        } else {
            receipt.response.model
        };
        (receipt.binding, model, receipt.response.accounting)
    }))
}

fn failure(error: &ModelError) -> Result<Option<Billing>> {
    let Some(details) = error
        .details
        .as_ref()
        .filter(|details| details.format() == "pl.model.failure")
    else {
        return Ok(None);
    };
    let normalized = ModelError {
        context_recovery: None,
        kind: error.kind,
        usage: error.usage.clone(),
        source: None,
        details: Some(Box::new(
            migration::migrate_payload(details)?.unwrap_or_else(|| (**details).clone()),
        )),
    };
    Ok(model_failure_receipt(&normalized)?.map(|receipt| {
        let model = receipt.binding.model_id.clone();
        (receipt.binding, model, receipt.accounting)
    }))
}
