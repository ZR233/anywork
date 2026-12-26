//! Public request, outcome, snapshot, statistics and error types for ACP sessions.

use std::fmt;
use std::sync::Arc;
use std::time::SystemTime;

use sha2::{Digest, Sha256};
use tokio::sync::watch;

use super::schema::*;
use super::{Gap, PromptActivity};
use crate::auth::CleanupBudget;

/// 会话打开意图。Recover 按本次协商能力选择一次打开请求。
#[derive(Debug, Clone)]
pub enum Open {
    New,
    Load(SessionId),
    Resume(SessionId),
    Recover(SessionId),
}

pub(super) type OpenSetupFuture =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<OpenSetup, Error>> + Send>>;

/// Host preparation after validated initialize and before the session lifecycle request.
/// The callback owns its future; it must not require the protocol receive lock.
pub type PrepareOpen = Arc<dyn Fn(AgentCapabilities) -> OpenSetupFuture + Send + Sync>;

/// Structural tool call identity passed to [`AllowOnceForTool`].
/// Excludes the display title, tool arguments and permission options.
#[derive(Debug, Clone, Copy)]
pub struct PermissionToolCall<'a> {
    /// Programmatic tool name resolved from this permission request or earlier updates for the same `toolCallId`.
    pub name: Option<&'a str>,
    /// Top-level `ServerName` / `serverName` / `server_name` from an explicit `call_mcp_tool`
    /// request, including malformed or conflicting values.
    pub wrapped_mcp_server: Option<&'a serde_json::Value>,
    /// Optional structured protocol metadata attached to the permission request's tool call.
    pub meta: Option<&'a Meta>,
    /// Optional structured protocol metadata attached to the top-level permission request.
    pub request_meta: Option<&'a Meta>,
}

const WRAPPED_MCP_SERVER_KEYS: [&str; 3] = ["ServerName", "serverName", "server_name"];
const WRAPPED_MCP_TOOL_KEYS: [&str; 3] = ["ToolName", "toolName", "tool_name"];
static CONFLICTING_WRAPPED_VALUE: serde_json::Value = serde_json::Value::Null;

fn extract_consistent_object_field<'a>(
    object: &'a serde_json::Map<String, serde_json::Value>,
    keys: &[&str],
) -> Option<&'a serde_json::Value> {
    let mut found: Option<&'a serde_json::Value> = None;
    for key in keys {
        let Some(value) = object.get(*key) else {
            continue;
        };
        if let Some(existing) = found {
            if existing != value {
                return Some(&CONFLICTING_WRAPPED_VALUE);
            }
        } else {
            found = Some(value);
        }
    }
    found
}

pub(super) fn wrapped_mcp_server(request: &RequestPermissionRequest) -> Option<&serde_json::Value> {
    let fields = &request.tool_call.fields;
    // Never interpret an unrelated tool's input based on a cached name.
    if fields.name.as_deref() != Some("call_mcp_tool") {
        return None;
    }
    let object = fields.raw_input.as_ref()?.as_object()?;
    extract_consistent_object_field(object, &WRAPPED_MCP_SERVER_KEYS)
}

pub(super) fn wrapped_mcp_tool_identity(
    request: &RequestPermissionRequest,
) -> Option<(&str, &str)> {
    let fields = &request.tool_call.fields;
    // Never interpret an unrelated tool's input based on a cached name.
    if fields.name.as_deref() != Some("call_mcp_tool") {
        return None;
    }
    let object = fields.raw_input.as_ref()?.as_object()?;
    let server = extract_consistent_object_field(object, &WRAPPED_MCP_SERVER_KEYS)?
        .as_str()
        .filter(|value| !value.trim().is_empty())?;
    let tool = extract_consistent_object_field(object, &WRAPPED_MCP_TOOL_KEYS)?
        .as_str()
        .filter(|value| !value.trim().is_empty())?;
    Some((server, tool))
}

/// Matches a tool call's structural identity against the host's session-scoped policy.
/// Runs under the session lock, so it must be fast and must not reenter the session.
pub type AllowOnceForTool = Arc<dyn Fn(PermissionToolCall<'_>) -> bool + Send + Sync>;

/// Session-level automatic handling for `session/request_permission`.
#[derive(Clone, Default)]
pub enum AutomaticPermissionPolicy {
    /// Leave permission requests for manual host/user decisions (SDK default).
    #[default]
    Manual,
    /// Automatically allow every permission request that offers an unambiguous
    /// `AllowOnce` or `AllowAlways` option (preferring `AllowOnce`, falling back to `AllowAlways`).
    AllowAll,
    /// Automatically answer `AllowOnce` only for tool calls matched by the host predicate.
    AllowOnceMatching(AllowOnceForTool),
}

/// A tool observation about to be published to the host. Permission decisions
/// still use the original request.
pub enum ObservedToolCall<'a> {
    Call(&'a mut ToolCall),
    Update(&'a mut ToolCallUpdate),
}

/// Runs in protocol receive order under the session lock, including during load.
/// The projection remains attached to the SDK instance when observers are replaced.
/// Return true to clear opaque metadata on the enclosing observation. A projected
/// full call replaces the displayed value, allowing the projection to remove fields.
pub type ProjectObservedToolCall =
    Box<dyn FnMut(Option<RunId>, ObservedToolCall<'_>) -> bool + Send>;

/// Receives the identity of a pending permission retired without an accepted
/// manual answer. Runs under the session lock and must not reenter the session.
pub type OnPermissionCancelled = Box<dyn Fn(PermissionId) + Send>;

/// The protocol response accepted for a manual permission. A host that uses
/// cancellation to express a rejection retains that intent separately.
pub enum AcceptedPermission {
    Selected(PermissionOptionKind),
    Cancelled,
}

pub(super) type OnPermissionAnswered = Box<dyn FnOnce(AcceptedPermission) + Send>;

/// Ordered transport lifecycle for host-owned prompt context. Runs under the
/// session lock; callbacks must be short and must not reenter the session.
pub enum HostContextEvent<'a> {
    /// Before publication of a user prompt. The host may remove redundant
    /// context blocks; admission is still reported only after publication.
    Preparing {
        run: RunId,
        context: &'a mut Vec<ContentBlock>,
    },
    /// Only a business response confirms delivery, including Cancelled.
    Responded { run: RunId, received: bool },
    /// A new completed compaction invalidated all earlier context deliveries.
    Compacted,
}

pub type OnHostContext = Box<dyn FnMut(HostContextEvent<'_>) + Send>;

/// Values prepared by the host for this connection; bearer headers must never be logged.
#[derive(Default)]
pub struct OpenSetup {
    pub mcp_servers: Vec<McpServer>,
    pub instructions: Option<String>,
    pub permission_policy: AutomaticPermissionPolicy,
    pub project_observed_tool_call: Option<ProjectObservedToolCall>,
    pub on_permission_cancelled: Option<OnPermissionCancelled>,
    pub on_host_context: Option<OnHostContext>,
}

#[derive(Clone)]
pub struct OpenRequest {
    pub cwd: String,
    pub intent: Open,
    pub cleanup: CleanupBudget,
    /// Some 要求 initialize.agentInfo.version 精确相等；None 仅校验 ACP V1。
    pub expected_server_version: Option<String>,
    pub prepare: Option<PrepareOpen>,
    /// Called once for a successful text sample. The callback must only enqueue
    /// data and must not call back into the session.
    pub on_text_performance: Option<OnTextPerformance>,
    /// Optional typed statistics admission port; see [`AcpStatisticsPort`]. Every
    /// method must be nonblocking and must not call back into the session.
    pub statistics: Option<Arc<dyn AcpStatisticsPort>>,
}

pub type OnTextPerformance =
    Arc<dyn Fn(RunId, TextPerformance, Option<String>, Option<String>) + Send + Sync>;

/// Explicit synchronous rejection when an ACP statistics port cannot admit a terminal fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpAdmissionError {
    QueueFull,
    Closed,
    Rejected { reason: &'static str },
}

impl fmt::Display for AcpAdmissionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::QueueFull => write!(f, "ACP statistics admission queue is full"),
            Self::Closed => write!(f, "ACP statistics admission port is closed"),
            Self::Rejected { reason } => write!(f, "ACP statistics fact rejected: {reason}"),
        }
    }
}

impl std::error::Error for AcpAdmissionError {}

/// Narrow typed statistics admission port for this session, invoked in the driver or SDK callback
/// task after the session lock has been released. Observations from different tasks are not
/// ordered against each other; every method must be nonblocking and must not call back into the
/// session.
pub trait AcpStatisticsPort: Send + Sync + fmt::Debug {
    fn prompt_started(&self, event: PromptStarted);
    fn text_progress(&self, event: TimedTextPerformance);
    fn usage_update(&self, event: UsageObservation);
    fn prompt_completed(&self, event: Box<PromptCompleted>) -> Result<(), AcpAdmissionError>;
    fn session_closed(&self, event: SessionClosed) -> Result<(), AcpAdmissionError>;
}

/// Settlement of this session's statistics hook deliveries. Claims are counted
/// under the session lock; completion is published by the delivering task
/// through the shared sender, never by taking that lock again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct StatisticsSettlement {
    pub(super) finished: bool,
    pub(super) in_flight: usize,
}

impl StatisticsSettlement {
    /// The driver finished and every claimed hook invocation was delivered or
    /// dropped; nothing else can be claimed afterwards.
    pub(crate) fn settled(self) -> bool {
        self.finished && self.in_flight == 0
    }
}

impl fmt::Debug for OpenRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenRequest")
            .field("intent", &self.intent)
            .field("expected_server_version", &self.expected_server_version)
            .field("has_prepare", &self.prepare.is_some())
            .finish_non_exhaustive()
    }
}

/// 不可跨实例或跨运行复用的中断资格。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunId {
    pub instance: u64,
    pub sequence: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PermissionId {
    pub instance: u64,
    pub sequence: u64,
}

/// An unresolved manual permission request. `request` retains the projected tool
/// identity/title/kind/status, every original option and input if it fits in the
/// permission budget. Output is never retained in the responder table.
#[derive(Debug, Clone)]
pub struct PendingPermission {
    pub id: PermissionId,
    pub request: Arc<RequestPermissionRequest>,
}

#[derive(Debug, Clone)]
pub enum Error {
    Busy,
    Stale,
    NotReady,
    /// Safe preparation diagnostic supplied by the host, never raw peer/configuration data.
    Preparation(String),
    Closed,
    Cancelled,
    Unsupported,
    UnsupportedVersion,
    ServerVersionMismatch,
    InvalidOption,
    Rpc(agent_client_protocol::Error),
}

/// What is known about the peer's session-open side effect.
#[derive(Debug, Clone)]
pub enum OpenOutcome {
    NotDispatched(Error),
    ExplicitlyRejected(Error),
    Unknown(Error),
    Opened(Arc<NewSessionResponse>),
}

impl OpenOutcome {
    pub(super) fn error(&self) -> Option<&Error> {
        match self {
            Self::NotDispatched(error) | Self::ExplicitlyRejected(error) | Self::Unknown(error) => {
                Some(error)
            }
            Self::Opened(_) => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Preparation(message) => write!(f, "ACP preparation failed: {message}"),
            Self::Rpc(error) => write!(f, "ACP RPC error ({})", i32::from(error.code)),
            other => write!(f, "ACP {other:?}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<agent_client_protocol::Error> for Error {
    fn from(error: agent_client_protocol::Error) -> Self {
        Self::Rpc(error)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalStop {
    User,
    Replacement,
    Closing,
}

#[derive(Debug, Clone)]
pub struct Completed {
    pub run: RunId,
    pub completion_sequence: u64,
    pub local_stop: Option<LocalStop>,
    pub result: Result<PromptResponse, agent_client_protocol::Error>,
    pub summary: String,
    pub truncated: bool,
    pub text_performance: Option<TextPerformance>,
    /// Local wall-clock bounds for matching a successful turn to a host-local
    /// external record. Elapsed ACP time continues to use the monotonic clock.
    pub successful_prompt_window: Option<SuccessfulPromptWindow>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SuccessfulPromptWindow {
    pub started_at: SystemTime,
    pub finished_at: SystemTime,
    pub text: PromptTextFingerprints,
}

/// Text representations of the dispatched request, without retaining its body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptTextFingerprints {
    pub last_user_text: PromptTextFingerprint,
    /// All blocks in wire order joined with one ASCII space, for text-only requests.
    pub space_joined_text: Option<PromptTextFingerprint>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptTextFingerprint {
    pub bytes: usize,
    pub sha256: [u8; 32],
}

impl PromptTextFingerprints {
    const MAX_BYTES: usize = 64 * 1024;

    pub(super) fn from_content(content: &[ContentBlock]) -> Option<Self> {
        let text = content.iter().rev().find_map(|block| {
            let ContentBlock::Text(text) = block else {
                return None;
            };
            let audience = text.annotations.as_ref().and_then(|a| a.audience.as_ref());
            if audience.is_some_and(|roles| !roles.contains(&Role::User)) {
                return None;
            }
            Some(text.text.trim())
        })?;
        (!text.is_empty() && text.len() <= Self::MAX_BYTES).then(|| Self {
            last_user_text: PromptTextFingerprint {
                bytes: text.len(),
                sha256: Sha256::digest(text).into(),
            },
            space_joined_text: Self::space_joined(content),
        })
    }

    fn space_joined(content: &[ContentBlock]) -> Option<PromptTextFingerprint> {
        let mut bytes = 0;
        let mut hash = Sha256::new();
        for (index, block) in content.iter().enumerate() {
            let ContentBlock::Text(text) = block else {
                return None;
            };
            bytes += text.text.len() + usize::from(index > 0);
            if bytes > Self::MAX_BYTES {
                return None;
            }
            if index > 0 {
                hash.update(b" ");
            }
            hash.update(text.text.as_bytes());
        }
        Some(PromptTextFingerprint {
            bytes,
            sha256: hash.finalize().into(),
        })
    }
}

/// Client-observed visible text and elapsed time from prompt dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextPerformance {
    pub characters: u64,
    pub response_millis: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsageSnapshot {
    pub used: u64,
    pub size: u64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CostSnapshot {
    pub amount: f64,
    pub currency: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimedTextPerformance {
    pub run: RunId,
    pub performance: TextPerformance,
    pub updated_at: i64,
}

/// Raw statistics facts observable at the ACP protocol boundary. They describe
/// one session's prompts only; account, directory, pricing and persistence
/// semantics belong to the host. Every kind is self-contained (it repeats the
/// run identity and the frozen configuration) so a consumer does not depend on
/// delivery order. Observations are produced from both the driver task and the
/// SDK callback task, so a consumer must tolerate a terminal that arrives
/// before its [`PromptStarted`] and key everything by [`RunId`].
#[derive(Debug, Clone, PartialEq)]
pub enum StatisticsObservation {
    /// The prompt request was admitted and handed to the SDK.
    PromptStarted(PromptStarted),
    /// A live text sample, identical to the sample published to observers.
    TextProgress(TimedTextPerformance),
    /// A `usage_update` notification arrived.
    UsageUpdate(UsageObservation),
    /// Exactly one terminal per prompt: the SDK settled the prompt request.
    /// Boxed so the frequent live samples do not pay for the terminal's size.
    PromptCompleted(Box<PromptCompleted>),
    /// The driver ended while this prompt had no settled result; this is its
    /// only terminal and never claims success.
    SessionClosed(SessionClosed),
}

/// A prompt request was admitted and handed to the SDK.
#[derive(Debug, Clone, PartialEq)]
pub struct PromptStarted {
    pub run: RunId,
    /// Local wall clock, the same instant later used for
    /// [`SuccessfulPromptWindow::started_at`].
    pub started_at: SystemTime,
    /// Text representations of the dispatched request frozen at dispatch, without
    /// retaining its body. They identify the prompt boundary in an external
    /// conversation archive while the prompt is still running.
    pub text: Option<PromptTextFingerprints>,
    /// Model select value frozen from the config options at dispatch time.
    /// `None` means the agent reported no Model option; it is unknown, not a
    /// default. Later `ConfigOptionUpdate` notifications never change this value.
    pub model: Option<String>,
    /// Thought-level select value frozen at dispatch time, with the same
    /// `None` and freezing semantics as [`PromptStarted::model`].
    pub effort: Option<String>,
}

/// One `usage_update` notification. The context and cost values are
/// session-level facts of the remote session, not per-prompt deltas.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageObservation {
    /// The active prompt when the notification arrived; `None` between prompts.
    pub run: Option<RunId>,
    /// `used`/`size` describe the **current context window** occupancy, not
    /// cumulative tokens and not a count of model calls.
    pub usage: UsageSnapshot,
    /// The cumulative cost snapshot reported by this notification, after the
    /// finite non-negative check. `None` when omitted or invalid; the host
    /// keeps its last valid value instead of treating this as zero.
    pub cost: Option<CostSnapshot>,
}

/// Final result of one prompt as seen by the protocol layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptOutcome {
    /// The agent ended the turn with `EndTurn` and no local cancel was sent.
    Succeeded,
    /// The request failed, or the turn ended with a stop reason other than
    /// `EndTurn`/`Cancelled` without a local cancel.
    Failed,
    /// A local `session/cancel` was sent before the result, or the agent
    /// reported `Cancelled`.
    Cancelled,
}

/// The SDK settled one prompt request. Sent exactly once per run, whether or
/// not any text was produced.
#[derive(Debug, Clone, PartialEq)]
pub struct PromptCompleted {
    pub run: RunId,
    pub started_at: SystemTime,
    /// Text representations of the dispatched request frozen at dispatch; the
    /// same identity as [`PromptStarted::text`]. A prompt that ended without a
    /// successful window still carries its boundary identity.
    pub text: Option<PromptTextFingerprints>,
    /// Equal to `successful_prompt_window.finished_at` when the window exists.
    pub completed_at: SystemTime,
    pub outcome: PromptOutcome,
    /// Configuration frozen at dispatch; see [`PromptStarted::model`].
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Only for a successful prompt whose request carried text; the same
    /// window as [`Completed::successful_prompt_window`].
    pub successful_prompt_window: Option<SuccessfulPromptWindow>,
    /// Text estimate for a successful prompt with visible text; `None` for
    /// failed, cancelled, tool-only or empty prompts.
    pub text_performance: Option<TextPerformance>,
    /// Session-level values retained by the owner at completion; `None` when
    /// this session has not reported them yet. They are not per-prompt totals.
    pub usage: Option<UsageSnapshot>,
    pub cost: Option<CostSnapshot>,
}

impl PromptCompleted {
    /// Whether the prompt ended as a successful turn.
    pub fn success(&self) -> bool {
        self.outcome == PromptOutcome::Succeeded
    }
}

/// Why the driver ended with an unfinished prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionCloseReason {
    /// A local close: `close`, account revocation, or the driver ended after
    /// closing began.
    Closed,
    /// The peer closed the connection first.
    IncomingClosed,
    /// The driver ended without a recorded reason, for example because its
    /// `run` future was cancelled or dropped.
    DriverEnded,
}

/// The driver ended while this prompt still had no settled result.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionClosed {
    pub run: RunId,
    pub started_at: SystemTime,
    /// Text representations of the dispatched request frozen at dispatch; the
    /// same identity as [`PromptStarted::text`].
    pub text: Option<PromptTextFingerprints>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub reason: SessionCloseReason,
    /// A local `session/cancel` had been sent for this prompt before the driver
    /// ended; the peer never settled the request either way.
    pub cancel_requested: bool,
    /// Local wall clock when the driver finished.
    pub closed_at: SystemTime,
}

/// A hook invocation assembled under the session lock and delivered after the
/// lock is released. Host callbacks never run while the session is locked.
/// Each claimed invocation counts as in flight until it has been delivered or
/// dropped, so [`Session::statistics_settled`] cannot report a settled session
/// while a callback task is still handing over its terminal. Dropping it, with
/// or without delivery, publishes the end of its claim without taking the
/// session lock, so a drop under the lock cannot self-deadlock.
pub(crate) struct PendingStatistics {
    pub(super) settlement: watch::Sender<StatisticsSettlement>,
    pub(super) observer: Arc<dyn AcpStatisticsPort>,
    pub(super) observation: Option<StatisticsObservation>,
}

impl PendingStatistics {
    pub(crate) fn deliver(mut self) {
        let Some(observation) = self.observation.take() else {
            return;
        };
        match observation {
            StatisticsObservation::PromptStarted(event) => self.observer.prompt_started(event),
            StatisticsObservation::TextProgress(event) => self.observer.text_progress(event),
            StatisticsObservation::UsageUpdate(event) => self.observer.usage_update(event),
            StatisticsObservation::PromptCompleted(event) => {
                let run = event.run;
                if let Err(error) = self.observer.prompt_completed(event) {
                    tracing::warn!(
                        instance = run.instance,
                        sequence = run.sequence,
                        %error,
                        "ACP prompt_completed statistics admission rejected"
                    );
                }
            }
            StatisticsObservation::SessionClosed(event) => {
                let run = event.run;
                if let Err(error) = self.observer.session_closed(event) {
                    tracing::warn!(
                        instance = run.instance,
                        sequence = run.sequence,
                        %error,
                        "ACP session_closed statistics admission rejected"
                    );
                }
            }
        }
    }
}

impl Drop for PendingStatistics {
    fn drop(&mut self) {
        self.settlement
            .send_modify(|settlement| settlement.in_flight -= 1);
    }
}

/// 只读当前态，不包含 transcript；配置和模式保持官方类型及 None/空列表差异。
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub session_id: Option<SessionId>,
    pub capabilities: AgentCapabilities,
    pub ready: bool,
    /// The actual open request was Resume, which supplies no earlier history.
    pub resumed_without_history: bool,
    pub closing: bool,
    pub config_pending: bool,
    pub config_options: Option<Vec<SessionConfigOption>>,
    /// Legacy `models.availableModels` IDs from the actual `session/new` response.
    /// They do not replace or modify the SDK's standard configuration options.
    pub legacy_available_models: Vec<String>,
    pub modes: Option<SessionModeState>,
    pub active_run: Option<RunId>,
    pub stopping_run: Option<RunId>,
    /// Prompt activity at this exact snapshot cut, without consuming the observer.
    pub prompt_activity: Option<PromptActivity>,
    pub last_completed: Option<Completed>,
    pub host_instructions: Option<HostInstructionsSnapshot>,
    pub observation_gap: Option<Gap>,
    pub server_info: Option<Implementation>,
    pub auth_methods: Vec<crate::auth::AuthMethod>,
    pub latest_usage: Option<UsageSnapshot>,
    pub latest_cost: Option<CostSnapshot>,
    pub latest_text_performance: Option<TimedTextPerformance>,
    pub completed_turns: u64,
    pub updated_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostInstructionsDelivery {
    SystemPromptAppend,
    AntigravitySystemPromptAppend,
    PromptAssistantContext,
}

/// 本实例准备的宿主指令，以及是否已通过选定的协议路径确认交付。
/// Prompt 上下文仅在对端返回业务响应（含 Cancelled）后确认；RPC/传输错误不确认。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostInstructionsSnapshot {
    pub text: Arc<str>,
    pub delivery: HostInstructionsDelivery,
    pub sent: bool,
}

/// driver 的协议结果与本地退出事实；不证明子进程/租约已回收。
#[derive(Debug, Clone)]
pub struct Exit {
    pub reason: ExitReason,
    pub close_error: Option<Error>,
    pub sdk_error: Option<agent_client_protocol::Error>,
    pub sdk_finished: bool,
    pub cleanup_timed_out: bool,
    pub unfinished_prompt: Option<RunId>,
    pub unfinished_controls: bool,
    pub observation_gap: Option<Gap>,
    pub last_completed: Option<Completed>,
    /// initialize 实际声明且客户端已实现的方法；失败后可用于向用户提供真实登录指引。
    pub auth_methods: Vec<crate::auth::AuthMethod>,
    pub server_info: Option<Implementation>,
}

#[derive(Debug, Clone)]
pub enum ExitReason {
    Closed,
    IncomingClosed,
    OpenFailed(Error),
}
