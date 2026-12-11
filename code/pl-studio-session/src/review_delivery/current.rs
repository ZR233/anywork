//! Current carriers and original receipts for review feedback and delivery.
use any_agent::{
    context::OpaquePayload,
    thread::{AgentHost, ThreadSnapshot, extensions::ExtensionMutation, inbox::ThreadMessage},
};
use anyhow::{Context, Result, ensure};

use super::{ReviewDeliveryFact, ReviewDeliveryFactExt};

const REVIEW_FEEDBACK_SETTLEMENT_FORMAT: &str = "pl.studio.review-feedback-settlement";
const REVIEW_FEEDBACK_SETTLEMENT_PREFIX: &str = "studio.review-feedback-settlement:";
const REVIEW_FEEDBACK_RECEIPT_PREFIX: &str = "studio.review-feedback:";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReviewFeedbackSettlement {
    decision_message_id: String,
    target_agent_id: String,
    sequence: u64,
    message: ThreadMessage,
}

impl ReviewFeedbackSettlement {
    pub fn new(
        decision_message_id: String,
        target_agent_id: String,
        sequence: u64,
        message: ThreadMessage,
    ) -> Result<Self> {
        ensure!(
            !decision_message_id.is_empty() && !target_agent_id.is_empty() && sequence > 0,
            "review feedback settlement has an invalid identity"
        );
        let settlement = Self {
            decision_message_id,
            target_agent_id,
            sequence,
            message,
        };
        settlement.validate()?;
        Ok(settlement)
    }

    pub fn decision_message_id(&self) -> &str {
        &self.decision_message_id
    }

    pub fn target_agent_id(&self) -> &str {
        &self.target_agent_id
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    pub fn message(&self) -> &ThreadMessage {
        &self.message
    }

    pub fn extension_id(&self) -> String {
        format!("{REVIEW_FEEDBACK_SETTLEMENT_PREFIX}{}", self.message.id)
    }

    fn encode(&self) -> Result<OpaquePayload> {
        Ok(OpaquePayload::new(
            REVIEW_FEEDBACK_SETTLEMENT_FORMAT,
            1,
            serde_json::to_string(self)?,
        )?)
    }

    fn decode(extension_id: &str, payload: &OpaquePayload) -> Result<Self> {
        ensure!(
            payload.format() == REVIEW_FEEDBACK_SETTLEMENT_FORMAT && payload.version() == 1,
            "unsupported review feedback settlement format"
        );
        let settlement: Self = serde_json::from_str(payload.content())?;
        ensure!(
            extension_id == settlement.extension_id(),
            "review feedback settlement key mismatch"
        );
        settlement.validate()?;
        Ok(settlement)
    }

    pub fn saved_in(state: &ThreadSnapshot) -> Result<Vec<Self>> {
        state
            .extensions
            .iter()
            .filter(|(id, _)| id.starts_with(REVIEW_FEEDBACK_SETTLEMENT_PREFIX))
            .map(|(id, record)| Self::decode(id, &record.payload))
            .collect()
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            !self.decision_message_id.is_empty()
                && !self.target_agent_id.is_empty()
                && self.message.kind == any_agent::context::AgentMessageKind::Report
                && !self.message.id.is_empty()
                && self.message.source_id.starts_with("studio.review:")
                && self.sequence > 0
                && self.message.context
                    == vec![any_agent::context::ContextContent::Text {
                        text: self.message.payload.content().to_owned().into()
                    }],
            "review feedback settlement message identity mismatch"
        );
        Ok(())
    }
}

pub fn review_feedback_receipt_extension_id(message_id: &str) -> String {
    format!("{REVIEW_FEEDBACK_RECEIPT_PREFIX}{message_id}")
}

/// A guarded mutation of a source or recipient's already attached Current.
pub enum ReviewCurrentWrite {
    SaveSettlement(ReviewFeedbackSettlement),
    ClearSettlement(ReviewFeedbackSettlement),
    ClearReceipt {
        message: ThreadMessage,
        sequence: u64,
    },
    RecordDelivery(ReviewDeliveryFact),
}

impl ReviewCurrentWrite {
    /// Apply the original digest, identity and revision checks. The attachment owner still
    /// acknowledges the Current flush after this operation.
    pub async fn apply(&self, thread: &AgentHost) -> Result<()> {
        match self {
            Self::SaveSettlement(settlement) => {
                let extension_id = settlement.extension_id();
                if !thread.snapshot().extensions.contains_key(&extension_id) {
                    thread
                        .mutate_extensions(vec![ExtensionMutation::Put {
                            id: extension_id.clone(),
                            expected_revision: None,
                            payload: settlement.encode()?,
                        }])
                        .await?;
                }
                let saved = thread
                    .snapshot()
                    .extensions
                    .get(&extension_id)
                    .map(|record| ReviewFeedbackSettlement::decode(&extension_id, &record.payload))
                    .transpose()?
                    .context("review feedback settlement was not committed")?;
                anyhow::ensure!(
                    saved == *settlement,
                    "review feedback settlement conflicts with its Current marker"
                );
            }
            Self::ClearSettlement(settlement) => {
                let extension_id = settlement.extension_id();
                if let Some(record) = thread.snapshot().extensions.get(&extension_id).cloned() {
                    let saved = ReviewFeedbackSettlement::decode(&extension_id, &record.payload)?;
                    anyhow::ensure!(
                        saved == *settlement,
                        "review feedback settlement changed before cleanup"
                    );
                    thread
                        .mutate_extensions(vec![ExtensionMutation::Delete {
                            id: extension_id,
                            expected_revision: record.revision,
                        }])
                        .await?;
                }
            }
            Self::ClearReceipt { message, sequence } => {
                let extension_id = review_feedback_receipt_extension_id(&message.id);
                if let Some(record) = thread.snapshot().extensions.get(&extension_id).cloned() {
                    let receipt = any_agent::thread::inbox::message_receipt(
                        &thread.snapshot(),
                        &extension_id,
                        message,
                    )?
                    .context("review feedback receipt extension is unreadable")?;
                    anyhow::ensure!(
                        receipt.sequence == *sequence,
                        "review feedback receipt changed before cleanup"
                    );
                    thread
                        .mutate_extensions(vec![ExtensionMutation::Delete {
                            id: extension_id,
                            expected_revision: record.revision,
                        }])
                        .await?;
                }
            }
            Self::RecordDelivery(fact) => {
                let extension_id = fact.extension_id();
                if !thread.snapshot().extensions.contains_key(&extension_id) {
                    thread
                        .mutate_extensions(vec![ExtensionMutation::Put {
                            id: extension_id.clone(),
                            expected_revision: None,
                            payload: fact.encode()?,
                        }])
                        .await?;
                }
                let saved = thread
                    .snapshot()
                    .extensions
                    .get(&extension_id)
                    .map(|record| ReviewDeliveryFact::decode(&record.payload))
                    .transpose()?
                    .context("review delivery CAS has no current carrier")?;
                anyhow::ensure!(
                    saved.message.digest() == fact.message.digest(),
                    "review delivery identity conflicts with its current carrier"
                );
                if let Some(record) = thread.snapshot().extensions.get(&extension_id) {
                    let carrier = ReviewDeliveryFact::decode(&record.payload)?;
                    anyhow::ensure!(
                        carrier.message.digest() == saved.message.digest(),
                        "review delivery carrier conflicts with durable original"
                    );
                    thread
                        .mutate_extensions(vec![ExtensionMutation::Delete {
                            id: extension_id,
                            expected_revision: record.revision,
                        }])
                        .await?;
                }
            }
        }
        Ok(())
    }
}
