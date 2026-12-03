//! User-input tool schema and model-facing result projection.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UserQuestionOption {
    pub label: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UserQuestion {
    pub id: String,
    pub header: String,
    pub question: String,
    #[serde(default)]
    pub is_secret: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<UserQuestionOption>>,
}

#[derive(Debug, Default)]
pub struct AskUserTool;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AskUserInput {
    /// Structured questions shown to the user.
    #[schemars(length(min = 1))]
    questions: Vec<UserQuestionInput>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UserQuestionInput {
    /// Stable snake_case id used as the answer map key.
    id: String,
    /// Short label for the question.
    header: String,
    /// Question shown to the user.
    question: String,
    /// Whether the answer is sensitive and should be hidden in UI logs.
    #[serde(default)]
    is_secret: bool,
    /// Optional predefined choices. The user may select multiple choices and add a written answer.
    options: Option<Vec<UserQuestionOptionInput>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UserQuestionOptionInput {
    /// Choice label shown to the user.
    label: String,
    /// Short explanation of the choice.
    description: String,
}

impl From<UserQuestionInput> for UserQuestion {
    fn from(question: UserQuestionInput) -> Self {
        Self {
            id: question.id,
            header: question.header,
            question: question.question,
            is_secret: question.is_secret,
            options: question.options.map(|options| {
                options
                    .into_iter()
                    .map(|option| UserQuestionOption {
                        label: option.label,
                        description: option.description,
                    })
                    .collect()
            }),
        }
    }
}

impl AskUserInput {
    pub fn into_questions(self) -> Result<Vec<UserQuestion>, crate::tool::opaque::ToolError> {
        let mut ids = std::collections::BTreeSet::new();
        if self.questions.is_empty()
            || self.questions.iter().any(|question| {
                question.id.trim().is_empty()
                    || question.question.trim().is_empty()
                    || !ids.insert(&question.id)
            })
        {
            return Err(crate::tool::opaque::ToolError::new(std::io::Error::other(
                "questions require unique nonempty IDs and question text",
            )));
        }
        Ok(self.questions.into_iter().map(UserQuestion::from).collect())
    }
}

/// Produces the common interaction request after host-specific question validation.
pub fn questions_output(
    questions: Vec<UserQuestion>,
) -> Result<crate::tool::ToolOutput, crate::tool::opaque::ToolError> {
    use crate::{
        context::OpaquePayload,
        tool::{ToolOutput, opaque::ToolError},
    };
    let encoded = serde_json::to_string(&questions).map_err(ToolError::new)?;
    let payload = OpaquePayload::new("pl.tool.user-input", 1, encoded).map_err(ToolError::new)?;
    Ok(ToolOutput::new(pl_agent_tool::ToolResult::new(
        pl_agent_tool::ToolData::Absent,
        vec![crate::context::ContextContent::Text {
            text: "Waiting for the user's response.".into(),
        }],
    ))
    .with_interaction(payload))
}

impl pl_agent_tool::typed::TypedTool for AskUserTool {
    const NAME: &'static str = ASK_USER_TOOL_NAME;
    const DESCRIPTION: &'static str = ASK_USER_TOOL_DESCRIPTION;
    type Args = AskUserInput;
    type Context = crate::tool::opaque::CallContext;
    type Output = crate::tool::ToolOutput;
    type Error = crate::tool::opaque::ToolError;

    async fn execute(
        &self,
        input: Self::Args,
        _: crate::tool::opaque::CallContext,
    ) -> Result<crate::tool::ToolOutput, crate::tool::opaque::ToolError> {
        questions_output(input.into_questions()?)
    }
}

pub fn ask_user_tool_definition() -> pl_agent_tool::ToolDefinition {
    pl_agent_tool::ToolDefinition::json(
        ASK_USER_TOOL_NAME,
        ASK_USER_TOOL_DESCRIPTION,
        pl_agent_tool::typed::input_schema_for::<AskUserInput>(),
    )
    .expect("static tool definition")
}

const ASK_USER_TOOL_NAME: &str = "request_user_input";
const ASK_USER_TOOL_DESCRIPTION: &str = "Ask structured questions and suspend until the user answers or cancels. Each question accepts a written answer and can offer predefined choices. Call it in a standalone run_code invocation. The program timeout and periodic wakeups pause until the interaction settles.";

/// Opts in to user interactions; authority comes from the registration.
pub fn register() -> Result<crate::tool::opaque::Registration, crate::binding::BindingError> {
    Ok(super::register_native(AskUserTool)?.with_interactions())
}
