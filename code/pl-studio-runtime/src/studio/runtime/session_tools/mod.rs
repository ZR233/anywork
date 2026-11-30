//! Thread-owned product tools. Queries share the desktop's directory and content owners.
mod content;

use std::collections::HashMap;

use crate::resource_store::FileResourceStore;
use crate::{
    AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID, InteractionContent, InteractionPurpose,
    InteractionRequest, InteractionResolution, InteractionStatus, ToolApprovalResolution,
    ToolApprovalResolutionPayload, UserInputAnswer, UserInputResolution,
};
use crate::{ThreadDirectoryFilter, ThreadDirectoryQuery};
use anyhow::{Context, Result, ensure};
use pl_agent_tool::{Tool, ToolDefinition, ToolHandle};
use pl_core::context::{OpaquePayload, ResourceReader, ResourceReference};
use pl_core::tool::{
    ToolOutput,
    opaque::{CallContext, Registration, ToolError},
};
use pl_model::completion::ToolCallPolicy;
use pl_tool::binding::prepare_registration;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Arc;

use super::StudioRuntime;
use crate::bots::BotRuntime;
use crate::thread_assembler::ThreadAssemblyError;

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
}

struct SessionTool {
    definition: ToolDefinition,
    bots: BotRuntime,
    source_thread_id: String,
    connector: Option<Arc<ConnectorToolSource>>,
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
    bots: BotRuntime,
    thread_id: &str,
    source: ConnectorToolSource,
) -> Result<Vec<Registration>, ThreadAssemblyError> {
    build_registrations(bots, thread_id, Some(Arc::new(source)))
}

pub(crate) fn registrations(
    bots: BotRuntime,
    thread_id: &str,
) -> Result<Vec<Registration>, ThreadAssemblyError> {
    build_registrations(bots, thread_id, None)
}

fn build_registrations(
    bots: BotRuntime,
    thread_id: &str,
    connector: Option<Arc<ConnectorToolSource>>,
) -> Result<Vec<Registration>, ThreadAssemblyError> {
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
            Operation::List => ("List anywork sessions across projects with status and pagination. Use returned session IDs, never guess IDs.", pl_agent_tool::typed::input_schema_for::<ListInput>()),
            Operation::Get => ("Read a session's current state, model and pending interactions without running it.", pl_agent_tool::typed::input_schema_for::<GetInput>()),
            Operation::Search => ("Search complete visible message text (including Chinese) across anywork sessions. Continue with the returned cursor until complete; a partial page is not an exhaustive search.", pl_agent_tool::typed::input_schema_for::<content::SearchInput>()),
            Operation::Read => ("Read current session metadata/body and immutable history originals through unified ConversationFeed and History ports. Retain readScope with continuations. BodyRef reads require range; itemId lists immutable history bodies for one event; scope plus before pages canonical history originals. readBusinessRefs reads the Plan/interactions snapshot. closeReadScope releases the readers. Unknown or retired scopes cannot resume.", content::read_schema()),
            Operation::Send => ("Send the user's requested message to an existing anywork session. This starts or steers execution like a desktop user message. Attachments must be IDs already attached to your own bot session. Acceptance is not task completion; use get_session/read_session_messages for the result.", pl_agent_tool::typed::input_schema_for::<SendInput>()),
            Operation::ReadInteraction => ("Read one pending interaction of an anywork session in full: the complete plan document of a plan confirmation, every question with its options, or the tool approval request. Read it before resolving an interaction ID reported by get_session.", pl_agent_tool::typed::input_schema_for::<InteractionInput>()),
            Operation::ApprovePlan => ("Approve the pending implementation plan of an anywork session so work proceeds, acting on the user's explicit instruction. Use the pending plan confirmation interaction ID from get_session; read_session_interaction shows the full plan first.", pl_agent_tool::typed::input_schema_for::<InteractionInput>()),
            Operation::RevisePlan => ("Request changes to the pending implementation plan of an anywork session, acting on the user's explicit instruction. Required feedback states what to change; the session returns to drafting a revised plan.", pl_agent_tool::typed::input_schema_for::<RevisePlanInput>()),
            Operation::Answer => ("Answer the pending questions of an anywork session on the user's behalf. Each answer selects option labels and/or free text as the user actually said; a free-text entry is a custom reply.", pl_agent_tool::typed::input_schema_for::<AnswerInput>()),
            Operation::DecideApproval => ("Approve or deny a pending tool approval of an anywork session as explicitly instructed by the user; read_session_interaction shows what is being approved.", pl_agent_tool::typed::input_schema_for::<ApprovalInput>()),
        };
        let definition = ToolDefinition::json(operation.name(), description, input_schema)?;
        let prepared = prepare_registration(operation.name(), &definition, ToolCallPolicy::DirectOnly)?;
        let tool = SessionTool { definition, bots: bots.clone(), source_thread_id: thread_id.into(), connector: connector.clone(), operation, reads:Default::default() };
        let registration = prepared.attach(ToolHandle::new(tool));
        Ok(if matches!(operation, Operation::Send | Operation::ApprovePlan | Operation::RevisePlan | Operation::Answer | Operation::DecideApproval) { registration.foreground() } else { registration.with_exposure(pl_core::tool::opaque::ToolExposure::NestedOnly { parallel: false }) })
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
        ensure!(
            input.format() == "application/json" && input.version() == 1,
            "unsupported session tool encoding"
        );
        ensure!(
            context.thread_id == self.source_thread_id,
            "session tool belongs to another Thread"
        );
        ensure!(
            !context.cancellation.is_cancelled(),
            "session tool cancelled"
        );
        let bot = if let Some(connector) = &self.connector {
            self.bots.connector_config(&connector.bot_id).await?
        } else {
            self.bots
                .config_for_thread(&self.source_thread_id)
                .await?
                .context("session tool is no longer bound to a bot")?
        };
        ensure!(bot.enabled, "bot is disabled");
        let runtime = self
            .bots
            .studio_host()
            .context("Studio runtime is closed")?;
        match self.operation {
            Operation::List => {
                let args: ListInput =
                    pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?;
                ensure!(
                    (1..=100).contains(&args.limit),
                    "limit must be between 1 and 100"
                );
                output(
                    &runtime
                        .agent_facility
                        .product_events
                        .query_threads(&args.query(), args.cursor.as_deref(), args.limit as usize)
                        .await?,
                )
            }
            Operation::Get => {
                let args: GetInput =
                    pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?;
                content::get(&runtime, &self.reads, &args.session_id).await
            }
            Operation::Read => {
                content::read(
                    &runtime,
                    &self.reads,
                    pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?,
                )
                .await
            }
            Operation::Search => {
                content::search(
                    &runtime,
                    &self.reads,
                    pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?,
                    &context.cancellation,
                )
                .await
            }
            Operation::Send => {
                let args: SendInput =
                    pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?;
                runtime
                    .send_from_bot(
                        &bot.id,
                        &self.source_thread_id,
                        self.connector.as_deref(),
                        &context,
                        args,
                    )
                    .await
            }
            Operation::ReadInteraction => {
                let args: InteractionInput =
                    pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?;
                output(
                    &runtime
                        .read_interaction_from_bot(&self.source_thread_id, &args)
                        .await?,
                )
            }
            Operation::ApprovePlan => {
                let args: InteractionInput =
                    pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?;
                runtime
                    .resolve_from_bot(
                        &self.source_thread_id,
                        &context,
                        args,
                        approve_plan_resolution(),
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
                runtime
                    .resolve_from_bot(
                        &self.source_thread_id,
                        &context,
                        InteractionInput {
                            session_id: args.session_id,
                            interaction_id: args.interaction_id,
                        },
                        revise_plan_resolution(args.feedback),
                    )
                    .await
            }
            Operation::Answer => {
                let args: AnswerInput =
                    pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?;
                runtime
                    .resolve_from_bot(
                        &self.source_thread_id,
                        &context,
                        InteractionInput {
                            session_id: args.session_id,
                            interaction_id: args.interaction_id,
                        },
                        answer_resolution(args.answers),
                    )
                    .await
            }
            Operation::DecideApproval => {
                let args: ApprovalInput =
                    pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?;
                runtime
                    .resolve_from_bot(
                        &self.source_thread_id,
                        &context,
                        InteractionInput {
                            session_id: args.session_id,
                            interaction_id: args.interaction_id,
                        },
                        approval_resolution(args.approve, args.reason),
                    )
                    .await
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
        if !approve {
            ensure!(
                reason
                    .as_deref()
                    .is_some_and(|value| !value.trim().is_empty()),
                "denials require a reason"
            );
        }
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

fn interaction_summary(content: &InteractionContent) -> serde_json::Value {
    match content {
        InteractionContent::UserInput(request) => serde_json::json!(
            request
                .questions()
                .iter()
                .map(|question| serde_json::json!({
                    "id": question.id,
                    "header": question.header,
                    "options": question.options.as_ref().map(|options| options
                        .iter()
                        .map(|option| &option.label)
                        .collect::<Vec<_>>())
                        .unwrap_or_default(),
                }))
                .collect::<Vec<_>>()
        ),
        InteractionContent::ToolApproval(request) => serde_json::json!({
            "tool": request.request().name,
        }),
    }
}

fn default_limit() -> u32 {
    25
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListInput {
    workspace_id: Option<String>,
    search: Option<String>,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    status: StatusFilter,
    cursor: Option<String>,
    #[serde(default = "default_limit")]
    limit: u32,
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

impl StudioRuntime {
    async fn send_from_bot(
        &self,
        bot_id: &str,
        source: &str,
        connector: Option<&ConnectorToolSource>,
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
        if matches!(
            self.bot_input_fact(&args.session_id, &input_id)?,
            crate::bots::BotInputRead::Ready { .. }
        ) {
            return output(&receipt(true));
        }
        let target = self.read_thread(&args.session_id).await?;
        ensure!(!target.archived, "target session is archived");
        // Each source vouches only for the attachment IDs in its own archive.
        let mut attachments = Vec::new();
        if let Some(connector) = connector {
            for id in &args.attachment_ids {
                let (filename, reference) = connector
                    .attachments
                    .get(id)
                    .context("attachment does not belong to this connector input")?;
                let bytes = connector
                    .resources
                    .read(reference.clone(), context.cancellation.clone())
                    .await?;
                attachments.push((id.clone(), filename.clone(), bytes.to_vec()));
            }
        } else {
            let records = self
                .store
                .load_attachments(source, &args.attachment_ids)
                .await?;
            for record in records {
                let bytes = self
                    .read_thread_attachment(source.into(), record.id.clone())
                    .await?;
                attachments.push((
                    record.id,
                    record.filename.unwrap_or_else(|| "attachment".into()),
                    bytes,
                ));
            }
        }
        let mut sources = Vec::new();
        let uploads = self
            .bots
            .inner
            .paths
            .bot_dir(bot_id)
            .join("workspace")
            .join(pl_tool::workspace::SessionFiles::new(source).root())
            .join("uploads");
        for (id, filename, bytes) in attachments {
            ensure!(
                !context.cancellation.is_cancelled(),
                "session message cancelled before admission"
            );
            let filename = std::path::Path::new(&filename)
                .file_name()
                .context("attachment has no filename")?;
            let destination = uploads
                .join(hex::encode(Sha256::digest(id.as_bytes())))
                .join(filename);
            tokio::fs::create_dir_all(destination.parent().context("attachment parent missing")?)
                .await?;
            let output = destination.clone();
            tokio::task::spawn_blocking(move || {
                pl_tool::workspace::write_file_atomically(&output, &bytes)
            })
            .await??;
            sources.push(crate::StudioAttachmentDraftSource::LocalFile {
                path: destination.to_string_lossy().into_owned(),
            });
        }
        let drafts = if sources.is_empty() {
            Vec::new()
        } else {
            self.admit_attachment_drafts(crate::AdmitAttachmentDraftsRequest {
                context: crate::StudioAttachmentAdmissionContext::ExistingThread {
                    thread_id: args.session_id.clone(),
                },
                sources,
            })
            .await?
            .drafts
        };
        let draft_ids: Vec<_> = drafts.into_iter().map(|draft| draft.draft_id).collect();
        let submitted = if context.cancellation.is_cancelled() {
            Err(anyhow::anyhow!(
                "session message cancelled before submission"
            ))
        } else {
            self.submit_prompt(super::super::StudioSubmitPromptRequest {
                thread_id: args.session_id.clone(),
                input: crate::StudioPromptInput {
                    input_id: input_id.clone(),
                    text: format!("[机器人代发 · {bot_id} · 来源会话 {source}]\n{}", args.text),
                    attachment_draft_ids: draft_ids.clone(),
                },
                options: Default::default(),
            })
            .await
        };
        for id in draft_ids {
            if let Err(error) = self.remove_attachment_draft(id).await {
                tracing::warn!(%error, "failed to release forwarded attachment draft");
            }
        }
        submitted?;
        output(&receipt(false))
    }

    /// Reads one pending interaction of another session in full, including the plan document
    /// or every question with its options. The interaction must still be pending when read.
    async fn read_interaction_from_bot(
        &self,
        source: &str,
        args: &InteractionInput,
    ) -> Result<serde_json::Value> {
        self.pending_interaction_from_bot(source, &args.session_id, &args.interaction_id)
            .await
            .map(|interaction| {
                let kind = match &interaction.content {
                    InteractionContent::UserInput(_) => "userInput",
                    InteractionContent::ToolApproval(_) => "toolApproval",
                };
                let detail = match &interaction.content {
                    InteractionContent::UserInput(content) => serde_json::json!({
                        "questions": content.questions(),
                    }),
                    InteractionContent::ToolApproval(content) => {
                        serde_json::json!({"request": content.request()})
                    }
                };
                serde_json::json!({
                    "sessionId": args.session_id,
                    "interactionId": interaction.interaction_id,
                    "revision": interaction.revision,
                    "status": InteractionStatus::Pending.as_str(),
                    "kind": kind,
                    "purpose": interaction.scope.purpose,
                    "summary": interaction_summary(&interaction.content),
                    "detail": detail,
                })
            })
    }

    /// Resolves another session's interaction through the desktop's canonical boundary.
    /// Original questions/requests remain available after the pending snapshot evicts a terminal
    /// interaction, so repeats can reach that boundary's idempotent receipt or explicit conflict.
    async fn resolve_from_bot(
        &self,
        source: &str,
        context: &CallContext,
        args: InteractionInput,
        build_resolution: impl FnOnce(&InteractionRequest) -> Result<InteractionResolution>,
    ) -> Result<ToolOutput> {
        self.ensure_interaction_target_from_bot(source, &args.session_id, &args.interaction_id)
            .await?;
        let current = self
            .current_interaction(&args.interaction_id)?
            .with_context(|| format!("interaction `{}` not found", args.interaction_id))?;
        let resolution = build_resolution(&current)?;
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
            .resolve_interaction(
                operation_id,
                host_thread_id,
                current.revision,
                args.interaction_id.clone(),
                resolution,
            )
            .await?;
        output(&ResolutionReceipt {
            session_id: args.session_id,
            interaction_id: args.interaction_id,
            status: response.interaction.status().as_str(),
        })
    }

    /// Loads a still-pending interaction of another session, enforcing the shared bot tool
    /// guards: never the source session itself, never an archived target.
    async fn pending_interaction_from_bot(
        &self,
        source: &str,
        session_id: &str,
        interaction_id: &str,
    ) -> Result<InteractionRequest> {
        self.ensure_interaction_target_from_bot(source, session_id, interaction_id)
            .await?;
        let snapshot = self.thread_snapshot(session_id).await?;
        snapshot
            .interactions
            .into_iter()
            .find(|interaction| interaction.interaction_id == interaction_id)
            .with_context(|| format!("interaction `{interaction_id}` is not pending"))
    }

    /// Validates the requested target before either pending reads or terminal resolution replays.
    async fn ensure_interaction_target_from_bot(
        &self,
        source: &str,
        session_id: &str,
        interaction_id: &str,
    ) -> Result<()> {
        ensure!(
            session_id != source,
            "cannot resolve interactions of the source session itself"
        );
        let (owner, _) = crate::thread_assembler::decode_interaction_key(interaction_id)?;
        ensure!(
            owner == session_id,
            "interaction belongs to another session"
        );
        let target = self.read_thread(session_id).await?;
        ensure!(!target.archived, "target session is archived");
        Ok(())
    }
}

fn output(value: &impl Serialize) -> Result<ToolOutput> {
    Ok(ToolOutput::json(serde_json::to_value(value)?))
}
