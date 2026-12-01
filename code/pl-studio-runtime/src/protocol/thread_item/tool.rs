use any_agent::model::ToolExecutionMetadata;
use serde::{Deserialize, Serialize};

use crate::UserQuestion;

use super::ThreadWaitPresentation;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ThreadToolItem {
    invocation: ThreadToolInvocation,
    state: ThreadToolState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    execution: Option<ToolExecutionMetadata>,
    /// Typed history of the user-input interaction this call raised, when it raised one.
    ///
    /// The projection is derived from the canonical interaction fact of the same commit, so it
    /// stays on the call's own item instead of becoming a second persisted Q&A record. An ordinary
    /// question tool and the `plan_submit` call's Plan confirmation share this one structure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user_input: Option<Box<ThreadToolUserInput>>,
    /// Typed wait/sleep presentation derived from canonical parameters, tasks and results.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wait: Option<Box<ThreadWaitPresentation>>,
}

impl ThreadToolItem {
    pub fn new(invocation: ThreadToolInvocation, state: ThreadToolState) -> Self {
        Self {
            invocation,
            state,
            execution: None,
            user_input: None,
            wait: None,
        }
    }

    /// Attaches (or clears) the Q&A history projection without touching the call's own state.
    pub fn with_user_input(mut self, user_input: Option<ThreadToolUserInput>) -> Self {
        self.user_input = user_input.map(Box::new);
        self
    }

    /// Attaches (or clears) the wait presentation without touching the call's own state.
    pub fn with_wait(mut self, wait: Option<ThreadWaitPresentation>) -> Self {
        self.wait = wait.map(Box::new);
        self
    }

    pub fn with_execution(mut self, execution: Option<ToolExecutionMetadata>) -> Self {
        self.execution = execution;
        self
    }

    /// Confirmed physical target, when the original tool reported one.
    pub fn execution(&self) -> Option<&ToolExecutionMetadata> {
        self.execution.as_ref()
    }

    pub fn invocation(&self) -> &ThreadToolInvocation {
        &self.invocation
    }

    pub fn state(&self) -> &ThreadToolState {
        &self.state
    }

    pub fn user_input(&self) -> Option<&ThreadToolUserInput> {
        self.user_input.as_deref()
    }

    pub fn wait(&self) -> Option<&ThreadWaitPresentation> {
        self.wait.as_deref()
    }

    pub fn terminal_output(&self) -> Option<&ThreadToolOutput> {
        match &self.state {
            ThreadToolState::Queued(_) | ThreadToolState::Cancelling(_) => None,
            ThreadToolState::Succeeded(state) => Some(&state.output),
            ThreadToolState::Failed(state) => state.output.as_ref(),
            ThreadToolState::Interrupted(state) => state.output.as_ref(),
            ThreadToolState::Cancelled(state) => state.output.as_ref(),
            ThreadToolState::Started(_)
            | ThreadToolState::Streaming(_)
            | ThreadToolState::AwaitingApproval(_)
            | ThreadToolState::Approved(_)
            | ThreadToolState::Running(_)
            | ThreadToolState::Denied(_) => None,
        }
    }
}

/// Public read-only history projection of one user-input interaction.
///
/// It is derived from the one canonical interaction fact that owns the questions and the accepted
/// response; it never replaces the private receipt and never carries execution authority. Questions
/// keep the producer's original order, and a resolved answer names its question by ID. A Plan
/// confirmation carries the producer's single `plan_confirmation` question, whose accepted answer
/// list keeps the producer's own decision marks and free-form revision feedback; consumers map those
/// marks to localized wording and never derive the decision from the tool outcome or the current
/// Plan.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ThreadToolUserInput {
    interaction_id: String,
    questions: Vec<UserQuestion>,
    state: ThreadToolUserInputState,
    /// 本次确认所绑定的文档身份；旧事实缺少版本时保持未知。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    plan_document: Option<ThreadPlanDocumentIdentity>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ThreadPlanDocumentIdentity {
    pub version: Option<u64>,
    pub content_hash: String,
}

impl ThreadToolUserInput {
    pub fn new(
        interaction_id: String,
        questions: Vec<UserQuestion>,
        state: ThreadToolUserInputState,
    ) -> Self {
        Self {
            interaction_id,
            questions,
            state,
            plan_document: None,
        }
    }

    pub fn with_plan_document(mut self, identity: ThreadPlanDocumentIdentity) -> Self {
        self.plan_document = Some(identity);
        self
    }

    pub fn plan_document(&self) -> Option<&ThreadPlanDocumentIdentity> {
        self.plan_document.as_ref()
    }

    pub fn interaction_id(&self) -> &str {
        &self.interaction_id
    }

    pub fn questions(&self) -> &[UserQuestion] {
        &self.questions
    }

    pub fn state(&self) -> &ThreadToolUserInputState {
        &self.state
    }

    pub fn answers(&self) -> &[ThreadToolUserInputAnswer] {
        match &self.state {
            ThreadToolUserInputState::Resolved(resolved) => resolved.answers(),
            ThreadToolUserInputState::Pending | ThreadToolUserInputState::Cancelled => &[],
        }
    }
}

/// Authoritative lifecycle of one user-input interaction.
///
/// Only `Resolved` may be presented as answered: the pending answer, the cancelled request and a
/// missing record are distinct facts, never inferred from tool success.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "data", rename_all = "camelCase")]
pub enum ThreadToolUserInputState {
    Pending,
    Resolved(ResolvedThreadToolUserInput),
    Cancelled,
}

impl ThreadToolUserInputState {
    pub fn is_resolved(&self) -> bool {
        matches!(self, Self::Resolved(_))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedThreadToolUserInput {
    /// Accepted answers in question order; a question without an accepted answer has no entry.
    answers: Vec<ThreadToolUserInputAnswer>,
}

impl ResolvedThreadToolUserInput {
    pub fn new(answers: Vec<ThreadToolUserInputAnswer>) -> Self {
        Self { answers }
    }

    pub fn answers(&self) -> &[ThreadToolUserInputAnswer] {
        &self.answers
    }
}

/// One question's accepted answer.
///
/// `answers` preserves the accepted value list, so a free-form answer keeps its own newlines. A
/// sensitive question publishes only its answered/withheld disposition: `redacted` is authoritative
/// and `answers` stays empty, while the private receipt keeps the original values.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ThreadToolUserInputAnswer {
    question_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    answers: Vec<String>,
    #[serde(default)]
    redacted: bool,
}

impl ThreadToolUserInputAnswer {
    pub fn new(question_id: String, answers: Vec<String>) -> Self {
        Self {
            question_id,
            answers,
            redacted: false,
        }
    }

    /// Withholds the accepted values from the public projection, keeping only the fact of an answer.
    pub fn redacted(question_id: String) -> Self {
        Self {
            question_id,
            answers: Vec::new(),
            redacted: true,
        }
    }

    pub fn question_id(&self) -> &str {
        &self.question_id
    }

    pub fn answers(&self) -> &[String] {
        &self.answers
    }

    pub fn is_redacted(&self) -> bool {
        self.redacted
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ThreadToolInvocation {
    tool_call_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provider_item_id: Option<String>,
    name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    arguments: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    working_directory: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    task_id: Option<String>,
    /// 调用请求冻结时的展示契约；旧记录缺失表示未知，不从当前工具目录补值。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    presentation_contract: Option<String>,
}

impl ThreadToolInvocation {
    pub fn new(tool_call_id: String, name: String, arguments: String) -> Self {
        Self {
            tool_call_id,
            call_id: None,
            provider_item_id: None,
            name,
            arguments,
            working_directory: None,
            task_id: None,
            presentation_contract: None,
        }
    }

    pub fn with_presentation_contract(mut self, contract: Option<String>) -> Self {
        self.presentation_contract = contract;
        self
    }

    pub fn presentation_contract(&self) -> Option<&str> {
        self.presentation_contract.as_deref()
    }

    pub fn with_provider_identity(
        mut self,
        call_id: Option<String>,
        provider_item_id: Option<String>,
    ) -> Self {
        self.call_id = call_id.filter(|value| !value.is_empty());
        self.provider_item_id = provider_item_id;
        self
    }

    pub fn with_working_directory(mut self, working_directory: Option<String>) -> Self {
        self.working_directory = working_directory;
        self
    }

    pub fn tool_call_id(&self) -> &str {
        &self.tool_call_id
    }

    pub fn call_id(&self) -> Option<&str> {
        self.call_id.as_deref()
    }

    pub fn provider_item_id(&self) -> Option<&str> {
        self.provider_item_id.as_deref()
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn arguments(&self) -> &str {
        &self.arguments
    }

    pub fn working_directory(&self) -> Option<&str> {
        self.working_directory.as_deref()
    }
    pub fn with_task_id(mut self, task_id: String) -> Self {
        self.task_id = Some(task_id);
        self
    }
    pub fn task_id(&self) -> Option<&str> {
        self.task_id.as_deref()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", content = "data", rename_all = "camelCase")]
pub enum ThreadToolState {
    Queued(QueuedThreadTool),
    Cancelling(CancellingThreadTool),
    Interrupted(InterruptedThreadTool),
    Started(StartedThreadTool),
    Streaming(StreamingThreadTool),
    AwaitingApproval(AwaitingApprovalThreadTool),
    Approved(ApprovedThreadTool),
    Running(RunningThreadTool),
    Succeeded(SucceededThreadTool),
    Failed(FailedThreadTool),
    Denied(DeniedThreadTool),
    Cancelled(CancelledThreadTool),
}

impl ThreadToolState {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::Succeeded(_)
                | Self::Failed(_)
                | Self::Denied(_)
                | Self::Cancelled(_)
                | Self::Interrupted(_)
        )
    }

    pub fn terminal_at(&self) -> Option<i64> {
        match self {
            Self::Interrupted(state) => Some(state.interrupted_at),
            Self::Queued(_) | Self::Cancelling(_) => None,
            Self::Succeeded(state) => Some(state.completed_at),
            Self::Failed(state) => Some(state.failed_at),
            Self::Denied(state) => Some(state.denied_at),
            Self::Cancelled(state) => Some(state.cancelled_at),
            Self::Started(_)
            | Self::Streaming(_)
            | Self::AwaitingApproval(_)
            | Self::Approved(_)
            | Self::Running(_) => None,
        }
    }

    pub fn failure(&self) -> Option<&str> {
        match self {
            Self::Interrupted(state) => Some(&state.reason),
            Self::Queued(_) | Self::Cancelling(_) => None,
            Self::Failed(state) => Some(&state.failure.message),
            Self::Started(_)
            | Self::Streaming(_)
            | Self::AwaitingApproval(_)
            | Self::Approved(_)
            | Self::Running(_)
            | Self::Succeeded(_)
            | Self::Denied(_)
            | Self::Cancelled(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct QueuedThreadTool;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CancellingThreadTool {
    streamed_output: String,
}
impl CancellingThreadTool {
    pub fn new(streamed_output: String) -> Self {
        Self { streamed_output }
    }
    pub fn streamed_output(&self) -> &str {
        &self.streamed_output
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InterruptedThreadTool {
    interrupted_at: i64,
    reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    output: Option<ThreadToolOutput>,
}
impl InterruptedThreadTool {
    pub fn new(interrupted_at: i64, reason: String, output: Option<ThreadToolOutput>) -> Self {
        Self {
            interrupted_at,
            reason,
            output,
        }
    }
    pub fn interrupted_at(&self) -> i64 {
        self.interrupted_at
    }
    pub fn reason(&self) -> &str {
        &self.reason
    }

    pub fn output(&self) -> Option<&ThreadToolOutput> {
        self.output.as_ref()
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StartedThreadTool;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StreamingThreadTool;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AwaitingApprovalThreadTool;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ApprovedThreadTool;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RunningThreadTool {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    streamed_output: String,
}

impl RunningThreadTool {
    pub fn new(streamed_output: String) -> Self {
        Self { streamed_output }
    }

    pub fn streamed_output(&self) -> &str {
        &self.streamed_output
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SucceededThreadTool {
    completed_at: i64,
    output: ThreadToolOutput,
}

impl SucceededThreadTool {
    pub fn new(completed_at: i64, output: ThreadToolOutput) -> Self {
        Self {
            completed_at,
            output,
        }
    }

    pub fn completed_at(&self) -> i64 {
        self.completed_at
    }

    pub fn output(&self) -> &ThreadToolOutput {
        &self.output
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct FailedThreadTool {
    failed_at: i64,
    failure: ThreadToolFailure,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    output: Option<ThreadToolOutput>,
}

impl FailedThreadTool {
    pub fn new(
        failed_at: i64,
        failure: ThreadToolFailure,
        output: Option<ThreadToolOutput>,
    ) -> Self {
        Self {
            failed_at,
            failure,
            output,
        }
    }

    pub fn failed_at(&self) -> i64 {
        self.failed_at
    }

    pub fn failure(&self) -> &ThreadToolFailure {
        &self.failure
    }

    pub fn output(&self) -> Option<&ThreadToolOutput> {
        self.output.as_ref()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeniedThreadTool {
    denied_at: i64,
    reason: String,
}

impl DeniedThreadTool {
    pub fn new(denied_at: i64, reason: String) -> Self {
        Self { denied_at, reason }
    }

    pub fn denied_at(&self) -> i64 {
        self.denied_at
    }

    pub fn reason(&self) -> &str {
        &self.reason
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CancelledThreadTool {
    cancelled_at: i64,
    reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    output: Option<ThreadToolOutput>,
}

impl CancelledThreadTool {
    pub fn new(cancelled_at: i64, reason: String, output: Option<ThreadToolOutput>) -> Self {
        Self {
            cancelled_at,
            reason,
            output,
        }
    }

    pub fn cancelled_at(&self) -> i64 {
        self.cancelled_at
    }

    pub fn reason(&self) -> &str {
        &self.reason
    }

    pub fn output(&self) -> Option<&ThreadToolOutput> {
        self.output.as_ref()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ThreadToolOutput {
    result: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<crate::ThreadAttachment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    output_artifacts: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    forwarded_call_ids: Vec<String>,
}

impl ThreadToolOutput {
    pub fn new(
        result: String,
        attachments: Vec<crate::ThreadAttachment>,
        output_artifacts: Vec<serde_json::Value>,
        exit_code: Option<i32>,
    ) -> Self {
        Self {
            result,
            attachments,
            output_artifacts,
            exit_code,
            forwarded_call_ids: Vec::new(),
        }
    }

    pub fn result(&self) -> &str {
        &self.result
    }

    pub fn attachments(&self) -> &[crate::ThreadAttachment] {
        &self.attachments
    }

    pub fn output_artifacts(&self) -> &[serde_json::Value] {
        &self.output_artifacts
    }

    pub fn exit_code(&self) -> Option<i32> {
        self.exit_code
    }

    /// Owner-assigned calls whose results cover this tool's successful output.
    pub fn forwarded_call_ids(&self) -> &[String] {
        &self.forwarded_call_ids
    }

    pub(crate) fn with_forwarded_call_ids(mut self, call_ids: Vec<String>) -> Self {
        self.forwarded_call_ids = call_ids;
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ThreadToolFailure {
    kind: ThreadToolFailureKind,
    message: String,
}

impl ThreadToolFailure {
    pub fn new(kind: ThreadToolFailureKind, message: String) -> Self {
        Self { kind, message }
    }

    pub fn kind(&self) -> ThreadToolFailureKind {
        self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ThreadToolFailureKind {
    Execution,
    TimedOut,
    BudgetLimited,
}
