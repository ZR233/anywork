//! Independent, immutable review-delivery diagnostics; never a replacement terminal report.
mod current;
use any_agent::{
    context::{AgentMessageKind, ContextContent, OpaquePayload},
    thread::inbox::ThreadMessage,
};
use anyhow::{Result, ensure};
pub use current::{
    ReviewCurrentWrite, ReviewFeedbackSettlement, review_feedback_receipt_extension_id,
};
use serde::{Deserialize, Serialize};

pub const FACT_FORMAT: &str = "pl.studio.review-delivery-fact";
pub const MESSAGE_FORMAT: &str = "pl.studio.review-delivery-exception";
pub const LEGACY_MESSAGE_VERSION: u32 = 1;
pub const MESSAGE_VERSION: u32 = 2;
pub const EXTENSION_PREFIX: &str = "studio.review-delivery:";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReviewDeliveryException {
    pub reviewer_id: String,
    pub turn_id: String,
    pub input_id: Option<String>,
    pub terminal_sequence: u64,
    pub target_agent_id: String,
    pub feedback_message_id: String,
    /// Exact source terminal report whose native History obligation this exception settles.
    /// Absent only on the legacy v1 exception wire payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_report_id: Option<String>,
    pub observation: DeliveryObservation,
    pub outcome: DeliveryExceptionOutcome,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum DeliveryObservation {
    LiveTerminal,
    Reconciliation,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "camelCase", deny_unknown_fields)]
pub enum DeliveryExceptionOutcome {
    Rejected { reason: DeliveryExceptionReason },
    Unconfirmed { reason: DeliveryExceptionReason },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    tag = "kind",
    content = "detail",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum DeliveryExceptionReason {
    RecoveryRequiresScheduling,
    MissingFrozenBaseline,
    TargetChanged,
    TargetUnavailable,
    AdmissionRejected(Vec<String>),
    IdentityConflict,
    StorageUnavailable(Vec<String>),
    SendUnconfirmed(Vec<String>),
    WorkspaceCheckRejected(WorkspaceFailure),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceFailure {
    pub certainty: WorkspaceFailureCertainty,
    pub source: Vec<String>,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceFailureCertainty {
    Invalid,
    Unconfirmed,
}

pub use pl_studio_storage::thread_writer::ReviewDeliveryFact;

impl ReviewDeliveryException {
    pub fn message_id(&self) -> String {
        format!(
            "studio.review-exception.{}:{}:{}:{}:{}:{}:{}",
            self.reviewer_id.len(),
            self.reviewer_id,
            self.turn_id.len(),
            self.turn_id,
            self.terminal_sequence,
            self.target_agent_id.len(),
            self.target_agent_id
        )
    }

    pub fn into_fact(self) -> Result<ReviewDeliveryFact> {
        let content = serde_json::to_string(&self)?;
        Ok(ReviewDeliveryFact {
            terminal_sequence: self.terminal_sequence,
            message: ThreadMessage {
                id: self.message_id(),
                kind: AgentMessageKind::Report,
                source_id: format!("studio.review:{}", self.reviewer_id),
                payload: OpaquePayload::new(
                    MESSAGE_FORMAT,
                    if self.original_report_id.is_some() {
                        MESSAGE_VERSION
                    } else {
                        LEGACY_MESSAGE_VERSION
                    },
                    content.clone(),
                )?,
                context: vec![ContextContent::Text {
                    text: content.into(),
                }],
            },
        })
    }
}

pub trait ReviewDeliveryFactExt: Sized {
    fn extension_id(&self) -> String;
    fn encode(&self) -> Result<OpaquePayload>;
    fn decode(payload: &OpaquePayload) -> Result<Self>;
}

impl ReviewDeliveryFactExt for ReviewDeliveryFact {
    fn extension_id(&self) -> String {
        format!("{EXTENSION_PREFIX}{}", self.message.id)
    }
    fn encode(&self) -> Result<OpaquePayload> {
        Ok(OpaquePayload::new(
            FACT_FORMAT,
            1,
            serde_json::to_string(self)?,
        )?)
    }
    fn decode(payload: &OpaquePayload) -> Result<Self> {
        ensure!(
            payload.format() == FACT_FORMAT && payload.version() == 1,
            "unsupported review delivery fact"
        );
        let fact: Self = serde_json::from_str(payload.content())?;
        ensure!(
            fact.message.payload.format() == MESSAGE_FORMAT
                && matches!(
                    fact.message.payload.version(),
                    LEGACY_MESSAGE_VERSION | MESSAGE_VERSION
                ),
            "unsupported review delivery exception"
        );
        let exception: ReviewDeliveryException =
            serde_json::from_str(fact.message.payload.content())?;
        ensure!(
            exception.message_id() == fact.message.id
                && exception.terminal_sequence == fact.terminal_sequence
                && ((fact.message.payload.version() == LEGACY_MESSAGE_VERSION
                    && exception.original_report_id.is_none())
                    || (fact.message.payload.version() == MESSAGE_VERSION
                        && exception.original_report_id.is_some()))
                && exception
                    .original_report_id
                    .as_ref()
                    .is_none_or(|id| !id.is_empty())
                && exception.terminal_sequence > 0
                && !exception.reviewer_id.is_empty()
                && !exception.turn_id.is_empty()
                && !exception.target_agent_id.is_empty()
                && exception.feedback_message_id
                    == review_message_id(
                        &exception.reviewer_id,
                        &exception.turn_id,
                        exception.terminal_sequence
                    )
                && fact.message.kind == AgentMessageKind::Report
                && fact.message.source_id == format!("studio.review:{}", exception.reviewer_id),
            "review delivery fact identity mismatch"
        );
        let reason = match &exception.outcome {
            DeliveryExceptionOutcome::Rejected { reason }
            | DeliveryExceptionOutcome::Unconfirmed { reason } => reason,
        };
        let sources = match reason {
            DeliveryExceptionReason::AdmissionRejected(source)
            | DeliveryExceptionReason::StorageUnavailable(source)
            | DeliveryExceptionReason::SendUnconfirmed(source) => Some(source),
            DeliveryExceptionReason::WorkspaceCheckRejected(failure) => Some(&failure.source),
            DeliveryExceptionReason::RecoveryRequiresScheduling
            | DeliveryExceptionReason::MissingFrozenBaseline
            | DeliveryExceptionReason::TargetChanged
            | DeliveryExceptionReason::TargetUnavailable
            | DeliveryExceptionReason::IdentityConflict => None,
        };
        ensure!(
            sources.is_none_or(|sources| sources.len() <= 8
                && sources.iter().all(|source| source.chars().count() <= 512)),
            "review exception diagnostics exceed their budget"
        );
        ensure!(
            fact.message.context
                == vec![ContextContent::Text {
                    text: fact.message.payload.content().to_owned().into()
                }],
            "review delivery context differs from its saved payload"
        );
        Ok(fact)
    }
}

pub fn review_message_id(agent: &str, turn: &str, sequence: u64) -> String {
    format!(
        "studio.review.{}:{agent}:{}:{turn}:{sequence}",
        agent.len(),
        turn.len()
    )
}
