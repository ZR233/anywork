//! Explicit Turn handoff. Ending a Turn does not assert that the assigned task is complete.
use any_agent::tool::{
    ToolOutput,
    opaque::{CallContext, ToolError},
};
pub use any_agent::{
    context::OpaquePayload,
    tool::opaque::{Registration, RegistryError},
};
pub use pl_agent_tool::ToolDefinition;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
pub use serde_json::Error as ReportDecodeError;

pub use any_agent::control::finish_turn::TOOL_FINISH_TURN;

/// Full report, retained without truncation or whitespace normalization.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FinishTurnInput {
    /// Complete Markdown report: outcome, evidence, problems and requested next action. No application length limit.
    #[schemars(length(min = 1))]
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<ReviewResult>,
}

pub use any_agent::control::finish_turn::declaration;
use any_agent::control::finish_turn::{
    FinishTurnInput as OrdinaryFinishTurnInput, validate_report,
};

pub fn review_declaration() -> ToolDefinition {
    ToolDefinition::json(
        TOOL_FINISH_TURN,
        "End this review Turn with the full report and an optional structured review conclusion. reviewedVersion must identify the actual reviewed commit or diff/content; it is not a host verification of disk state.",
        pl_agent_tool::typed::input_schema_for::<FinishTurnInput>(),
    ).expect("valid tool definition")
    .with_output_schema(crate::binding::program_schema::<String>())
    .expect("static finish report data schema")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum ReviewDisposition {
    Approved,
    NeedsChanges,
    Inconclusive,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReviewResult {
    pub disposition: ReviewDisposition,
    #[schemars(length(min = 1, max = 512))]
    pub summary: String,
    #[schemars(length(min = 1, max = 2048))]
    pub reviewed_version: String,
}

/// Producer-owned receipt. The saved wrapper is never rebuilt by a later host renderer.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SavedFinishTurn {
    pub message: String,
    pub review: Option<ReviewResult>,
    pub feedback_message: Option<String>,
}

#[derive(Debug)]
pub struct FinishTurnTool {
    definition: ToolDefinition,
    review: Option<ReviewAuthority>,
}

/// Host-selected role authority, never accepted from model arguments.
#[derive(Debug)]
pub struct ReviewAuthority {
    /// Frozen host explanation, including the reviewer and its unique bound executor.
    pub feedback_prefix: String,
}

#[derive(Debug, thiserror::Error)]
enum InvalidReview {
    #[error("review results require a valid frozen review workspace and Profile")]
    Unauthorized,
    #[error("review summary must be nonempty and at most 512 Unicode characters")]
    Summary,
    #[error("reviewedVersion must be nonempty and at most 2048 Unicode characters")]
    Version,
}

/// Reads an immutable saved report from original result details.
pub fn saved_report(
    details: Option<&serde_json::Value>,
) -> Result<Option<SavedFinishTurn>, ReportDecodeError> {
    details
        .and_then(|details| details.get("finishTurn"))
        .map(|value| serde_json::from_value(value.clone()))
        .transpose()
}

/// Registers explicit Turn-ending authority.
/// The supplied preparation has already validated the registration identity.
pub fn registration(
    prepared: any_agent::tool::opaque::PreparedRegistration,
    definition: ToolDefinition,
) -> Registration {
    registration_with_review(prepared, None, definition)
}

/// Registers a host-selected review role alongside explicit Turn-ending authority.
/// The supplied definition must match the host-selected ordinary or review role.
pub fn registration_with_review(
    prepared: any_agent::tool::opaque::PreparedRegistration,
    review: Option<ReviewAuthority>,
    definition: ToolDefinition,
) -> Registration {
    prepared
        .attach(pl_agent_tool::ToolHandle::new(FinishTurnTool {
            definition,
            review,
        }))
        .with_turn_completion()
}

impl pl_agent_tool::Tool for FinishTurnTool {
    type Input = any_agent::context::OpaquePayload;
    type Context = any_agent::tool::opaque::CallContext;
    type Output = any_agent::tool::ToolOutput;
    type Error = any_agent::tool::opaque::ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        input: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        let report: FinishTurnInput = if self.review.is_some() {
            pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?
        } else {
            let ordinary: OrdinaryFinishTurnInput =
                pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?;
            FinishTurnInput {
                message: ordinary.message,
                review: None,
            }
        };
        validate_report(&report.message)?;
        if let Some(review) = &report.review {
            if self.review.is_none() {
                return Err(ToolError::new(InvalidReview::Unauthorized));
            }
            if review.summary.trim().is_empty() || review.summary.chars().count() > 512 {
                return Err(ToolError::new(InvalidReview::Summary));
            }
            if review.reviewed_version.trim().is_empty()
                || review.reviewed_version.chars().count() > 2048
            {
                return Err(ToolError::new(InvalidReview::Version));
            }
        }
        let saved = SavedFinishTurn {
            feedback_message: self.review.as_ref().and_then(|authority| {
                report.review.as_ref().map(|review| {
                    format!(
                        "{}\n审查轮次：{}\n结构化结论：{}\n审查版本：{}\n摘要：{}\n\n{}",
                        authority.feedback_prefix,
                        context.turn_id,
                        match review.disposition {
                            ReviewDisposition::Approved => "approved",
                            ReviewDisposition::NeedsChanges => "needsChanges",
                            ReviewDisposition::Inconclusive => "inconclusive",
                        },
                        review.reviewed_version,
                        review.summary,
                        report.message
                    )
                })
            }),
            message: report.message,
            review: report.review,
        };
        let details = serde_json::to_value(&saved).map_err(ToolError::new)?;
        Ok(
            any_agent::control::finish_turn::report_output(saved.message)?
                .with_details(serde_json::json!({"finishTurn": details})),
        )
    }
}
