//! Frozen encoding of imported schema-24 admission metadata. Execution never reads it.
use super::super::*;
use super::legacy_bodies::{HistoryBody, HistoryBodyRole};
use super::{HistoryEventKindV25 as HistoryEventKind, HistoryEventV25 as HistoryEvent};
use any_agent::thread::input::{InputPurpose, InputState};
use std::sync::Arc;
const INPUT_FACT_FORMAT: &str = "pl.studio.input-fact";
const INPUT_FACT_VERSION: u32 = 1;
pub(super) const INPUT_FACT_BODY_KEY: &str = "input_fact";
const INPUT_FACT_MAX_BYTES: u64 = 16 * 1024;

/// Frozen schema-24 delivery routing enum preserved only for one-shot history/checkpoint import.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind",
    content = "value"
)]
pub(super) enum LegacyInputDelivery {
    #[default]
    NextTurn,
    CurrentTurn {
        turn_id: String,
    },
}

/// Frozen continuation provenance decoded only during schema-24 import.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LegacyInputContinuation {
    pub(super) point_id: String,
    pub(super) source_turn_id: Option<String>,
}

/// Frozen schema-24 backup identity for an admitted input.
///
/// This is migration material only. Normal idempotency comes from the resident Thread state;
/// neither realtime admission nor Current recovery reads this row as a fallback.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct InputIdentityEntry {
    /// Content digest of the originally accepted body, for future content-equality checks.
    pub(super) digest: String,
    /// 该输入是否携带接续来源；控制输入的受理结果据此重建。
    ///
    /// 旧版本写入的行没有这个字段，按「没有接续来源」解码，历史身份保持原样。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) continuation: Option<LegacyInputContinuation>,
    /// Delivery routing receipt retained from the original admission.
    pub(super) delivery: LegacyInputDelivery,
    pub(super) id: String,
    /// 原始受理的用途：控制输入在正文离开驻留队列后仍然可识别。
    ///
    /// 旧行没有该字段时按普通消息解码。
    #[serde(default)]
    pub(super) purpose: InputPurpose,
    /// 控制输入受理时调用方冻结的模型路由版本；首写值即请求身份的一部分。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) expected_model_route_revision: Option<u64>,
    /// 控制输入首次受理时的输入 revision；重放原回执时用它重建目标戳，不被后续状态推进覆盖。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) continuation_admission_revision: Option<u64>,
    pub(super) ordinal: u64,
    pub(super) revision: u64,
    pub(super) state: InputState,
    /// Original admission watermark, returned as the repeat submission cursor.
    pub(super) accepted_sequence: u64,
}

/// The complete immutable admission receipt, with the latest input-state fact folded in.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct InputAdmission {
    pub(super) id: String,
    pub(super) digest: String,
    /// Hash of the host request and presentation when the payload is a Studio prompt.
    pub(super) request_digest: Option<String>,
    pub(super) continuation: Option<LegacyInputContinuation>,
    pub(super) delivery: LegacyInputDelivery,
    pub(super) purpose: InputPurpose,
    pub(super) ordinal: u64,
    pub(super) accepted_sequence: u64,
    /// Revision of the original admission, never a later state transition.
    pub(super) admission_revision: Option<u64>,
    pub(super) expected_model_route_revision: Option<u64>,
    /// Latest committed state revision represented by this event sequence.
    pub(super) revision: u64,
    pub(super) state: InputState,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(super) enum InputFact {
    Admission(InputAdmission),
}
impl InputFact {
    fn admission(&self) -> &InputAdmission {
        match self {
            Self::Admission(value) => value,
        }
    }
}

pub(super) fn input_event(
    event_id: String,
    run_id: Option<String>,
    recorded_at: i64,
    fact: &InputFact,
    body_id: String,
) -> Result<(HistoryEvent, HistoryBody)> {
    if event_id.is_empty() || body_id.is_empty() || fact.admission().id.is_empty() {
        return Err(HistoryError::InvalidEvent(
            "input event, body and entity identities must not be empty".into(),
        ));
    }
    let kind = HistoryEventKind::InputAccepted;
    let payload = any_agent::context::OpaquePayload::new(
        INPUT_FACT_FORMAT,
        INPUT_FACT_VERSION,
        serde_json::to_string(fact)?,
    )
    .map_err(|error| HistoryError::InvalidEvent(error.to_string()))?;
    let bytes: Arc<[u8]> = serde_json::to_vec(&payload)?.into();
    if bytes.len() as u64 > INPUT_FACT_MAX_BYTES {
        return Err(HistoryError::InvalidEvent(
            "input receipt exceeds its metadata budget".into(),
        ));
    }
    let body = HistoryBody {
        body_id,
        body_key: INPUT_FACT_BODY_KEY.into(),
        role: HistoryBodyRole::CanonicalPayload,
        media_type: Some("application/json".into()),
        bytes,
    };
    let mut event = HistoryEvent::new(event_id, kind, recorded_at);
    let has_run_id = run_id.is_some();
    event.header.run_id = run_id;
    event.header.entity_id = Some(fact.admission().id.as_str().to_owned());
    event.header.source = Some(HistorySource::Input {
        input_id: fact.admission().id.as_str().to_owned(),
    });
    if fact.admission().accepted_sequence == 0 {
        return Err(HistoryError::InvalidEvent(
            "input admission sequence must be positive".into(),
        ));
    }
    if let Some((turn_id, attempt_id)) = match &fact.admission().state {
        InputState::Consumed {
            turn_id,
            attempt_id,
        } => Some((turn_id.as_str(), attempt_id.as_str())),
        InputState::Pending | InputState::Discarded => None,
    } {
        event.header.turn_id = Some(turn_id.to_owned());
        if has_run_id {
            event.header.attempt_id = Some(attempt_id.to_owned());
        }
    }
    event.payload_body_id = Some(body.body_id.clone());
    event.bodies.push(body.clone());
    Ok((event, body))
}
