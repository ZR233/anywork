//! Product plan-question reservation over the common SDK interaction primitive.
pub use any_agent::control::request_user_input::{UserQuestion, UserQuestionOption};
use any_agent::tool::{
    ToolOutput,
    opaque::{CallContext, ToolError},
};
use pl_agent_tool::typed::TypedTool;
use schemars::JsonSchema;
use serde::Deserialize;

pub const MCP_DECISION_FORMAT: &str = "pl.tool.mcp-decision";
pub const MCP_DECISION_ID: &str = "mcp_decision";

pub const AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID: &str = "plan_confirmation";

#[derive(Debug, Default)]
pub struct AskUserTool;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct AskUserInput(any_agent::control::request_user_input::AskUserInput);

impl AskUserInput {
    pub fn into_questions(self) -> Result<Vec<UserQuestion>, ToolError> {
        let questions = self.0.into_questions()?;
        if questions
            .iter()
            .any(|question| question.id == AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID)
        {
            return Err(ToolError::new(crate::tool_error(
                "request_user_input",
                "question ID `plan_confirmation` is reserved for plan_transition",
            )));
        }
        if questions.iter().any(|q| q.id == MCP_DECISION_ID) {
            return Err(ToolError::new(crate::tool_error(
                "request_user_input",
                "reserved MCP decision ID",
            )));
        }
        Ok(questions)
    }
}

impl TypedTool for AskUserTool {
    const NAME: &'static str =
        <any_agent::control::request_user_input::AskUserTool as TypedTool>::NAME;
    const DESCRIPTION: &'static str =
        <any_agent::control::request_user_input::AskUserTool as TypedTool>::DESCRIPTION;
    type Args = AskUserInput;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    async fn execute(&self, input: AskUserInput, _: CallContext) -> Result<ToolOutput, ToolError> {
        any_agent::control::request_user_input::questions_output(input.into_questions()?)
    }
}

pub fn ask_user_tool_definition() -> pl_agent_tool::ToolDefinition {
    pl_agent_tool::ToolDefinition::json(
        AskUserTool::NAME,
        AskUserTool::DESCRIPTION,
        pl_agent_tool::typed::input_schema_for::<AskUserInput>(),
    )
    .expect("static user-input declaration")
}
