//! Thread-owned product tools. Queries share the desktop's directory and content owners.
mod acp;
mod content;
#[cfg(all(test, target_os = "linux"))]
mod tests;

use std::collections::HashMap;

use crate::{
    AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID, InteractionContent, InteractionPurpose,
    InteractionRequest, InteractionResolution, InteractionStatus, ToolApprovalResolution,
    ToolApprovalResolutionPayload, UserInputAnswer, UserInputResolution,
};
use crate::{ThreadDirectoryFilter, ThreadDirectoryQuery};
use any_agent::context::{OpaquePayload, ResourceReference};
use any_agent::tool::{
    ToolOutput,
    opaque::{CallContext, Registration, ToolError},
};
use anyhow::{Context, Result, ensure};
use pl_agent_tool::{Tool, ToolDefinition, ToolHandle};
use pl_model::completion::ToolCallPolicy;
use pl_studio_storage::resource_store::FileResourceStore;
use pl_tool::binding::prepare_registration;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use super::SessionCommandOwner;
use super::SessionReadOwner;
use crate::session::ThreadAssemblyError;
use pl_studio_connectors::manager::ConnectorManager;

#[derive(Clone, Copy)]
enum Operation {
    List,
    Get,
    Search,
    Read,
    Send,
    ReadInteraction,
    ApprovePlan,
    RevisePlan,
    Answer,
    DecideApproval,
}

impl Operation {
    fn name(self) -> &'static str {
        match self {
            Self::List => "list_sessions",
            Self::Get => "get_session",
            Self::Search => "search_session_messages",
            Self::Read => "read_session_messages",
            Self::Send => "send_session_message",
            Self::ReadInteraction => "read_session_interaction",
            Self::ApprovePlan => "approve_session_plan",
            Self::RevisePlan => "revise_session_plan",
            Self::Answer => "answer_session_questions",
            Self::DecideApproval => "decide_session_tool_approval",
        }
    }

    /// Reads resolve the narrow session read owner and never the command host.
    fn reads(self) -> bool {
        matches!(self, Self::List | Self::Get | Self::Search | Self::Read)
    }
}

struct SessionTool {
    definition: ToolDefinition,
    bots: ConnectorManager,
    host: std::sync::Weak<super::ConnectorTurnResources>,
    source_thread_id: String,
    connector: Arc<ConnectorToolSource>,
    operation: Operation,
    reads: content::ReadOwners,
}

impl std::fmt::Debug for SessionTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionTool")
            .field("operation", &self.operation.name())
            .finish_non_exhaustive()
    }
}

pub(crate) struct ConnectorToolSource {
    pub(crate) bot_id: String,
    pub(crate) resources: FileResourceStore,
    pub(crate) attachments: HashMap<String, (String, ResourceReference)>,
}

pub(crate) fn connector_registrations(
    bots: ConnectorManager,
    host: std::sync::Weak<super::ConnectorTurnResources>,
    thread_id: &str,
    source: ConnectorToolSource,
) -> Result<Vec<Registration>, ThreadAssemblyError> {
    let connector = Arc::new(source);
    [
        Operation::List,
        Operation::Get,
        Operation::Search,
        Operation::Read,
        Operation::Send,
        Operation::ReadInteraction,
        Operation::ApprovePlan,
        Operation::RevisePlan,
        Operation::Answer,
        Operation::DecideApproval,
    ]
    .into_iter().map(|operation| {
        let (description, input_schema) = match operation {
            Operation::List => (const { pl_agent_tool::checked_tool_description("List anywork sessions across projects with status and pagination.") }, pl_agent_tool::typed::input_schema_for::<ListInput>()),
            Operation::Get => (const { pl_agent_tool::checked_tool_description("Read a session's current state, model and pending interactions without running it.") }, pl_agent_tool::typed::input_schema_for::<GetInput>()),
            Operation::Search => (const { pl_agent_tool::checked_tool_description("Search visible message text across anywork sessions.\n\nFollow the cursor until complete, then check coverageComplete before reporting an exhaustive search.") }, pl_agent_tool::typed::input_schema_for::<content::SearchInput>()),
            Operation::Read => (const { pl_agent_tool::checked_tool_description("Read a session's current and historical messages.\n\nRetain readScope with continuations. For Native history, resourceId plus range reads an authorized resource window and itemId returns one event. ACP transcript entries use itemId with an optional range while the provider session is resident. scope plus before pages history originals. readBusinessRefs reads the Plan/interactions snapshot. closeReadScope releases the readers. Unknown or retired scopes cannot resume.") }, content::read_schema()),
            Operation::Send => (const { pl_agent_tool::checked_tool_description("Send the user's requested message to start or steer an anywork session.\n\nAcceptance and task completion are separate. Read the session or its messages for the result.") }, pl_agent_tool::typed::input_schema_for::<SendInput>()),
            Operation::ReadInteraction => (const { pl_agent_tool::checked_tool_description("Read the full pending plan, questions or tool approval request for an anywork session.") }, pl_agent_tool::typed::input_schema_for::<InteractionInput>()),
            Operation::ApprovePlan => (const { pl_agent_tool::checked_tool_description("Approve an anywork session's pending implementation plan on the user's instruction.\n\nRead the pending plan before approving it so work can proceed.") }, pl_agent_tool::typed::input_schema_for::<InteractionInput>()),
            Operation::RevisePlan => (const { pl_agent_tool::checked_tool_description("Request changes to an anywork session's pending implementation plan on the user's instruction.\n\nThe session returns to drafting a revised plan.") }, pl_agent_tool::typed::input_schema_for::<RevisePlanInput>()),
            Operation::Answer => (const { pl_agent_tool::checked_tool_description("Answer an anywork session's pending questions on the user's behalf.") }, pl_agent_tool::typed::input_schema_for::<AnswerInput>()),
            Operation::DecideApproval => (const { pl_agent_tool::checked_tool_description("Approve or deny an anywork session's pending tool request on the user's instruction.\n\nRead the pending request before deciding.") }, pl_agent_tool::typed::input_schema_for::<ApprovalInput>()),
        };
        let definition = ToolDefinition::json(operation.name(), description, input_schema)?;
        let prepared = prepare_registration(operation.name(), &definition, ToolCallPolicy::DirectOnly)?;
        let tool = SessionTool { definition, bots: bots.clone(), host: host.clone(), source_thread_id: thread_id.into(), connector: connector.clone(), operation, reads:Default::default() };
        Ok(prepared.attach(ToolHandle::new(tool)))
    }).collect()
}

impl Tool for SessionTool {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        input: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        self.run(input, context)
            .await
            .map_err(|error| match error.downcast::<ToolError>() {
                Ok(error) => error,
                Err(error) => ToolError::new(std::io::Error::other(error)),
            })
    }
    async fn close(&self) -> Result<(), ToolError> {
        self.reads
            .close_all()
            .await
            .map_err(|error| ToolError::new(std::io::Error::other(error)))
    }
}

impl SessionTool {
    async fn run(&self, input: OpaquePayload, context: CallContext) -> Result<ToolOutput> {
        any_agent::binding::json_input_text(&input).map_err(ToolError::new)?;
        ensure!(
            context.thread_id == self.source_thread_id,
            "session tool belongs to another Thread"
        );
        ensure!(
            !context.cancellation.is_cancelled(),
            "session tool cancelled"
        );
        let bot = self.bots.connector_config(&self.connector.bot_id).await?;
        ensure!(bot.enabled, "bot is disabled");
        self.run_admitted(&bot.id, input, context).await
    }

    /// Reads take only the narrow session read owner and interaction decisions take only the
    /// same command owner as Native submissions.
    async fn run_admitted(
        &self,
        bot_id: &str,
        input: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput> {
        let host = self
            .host
            .upgrade()
            .context("Studio session host is closed")?;
        host.ensure_open()?;
        if self.operation.reads() {
            let product = host
                .session_reads
                .upgrade()
                .context("Studio session reads are closed")?;
            return self.read(&product, input, &context).await;
        }
        let owner = host
            .session_commands
            .upgrade()
            .context("Studio session interactions are closed")?;
        if matches!(self.operation, Operation::Send) {
            return self.command(&owner, bot_id, input, &context).await;
        }
        self.interaction(&owner, input, &context).await
    }

    async fn read(
        &self,
        product: &SessionReadOwner,
        input: OpaquePayload,
        context: &CallContext,
    ) -> Result<ToolOutput> {
        match self.operation {
            Operation::List => {
                let args: ListInput =
                    pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?;
                ensure!(
                    (1..=100).contains(&args.limit),
                    "limit must be between 1 and 100"
                );
                let page = product
                    .query_threads(&args.query(), args.cursor.as_deref(), args.limit as usize)
                    .await?;
                output(&DirectoryToolPage {
                    state: page.state.map(|page| DirectoryToolPageData {
                        rows: page
                            .rows
                            .into_iter()
                            .map(|row| DirectoryToolRow {
                                status: row.projected_status(),
                                row,
                            })
                            .collect(),
                        next_cursor: page.next_cursor,
                    }),
                })
            }
            Operation::Get => {
                let args: GetInput =
                    pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?;
                content::get(product, &self.reads, &args.session_id).await
            }
            Operation::Read => {
                content::read(
                    product,
                    &self.reads,
                    pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?,
                )
                .await
            }
            Operation::Search => {
                content::search(
                    product,
                    pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?,
                    &context.cancellation,
                )
                .await
            }
            // `run_admitted` routes every other operation to the command host.
            _ => unreachable!("read dispatcher received a command operation"),
        }
    }

    async fn command(
        &self,
        owner: &SessionCommandOwner,
        bot_id: &str,
        input: OpaquePayload,
        context: &CallContext,
    ) -> Result<ToolOutput> {
        let args: SendInput =
            pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?;
        owner
            .send_from_bot(
                bot_id,
                &self.source_thread_id,
                &self.connector,
                context,
                args,
            )
            .await
    }

    /// Interaction decisions resolve the narrow interaction owner; no runtime command surface is
    /// reachable from here.
    async fn interaction(
        &self,
        owner: &SessionCommandOwner,
        input: OpaquePayload,
        context: &CallContext,
    ) -> Result<ToolOutput> {
        match self.operation {
            Operation::ReadInteraction => {
                let args: InteractionInput =
                    pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?;
                output(
                    &owner
                        .read_interaction_from_bot(&self.source_thread_id, &args)
                        .await?,
                )
            }
            Operation::ApprovePlan => {
                let args: InteractionInput =
                    pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?;
                owner
                    .resolve_from_bot(
                        &self.source_thread_id,
                        context,
                        args,
                        InteractionDecision::ApprovePlan,
                    )
                    .await
            }
            Operation::RevisePlan => {
                let args: RevisePlanInput =
                    pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?;
                ensure!(
                    !args.feedback.trim().is_empty(),
                    "revision feedback is required"
                );
                ensure!(
                    args.feedback.len() <= pl_tool_plan::MAX_FEEDBACK_BYTES,
                    "revision feedback is too long"
                );
                owner
                    .resolve_from_bot(
                        &self.source_thread_id,
                        context,
                        InteractionInput {
                            session_id: args.session_id,
                            interaction_id: args.interaction_id,
                        },
                        InteractionDecision::RevisePlan(args.feedback),
                    )
                    .await
            }
            Operation::Answer => {
                let args: AnswerInput =
                    pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?;
                owner
                    .resolve_from_bot(
                        &self.source_thread_id,
                        context,
                        InteractionInput {
                            session_id: args.session_id,
                            interaction_id: args.interaction_id,
                        },
                        InteractionDecision::Answer(args.answers),
                    )
                    .await
            }
            Operation::DecideApproval => {
                let args: ApprovalInput =
                    pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?;
                owner
                    .resolve_from_bot(
                        &self.source_thread_id,
                        context,
                        InteractionInput {
                            session_id: args.session_id,
                            interaction_id: args.interaction_id,
                        },
                        InteractionDecision::ToolApproval {
                            approve: args.approve,
                            reason: args.reason,
                        },
                    )
                    .await
            }
            // `run_admitted` routes every other operation to the read or send dispatcher.
            _ => unreachable!("interaction dispatcher received a read or send operation"),
        }
    }
}

enum InteractionDecision {
    ApprovePlan,
    RevisePlan(String),
    Answer(HashMap<String, Vec<String>>),
    ToolApproval {
        approve: bool,
        reason: Option<String>,
    },
}

impl InteractionDecision {
    fn native(self, interaction: &InteractionRequest) -> Result<InteractionResolution> {
        match self {
            Self::ApprovePlan => approve_plan_resolution()(interaction),
            Self::RevisePlan(feedback) => revise_plan_resolution(feedback)(interaction),
            Self::Answer(answers) => answer_resolution(answers)(interaction),
            Self::ToolApproval { approve, reason } => {
                approval_resolution(approve, reason)(interaction)
            }
        }
    }
}

/// Plan 决议答案与 [13](design/13-plan.md) 的解释入口对齐：`Approve` 实施计划，
/// `Revise` 加反馈要求修订；不在此另立语义。
fn ensure_plan_confirmation(interaction: &InteractionRequest) -> Result<()> {
    ensure!(
        matches!(
            interaction.scope.purpose,
            InteractionPurpose::AgentSessionPlanConfirmation(_)
        ),
        "interaction is not a plan confirmation"
    );
    let InteractionContent::UserInput(content) = &interaction.content else {
        anyhow::bail!("plan confirmation must be a user input interaction");
    };
    ensure!(
        content
            .questions()
            .iter()
            .any(|question| question.id == AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID),
        "plan confirmation question is missing"
    );
    Ok(())
}

fn user_input_resolution(question_id: &str, answers: Vec<String>) -> InteractionResolution {
    InteractionResolution::UserInput(UserInputResolution {
        answers: HashMap::from([(question_id.to_string(), UserInputAnswer { answers })]),
    })
}

fn approve_plan_resolution() -> impl FnOnce(&InteractionRequest) -> Result<InteractionResolution> {
    move |interaction| {
        ensure_plan_confirmation(interaction)?;
        Ok(user_input_resolution(
            AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID,
            vec!["Approve".to_string()],
        ))
    }
}

fn revise_plan_resolution(
    feedback: String,
) -> impl FnOnce(&InteractionRequest) -> Result<InteractionResolution> {
    move |interaction| {
        ensure_plan_confirmation(interaction)?;
        Ok(user_input_resolution(
            AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID,
            vec!["Revise".to_string(), feedback],
        ))
    }
}

fn answer_resolution(
    answers: HashMap<String, Vec<String>>,
) -> impl FnOnce(&InteractionRequest) -> Result<InteractionResolution> {
    move |interaction| {
        ensure!(
            matches!(interaction.scope.purpose, InteractionPurpose::General),
            "plan confirmations use approve_session_plan or revise_session_plan"
        );
        let InteractionContent::UserInput(content) = &interaction.content else {
            anyhow::bail!("user questions must be a user input interaction");
        };
        ensure!(!answers.is_empty(), "answers are empty");
        for (question_id, selected) in &answers {
            ensure!(
                content
                    .questions()
                    .iter()
                    .any(|question| &question.id == question_id),
                "unknown question `{question_id}`"
            );
            ensure!(
                !selected.is_empty(),
                "question `{question_id}` has no answer"
            );
        }
        Ok(InteractionResolution::UserInput(UserInputResolution {
            answers: answers
                .into_iter()
                .map(|(question_id, selected)| (question_id, UserInputAnswer { answers: selected }))
                .collect(),
        }))
    }
}

fn approval_resolution(
    approve: bool,
    reason: Option<String>,
) -> impl FnOnce(&InteractionRequest) -> Result<InteractionResolution> {
    move |interaction| {
        let InteractionContent::ToolApproval(_) = &interaction.content else {
            anyhow::bail!("interaction is not a tool approval");
        };
        validate_approval_reason(approve, reason.as_deref())?;
        Ok(InteractionResolution::ToolApproval(
            ToolApprovalResolutionPayload {
                decision: if approve {
                    ToolApprovalResolution::Approved
                } else {
                    ToolApprovalResolution::Denied
                },
                reason,
            },
        ))
    }
}

fn validate_approval_reason(approve: bool, reason: Option<&str>) -> Result<()> {
    ensure!(
        approve || reason.is_some_and(|value| !value.trim().is_empty()),
        "denials require a reason"
    );
    Ok(())
}

fn interaction_summary(content: &InteractionContent) -> serde_json::Value {
    match content {
        InteractionContent::UserInput(request) => question_summary(request.questions()),
        InteractionContent::ToolApproval(request) => serde_json::json!({
            "tool": request.request().name,
        }),
    }
}

fn question_summary(questions: &[crate::UserQuestion]) -> serde_json::Value {
    serde_json::json!(
        questions
            .iter()
            .map(|question| serde_json::json!({
                "id": question.id,
                "header": question.header,
                "options": question.options.iter().flatten()
                    .map(|option| &option.label).collect::<Vec<_>>(),
            }))
            .collect::<Vec<_>>()
    )
}

fn pending_summary(interaction: &InteractionRequest) -> serde_json::Value {
    let kind = match &interaction.content {
        InteractionContent::UserInput(_) => "userInput",
        InteractionContent::ToolApproval(_) => "toolApproval",
    };
    serde_json::json!({
        "interactionId": interaction.interaction_id,
        "revision": interaction.revision,
        "status": InteractionStatus::Pending.as_str(),
        "kind": kind,
        "purpose": interaction.scope.purpose,
        "summary": interaction_summary(&interaction.content),
    })
}

fn default_limit() -> u32 {
    25
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListInput {
    #[serde(
        default,
        deserialize_with = "pl_agent_tool::typed::deserialize_present"
    )]
    #[schemars(with = "String")]
    workspace_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "pl_agent_tool::typed::deserialize_present"
    )]
    #[schemars(with = "String")]
    search: Option<String>,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    status: StatusFilter,
    #[serde(
        default,
        deserialize_with = "pl_agent_tool::typed::deserialize_present"
    )]
    #[schemars(with = "String")]
    cursor: Option<String>,
    #[serde(default = "default_limit")]
    limit: u32,
}

#[derive(Serialize)]
struct DirectoryToolPage {
    state: crate::ObservedResource<DirectoryToolPageData>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DirectoryToolPageData {
    rows: Vec<DirectoryToolRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<String>,
}

#[derive(Serialize)]
struct DirectoryToolRow {
    #[serde(flatten)]
    row: crate::SessionDirectoryRow,
    status: Option<crate::ThreadStatus>,
}

#[derive(Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
enum StatusFilter {
    #[default]
    All,
    Running,
    Attention,
}

impl ListInput {
    fn query(&self) -> ThreadDirectoryQuery {
        ThreadDirectoryQuery {
            workspace_id: self.workspace_id.clone(),
            search: self.search.clone(),
            archived: self.archived,
            filter: match self.status {
                StatusFilter::All => ThreadDirectoryFilter::All,
                StatusFilter::Running => ThreadDirectoryFilter::Running,
                StatusFilter::Attention => ThreadDirectoryFilter::Attention,
            },
            ..Default::default()
        }
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GetInput {
    session_id: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SendInput {
    session_id: String,
    text: String,
    /// Resources already attached to the calling bot's session.
    #[serde(default)]
    attachment_ids: Vec<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct InteractionInput {
    session_id: String,
    interaction_id: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RevisePlanInput {
    session_id: String,
    interaction_id: String,
    /// What the user wants changed in the proposed plan.
    feedback: String,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AnswerInput {
    session_id: String,
    interaction_id: String,
    /// Maps each pending question ID to the selected option labels and/or free text.
    answers: HashMap<String, Vec<String>>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApprovalInput {
    session_id: String,
    interaction_id: String,
    approve: bool,
    reason: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SendReceipt {
    session_id: String,
    input_id: String,
    accepted: bool,
    duplicate: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ResolutionReceipt {
    session_id: String,
    interaction_id: String,
    status: &'static str,
}

impl SessionCommandOwner {
    async fn send_from_bot(
        &self,
        bot_id: &str,
        source: &str,
        connector: &ConnectorToolSource,
        context: &CallContext,
        args: SendInput,
    ) -> Result<ToolOutput> {
        ensure!(
            args.session_id != source,
            "cannot send to the source session itself"
        );
        ensure!(args.attachment_ids.len() <= 16, "too many attachments");
        ensure!(
            !args.text.trim().is_empty() || !args.attachment_ids.is_empty(),
            "message is empty"
        );
        let identity =
            serde_json::to_vec(&(source, &context.turn_id, &context.call_id, &args.session_id))?;
        let input_id = format!("bot-forward:{}", crate::canonical_content_hash(&identity));
        let receipt = |duplicate| SendReceipt {
            session_id: args.session_id.clone(),
            input_id: input_id.clone(),
            accepted: true,
            duplicate,
        };
        if let Some(handle) = self
            .reads
            .session_of(&args.session_id)
            .and_then(|session| session.thread(&args.session_id))
        {
            let state = handle.snapshot();
            if state
                .inputs
                .iter()
                .any(|record| record.input.id == input_id)
                || state
                    .terminal_inputs
                    .iter()
                    .any(|receipt| receipt.id == input_id)
            {
                return output(&receipt(true));
            }
        }
        let directory = acp::directory_row(&self.reads, &args.session_id)?;
        let external = directory.as_ref().filter(|row| acp::is_acp(row));
        let archived = match &directory {
            Some(row) => row.archived,
            None => {
                self.reads
                    .read_protocol_thread(&args.session_id)
                    .await?
                    .archived
            }
        };
        ensure!(!archived, "target session is archived");
        // New arrivals carry their platform filename. Older selections resolve through the
        // same frozen-context capability and committed archive facts as show_files.
        let mut attachments = Vec::new();
        // One shared path text for the whole batch; the consumer rebuilds its own handle.
        let store_root = Arc::new(connector.resources.root().to_path_buf());
        for id in &args.attachment_ids {
            let (filename, reference) = if let Some(current) = connector.attachments.get(id) {
                current.clone()
            } else {
                let pl_tool::file_display::FileDisplayResult::Ready {
                    filename, resource, ..
                } = pl_tool::file_display::archived_file(context, id).await?
                else {
                    anyhow::bail!("attachment is not a retained file of this connector session");
                };
                (filename, resource)
            };
            attachments.push(crate::ComposerAttachmentSource::Retained {
                store_root: store_root.clone(),
                reference,
                filename,
            });
        }
        let text = format!("[机器人代发 · {bot_id} · 来源会话 {source}]\n{}", args.text);
        ensure!(
            !context.cancellation.is_cancelled(),
            "session message cancelled before submission"
        );
        if let Some(row) = external {
            let duplicate = acp::send(
                self,
                row,
                &context.cancellation,
                &input_id,
                text,
                attachments,
            )
            .await?;
            return output(&receipt(duplicate));
        }
        self.domain
            .submit_owned_prompt(
                super::super::StudioSubmitPromptRequest {
                    thread_id: args.session_id.clone(),
                    input: crate::StudioPromptInput {
                        session_references: Vec::new(),
                        input_id: input_id.clone(),
                        text,
                        attachments,
                    },
                    options: Default::default(),
                },
                Some(&context.cancellation),
                None,
            )
            .await?;
        output(&receipt(false))
    }
}

impl SessionCommandOwner {
    /// Reads one pending interaction of another session in full, including the plan document
    /// or every question with its options. The interaction must still be pending when read.
    async fn read_interaction_from_bot(
        &self,
        source: &str,
        args: &InteractionInput,
    ) -> Result<serde_json::Value> {
        if let Some(row) = self.interaction_target(source, args).await? {
            return acp::read_interaction(&self.reads, &row, args).await;
        }
        let interaction = self.pending_native_interaction(args).await?;
        let detail = match &interaction.content {
            InteractionContent::UserInput(content) => {
                serde_json::json!({"questions": content.questions()})
            }
            InteractionContent::ToolApproval(content) => {
                serde_json::json!({"request": content.request()})
            }
        };
        let mut summary = pending_summary(&interaction);
        summary["sessionId"] = serde_json::json!(args.session_id);
        summary["detail"] = detail;
        Ok(summary)
    }

    async fn pending_native_interaction(
        &self,
        args: &InteractionInput,
    ) -> Result<InteractionRequest> {
        self.reads
            .thread_snapshot(&args.session_id)
            .await?
            .interactions
            .into_iter()
            .find(|interaction| interaction.interaction_id == args.interaction_id)
            .with_context(|| format!("interaction `{}` is not pending", args.interaction_id))
    }

    async fn resolve_from_bot(
        &self,
        source: &str,
        context: &CallContext,
        args: InteractionInput,
        decision: InteractionDecision,
    ) -> Result<ToolOutput> {
        if let Some(row) = self.interaction_target(source, &args).await? {
            let status = acp::resolve(
                &self.reads,
                self,
                &row,
                &args,
                decision,
                &context.cancellation,
            )
            .await?;
            return output(&ResolutionReceipt {
                session_id: args.session_id,
                interaction_id: args.interaction_id,
                status: status.as_str(),
            });
        }
        let current = self.pending_native_interaction(&args).await?;
        let resolution = decision.native(&current)?;
        ensure!(
            !context.cancellation.is_cancelled(),
            "session tool cancelled before resolution"
        );
        let identity = serde_json::to_vec(&(
            source,
            &context.turn_id,
            &context.call_id,
            &args.interaction_id,
        ))?;
        let operation_id = format!("bot-resolve:{}", crate::canonical_content_hash(&identity));
        // 决议经该交互所属成员的主会话宿主提交；原交互身份与版本不变。
        let host_thread_id = self
            .interaction_host_thread(&current.scope.thread_id)
            .await?;
        let response = self
            .domain
            .resolve_native_interaction(
                self,
                args.interaction_id.clone(),
                pl_studio_protocol::ResolveInteractionRequest {
                    operation_id,
                    host_thread_id,
                    expected_revision: current.revision,
                    resolution,
                },
                Some(&context.cancellation),
            )
            .await?;
        output(&ResolutionReceipt {
            session_id: args.session_id,
            interaction_id: args.interaction_id,
            status: response.interaction.status().as_str(),
        })
    }

    /// Applies the common target guards before either reads or terminal resolution replays.
    /// An ACP row selects its owner without attempting to open Native state.
    async fn interaction_target(
        &self,
        source: &str,
        args: &InteractionInput,
    ) -> Result<Option<crate::SessionDirectoryRow>> {
        let session_id = &args.session_id;
        ensure!(
            session_id != source,
            "cannot resolve interactions of the source session itself"
        );
        if let Some(row) = acp::directory_row(&self.reads, session_id)? {
            ensure!(!row.archived, "target session is archived");
            if acp::is_acp(&row) {
                acp::check_read(&self.reads, &row)?;
                return Ok(Some(row));
            }
        } else {
            ensure!(
                !self.reads.read_protocol_thread(session_id).await?.archived,
                "target session is archived"
            );
        }
        let (owner, _) = crate::session::decode_interaction_key(&args.interaction_id)?;
        ensure!(
            owner == session_id,
            "interaction belongs to another session"
        );
        Ok(None)
    }
}

fn output(value: &impl Serialize) -> Result<ToolOutput> {
    Ok(ToolOutput::json(serde_json::to_value(value)?))
}
