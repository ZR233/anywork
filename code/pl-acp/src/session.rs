//! 单个 ACP 业务会话；内容随实例驻留内存，历史由对端 Load 提供。
//!
//! [`channel`] 在发出 open 请求前交付观察入口。宿主必须恰好一次运行 [`Driver::run`]，
//! 自行 spawn/join 该 future，并拥有 OS 进程、stderr 和最终回收。句柄方法只等待该命令的
//! 协议结果；丢弃调用 future 不取消已经受理的命令，丢弃 driver 更不表示进程已回收。
//! [`Session::close`] 只确认开始关闭；完整关闭事实从 driver join 的 [`Exit`] 读取。

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::SystemTime;

use agent_client_protocol::schema::{MaybeUndefined, ProtocolVersion};
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{Agent, JsonRpcMessage};
#[cfg(test)]
use agent_client_protocol::{ByteStreams, Client};
use sha2::{Digest, Sha256};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch};
#[cfg(test)]
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};
use tokio_util::sync::CancellationToken;

use crate::auth::CleanupBudget;
#[cfg(test)]
use crate::auth::{AsyncRead, AsyncWrite};

/// 公开接口直接消费同一版本的官方协议类型。
pub use agent_client_protocol::v1::schema;
use schema::*;

mod entries;
mod observe;
pub use entries::{
    EntryChange, EntryKind, HistoryCut, HistoryEntry, HistoryHead, HistoryKind, HistoryPage,
    HistoryText,
};
pub use observe::{Event, Gap, Observer};

static NEXT_INSTANCE: AtomicU64 = AtomicU64::new(1);
const SUMMARY_LIMIT: usize = 16 * 1024;
const PERMISSIONS: usize = 64;
const PERMISSION_BYTES: usize = 8 * 1024 * 1024;
const MAX_TRACKED_TOOL_NAMES: usize = 256;
const MAX_TRACKED_TOOL_NAME_BYTES: usize = 64 * 1024;

/// 会话打开意图。Recover 按本次协商能力选择一次打开请求。
#[derive(Debug, Clone)]
pub enum Open {
    New,
    Load(SessionId),
    Resume(SessionId),
    Recover(SessionId),
}

type OpenSetupFuture =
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
    /// (Server, tool) declared by an explicit `call_mcp_tool` permission request.
    pub wrapped_mcp: Option<(&'a str, &'a str)>,
    /// Optional structured protocol metadata attached to the permission request's tool call.
    pub meta: Option<&'a Meta>,
}

fn wrapped_mcp_target(request: &RequestPermissionRequest) -> Option<(&str, &str)> {
    let fields = &request.tool_call.fields;
    // Never interpret an unrelated tool's input based on a cached name.
    if fields.name.as_deref() != Some("call_mcp_tool") {
        return None;
    }
    let input = fields.raw_input.as_ref()?.as_object()?;
    input.get("Arguments")?.as_object()?;
    Some((
        input.get("ServerName")?.as_str()?,
        input.get("ToolName")?.as_str()?,
    ))
}

/// Matches a tool call's structural identity against the host's session-scoped policy.
/// Runs under the session lock, so it must be fast and must not reenter the session.
pub type AllowOnceForTool = Arc<dyn Fn(PermissionToolCall<'_>) -> bool + Send + Sync>;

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

type OnPermissionAnswered = Box<dyn FnOnce(AcceptedPermission) + Send>;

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
    pub allow_once_for_tool: Option<AllowOnceForTool>,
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
    /// Optional raw statistics hook; see [`StatisticsObservation`]. The callback
    /// must only enqueue data and must not call back into the session.
    pub on_statistics_observation: Option<OnStatisticsObservation>,
}

pub type OnTextPerformance =
    Arc<dyn Fn(RunId, TextPerformance, Option<String>, Option<String>) + Send + Sync>;

/// Receives every [`StatisticsObservation`] of this session in the driver or SDK
/// callback task after the session lock has been released. Observations from
/// different tasks are not ordered against each other; a consumer that needs
/// the start of a run before its usage tolerates a late start. The hook must
/// be nonblocking (bounded admission such as `try_send`): it runs on the task
/// that drives the protocol, so waiting there delays prompts, notifications
/// and cancellation, and it must not call back into the session.
pub type OnStatisticsObservation = Arc<dyn Fn(StatisticsObservation) + Send + Sync>;

/// Settlement of this session's statistics hook deliveries. Claims are counted
/// under the session lock; completion is published by the delivering task
/// through the shared sender, never by taking that lock again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct StatisticsSettlement {
    finished: bool,
    in_flight: usize,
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
    fn error(&self) -> Option<&Error> {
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

    fn from_content(content: &[ContentBlock]) -> Option<Self> {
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
    settlement: watch::Sender<StatisticsSettlement>,
    observer: OnStatisticsObservation,
    observation: Option<StatisticsObservation>,
}

impl PendingStatistics {
    pub(crate) fn deliver(mut self) {
        if let Some(observation) = self.observation.take() {
            (self.observer)(observation);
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
    pub modes: Option<SessionModeState>,
    pub active_run: Option<RunId>,
    pub stopping_run: Option<RunId>,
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

type Reply<T> = oneshot::Sender<Result<T, Error>>;
type ReplySlot<T> = Arc<Mutex<Option<Reply<T>>>>;
type PromptAdmission = Box<dyn FnOnce(RunId) + Send>;

fn deliver<T>(slot: &ReplySlot<T>, result: Result<T, Error>) {
    if let Some(reply) = slot.lock().expect("ACP reply slot panicked").take() {
        let _ = reply.send(result);
    }
}

struct PromptContent {
    user: Vec<ContentBlock>,
    host: Vec<ContentBlock>,
    client_input_id: Option<Arc<str>>,
}

impl PromptContent {
    fn validate(&self, capabilities: &PromptCapabilities) -> Result<(), Error> {
        validate_content(capabilities, &self.user)?;
        validate_content(capabilities, &self.host)
    }
}

struct PromptCommand {
    content: PromptContent,
    admitted: PromptAdmission,
    reply: Reply<RunId>,
}

impl PromptCommand {
    fn start(
        self,
        connection: &ConnectionTo<Agent>,
        state: &Shared,
        owner: &mut State,
        origin: PromptOrigin,
        pending_statistics: &mut Vec<PendingStatistics>,
    ) {
        let result = start_prompt(
            connection,
            state,
            owner,
            self.content,
            origin,
            pending_statistics,
        );
        if let Ok(run) = &result {
            (self.admitted)(*run);
            owner.publish_activity();
        }
        let _ = self.reply.send(result);
    }

    fn reject(self, error: Error) {
        let _ = self.reply.send(Err(error));
    }
}

type RunCleanup = std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), Error>> + Send>>;

/// Metadata and host cleanup for a replacement user prompt.
#[derive(Default)]
pub struct ReplaceOptions {
    pub client_input_id: Option<String>,
    pub admission: Option<UserPromptAdmission>,
    /// Polled outside the session lock only if the observed run is still active
    /// and cancellation was accepted. It must succeed before the new prompt starts.
    pub cancel_cleanup: Option<RunCleanup>,
}

struct Replacement {
    predecessor: RunId,
    prompt: PromptCommand,
    admission: Option<UserPromptAdmission>,
}

impl Replacement {
    fn reject(self, error: Error) {
        self.prompt.reject(error);
    }
}

enum Command {
    Submit(PromptOrigin, PromptCommand),
    Replace(RunId, Replacement, Option<RunCleanup>),
    Interrupt(RunId, Option<RunCleanup>, Reply<()>),
    Config(SessionConfigId, SessionConfigOptionValue, Reply<()>),
    Mode(SessionModeId, Reply<()>),
    Permission(
        PermissionId,
        Option<PermissionOptionId>,
        Option<OnPermissionAnswered>,
        Reply<()>,
    ),
    List(ListSessionsRequest, Reply<ListSessionsResponse>),
    Close(Reply<()>),
}

enum PromptOrigin {
    User(Option<UserPromptAdmission>),
    Host(CancellationToken),
}

/// Orders host cancellation against enqueueing a user prompt on the ACP connection.
#[derive(Clone)]
pub struct UserPromptAdmission {
    cancellation: CancellationToken,
    sent: Arc<Mutex<bool>>,
}

impl UserPromptAdmission {
    pub fn new(cancellation: CancellationToken) -> Self {
        Self {
            cancellation,
            sent: Arc::new(Mutex::new(false)),
        }
    }

    /// Returns whether cancellation prevented admission. A sent prompt owns its run.
    pub fn cancel(&self) -> bool {
        let sent = self.sent.lock().expect("ACP user prompt admission");
        if *sent {
            return false;
        }
        self.cancellation.cancel();
        true
    }

    fn while_pending(
        &self,
        commit_send: bool,
        action: impl FnOnce() -> Result<(), Error>,
    ) -> Result<(), Error> {
        let mut sent = self.sent.lock().expect("ACP user prompt admission");
        if self.cancellation.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if *sent {
            return Err(Error::Stale);
        }
        action()?;
        *sent = commit_send;
        Ok(())
    }
}

/// 有限命令入口；不复制运行状态。队列满时明确 Busy，不建立可靠输入队列。
#[derive(Clone)]
pub struct Session {
    state: Shared,
    commands: mpsc::Sender<Command>,
    opened: watch::Receiver<Option<OpenOutcome>>,
    completion_changes: watch::Receiver<u64>,
    title_changes: watch::Receiver<Option<SessionTitleUpdate>>,
    activity_changes: watch::Receiver<Option<PromptActivity>>,
    statistics: watch::Receiver<StatisticsSettlement>,
}

/// Current activity of the original SDK prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptActivity {
    Running,
    WaitingInteraction,
    Cancelling,
}

/// Host input admission tied to the original prompt and its observation.
pub struct PromptInput {
    state: Shared,
    run: RunId,
    cancellation: CancellationToken,
    waiting: bool,
}

impl PromptInput {
    pub fn cancellation(&self) -> &CancellationToken {
        &self.cancellation
    }

    /// Keep the prompt visibly waiting until this published interaction ends.
    pub fn publish_wait(&mut self) -> Result<(), Error> {
        let mut state = lock(&self.state);
        state.ready()?;
        if self.cancellation.is_cancelled() || state.events.gap().is_some() {
            return Err(Error::Stale);
        }
        let active = state
            .active
            .as_mut()
            .filter(|active| active.id == self.run && active.local_stop.is_none())
            .ok_or(Error::Stale)?;
        if active.waiting_for_host_input {
            return Err(Error::Busy);
        }
        active.waiting_for_host_input = true;
        self.waiting = true;
        state.publish_activity();
        Ok(())
    }

    /// Retire the published wait while retaining the original prompt admission.
    pub fn clear_wait(&mut self) {
        if std::mem::take(&mut self.waiting) {
            let mut state = lock(&self.state);
            if !self.cancellation.is_cancelled()
                && let Some(active) = state.active.as_mut().filter(|active| active.id == self.run)
            {
                active.waiting_for_host_input = false;
                state.publish_activity();
            }
        }
    }
}

impl Drop for PromptInput {
    fn drop(&mut self) {
        self.clear_wait();
    }
}

/// 对端正式会话标题的显式更新；字符串保持原样，不生成或规整标题。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionTitleUpdate {
    Set(String),
    Clear,
}

impl Session {
    pub fn host_instructions(&self) -> Option<HostInstructionsSnapshot> {
        lock(&self.state).host_instructions.clone()
    }

    /// 等待本次 open 的真实 ID 或失败，可重复调用；取消等待不撤销 open。
    /// 观察缺口不影响结算；成功不证明产品发布或宿主资源已回收。
    pub async fn opened(&self) -> Result<SessionId, Error> {
        match self.open_outcome().await {
            OpenOutcome::Opened(response) => Ok(response.session_id.clone()),
            OpenOutcome::NotDispatched(error)
            | OpenOutcome::ExplicitlyRejected(error)
            | OpenOutcome::Unknown(error) => Err(error),
        }
    }

    /// Waits for the open settlement, preserving the distinction between an
    /// actual wire rejection and a local error after publication.
    pub async fn open_outcome(&self) -> OpenOutcome {
        let mut opened = self.opened.clone();
        loop {
            if let Some(result) = opened.borrow_and_update().clone() {
                return result;
            }
            if opened.changed().await.is_err() {
                return OpenOutcome::Unknown(Error::Closed);
            }
        }
    }

    async fn call<T>(&self, make: impl FnOnce(Reply<T>) -> Command) -> Result<T, Error> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .try_send(make(tx))
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => Error::Busy,
                mpsc::error::TrySendError::Closed(_) => Error::Closed,
            })?;
        rx.await.map_err(|_| Error::Closed)?
    }

    /// 接纳一次新 prompt；仅真实 PromptResponse/error 完成运行。
    pub async fn submit(&self, content: Vec<ContentBlock>) -> Result<RunId, Error> {
        self.submit_with_host_context(content, Vec::new()).await
    }

    /// Send the host prefix and user input in one prompt. The local entry contains user input.
    pub async fn submit_with_host_context(
        &self,
        content: Vec<ContentBlock>,
        host_context: Vec<ContentBlock>,
    ) -> Result<RunId, Error> {
        self.submit_with_admission(content, host_context, None, None, |_| {})
            .await
    }

    /// Records host-owned metadata after the SDK accepts the outgoing prompt. The run
    /// and its instruction delivery state are committed under the session lock before
    /// the callback, which runs under the same lock before snapshots can observe them.
    /// The callback must be short and must not reenter this Session.
    /// An optional client identifier belongs only to the admitted local user entry.
    pub async fn submit_with_admission(
        &self,
        content: Vec<ContentBlock>,
        host_context: Vec<ContentBlock>,
        client_input_id: Option<String>,
        admission: Option<UserPromptAdmission>,
        admitted: impl FnOnce(RunId) + Send + 'static,
    ) -> Result<RunId, Error> {
        self.call(|reply| {
            Command::Submit(
                PromptOrigin::User(admission),
                PromptCommand {
                    content: PromptContent {
                        user: content,
                        host: host_context,
                        client_input_id: client_input_id.map(Arc::from),
                    },
                    admitted: Box::new(admitted),
                    reply,
                },
            )
        })
        .await
    }

    /// Submit the supplied host content without adding the fallback user-prompt
    /// instructions. Cancellation ends admission at the driver, even for a
    /// command that had already entered the channel. After admission, the
    /// protocol run follows the original session's normal lifecycle.
    /// `Stale` means the command definitively did not enter a run. `Closed`
    /// means the driver's admission result could not be obtained.
    pub async fn submit_host_prompt(
        &self,
        content: Vec<ContentBlock>,
        admission: &CancellationToken,
    ) -> Result<RunId, Error> {
        let permit = tokio::select! {
            biased;
            () = admission.cancelled() => return Err(Error::Stale),
            permit = self.commands.reserve() => permit.map_err(|_| Error::Stale)?,
        };
        let (reply, rx) = oneshot::channel();
        permit.send(Command::Submit(
            PromptOrigin::Host(admission.clone()),
            PromptCommand {
                content: PromptContent {
                    user: Vec::new(),
                    host: content,
                    client_input_id: None,
                },
                admitted: Box::new(|_| {}),
                reply,
            },
        ));
        match rx.await.map_err(|_| Error::Closed)? {
            Err(Error::Closed) => Err(Error::Stale),
            result => result,
        }
    }

    /// 取消指定运行，等待真实终态，再发出一个替换输入。第二个替换返回 Busy。
    /// 丢弃等待 future 不撤回已接纳的替换；不会重发输入。
    pub async fn replace(&self, run: RunId, content: Vec<ContentBlock>) -> Result<RunId, Error> {
        self.replace_with_host_context(run, content, Vec::new())
            .await
    }

    /// Replace a running prompt with frozen user input and its host prefix.
    pub async fn replace_with_host_context(
        &self,
        run: RunId,
        content: Vec<ContentBlock>,
        host_context: Vec<ContentBlock>,
    ) -> Result<RunId, Error> {
        self.replace_with_admission(
            run,
            content,
            host_context,
            ReplaceOptions::default(),
            |_| {},
        )
        .await
    }

    /// Cancels the observed run and waits for its real completion and host cleanup.
    /// If it is already the latest completed run and the session is idle, submits directly.
    /// The admission token may prevent the new prompt without undoing cancellation of the old run.
    /// The callback follows the same rules as [`Self::submit_with_admission`].
    pub async fn replace_with_admission(
        &self,
        run: RunId,
        content: Vec<ContentBlock>,
        host_context: Vec<ContentBlock>,
        options: ReplaceOptions,
        admitted: impl FnOnce(RunId) + Send + 'static,
    ) -> Result<RunId, Error> {
        self.call(|reply| {
            Command::Replace(
                run,
                Replacement {
                    predecessor: run,
                    admission: options.admission,
                    prompt: PromptCommand {
                        content: PromptContent {
                            user: content,
                            host: host_context,
                            client_input_id: options.client_input_id.map(Arc::from),
                        },
                        admitted: Box::new(admitted),
                        reply,
                    },
                },
                options.cancel_cleanup,
            )
        })
        .await
    }

    pub async fn interrupt(&self, run: RunId) -> Result<(), Error> {
        self.interrupt_with_cleanup(run, None).await
    }

    /// Accepts a stop for the named run. The driver owns the cleanup until it settles, even
    /// after the peer's terminal response; subsequent prompts cannot cross that boundary.
    pub async fn interrupt_with_cleanup(
        &self,
        run: RunId,
        cleanup: Option<RunCleanup>,
    ) -> Result<(), Error> {
        self.call(|reply| Command::Interrupt(run, cleanup, reply))
            .await
    }

    pub async fn set_config(
        &self,
        id: SessionConfigId,
        value: SessionConfigOptionValue,
    ) -> Result<(), Error> {
        self.call(|reply| Command::Config(id, value, reply)).await
    }

    /// 只在 configOptions=None 时使用正式旧模式协议。
    pub async fn set_mode(&self, id: SessionModeId) -> Result<(), Error> {
        self.call(|reply| Command::Mode(id, reply)).await
    }

    /// None 表示 Cancelled；Some 必须是本次权限请求的合法 optionId。
    pub async fn answer_permission(
        &self,
        permission: PermissionId,
        option: Option<PermissionOptionId>,
    ) -> Result<(), Error> {
        self.call(|reply| Command::Permission(permission, option, None, reply))
            .await
    }

    /// Like [`Self::answer_permission`], with a callback for committing a host
    /// receipt after the answer is accepted.
    /// The callback runs under the session lock before the command completes,
    /// even if the caller stopped waiting; it must not reenter the session.
    pub async fn answer_permission_with_receipt(
        &self,
        permission: PermissionId,
        option: Option<PermissionOptionId>,
        on_answered: impl FnOnce(AcceptedPermission) + Send + 'static,
    ) -> Result<(), Error> {
        self.call(|reply| {
            Command::Permission(permission, option, Some(Box::new(on_answered)), reply)
        })
        .await
    }

    pub async fn list(&self, request: ListSessionsRequest) -> Result<ListSessionsResponse, Error> {
        self.call(|reply| Command::List(request, reply)).await
    }

    /// 读取驱动维护的原状态；驱动退出后仍可读取最终关闭及完成事实。
    pub async fn snapshot(&self) -> Result<Snapshot, Error> {
        Ok(lock(&self.state).snapshot())
    }

    /// Bounded newest-first read of resident entries without touching observation.
    /// Reuse the cut and returned `before` to read older entries. Entry positions,
    /// message chunks and previews are frozen at the cut; live tool detail is not.
    pub fn history_page(
        &self,
        cut: Option<HistoryCut>,
        before: Option<usize>,
        limit: usize,
    ) -> Result<HistoryPage, Error> {
        if !(1..=100).contains(&limit) || (cut.is_none() && before.is_some()) {
            return Err(Error::InvalidOption);
        }
        let state = lock(&self.state);
        state.ready()?;
        state
            .events
            .history_page(state.instance, cut, before, limit)
    }

    /// Read a complete resident entry without advancing any cursor.
    pub fn history_entry(&self, cut: HistoryCut, index: usize) -> Result<HistoryEntry, Error> {
        let state = lock(&self.state);
        state.ready()?;
        state.events.history_entry(cut, state.instance, index)
    }

    /// Bounded user/assistant text read, excluding thoughts and tool payloads.
    /// `offset` is zero or a previous result's `next` at this cut.
    pub fn history_text(
        &self,
        cut: HistoryCut,
        index: usize,
        offset: usize,
        max_bytes: usize,
    ) -> Result<HistoryText, Error> {
        if !(4..=32 * 1024).contains(&max_bytes) {
            return Err(Error::InvalidOption);
        }
        let state = lock(&self.state);
        state.ready()?;
        state
            .events
            .history_text(cut, state.instance, index, offset, max_bytes)
    }

    /// Read the live responder table without consuming its observation event.
    pub fn pending_permissions(&self) -> Vec<PendingPermission> {
        let state = lock(&self.state);
        if state.events.gap().is_some() {
            return Vec::new();
        }
        state
            .permissions
            .iter()
            .map(|entry| entry.pending.clone())
            .collect()
    }

    /// Reads the SDK snapshot and related host metadata at the same admission cut.
    /// The reader runs under the SDK state lock and must be short and never reenter this Session.
    pub fn snapshot_with<T>(&self, read: impl FnOnce(&Snapshot) -> T) -> (Snapshot, T) {
        let state = lock(&self.state);
        let snapshot = state.snapshot();
        let related = read(&snapshot);
        (snapshot, related)
    }

    /// Whether a consumer owns the delivery window.
    pub fn has_observation(&self) -> bool {
        let state = lock(&self.state);
        !state.finished && !state.events.is_parked() && state.events.gap().is_none()
    }

    /// Attach the original headless session (but do not recover a lost observer).
    pub fn attach_parked(&self) -> Result<Option<(Observer, Snapshot)>, Error> {
        self.attach_observation(false)
    }

    /// Reattach to a parked session or after observation loss. The history and
    /// latest completion at the snapshot cut precede Ready and ordered live events.
    pub fn reobserve(&self) -> Result<Option<(Observer, Snapshot)>, Error> {
        self.attach_observation(true)
    }

    fn attach_observation(
        &self,
        recover_loss: bool,
    ) -> Result<Option<(Observer, Snapshot)>, Error> {
        let mut state = lock(&self.state);
        let id = state.ready()?;
        let lost = state.events.gap().is_some();
        if !(state.events.is_parked() || recover_loss && lost) {
            return Ok(None);
        }
        if lost {
            state.renew_input_after_observation_loss();
        }
        let initialized = Event::Initialized {
            capabilities: Box::new(state.capabilities.clone()),
            server_info: state.server_info.clone(),
        };
        let response = NewSessionResponse::new(id)
            .config_options(state.config_options.clone())
            .modes(state.modes.clone());
        // A released observation may have lost the submit reply or the terminal
        // frame. The owner's last_completed is the same fact used by the snapshot.
        let completed = state.last_completed.clone();
        let active_host_run = state
            .active
            .as_ref()
            .filter(|run| run.host_prompt)
            .map(|run| run.id);
        let observer = state
            .events
            .reobserve(initialized, completed, response, active_host_run);
        let snapshot = state.snapshot();
        state.wake.notify_one();
        Ok(Some((observer, snapshot)))
    }

    /// Keep accepting new host input without an observer. An existing live
    /// consumer is untouched; losing one still cancels its outstanding input.
    pub fn allow_headless_input(&self) -> Result<(), Error> {
        let mut state = lock(&self.state);
        state.ready()?;
        if state.events.gap().is_some() {
            state.renew_input_after_observation_loss();
            state.events.park_after_loss();
            state.wake.notify_one();
        }
        Ok(())
    }

    /// Wait for the original driver to finish without closing or cancelling it.
    pub async fn wait_for_termination(&self) {
        let mut changes = self.completion_changes();
        while changes.changed().await.is_ok() {}
    }

    /// Resolves once the driver has finished and every statistics observation
    /// produced under the session lock has reached the hook. Nothing further
    /// is produced afterwards, so an owner that closes the execution's
    /// statistics admission awaits this first instead of rejecting a terminal
    /// that an SDK callback is still handing over. It never resolves while the
    /// driver runs.
    pub async fn statistics_settled(&self) {
        let mut settlement = self.statistics.clone();
        while !settlement.borrow_and_update().settled() {
            // The sender lives in the retained state, so this only ends early
            // when no task can deliver anything anymore.
            if settlement.changed().await.is_err() {
                return;
            }
        }
    }

    /// Publish a derived result only while this completion is still current.
    /// The callback must be nonblocking and must not reenter the session.
    pub fn with_idle_completion(&self, run: RunId, publish: impl FnOnce()) {
        let state = lock(&self.state);
        if state.ready().is_ok()
            && !state.finished
            && state.active.is_none()
            && state
                .last_completed
                .as_ref()
                .is_some_and(|done| done.run == run)
        {
            publish();
        }
    }

    /// Qualifies host input against the active prompt and its original observation.
    /// The token ends on interruption, completion, observation loss, or close.
    pub fn active_prompt_input(&self) -> Result<PromptInput, Error> {
        let state = lock(&self.state);
        state.ready()?;
        let active = state
            .active
            .as_ref()
            .filter(|run| {
                run.local_stop.is_none()
                    && !run.input_lifetime.is_cancelled()
                    && state.events.gap().is_none()
            })
            .ok_or(Error::Stale)?;
        Ok(PromptInput {
            state: self.state.clone(),
            run: active.id,
            cancellation: active.input_lifetime.child_token(),
            waiting: false,
        })
    }

    /// 先注册再读取 snapshot.last_completed，随后等待 changed，避免丢失完成通知。
    /// 仅发布真实 prompt 终态的单调序号；驱动退出时关闭，不消费 Observer。
    pub fn completion_changes(&self) -> watch::Receiver<u64> {
        self.completion_changes.clone()
    }

    /// 读取本实例最新的显式标题，不消费 Observer，也不重放中间更新。
    /// None 表示尚未收到标题字段；省略字段不改值，显式 null 为 Clear。
    /// 晚订阅仍可读最新值；关闭后停止投影，驱动退出或被丢弃时关闭通道。
    /// 读取时应及时释放 watch 借用，不跨 await 保留借用。
    pub fn title_changes(&self) -> watch::Receiver<Option<SessionTitleUpdate>> {
        self.title_changes.clone()
    }

    /// Latest activity without consuming content events. Close clears the value.
    pub fn activity_changes(&self) -> watch::Receiver<Option<PromptActivity>> {
        self.activity_changes.clone()
    }

    /// 仅确认开始关闭；必须继续 join driver，并由宿主回收进程。
    pub async fn close(&self) -> Result<(), Error> {
        self.call(Command::Close).await
    }
}

/// 唯一业务驱动；没有内部 spawn 的业务任务。
pub struct Driver {
    request: OpenRequest,
    commands: mpsc::Receiver<Command>,
    state: Shared,
    lifetime: Option<DriverLifetime>,
    connection: Option<crate::connection::Connection>,
}

// Transferred from the unrun driver into run's outer future, so normal exit,
// cancellation and dropping an unrun driver all close the original state's signals.
struct DriverLifetime(Shared);

impl Drop for DriverLifetime {
    fn drop(&mut self) {
        // Binding first releases the guard before the hook runs; an `if let`
        // temporary would keep it locked in the body.
        let pending = lock(&self.0).finish_driver();
        if let Some(pending) = pending {
            pending.deliver();
        }
    }
}

fn unix_seconds() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
    )
    .unwrap_or(i64::MAX)
}

/// 必须先取得 Observer，再启动 driver，才能看到 Load 响应前的历史回放。
pub fn channel(request: OpenRequest) -> (Session, Observer, Driver) {
    make_channel(request, observe::channel())
}

/// Open a session without a delivery cursor. Use `Session::attach_parked` once
/// a consumer owns it; host input, history and current state stay available.
pub fn headless_channel(request: OpenRequest) -> (Session, Driver) {
    let (session, (), driver) = make_channel(request, (observe::parked(), ()));
    (session, driver)
}

pub(crate) fn probe_channel(request: OpenRequest) -> (Session, Observer, Driver) {
    make_channel(request, observe::probe_channel())
}

fn make_channel<O>(
    request: OpenRequest,
    (events, observer): (observe::Sender, O),
) -> (Session, O, Driver) {
    let (tx, commands) = mpsc::channel(16);
    let (opened, open_result) = watch::channel(None);
    let (completion_changes, completion_receiver) = watch::channel(0);
    let (title_changes, title_receiver) = watch::channel(None);
    let (activity_changes, activity_receiver) = watch::channel(None);
    let (statistics, statistics_receiver) = watch::channel(StatisticsSettlement::default());
    let session_id = match &request.intent {
        Open::New => None,
        Open::Load(id) | Open::Resume(id) | Open::Recover(id) => Some(id.clone()),
    };
    let state = Arc::new(Mutex::new(State {
        instance: NEXT_INSTANCE.fetch_add(1, Ordering::Relaxed),
        session_id,
        ready: false,
        accepting_updates: false,
        resumed_without_history: false,
        finished: false,
        opened,
        open_request: None,
        open_rejection: None,
        initialized: None,
        capabilities: AgentCapabilities::default(),
        config_options: None,
        modes: None,
        active: None,
        last_completed: None,
        completion_changes: Some(completion_changes),
        title_changes: Some(title_changes),
        activity_changes: Some(activity_changes),
        host_instructions: None,
        on_host_context: None,
        completed_compactions: HashSet::new(),
        context_generation: 0,
        on_text_performance: request.on_text_performance.clone(),
        on_statistics_observation: request.on_statistics_observation.clone(),
        statistics,
        next_run: 0,
        allow_once_for_tool: None,
        project_observed_tool_call: None,
        on_permission_cancelled: None,
        permission_sequence: 0,
        permissions: Vec::new(),
        permission_bytes: Arc::new(Semaphore::new(PERMISSION_BYTES)),
        replacement: None,
        stopping_run: None,
        recovery_prompt: None,
        config_pending: false,
        config_reply: None,
        list_reply: None,
        list_pending: false,
        closing: false,
        close_sent: false,
        close_done: false,
        close_error: None,
        reason: None,
        events,
        observation_lost: false,
        wake: Arc::new(Notify::new()),
        server_info: None,
        auth_methods: Vec::new(),
        latest_usage: None,
        latest_cost: None,
        latest_text_performance: None,
        completed_turns: 0,
        updated_at: None,
    }));
    (
        Session {
            state: state.clone(),
            commands: tx,
            opened: open_result,
            completion_changes: completion_receiver,
            title_changes: title_receiver,
            activity_changes: activity_receiver,
            statistics: statistics_receiver,
        },
        observer,
        Driver {
            request,
            commands,
            lifetime: Some(DriverLifetime(state.clone())),
            connection: None,
            state,
        },
    )
}

pub(crate) type Shared = Arc<Mutex<State>>;
pub(crate) fn lock(state: &Shared) -> MutexGuard<'_, State> {
    state.lock().expect("ACP short state callback panicked")
}

struct Active {
    id: RunId,
    host_prompt: bool,
    input_lifetime: CancellationToken,
    waiting_for_host_input: bool,
    summary: String,
    truncated: bool,
    local_stop: Option<LocalStop>,
    started: tokio::time::Instant,
    started_at: SystemTime,
    prompt_text: Option<PromptTextFingerprints>,
    text_characters: Option<u64>,
    model: Option<String>,
    effort: Option<String>,
    tool_names: HashMap<ToolCallId, String>,
    tool_name_order: VecDeque<ToolCallId>,
    tool_name_bytes: usize,
}

impl Active {
    fn text_performance(&self) -> Option<TextPerformance> {
        let characters = self.text_characters.filter(|count| *count > 0)?;
        let response_millis = u64::try_from(self.started.elapsed().as_millis()).ok()?;
        (response_millis > 0 && self.local_stop.is_none()).then_some(TextPerformance {
            characters,
            response_millis,
        })
    }

    fn track_tool_call(
        &mut self,
        tool_call_id: &ToolCallId,
        status: Option<ToolCallStatus>,
        name: Option<&str>,
    ) {
        if matches!(
            status,
            Some(ToolCallStatus::Completed | ToolCallStatus::Failed)
        ) {
            self.remove_tool_name(tool_call_id);
        } else if let Some(name) = name {
            self.record_tool_name(tool_call_id.clone(), name.to_owned());
        }
    }

    fn remove_tool_name(&mut self, tool_call_id: &ToolCallId) {
        if let Some(previous) = self.tool_names.remove(tool_call_id) {
            self.tool_name_bytes = self
                .tool_name_bytes
                .saturating_sub(tool_call_id.0.len().saturating_add(previous.len()));
            self.tool_name_order
                .retain(|existing| existing != tool_call_id);
        }
    }

    fn record_tool_name(&mut self, tool_call_id: ToolCallId, name: String) {
        self.remove_tool_name(&tool_call_id);
        let entry_bytes = tool_call_id.0.len().saturating_add(name.len());
        if entry_bytes > MAX_TRACKED_TOOL_NAME_BYTES {
            return;
        }
        while self.tool_names.len() >= MAX_TRACKED_TOOL_NAMES
            || self.tool_name_bytes.saturating_add(entry_bytes) > MAX_TRACKED_TOOL_NAME_BYTES
        {
            let Some(oldest) = self.tool_name_order.pop_front() else {
                break;
            };
            if let Some(removed) = self.tool_names.remove(&oldest) {
                self.tool_name_bytes = self
                    .tool_name_bytes
                    .saturating_sub(oldest.0.len().saturating_add(removed.len()));
            }
        }
        self.tool_name_bytes += entry_bytes;
        self.tool_name_order.push_back(tool_call_id.clone());
        self.tool_names.insert(tool_call_id, name);
    }

    fn tool_name(&self, tool_call_id: &ToolCallId) -> Option<&str> {
        self.tool_names.get(tool_call_id).map(String::as_str)
    }
}

struct Permission {
    pending: PendingPermission,
    run: RunId,
    responder: Responder<RequestPermissionResponse>,
    position: usize,
    _bytes: OwnedSemaphorePermit,
}

pub(crate) struct State {
    pub(crate) instance: u64,
    pub(crate) session_id: Option<SessionId>,
    ready: bool,
    accepting_updates: bool,
    resumed_without_history: bool,
    pub(crate) finished: bool,
    // DriverLifetime settles pending open and closes completion/title/events even when
    // Session retains this original State after the driver exits or is cancelled.
    opened: watch::Sender<Option<OpenOutcome>>,
    open_request: Option<agent_client_protocol::RawJsonRpcId>,
    open_rejection: Option<agent_client_protocol::Error>,
    initialized: Option<Result<InitializeResponse, agent_client_protocol::Error>>,
    capabilities: AgentCapabilities,
    config_options: Option<Vec<SessionConfigOption>>,
    modes: Option<SessionModeState>,
    active: Option<Active>,
    last_completed: Option<Completed>,
    completion_changes: Option<watch::Sender<u64>>,
    title_changes: Option<watch::Sender<Option<SessionTitleUpdate>>>,
    activity_changes: Option<watch::Sender<Option<PromptActivity>>>,
    host_instructions: Option<HostInstructionsSnapshot>,
    on_host_context: Option<OnHostContext>,
    completed_compactions: HashSet<CompactionId>,
    context_generation: u64,
    on_text_performance: Option<OnTextPerformance>,
    on_statistics_observation: Option<OnStatisticsObservation>,
    /// Statistics hook settlement: claims are counted under this lock and
    /// completions are published by the delivering task; see [`PendingStatistics`].
    statistics: watch::Sender<StatisticsSettlement>,
    next_run: u64,
    allow_once_for_tool: Option<AllowOnceForTool>,
    project_observed_tool_call: Option<ProjectObservedToolCall>,
    on_permission_cancelled: Option<OnPermissionCancelled>,
    permission_sequence: u64,
    permissions: Vec<Permission>,
    permission_bytes: Arc<Semaphore>,
    replacement: Option<Replacement>,
    stopping_run: Option<RunId>,
    recovery_prompt: Option<(RunId, bool)>,
    config_pending: bool,
    config_reply: Option<ReplySlot<()>>,
    list_reply: Option<ReplySlot<ListSessionsResponse>>,
    list_pending: bool,
    closing: bool,
    close_sent: bool,
    close_done: bool,
    pub(crate) close_error: Option<Error>,
    reason: Option<ExitReason>,
    events: observe::Sender,
    observation_lost: bool,
    wake: Arc<Notify>,
    server_info: Option<Implementation>,
    auth_methods: Vec<crate::auth::AuthMethod>,
    latest_usage: Option<UsageSnapshot>,
    latest_cost: Option<CostSnapshot>,
    latest_text_performance: Option<TimedTextPerformance>,
    completed_turns: u64,
    updated_at: Option<i64>,
}

impl State {
    fn publish_activity(&self) {
        let activity = self
            .active
            .as_ref()
            .filter(|_| !self.closing && !self.finished)
            .map(|active| {
                if active.local_stop.is_some() {
                    PromptActivity::Cancelling
                } else if !self.permissions.is_empty()
                    || (active.waiting_for_host_input
                        && !active.input_lifetime.is_cancelled()
                        && self.events.gap().is_none())
                {
                    PromptActivity::WaitingInteraction
                } else {
                    PromptActivity::Running
                }
            });
        let activity = activity.or_else(|| {
            self.stopping_run
                .filter(|_| !self.closing && !self.finished)
                .map(|_| PromptActivity::Cancelling)
        });
        if let Some(changes) = &self.activity_changes {
            changes.send_if_modified(|previous| {
                if *previous == activity {
                    return false;
                }
                *previous = activity;
                true
            });
        }
    }

    /// 账户撤代的同步准入闸门；驱动随后发送自身取消并等待真实尾部，不排空其他成员。
    pub(crate) fn revoke(&mut self) {
        if self.finished {
            return;
        }
        self.closing = true;
        self.reason.get_or_insert(ExitReason::Closed);
        self.settle_open(Err(Error::Closed));
        self.cancel_prompt_input();
        self.cancel_permissions();
        if let Some(replacement) = self.replacement.take() {
            replacement.reject(Error::Closed);
        }
        self.wake.notify_one();
    }

    /// Settles the driver once. Returns the [`SessionClosed`] observation to
    /// deliver after the lock is released when a prompt never got a result.
    fn finish_driver(&mut self) -> Option<PendingStatistics> {
        if self.finished {
            return None;
        }
        self.settle_open(Err(Error::Closed));
        let failure = self
            .opened
            .borrow()
            .as_ref()
            .and_then(OpenOutcome::error)
            .cloned();
        if let Some(error) = failure {
            self.emit(Event::Failed(error));
        }
        let closed = self.active.as_ref().map(|run| {
            let reason = match &self.reason {
                Some(ExitReason::Closed) => SessionCloseReason::Closed,
                Some(ExitReason::IncomingClosed) => SessionCloseReason::IncomingClosed,
                // An open failure cannot leave an admitted prompt behind; this
                // only covers a driver that ended without recording a reason.
                None | Some(ExitReason::OpenFailed(_)) => SessionCloseReason::DriverEnded,
            };
            self.pending(|| {
                StatisticsObservation::SessionClosed(SessionClosed {
                    run: run.id,
                    started_at: run.started_at,
                    model: run.model.clone(),
                    effort: run.effort.clone(),
                    reason,
                    cancel_requested: run.local_stop.is_some(),
                    closed_at: SystemTime::now(),
                })
            })
        });
        self.finished = true;
        self.closing = true;
        self.ready = false;
        self.cancel_prompt_input();
        self.cancel_permissions();
        if let Some(reply) = self.config_reply.take() {
            deliver(&reply, Err(Error::Closed));
        }
        if let Some(reply) = self.list_reply.take() {
            deliver(&reply, Err(Error::Closed));
        }
        if let Some(replacement) = self.replacement.take() {
            replacement.reject(Error::Closed);
        }
        self.completion_changes.take();
        self.title_changes.take();
        self.activity_changes.take();
        self.events.close();
        // Only after the terminal above was claimed: settlement requires a
        // finished driver with nothing in flight.
        self.statistics
            .send_modify(|settlement| settlement.finished = true);
        closed.flatten()
    }

    fn cancel_prompt_input(&self) {
        if let Some(active) = &self.active {
            active.input_lifetime.cancel();
        }
    }

    fn settle_open(&self, result: Result<Arc<NewSessionResponse>, Error>) {
        let result = match (result, &self.open_rejection) {
            (Ok(response), _) => OpenOutcome::Opened(response),
            (Err(_), Some(error)) => OpenOutcome::ExplicitlyRejected(error.clone().into()),
            (Err(error), None) if self.open_request.is_some() => OpenOutcome::Unknown(error),
            (Err(error), None) => OpenOutcome::NotDispatched(error),
        };
        self.opened.send_if_modified(|current| {
            match (&*current, &result) {
                (None, _)
                | (
                    Some(OpenOutcome::Unknown(_)),
                    OpenOutcome::Opened(_) | OpenOutcome::ExplicitlyRejected(_),
                ) => {}
                _ => return false,
            };
            *current = Some(result);
            true
        });
    }

    pub(crate) fn observe_open_rejection(
        &mut self,
        id: &agent_client_protocol::RawJsonRpcId,
        error: &agent_client_protocol::Error,
    ) {
        if self.open_request.as_ref() == Some(id) {
            self.open_rejection = Some(error.clone());
        }
    }

    pub(crate) fn observe_late_open(&self, response: &NewSessionResponse) {
        if self.open_request.is_some() {
            self.settle_open(Ok(Arc::new(response.clone())));
        }
    }

    /// Builds the hook invocation for a fact observed under the lock and
    /// counts it in flight until delivered or dropped. The observation is only
    /// constructed when a hook is installed.
    fn pending(
        &self,
        observation: impl FnOnce() -> StatisticsObservation,
    ) -> Option<PendingStatistics> {
        let observer = self.on_statistics_observation.clone()?;
        self.statistics
            .send_modify(|settlement| settlement.in_flight += 1);
        Some(PendingStatistics {
            settlement: self.statistics.clone(),
            observer,
            observation: Some(observation()),
        })
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            session_id: self.session_id.clone(),
            capabilities: self.capabilities.clone(),
            ready: self.ready,
            resumed_without_history: self.resumed_without_history,
            closing: self.closing,
            config_pending: self.config_pending,
            config_options: self.config_options.clone(),
            modes: self.modes.clone(),
            active_run: self.active.as_ref().map(|run| run.id),
            stopping_run: self.stopping_run,
            last_completed: self.last_completed.clone(),
            host_instructions: self.host_instructions.clone(),
            observation_gap: self.events.gap(),
            server_info: self.server_info.clone(),
            auth_methods: self.auth_methods.clone(),
            latest_usage: self.latest_usage,
            latest_cost: self.latest_cost.clone(),
            latest_text_performance: self.latest_text_performance,
            completed_turns: self.completed_turns,
            updated_at: self.updated_at,
        }
    }

    fn ready(&self) -> Result<SessionId, Error> {
        if self.closing {
            return Err(Error::Closed);
        }
        if !self.ready {
            return Err(Error::NotReady);
        }
        self.session_id.clone().ok_or(Error::NotReady)
    }

    /// Applies one peer notification. Returns the statistics hook invocation
    /// that the caller must deliver after releasing the session lock.
    pub(crate) fn update(
        &mut self,
        mut notification: SessionNotification,
    ) -> Option<PendingStatistics> {
        if self.finished
            || !self.accepting_updates
            || self.session_id.as_ref() != Some(&notification.session_id)
        {
            return None;
        }
        let mut text_performance = None;
        let mut pending = None;
        match &notification.update {
            SessionUpdate::CompactionUpdate(update)
                if update.status == CompactionStatus::Completed
                    && self
                        .completed_compactions
                        .insert(update.compaction_id.clone()) =>
            {
                self.context_generation += 1;
                if let Some(instructions) = &mut self.host_instructions {
                    instructions.sent = false;
                    instructions.delivery = HostInstructionsDelivery::PromptAssistantContext;
                }
                if let Some(notify) = &mut self.on_host_context {
                    notify(HostContextEvent::Compacted);
                }
            }
            SessionUpdate::SessionInfoUpdate(update) if !self.closing => {
                let title = match &update.title {
                    MaybeUndefined::Undefined => None,
                    MaybeUndefined::Null => Some(SessionTitleUpdate::Clear),
                    MaybeUndefined::Value(title) => Some(SessionTitleUpdate::Set(title.clone())),
                };
                if let (Some(sender), Some(title)) = (&self.title_changes, title) {
                    sender.send_replace(Some(title));
                }
            }
            SessionUpdate::ConfigOptionUpdate(update) => {
                self.config_options = Some(update.config_options.clone());
                self.updated_at = Some(unix_seconds());
            }
            SessionUpdate::CurrentModeUpdate(update) if self.config_options.is_none() => {
                if let Some(modes) = &mut self.modes {
                    modes.current_mode_id = update.current_mode_id.clone();
                    self.updated_at = Some(unix_seconds());
                }
            }
            SessionUpdate::UsageUpdate(usage) => {
                let now = unix_seconds();
                let snapshot = UsageSnapshot {
                    used: usage.used,
                    size: usage.size,
                    updated_at: now,
                };
                self.latest_usage = Some(snapshot);
                let mut cost = None;
                if let Some(reported) = &usage.cost
                    && reported.amount.is_finite()
                    && reported.amount >= 0.0
                {
                    cost = Some(CostSnapshot {
                        amount: reported.amount,
                        currency: reported.currency.clone(),
                        updated_at: now,
                    });
                }
                if let Some(cost) = &cost {
                    self.latest_cost = Some(cost.clone());
                }
                let run = self.active.as_ref().map(|run| run.id);
                pending = self.pending(|| {
                    StatisticsObservation::UsageUpdate(UsageObservation {
                        run,
                        usage: snapshot,
                        cost,
                    })
                });
                self.updated_at = Some(now);
            }
            SessionUpdate::AgentMessageChunk(chunk) => {
                if let Some(run) = &mut self.active {
                    match &chunk.content {
                        ContentBlock::Text(text)
                            if !text.text.is_empty()
                                && text
                                    .annotations
                                    .as_ref()
                                    .and_then(|annotations| annotations.audience.as_ref())
                                    .is_none_or(|audience| audience.contains(&Role::User)) =>
                        {
                            run.text_characters = run.text_characters.and_then(|count| {
                                count.checked_add(text.text.chars().count() as u64)
                            });
                            if let Some(performance) = run.text_performance() {
                                let now = unix_seconds();
                                let evidence = TimedTextPerformance {
                                    run: run.id,
                                    performance,
                                    updated_at: now,
                                };
                                self.latest_text_performance = Some(evidence);
                                text_performance = Some(evidence);
                                self.updated_at = Some(now);
                            }
                        }
                        ContentBlock::Text(_) => {}
                        _ => run.text_characters = None,
                    }
                }
                if let Some(evidence) = text_performance {
                    pending = self.pending(|| StatisticsObservation::TextProgress(evidence));
                }
                if let (Some(run), ContentBlock::Text(text)) = (&mut self.active, &chunk.content)
                    && !run.truncated
                {
                    let remaining = SUMMARY_LIMIT - run.summary.len();
                    let mut end = text.text.len().min(remaining);
                    while !text.text.is_char_boundary(end) {
                        end -= 1;
                    }
                    run.summary.push_str(&text.text[..end]);
                    run.truncated |= end != text.text.len();
                }
            }
            SessionUpdate::ToolCall(call) => {
                if let Some(run) = &mut self.active {
                    run.text_characters = None;
                    run.track_tool_call(
                        &call.tool_call_id,
                        Some(call.status),
                        call.name.as_deref(),
                    );
                }
            }
            SessionUpdate::ToolCallUpdate(update) => {
                if let Some(run) = &mut self.active {
                    run.text_characters = None;
                    run.track_tool_call(
                        &update.tool_call_id,
                        update.fields.status,
                        update.fields.name.as_deref(),
                    );
                }
            }
            _ => {}
        }
        let run = self.tool_observation_run();
        let projected = self
            .project_observed_tool_call
            .as_mut()
            .is_some_and(|project| match &mut notification.update {
                SessionUpdate::ToolCall(call) => project(run, ObservedToolCall::Call(call)),
                SessionUpdate::ToolCallUpdate(update) => {
                    project(run, ObservedToolCall::Update(update))
                }
                _ => false,
            });
        if projected {
            notification.meta = None;
        }
        self.events
            .update(notification, text_performance, projected);
        if self.events.gap().is_some() {
            self.lose_observation();
        }
        pending
    }

    fn tool_observation_run(&self) -> Option<RunId> {
        self.active
            .as_ref()
            .map(|run| run.id)
            .or_else(|| self.last_completed.as_ref().map(|completed| completed.run))
    }

    pub(crate) fn setup(
        &mut self,
        result: Result<NewSessionResponse, agent_client_protocol::Error>,
    ) {
        if self.finished {
            return;
        }
        match result {
            Ok(response) => {
                // New acquires its real ID only here, in the ordered result callback.
                self.session_id = Some(response.session_id.clone());
                self.config_options = response.config_options.clone();
                self.modes = response.modes.clone();
                self.ready = true;
                if let Some(instructions) = &mut self.host_instructions
                    && matches!(
                        instructions.delivery,
                        HostInstructionsDelivery::SystemPromptAppend
                            | HostInstructionsDelivery::AntigravitySystemPromptAppend
                    )
                {
                    instructions.sent = true;
                }
                self.updated_at = Some(unix_seconds());
                self.settle_open(Ok(Arc::new(response.clone())));
                if self.closing {
                    self.wake.notify_one();
                    return;
                }
                self.emit(Event::Ready(response));
            }
            Err(error) => self.fail_open(error.into()),
        }
        self.wake.notify_one();
    }

    pub(crate) fn fail_open(&mut self, error: Error) {
        if self.finished {
            return;
        }
        self.accepting_updates = false;
        self.settle_open(Err(error.clone()));
        self.reason.get_or_insert(ExitReason::OpenFailed(error));
        self.close_done = true;
        self.wake.notify_one();
    }

    fn cancel_permissions(&mut self) {
        for permission in self.permissions.drain(..) {
            self.events.retire_permission(permission.position);
            if let Some(on_cancelled) = &self.on_permission_cancelled {
                on_cancelled(permission.pending.id);
            }
            if let Err(error) = permission.responder.respond(RequestPermissionResponse::new(
                RequestPermissionOutcome::Cancelled,
            )) {
                self.close_error.get_or_insert(error.into());
            }
        }
        self.publish_activity();
    }

    fn lose_observation(&mut self) {
        if !std::mem::replace(&mut self.observation_lost, true) {
            self.cancel_prompt_input();
            if let Some(active) = &mut self.active {
                active.waiting_for_host_input = false;
            }
            self.cancel_permissions();
        }
    }

    fn renew_input_after_observation_loss(&mut self) {
        self.lose_observation();
        self.observation_lost = false;
        if let Some(active) = self
            .active
            .as_mut()
            .filter(|active| active.local_stop.is_none())
        {
            // Old interaction claims remain cancelled; a new window can admit input.
            active.input_lifetime = CancellationToken::new();
        }
    }

    fn emit(&mut self, event: Event) {
        if self.events.send(event, None).is_none() {
            self.lose_observation();
        }
    }

    fn reply_permission(
        &mut self,
        responder: Responder<RequestPermissionResponse>,
        outcome: RequestPermissionOutcome,
    ) {
        if let Err(error) = responder.respond(RequestPermissionResponse::new(outcome)) {
            self.close_error.get_or_insert(error.into());
        }
    }

    fn cancel_manual_permission(
        &mut self,
        id: PermissionId,
        responder: Responder<RequestPermissionResponse>,
    ) {
        if let Some(on_cancelled) = &self.on_permission_cancelled {
            on_cancelled(id);
        }
        self.reply_permission(responder, RequestPermissionOutcome::Cancelled);
    }

    fn automatic_permission_option(
        &self,
        request: &RequestPermissionRequest,
    ) -> Option<PermissionOptionId> {
        let matches_tool = self.allow_once_for_tool.as_ref()?;
        let name = request.tool_call.fields.name.as_deref().or_else(|| {
            self.active
                .as_ref()
                .and_then(|run| run.tool_name(&request.tool_call.tool_call_id))
        });
        if !matches_tool(PermissionToolCall {
            name,
            wrapped_mcp: wrapped_mcp_target(request),
            meta: request.tool_call.meta.as_ref(),
        }) {
            return None;
        }
        let mut allow_once = request
            .options
            .iter()
            .filter(|option| option.kind == PermissionOptionKind::AllowOnce);
        let selected = allow_once.next()?;
        let ambiguous_id = request
            .options
            .iter()
            .filter(|option| option.option_id == selected.option_id)
            .nth(1)
            .is_some();
        (allow_once.next().is_none() && !ambiguous_id).then(|| selected.option_id.clone())
    }

    pub(crate) fn permission(
        &mut self,
        mut request: RequestPermissionRequest,
        responder: Responder<RequestPermissionResponse>,
    ) {
        if self.session_id.as_ref() == Some(&request.session_id)
            && let Some(run) = &mut self.active
        {
            run.text_characters = None;
        }
        let observable = self.events.gap().is_none();
        if !observable {
            self.cancel_permissions();
        }
        let run = self
            .active
            .as_ref()
            .filter(|run| run.local_stop.is_none())
            .map(|run| run.id);
        let Some(run) = run.filter(|_| {
            observable
                && !self.closing
                && !self.finished
                && self.session_id.as_ref() == Some(&request.session_id)
        }) else {
            self.reply_permission(responder, RequestPermissionOutcome::Cancelled);
            return;
        };
        if let Some(run) = &mut self.active {
            run.track_tool_call(
                &request.tool_call.tool_call_id,
                request.tool_call.fields.status,
                request.tool_call.fields.name.as_deref(),
            );
        }
        let automatic_option = self.automatic_permission_option(&request);
        let observation_run = self.tool_observation_run();
        if let Some(project) = self.project_observed_tool_call.as_mut()
            && project(
                observation_run,
                ObservedToolCall::Update(&mut request.tool_call),
            )
        {
            request.meta = None;
        }
        if let Some(option) = automatic_option {
            self.reply_permission(
                responder,
                RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(option)),
            );
            return;
        }
        self.permission_sequence += 1;
        let id = PermissionId {
            instance: self.instance,
            sequence: self.permission_sequence,
        };
        if self.permissions.len() >= PERMISSIONS {
            self.cancel_manual_permission(id, responder);
            return;
        }

        // The responder projection and the queued observation have separate
        // charges. Preserve the input only if both copies fit; otherwise keep
        // the original summary admission policy so a decision is still possible.
        let fields = &request.tool_call.fields;
        let mut summary = ToolCallUpdateFields::new();
        summary.name = fields.name.clone();
        summary.title = fields.title.clone();
        summary.kind = fields.kind;
        summary.status = fields.status;
        let mut pending_request = RequestPermissionRequest::new(
            request.session_id.clone(),
            ToolCallUpdate::new(request.tool_call.tool_call_id.clone(), summary),
            request.options.clone(),
        );
        let identity_bytes = match responder.raw_id() {
            agent_client_protocol::RawJsonRpcId::Str(id) => id.len(),
            _ => 0,
        };
        let option_id_bytes = request.options.iter().fold(0usize, |bytes, option| {
            bytes.saturating_add(option.option_id.0.len())
        });
        let permits = message_size(&pending_request)
            .ok()
            .zip(message_size(&request).ok())
            .and_then(|(retained, size)| {
                let retained = retained
                    .saturating_add(std::mem::size_of::<Permission>())
                    .saturating_add(
                        pending_request
                            .options
                            .capacity()
                            .saturating_mul(std::mem::size_of::<PermissionOption>()),
                    )
                    .saturating_add(responder.method().len())
                    .saturating_add(identity_bytes);
                // Option IDs share their underlying storage with the summary.
                let queued = size
                    .saturating_sub(option_id_bytes)
                    .saturating_add(std::mem::size_of::<Event>());
                let total = retained.saturating_add(queued);
                if total > PERMISSION_BYTES {
                    return None;
                }
                let mut permit = self
                    .permission_bytes
                    .clone()
                    .try_acquire_many_owned(total as u32)
                    .ok()?;
                let delivery = permit.split(queued).expect("queued permission budget");
                Some((permit, delivery))
            });
        let Some((mut permit, delivery)) = permits else {
            self.cancel_manual_permission(id, responder);
            return;
        };
        if let Some(raw_input) = &fields.raw_input {
            // Added field in the already nonempty serialized toolCall object.
            let bytes = raw_input
                .to_string()
                .len()
                .saturating_add(r#","rawInput":"#.len());
            if bytes <= self.permission_bytes.available_permits()
                && let Ok(input_permit) = self
                    .permission_bytes
                    .clone()
                    .try_acquire_many_owned(bytes as u32)
            {
                permit.merge(input_permit);
                pending_request.tool_call.fields.raw_input = Some(raw_input.clone());
            }
        }
        if let Some(position) = self
            .events
            .send(Event::Permission { id, request }, Some(delivery))
        {
            self.permissions.push(Permission {
                pending: PendingPermission {
                    id,
                    request: Arc::new(pending_request),
                },
                run,
                responder,
                position,
                _bytes: permit,
            });
            self.publish_activity();
        } else {
            self.lose_observation();
            self.cancel_manual_permission(id, responder);
        }
    }
}

fn message_size(message: &impl JsonRpcMessage) -> Result<usize, agent_client_protocol::Error> {
    message
        .to_untyped_message()
        .map(|value| value.params.to_string().len())
}

impl Driver {
    /// 租用已登记的账户连接；只驱动自身 session，不排空共享 SDK。
    pub async fn run(mut self, shared: crate::connection::Connection) -> Exit {
        let _lifetime = self.lifetime.take();
        let state = self.state.clone();
        self.connection = Some(shared.clone());
        let (closing, mut deadline) = watch::channel(None);
        let drive = async {
            let ready = loop {
                tokio::select! {
                    result = shared.ready() => break result?,
                    command = self.commands.recv() => {
                        match command {
                            Some(Command::Close(reply)) => { let _ = reply.send(Ok(())); return Ok(()); }
                            None => return Ok(()),
                            Some(command) => reject_unready(command),
                        }
                    }
                }
            };
            let _lease = shared.lease()?;
            let _registration = shared.register(state.clone())?;
            lock(&state).initialized = Some(Ok(ready.initialize));
            self.drive(ready.sdk, closing, shared.clone())
                .await
                .map_err(Error::from)
        };
        tokio::pin!(drive);
        let expires = async {
            loop {
                let value = *deadline.borrow_and_update();
                if let Some(at) = value {
                    tokio::time::sleep_until(at).await;
                    return;
                }
                if deadline.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        };
        let (cleanup_timed_out, failure) = tokio::select! {
            result = &mut drive => (false, result.err()),
            () = expires => (true, None),
        };
        let sdk_error = failure.as_ref().and_then(|error| match error {
            Error::Rpc(error) => Some(error.clone()),
            _ => None,
        });
        let mut state = lock(&state);
        if !state.ready && !matches!(state.reason, Some(ExitReason::OpenFailed(_))) {
            let error = failure.unwrap_or(Error::Closed);
            state.settle_open(Err(error.clone()));
            if state.reason.is_none() {
                state.reason = Some(ExitReason::OpenFailed(error));
            }
        }
        let pending = state.finish_driver();
        let exit = Exit {
            reason: state.reason.clone().unwrap_or(ExitReason::IncomingClosed),
            close_error: state.close_error.clone(),
            sdk_error,
            sdk_finished: false,
            cleanup_timed_out,
            unfinished_prompt: state.active.as_ref().map(|run| run.id),
            unfinished_controls: state.config_pending
                || state.list_pending
                || (state.close_sent && !state.close_done),
            observation_gap: state.events.gap(),
            last_completed: state.last_completed.clone(),
            auth_methods: state.auth_methods.clone(),
            server_info: state.server_info.clone(),
        };
        drop(state);
        if let Some(pending) = pending {
            pending.deliver();
        }
        exit
    }

    async fn drive(
        mut self,
        connection: ConnectionTo<Agent>,
        closing: watch::Sender<Option<tokio::time::Instant>>,
        shared: crate::connection::Connection,
    ) -> Result<(), agent_client_protocol::Error> {
        let state = self.state.clone();
        let wake = lock(&state).wake.clone();
        let mut preparing: Option<OpenSetupFuture> = None;
        let mut cleaning_run: Option<RunCleanup> = None;
        let mut stop_deadline = None;
        loop {
            let mut prepare_capabilities = None;
            let observation_lost;
            let mut replacement_cancellation = None;
            let mut pending_statistics = Vec::new();
            {
                let mut owner = lock(&state);
                if let Some(initialize) = owner.initialized.take() {
                    match initialize {
                        Ok(initialize) if initialize.protocol_version == ProtocolVersion::V1 => {
                            owner.auth_methods =
                                crate::auth::declared_methods(&initialize.auth_methods);
                            owner.server_info = initialize.agent_info;
                            owner.capabilities = initialize.agent_capabilities;
                            owner.updated_at = Some(unix_seconds());
                            if self.request.expected_server_version.as_ref().is_some_and(
                                |expected| {
                                    owner.server_info.as_ref().map(|info| &info.version)
                                        != Some(expected)
                                },
                            ) {
                                owner.fail_open(Error::ServerVersionMismatch);
                            } else if !owner.closing {
                                let capabilities = owner.capabilities.clone();
                                let server_info = owner.server_info.clone();
                                owner.emit(Event::Initialized {
                                    capabilities: Box::new(capabilities.clone()),
                                    server_info,
                                });
                                owner.accepting_updates = true;
                                prepare_capabilities = Some(capabilities);
                            } else {
                                owner.close_done = true;
                            }
                        }
                        Ok(_) => owner.fail_open(Error::UnsupportedVersion),
                        Err(error) => owner.fail_open(error.into()),
                    }
                }
                if matches!(owner.reason, Some(ExitReason::OpenFailed(_))) {
                    break;
                }
                if owner.active.is_none()
                    && cleaning_run.is_none()
                    && let Some(run) = owner.stopping_run.take()
                {
                    stop_deadline = None;
                    owner.emit(Event::RunStopping {
                        run,
                        stopping: false,
                    });
                    owner.publish_activity();
                }
                if !owner.closing && owner.stopping_run.is_some() && stop_deadline.is_none() {
                    stop_deadline =
                        Some(tokio::time::Instant::now() + self.request.cleanup.duration());
                }
                if owner.closing {
                    stop_deadline = None;
                    // No lifecycle request has been sent while preparation is pending.
                    // Drop the host future, but retain the normal SDK cleanup path.
                    if preparing.take().is_some() || prepare_capabilities.take().is_some() {
                        owner.close_done = true;
                    }
                    closing.send_replace(Some(self.request.cleanup.deadline()));
                    if let Some(run) = owner
                        .active
                        .as_ref()
                        .filter(|run| run.local_stop.is_none())
                        .map(|run| run.id)
                        && let Err(error) =
                            cancel_owned_run(&connection, &mut owner, run, LocalStop::Closing)
                    {
                        owner.close_error.get_or_insert(error);
                    }
                    if owner.ready && !owner.close_sent && owner.active.is_none() {
                        self.close_peer(&connection, &mut owner);
                    }
                    if owner.close_done && owner.active.is_none() {
                        break;
                    }
                } else if owner.replacement.is_some() {
                    if owner.active.is_none() && cleaning_run.is_none() {
                        let replacement = owner.replacement.take().expect("pending replacement");
                        replacement.prompt.start(
                            &connection,
                            &state,
                            &mut owner,
                            PromptOrigin::User(replacement.admission),
                            &mut pending_statistics,
                        );
                    } else {
                        replacement_cancellation = owner
                            .replacement
                            .as_ref()
                            .and_then(|pending| pending.admission.as_ref())
                            .map(|admission| admission.cancellation.clone());
                    }
                }
                if owner.events.gap().is_some() {
                    owner.lose_observation();
                }
                observation_lost = (!owner.observation_lost).then(|| owner.events.invalidated());
            }
            for pending in pending_statistics {
                pending.deliver();
            }
            if let Some(capabilities) = prepare_capabilities {
                preparing = Some(match self.request.prepare.take() {
                    Some(prepare) => prepare(capabilities),
                    None => Box::pin(async { Ok(OpenSetup::default()) }),
                });
            }
            let watch_observation = observation_lost.is_some();
            let watch_replacement_cancellation = replacement_cancellation.is_some();
            tokio::select! {
                () = async { tokio::time::sleep_until(stop_deadline.expect("guarded stop deadline")).await },
                    if stop_deadline.is_some() => {
                    let mut owner = lock(&state);
                    let error = Error::Preparation("ACP prompt cancellation did not settle within the cleanup budget".into());
                    if let Some(replacement) = owner.replacement.take() {
                        replacement.reject(error.clone());
                    }
                    owner.close_error.get_or_insert(error);
                    // Normal close retains the original cleanup future. A timeout cannot
                    // authorize a successor or report that remote work has stopped.
                    begin_close(&connection, &mut owner);
                }
                result = async { cleaning_run.as_mut().expect("guarded cleanup").await },
                    if cleaning_run.is_some() => {
                    cleaning_run = None;
                    if let Err(error) = result {
                        let mut owner = lock(&state);
                        if let Some(replacement) = owner.replacement.take() {
                            replacement.reject(error.clone());
                        }
                        // Unconfirmed retirement is not permission to start another run.
                        owner.close_error.get_or_insert(error);
                        begin_close(&connection, &mut owner);
                    }
                }
                () = async { replacement_cancellation.expect("guarded cancellation").cancelled().await },
                    if watch_replacement_cancellation => {
                    if let Some(replacement) = lock(&state).replacement.take() {
                        replacement.reject(Error::Cancelled);
                    }
                }
                result = async { preparing.as_mut().expect("guarded preparation").await },
                    if preparing.is_some() => {
                    preparing = None;
                    let mut owner = lock(&state);
                    match result {
                        Ok(setup) => self.open(&connection, &mut owner, setup),
                        Err(error) => owner.fail_open(error),
                    }
                }
                () = async { observation_lost.expect("guarded observation").await },
                    if watch_observation => {}
                () = shared.cancelled(), if !lock(&state).closing => {
                    begin_close(&connection, &mut lock(&state));
                }
                () = connection.incoming_closed() => {
                    let mut owner = lock(&state);
                    if !matches!(owner.reason, Some(ExitReason::OpenFailed(_))) {
                        owner.reason = Some(ExitReason::IncomingClosed);
                    }
                    break;
                }
                () = wake.notified() => {}
                command = self.commands.recv() => {
                    let mut pending_statistics = Vec::new();
                    {
                        let mut owner = lock(&state);
                        if let Some(command) = command {
                            self.command(
                                &connection, &mut owner, command, &mut pending_statistics,
                                &mut cleaning_run,
                            );
                        } else {
                            begin_close(&connection, &mut owner);
                        }
                    }
                    for pending in pending_statistics {
                        pending.deliver();
                    }
                }
            }
        }
        if let Some(cleanup) = cleaning_run {
            // Once we cancelled the old run, settle its host cleanup even if
            // the peer shuts down before replying. The driver's normal cleanup
            // deadline still bounds the wait, and no replacement can start here.
            closing.send_if_modified(|deadline| {
                if deadline.is_some() {
                    return false;
                }
                *deadline = Some(self.request.cleanup.deadline());
                true
            });
            if let Err(error) = cleanup.await {
                lock(&state).close_error.get_or_insert(error);
            }
        }
        Ok(())
    }

    fn open(&self, connection: &ConnectionTo<Agent>, owner: &mut State, setup: OpenSetup) {
        if owner.closing {
            return;
        }
        if !owner.capabilities.mcp_capabilities.http
            && setup
                .mcp_servers
                .iter()
                .any(|server| matches!(server, McpServer::Http(_)))
        {
            owner.fail_open(Error::Unsupported);
            return;
        }
        owner.allow_once_for_tool = setup.allow_once_for_tool;
        owner.project_observed_tool_call = setup.project_observed_tool_call;
        owner.on_permission_cancelled = setup.on_permission_cancelled;
        owner.on_host_context = setup.on_host_context;
        let append = owner
            .capabilities
            .session_capabilities
            .system_prompt
            .is_some();
        // Antigravity retains and stacks append on load (verified with agy 1.5.25).
        // Reopening must use a fresh prompt prefix rather than stacking another append.
        let private_append = !append
            && matches!(self.request.intent, Open::New)
            && owner
                .capabilities
                .meta
                .as_ref()
                .and_then(|meta| meta.get("antigravity"))
                .and_then(|value| value.pointer("/systemPrompt/append"))
                .and_then(serde_json::Value::as_bool)
                == Some(true);
        owner.host_instructions = setup
            .instructions
            .filter(|text| !text.is_empty())
            .map(|text| HostInstructionsSnapshot {
                text: text.into(),
                delivery: if append {
                    HostInstructionsDelivery::SystemPromptAppend
                } else if private_append {
                    HostInstructionsDelivery::AntigravitySystemPromptAppend
                } else {
                    HostInstructionsDelivery::PromptAssistantContext
                },
                sent: false,
            });
        let system_prompt =
            owner
                .host_instructions
                .as_ref()
                .filter(|_| append)
                .map(|instructions| {
                    SystemPrompt::new(vec![ContentBlock::Text(TextContent::new(
                        instructions.text.as_ref(),
                    ))])
                    .mode(SystemPromptMode::Append)
                });
        let meta = owner
            .host_instructions
            .as_ref()
            .filter(|_| private_append)
            .map(|instructions| {
                Meta::from_iter([(
                    "antigravity".into(),
                    serde_json::json!({"systemPrompt": {"append": instructions.text.as_ref()}}),
                )])
            });
        let state = self.state.clone();
        let account = self.connection.clone().expect("registered connection");
        let cwd = &self.request.cwd;
        let result = match &self.request.intent {
            Open::New => {
                let request = connection.prepare_request(
                    NewSessionRequest::new(cwd)
                        .mcp_servers(setup.mcp_servers)
                        .system_prompt(system_prompt)
                        .meta(meta),
                );
                owner.open_request = Some(request.raw_id().clone());
                let result = request.on_receiving_result(async move |result| {
                    account.setup(&state, result);
                    Ok(())
                });
                if result.is_err() {
                    // The SDK guarantees failure to register the callback does not publish.
                    owner.open_request = None;
                }
                result
            }
            Open::Load(id) | Open::Recover(id) if owner.capabilities.load_session => {
                let id = id.clone();
                connection
                    .prepare_request(
                        LoadSessionRequest::new(id.clone(), cwd)
                            .mcp_servers(setup.mcp_servers)
                            .system_prompt(system_prompt),
                    )
                    .on_receiving_result(async move |result| {
                        account.setup(
                            &state,
                            result.map(|r| {
                                NewSessionResponse::new(id)
                                    .config_options(r.config_options)
                                    .modes(r.modes)
                                    .meta(r.meta)
                            }),
                        );
                        Ok(())
                    })
            }
            Open::Resume(id) | Open::Recover(id)
                if owner.capabilities.session_capabilities.resume.is_some() =>
            {
                let id = id.clone();
                let result = connection
                    .prepare_request(
                        ResumeSessionRequest::new(id.clone(), cwd)
                            .mcp_servers(setup.mcp_servers)
                            .system_prompt(system_prompt),
                    )
                    .on_receiving_result(async move |result| {
                        account.setup(
                            &state,
                            result.map(|r| {
                                NewSessionResponse::new(id)
                                    .config_options(r.config_options)
                                    .modes(r.modes)
                                    .meta(r.meta)
                            }),
                        );
                        Ok(())
                    });
                owner.resumed_without_history = result.is_ok();
                result
            }
            _ => {
                owner.fail_open(Error::Unsupported);
                return;
            }
        };
        if let Err(error) = result {
            owner.fail_open(error.into());
        }
    }

    fn close_peer(&self, connection: &ConnectionTo<Agent>, owner: &mut State) {
        owner.close_sent = true;
        if owner.capabilities.session_capabilities.close.is_none() {
            owner.close_error = Some(Error::Unsupported);
            owner.close_done = true;
            return;
        }
        let state = self.state.clone();
        let result = connection
            .prepare_request(CloseSessionRequest::new(
                owner.session_id.clone().expect("ready session"),
            ))
            .on_receiving_result(async move |result| {
                let mut state = lock(&state);
                if let Err(error) = result {
                    state.close_error = Some(error.into());
                }
                state.close_done = true;
                state.wake.notify_one();
                Ok(())
            });
        if let Err(error) = result {
            owner.close_error = Some(error.into());
            owner.close_done = true;
        }
    }

    fn command(
        &self,
        connection: &ConnectionTo<Agent>,
        owner: &mut State,
        command: Command,
        pending_statistics: &mut Vec<PendingStatistics>,
        cleaning_run: &mut Option<RunCleanup>,
    ) {
        match command {
            Command::Close(reply) => {
                begin_close(connection, owner);
                let _ = reply.send(Ok(()));
            }
            Command::Submit(origin, prompt) => {
                if owner.replacement.is_some() || cleaning_run.is_some() {
                    prompt.reject(Error::Busy);
                } else {
                    prompt.start(connection, &self.state, owner, origin, pending_statistics);
                }
            }
            Command::Interrupt(run, cleanup, reply) => {
                let result = owner.ready().and_then(|_| {
                    let revokes = owner
                        .replacement
                        .as_ref()
                        .is_some_and(|slot| slot.predecessor == run);
                    if revokes {
                        owner.replacement.take().unwrap().reject(Error::Cancelled);
                    }
                    match owner.active.as_ref().filter(|active| active.id == run) {
                        Some(active) if active.local_stop.is_none() => {
                            *cleaning_run = cleanup;
                            let cancelled =
                                cancel_owned_run(connection, owner, run, LocalStop::User);
                            if let Err(error) = &cancelled {
                                owner.close_error.get_or_insert_with(|| error.clone());
                                begin_close(connection, owner);
                            }
                            cancelled
                        }
                        Some(_) => {
                            if revokes {
                                owner.active.as_mut().unwrap().local_stop = Some(LocalStop::User);
                            }
                            Ok(())
                        }
                        None if revokes => Ok(()),
                        None => Err(Error::Stale),
                    }
                });
                let _ = reply.send(result);
            }
            Command::Replace(run, pending, mut cleanup) => {
                let mut attempted_cancel = false;
                let result = owner.ready().and_then(|_| {
                    if owner.replacement.is_some() {
                        return Err(Error::Busy);
                    }
                    let (needs_cancel, waits_for_run) = match owner.active.as_ref() {
                        Some(active) if active.id == run => (active.local_stop.is_none(), true),
                        None if owner
                            .last_completed
                            .as_ref()
                            .is_some_and(|done| done.run == run)
                            && owner.next_run == run.sequence =>
                        {
                            (false, cleaning_run.is_some())
                        }
                        _ => return Err(Error::Stale),
                    };
                    if waits_for_run {
                        pending
                            .prompt
                            .content
                            .validate(&owner.capabilities.prompt_capabilities)?;
                        let mut prepare = || {
                            if needs_cancel {
                                attempted_cancel = true;
                                *cleaning_run = cleanup.take();
                                cancel_owned_run(connection, owner, run, LocalStop::Replacement)?;
                            }
                            Ok(())
                        };
                        match &pending.admission {
                            Some(admission) => admission.while_pending(false, prepare)?,
                            None => prepare()?,
                        }
                    }
                    Ok(waits_for_run)
                });
                match result {
                    Ok(true) => owner.replacement = Some(pending),
                    Ok(false) => pending.prompt.start(
                        connection,
                        &self.state,
                        owner,
                        PromptOrigin::User(pending.admission),
                        pending_statistics,
                    ),
                    Err(error) => {
                        if attempted_cancel {
                            owner.close_error.get_or_insert_with(|| error.clone());
                            begin_close(connection, owner);
                        }
                        pending.reject(error);
                    }
                }
            }
            Command::Config(id, value, reply) => {
                self.configure(connection, owner, id, value, reply);
            }
            Command::Mode(id, reply) => self.mode(connection, owner, id, reply),
            Command::Permission(id, option, on_answered, reply) => {
                let result = answer_permission(owner, id, option, on_answered);
                let _ = reply.send(result);
            }
            Command::List(request, reply) => {
                let valid = owner.ready().and_then(|_| {
                    if owner.list_pending {
                        Err(Error::Busy)
                    } else if owner.capabilities.session_capabilities.list.is_none() {
                        Err(Error::Unsupported)
                    } else {
                        Ok(())
                    }
                });
                if let Err(error) = valid {
                    let _ = reply.send(Err(error));
                    return;
                }
                owner.list_pending = true;
                let state = self.state.clone();
                let reply = Arc::new(Mutex::new(Some(reply)));
                owner.list_reply = Some(reply.clone());
                let callback_reply = reply.clone();
                let result =
                    connection
                        .prepare_request(request)
                        .on_receiving_result(async move |result| {
                            let mut owner = lock(&state);
                            owner.list_pending = false;
                            deliver(
                                &callback_reply,
                                if owner.finished {
                                    Err(Error::Closed)
                                } else {
                                    result.map_err(Error::from)
                                },
                            );
                            Ok(())
                        });
                if let Err(error) = result {
                    owner.list_pending = false;
                    deliver(&reply, Err(error.into()));
                }
            }
        }
    }
}

fn validate_content(
    capabilities: &PromptCapabilities,
    content: &[ContentBlock],
) -> Result<(), Error> {
    for block in content {
        let supported = match block {
            ContentBlock::Text(_) | ContentBlock::ResourceLink(_) => true,
            ContentBlock::Image(_) => capabilities.image,
            ContentBlock::Audio(_) => capabilities.audio,
            ContentBlock::Resource(_) => capabilities.embedded_context,
            _ => false,
        };
        if !supported {
            return Err(Error::Unsupported);
        }
    }
    Ok(())
}

fn start_prompt(
    connection: &ConnectionTo<Agent>,
    state: &Shared,
    owner: &mut State,
    prompt: PromptContent,
    origin: PromptOrigin,
    pending_statistics: &mut Vec<PendingStatistics>,
) -> Result<RunId, Error> {
    if matches!(&origin, PromptOrigin::Host(admission) if admission.is_cancelled()) {
        return Err(Error::Stale);
    }
    if matches!(&origin, PromptOrigin::User(Some(admission)) if admission.cancellation.is_cancelled())
    {
        return Err(Error::Cancelled);
    }
    let session_id = owner.ready()?;
    if owner.active.is_some() {
        return Err(Error::Busy);
    }
    prompt.validate(&owner.capabilities.prompt_capabilities)?;
    let PromptContent {
        user,
        host: mut content,
        client_input_id,
    } = prompt;
    let id = RunId {
        instance: owner.instance,
        sequence: owner.next_run + 1,
    };
    if matches!(origin, PromptOrigin::User(_))
        && let Some(notify) = &mut owner.on_host_context
    {
        notify(HostContextEvent::Preparing {
            run: id,
            context: &mut content,
        });
    }
    let context_generation = owner.context_generation;
    // A systemPrompt append is confirmed during open. After compaction there
    // is no new open request, so resend through assistant-only prompt context.
    let prompt_instructions = owner
        .host_instructions
        .as_ref()
        .filter(|instructions| matches!(origin, PromptOrigin::User(_)) && !instructions.sent);
    if let Some(instructions) = &prompt_instructions {
        content.insert(
            0,
            ContentBlock::Text(
                TextContent::new(instructions.text.as_ref())
                    .annotations(Annotations::new().audience(vec![Role::Assistant])),
            ),
        );
    }
    let delivers_host_instructions = prompt_instructions.is_some();
    let recovery = owner
        .recovery_prompt
        .filter(|_| client_input_id.is_some() && matches!(origin, PromptOrigin::User(_)));
    if let Some((_, received)) = recovery {
        let text = if received {
            "The previous prompt was stopped locally. Keep confirmed results and verify any interrupted tool effects before repeating them."
        } else {
            "The previous prompt was stopped locally but its peer outcome is unknown. Verify actual effects before repeating unfinished work."
        };
        content.push(ContentBlock::Text(
            TextContent::new(text).annotations(Annotations::new().audience(vec![Role::Assistant])),
        ));
    }
    content.extend(user.iter().cloned());
    let selected = |category| {
        owner.config_options.as_ref()?.iter().find_map(|option| {
            if option.category.as_ref() == Some(&category)
                && let SessionConfigKind::Select(select) = &option.kind
            {
                Some(select.current_value.to_string())
            } else {
                None
            }
        })
    };
    let prompt_text = PromptTextFingerprints::from_content(&content);
    owner.active = Some(Active {
        id,
        host_prompt: matches!(origin, PromptOrigin::Host(_)),
        input_lifetime: CancellationToken::new(),
        waiting_for_host_input: false,
        summary: String::new(),
        truncated: false,
        local_stop: None,
        started: tokio::time::Instant::now(),
        started_at: SystemTime::now(),
        prompt_text,
        text_characters: Some(0),
        model: selected(SessionConfigOptionCategory::Model),
        effort: selected(SessionConfigOptionCategory::ThoughtLevel),
        tool_names: HashMap::new(),
        tool_name_order: VecDeque::new(),
        tool_name_bytes: 0,
    });
    let state = state.clone();
    let request = connection.prepare_request(PromptRequest::new(session_id, content));
    let send = || {
        request
            .on_receiving_result(async move |result| {
                // The owner settles the completion under the lock; the statistics
                // hook is only invoked after the guard is released.
                let pending = {
                    let mut owner = lock(&state);
                    if owner.finished || owner.active.as_ref().map(|run| run.id) != Some(id) {
                        return Ok(());
                    }
                    // SDK callback registration can succeed even when publication
                    // fails. Only a business response confirms delivery; every
                    // stop reason counts, independently of turn success.
                    if result.is_ok()
                        && owner.context_generation == context_generation
                        && delivers_host_instructions
                        && let Some(instructions) = &mut owner.host_instructions
                    {
                        instructions.sent = true;
                    }
                    if let Some(notify) = &mut owner.on_host_context {
                        notify(HostContextEvent::Responded {
                            run: id,
                            received: result.is_ok(),
                        });
                    }
                    let active = owner.active.take().expect("matched run");
                    if result.is_ok() && recovery.is_some() && owner.recovery_prompt == recovery {
                        owner.recovery_prompt = None;
                    }
                    if matches!(
                        active.local_stop,
                        Some(LocalStop::User | LocalStop::Replacement)
                    ) {
                        owner.recovery_prompt = Some((id, result.is_ok()));
                    }
                    active.input_lifetime.cancel();
                    owner.cancel_permissions();
                    let success = result
                        .as_ref()
                        .ok()
                        .is_some_and(|response| response.stop_reason == StopReason::EndTurn)
                        && active.local_stop.is_none();
                    let completed_at = SystemTime::now();
                    let successful_prompt_window =
                        active
                            .prompt_text
                            .filter(|_| success)
                            .map(|text| SuccessfulPromptWindow {
                                started_at: active.started_at,
                                finished_at: completed_at,
                                text,
                            });
                    let text_performance = success.then(|| active.text_performance()).flatten();
                    if let (Some(report), Some(performance)) =
                        (&owner.on_text_performance, text_performance)
                    {
                        report(id, performance, active.model.clone(), active.effort.clone());
                    }
                    let now = unix_seconds();
                    if let Some(performance) = text_performance {
                        owner.latest_text_performance = Some(TimedTextPerformance {
                            run: id,
                            performance,
                            updated_at: now,
                        });
                    }
                    if result.is_ok() {
                        owner.completed_turns = owner.completed_turns.saturating_add(1);
                    }
                    owner.updated_at = Some(now);
                    let completed = Completed {
                        run: id,
                        completion_sequence: owner
                            .last_completed
                            .as_ref()
                            .map_or(1, |last| last.completion_sequence + 1),
                        result,
                        local_stop: active.local_stop,
                        summary: active.summary,
                        truncated: active.truncated,
                        text_performance,
                        successful_prompt_window,
                    };
                    let outcome = if active.local_stop.is_some() {
                        PromptOutcome::Cancelled
                    } else if success {
                        PromptOutcome::Succeeded
                    } else if matches!(
                        completed.result,
                        Ok(ref response) if response.stop_reason == StopReason::Cancelled
                    ) {
                        PromptOutcome::Cancelled
                    } else {
                        PromptOutcome::Failed
                    };
                    let pending = owner.pending(|| {
                        StatisticsObservation::PromptCompleted(Box::new(PromptCompleted {
                            run: id,
                            started_at: active.started_at,
                            completed_at,
                            outcome,
                            model: active.model.clone(),
                            effort: active.effort.clone(),
                            successful_prompt_window,
                            text_performance,
                            usage: owner.latest_usage,
                            cost: owner.latest_cost.clone(),
                        }))
                    });
                    owner.emit(Event::Completed(completed.clone()));
                    let sequence = completed.completion_sequence;
                    owner.last_completed = Some(completed);
                    if let Some(changes) = &owner.completion_changes {
                        changes.send_replace(sequence);
                    }
                    owner.wake.notify_one();
                    pending
                };
                if let Some(pending) = pending {
                    pending.deliver();
                }
                Ok(())
            })
            .map_err(Error::from)
    };
    let result = owner
        .events
        .publish_prompt(user, client_input_id, || match &origin {
            PromptOrigin::User(Some(admission)) => admission.while_pending(true, send),
            _ => send(),
        });
    if let Err(error) = result {
        owner.active = None;
        return Err(error);
    }
    owner.next_run = id.sequence;
    if matches!(origin, PromptOrigin::Host(_)) {
        // The response callback takes the same owner lock before completing
        // this run, so even a prompt with no updates has an ordered start.
        owner.emit(Event::HostPromptStarted(id));
    }
    if let Some(active) = owner.active.as_ref().filter(|active| active.id == id)
        && let Some(pending) = owner.pending(|| {
            StatisticsObservation::PromptStarted(PromptStarted {
                run: id,
                started_at: active.started_at,
                model: active.model.clone(),
                effort: active.effort.clone(),
            })
        })
    {
        pending_statistics.push(pending);
    }
    Ok(id)
}

/// Internal close control remains legal after business admission has been revoked.
fn cancel_owned_run(
    connection: &ConnectionTo<Agent>,
    owner: &mut State,
    id: RunId,
    reason: LocalStop,
) -> Result<(), Error> {
    let session_id = owner.session_id.clone().ok_or(Error::NotReady)?;
    let active = owner
        .active
        .as_mut()
        .filter(|active| active.id == id)
        .ok_or(Error::Stale)?;
    if active.local_stop.is_none() {
        active.local_stop = Some(reason);
        active.input_lifetime.cancel();
        owner.stopping_run = Some(id);
        owner.cancel_permissions();
        owner.emit(Event::RunStopping {
            run: id,
            stopping: true,
        });
        connection.send_notification(CancelNotification::new(session_id))?;
    }
    Ok(())
}

fn begin_close(connection: &ConnectionTo<Agent>, owner: &mut State) {
    if owner.closing {
        return;
    }
    owner.closing = true;
    if let Some(run) = owner.active.as_ref().map(|run| run.id)
        && let Err(error) = cancel_owned_run(connection, owner, run, LocalStop::Closing)
    {
        owner.close_error = Some(error);
    }
    owner.cancel_permissions();
    if let Some(replacement) = owner.replacement.take() {
        replacement.reject(Error::Closed);
    }
    owner.settle_open(Err(Error::Closed));
    owner.reason.get_or_insert(ExitReason::Closed);
    owner.wake.notify_one();
}

fn answer_permission(
    owner: &mut State,
    id: PermissionId,
    option: Option<PermissionOptionId>,
    on_answered: Option<OnPermissionAnswered>,
) -> Result<(), Error> {
    if owner.events.gap().is_some() {
        owner.cancel_permissions();
    }
    owner.ready()?;
    let index = owner
        .permissions
        .iter()
        .position(|permission| permission.pending.id == id)
        .ok_or(Error::Stale)?;
    let permission = &owner.permissions[index];
    if owner.active.as_ref().map(|run| run.id) != Some(permission.run) {
        return Err(Error::Stale);
    }
    let kind = option
        .as_ref()
        .map(|option| {
            permission
                .pending
                .request
                .options
                .iter()
                .find(|allowed| &allowed.option_id == option)
                .map(|allowed| allowed.kind)
                .ok_or(Error::InvalidOption)
        })
        .transpose()?;
    let permission = owner.permissions.remove(index);
    owner.events.retire_permission(permission.position);
    let result = permission
        .responder
        .respond(RequestPermissionResponse::new(match option {
            Some(option) => {
                RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(option))
            }
            None => RequestPermissionOutcome::Cancelled,
        }));
    if result.is_ok() {
        if let Some(on_answered) = on_answered {
            on_answered(kind.map_or(AcceptedPermission::Cancelled, AcceptedPermission::Selected));
        }
    } else if let Some(on_cancelled) = &owner.on_permission_cancelled {
        on_cancelled(id);
    }
    owner.publish_activity();
    result.map_err(Error::from)
}

impl Driver {
    fn configure(
        &self,
        connection: &ConnectionTo<Agent>,
        owner: &mut State,
        id: SessionConfigId,
        value: SessionConfigOptionValue,
        reply: Reply<()>,
    ) {
        let valid = owner.ready().and_then(|session| {
            if owner.config_pending {
                return Err(Error::Busy);
            }
            let options = owner.config_options.as_ref().ok_or(Error::Unsupported)?;
            let option = options
                .iter()
                .find(|option| option.id == id)
                .ok_or(Error::InvalidOption)?;
            let matches = match (&option.kind, &value) {
                (SessionConfigKind::Boolean(_), SessionConfigOptionValue::Boolean { .. }) => true,
                (
                    SessionConfigKind::Select(select),
                    SessionConfigOptionValue::ValueId { value },
                ) => match &select.options {
                    SessionConfigSelectOptions::Ungrouped(options) => {
                        options.iter().any(|o| o.value == *value)
                    }
                    SessionConfigSelectOptions::Grouped(groups) => groups
                        .iter()
                        .any(|g| g.options.iter().any(|o| o.value == *value)),
                    _ => false,
                },
                _ => false,
            };
            if matches {
                Ok(session)
            } else {
                Err(Error::InvalidOption)
            }
        });
        let session = match valid {
            Ok(session) => session,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        owner.config_pending = true;
        let state = self.state.clone();
        let reply = Arc::new(Mutex::new(Some(reply)));
        owner.config_reply = Some(reply.clone());
        let callback_reply = reply.clone();
        let result = connection
            .prepare_request(SetSessionConfigOptionRequest::new(session, id, value))
            .on_receiving_result(async move |result| {
                let mut owner = lock(&state);
                if owner.finished {
                    deliver(&callback_reply, Err(Error::Closed));
                    return Ok(());
                }
                owner.config_pending = false;
                if let Ok(response) = &result {
                    owner.config_options = Some(response.config_options.clone());
                    owner.updated_at = Some(unix_seconds());
                    owner.emit(Event::Configured(response.clone()));
                }
                deliver(&callback_reply, result.map(|_| ()).map_err(Error::from));
                Ok(())
            });
        if let Err(error) = result {
            owner.config_pending = false;
            deliver(&reply, Err(error.into()));
        }
    }

    fn mode(
        &self,
        connection: &ConnectionTo<Agent>,
        owner: &mut State,
        id: SessionModeId,
        reply: Reply<()>,
    ) {
        let valid = owner.ready().and_then(|session| {
            if owner.config_pending {
                return Err(Error::Busy);
            }
            if owner.config_options.is_some() {
                return Err(Error::Unsupported);
            }
            if !owner
                .modes
                .as_ref()
                .is_some_and(|modes| modes.available_modes.iter().any(|mode| mode.id == id))
            {
                return Err(Error::InvalidOption);
            }
            Ok(session)
        });
        let session = match valid {
            Ok(session) => session,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        owner.config_pending = true;
        let state = self.state.clone();
        let reply = Arc::new(Mutex::new(Some(reply)));
        owner.config_reply = Some(reply.clone());
        let callback_reply = reply.clone();
        let result = connection
            .prepare_request(SetSessionModeRequest::new(session, id.clone()))
            .on_receiving_result(async move |result| {
                let mut owner = lock(&state);
                if owner.finished {
                    deliver(&callback_reply, Err(Error::Closed));
                    return Ok(());
                }
                owner.config_pending = false;
                if result.is_ok()
                    && owner.config_options.is_none()
                    && let Some(modes) = &mut owner.modes
                {
                    modes.current_mode_id = id.clone();
                    owner.updated_at = Some(unix_seconds());
                    owner.emit(Event::ModeSet(id));
                }
                deliver(&callback_reply, result.map(|_| ()).map_err(Error::from));
                Ok(())
            });
        if let Err(error) = result {
            owner.config_pending = false;
            deliver(&reply, Err(error.into()));
        }
    }
}

fn reject_unready(command: Command) {
    match command {
        Command::Submit(_, prompt) => {
            prompt.reject(Error::NotReady);
        }
        Command::Replace(_, replacement, _) => replacement.reject(Error::NotReady),
        Command::Interrupt(_, _, reply)
        | Command::Config(_, _, reply)
        | Command::Mode(_, reply)
        | Command::Permission(_, _, _, reply)
        | Command::Close(reply) => {
            let _ = reply.send(Err(Error::NotReady));
        }
        Command::List(_, reply) => {
            let _ = reply.send(Err(Error::NotReady));
        }
    }
}

#[cfg(test)]
impl Driver {
    async fn run_isolated<W, R>(self, outgoing: W, incoming: R) -> Exit
    where
        W: AsyncWrite + Unpin + Send + 'static,
        R: AsyncRead + Unpin + Send + 'static,
    {
        let (connection, driver) = crate::connection::channel(None, self.request.cleanup.clone());
        struct CancelOnDrop(crate::connection::Connection);
        impl Drop for CancelOnDrop {
            fn drop(&mut self) {
                self.0.cancel();
            }
        }
        let _cancel = CancelOnDrop(connection.clone());
        let sdk = tokio::spawn(driver.run(outgoing, incoming));
        let mut exit = self.run(connection.clone()).await;
        connection.cancel();
        let sdk = sdk.await.expect("SDK joined");
        exit.sdk_finished = sdk.sdk_finished;
        exit.cleanup_timed_out |= sdk.cleanup_timed_out;
        if let Err(Error::Rpc(error)) = sdk.result {
            exit.sdk_error = Some(error);
        }
        exit
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use agent_client_protocol::Error as RpcError;

    #[derive(Clone)]
    struct Scenario {
        capabilities: AgentCapabilities,
        config: Option<Vec<SessionConfigOption>>,
        modes: Option<SessionModeState>,
        load_replay: bool,
        close_failure: bool,
        close_hangs: bool,
        auth_required: bool,
        server_info: Option<Implementation>,
        expected_server_version: Option<String>,
        prepare: Option<PrepareOpen>,
    }

    impl Default for Scenario {
        fn default() -> Self {
            Self {
                capabilities: AgentCapabilities::new()
                    .load_session(true)
                    .session_capabilities(
                        SessionCapabilities::new()
                            .resume(SessionResumeCapabilities::new())
                            .list(SessionListCapabilities::new())
                            .close(SessionCloseCapabilities::new()),
                    ),
                config: Some(configs("a")),
                modes: None,
                load_replay: false,
                close_failure: false,
                close_hangs: false,
                auth_required: false,
                server_info: None,
                expected_server_version: None,
                prepare: None,
            }
        }
    }

    fn configs(value: &str) -> Vec<SessionConfigOption> {
        vec![
            SessionConfigOption::new(
                "model",
                "Model",
                SessionConfigKind::Select(SessionConfigSelect::new(
                    value.to_owned(),
                    SessionConfigSelectOptions::Grouped(vec![SessionConfigSelectGroup::new(
                        "vendor-x",
                        "Vendor X",
                        vec![
                            SessionConfigSelectOption::new("a", "Alpha").description("First"),
                            SessionConfigSelectOption::new("b", "Beta"),
                        ],
                    )]),
                )),
            )
            .category(SessionConfigOptionCategory::Model)
            .description("Model choice"),
            SessionConfigOption::new(
                "effort",
                "Thinking",
                SessionConfigKind::Select(SessionConfigSelect::new(
                    "deep",
                    SessionConfigSelectOptions::Ungrouped(vec![
                        SessionConfigSelectOption::new("deep", "Deep"),
                        SessionConfigSelectOption::new("fast", "Fast"),
                    ]),
                )),
            )
            .category(SessionConfigOptionCategory::Other("vendor/effort".into())),
            SessionConfigOption::new(
                "safe",
                "Safe",
                SessionConfigKind::Boolean(SessionConfigBoolean::new(true)),
            )
            .category(SessionConfigOptionCategory::Other("vendor/safety".into())),
        ]
    }

    #[derive(Default)]
    struct PeerState {
        opens: Vec<&'static str>,
        setups: Vec<(Vec<McpServer>, Option<SystemPrompt>)>,
        setup_requests: Vec<serde_json::Value>,
        prompt_requests: Vec<PromptRequest>,
        prompts: Vec<Responder<PromptResponse>>,
        config_requests: Vec<SetSessionConfigOptionRequest>,
        configs: Vec<Responder<SetSessionConfigOptionResponse>>,
        permission_results: Vec<RequestPermissionOutcome>,
        cancels: usize,
        closes: usize,
        lists: usize,
        modes: Vec<SessionModeId>,
        boolean_advertised: bool,
        initialize_request: Option<InitializeRequest>,
        held_closes: Vec<Responder<CloseSessionResponse>>,
        held_load: Option<(Responder<LoadSessionResponse>, LoadSessionResponse)>,
    }

    type PeerShared = Arc<Mutex<PeerState>>;

    enum PeerCommand {
        Updates(Vec<SessionNotification>, oneshot::Sender<()>),
        Complete(StopReason, oneshot::Sender<()>),
        FailPrompt(RpcError),
        Config {
            before: Option<Vec<SessionConfigOption>>,
            result: Result<Vec<SessionConfigOption>, RpcError>,
            after: Option<Vec<SessionConfigOption>>,
        },
        Permission,
        PermissionOptions(Vec<PermissionOption>),
        PermissionToolCall(Box<ToolCallUpdate>, Vec<PermissionOption>),
        ReleaseLoad,
        FailLoad(RpcError),
        Eof,
    }

    struct Harness {
        session: Session,
        observer: Observer,
        initialized: bool,
        page: VecDeque<SessionNotification>,
        driver: tokio::task::JoinHandle<Exit>,
        peer: tokio::task::JoinHandle<Result<(), RpcError>>,
        state: PeerShared,
        changed: Arc<Notify>,
        control: mpsc::Sender<PeerCommand>,
    }

    fn peer_lock(state: &PeerShared) -> MutexGuard<'_, PeerState> {
        state.lock().unwrap()
    }

    impl Harness {
        fn new(intent: Open, scenario: Scenario) -> Self {
            Self::with_cleanup(intent, scenario, CleanupBudget::new(Duration::from_secs(2)))
        }

        fn with_cleanup(intent: Open, scenario: Scenario, cleanup: CleanupBudget) -> Self {
            Self::with_hooks(intent, scenario, cleanup, None, None)
        }

        fn with_hooks(
            intent: Open,
            scenario: Scenario,
            cleanup: CleanupBudget,
            on_text_performance: Option<OnTextPerformance>,
            on_statistics_observation: Option<OnStatisticsObservation>,
        ) -> Self {
            let state = Arc::new(Mutex::new(PeerState::default()));
            let changed = Arc::new(Notify::new());
            let (control, mut controls) = mpsc::channel(16);
            let (client_writer, agent_reader) = tokio::io::duplex(64 * 1024);
            let (agent_writer, client_reader) = tokio::io::duplex(64 * 1024);
            let (session, observer, driver) = channel(OpenRequest {
                cwd: "/workspace/real-business".into(),
                intent,
                cleanup,
                on_text_performance,
                on_statistics_observation,
                expected_server_version: scenario.expected_server_version.clone(),
                prepare: scenario.prepare.clone(),
            });
            let driver = tokio::spawn(driver.run_isolated(client_writer, client_reader));
            let peer_state = state.clone();
            let peer_changed = changed.clone();
            let init_scenario = scenario.clone();
            let new_scenario = scenario.clone();
            let load_scenario = scenario.clone();
            let resume_scenario = scenario.clone();
            let peer = tokio::spawn(async move {
                let init_state = peer_state.clone();
                let new_state = peer_state.clone();
                let load_state = peer_state.clone();
                let resume_state = peer_state.clone();
                let prompt_state = peer_state.clone();
                let config_state = peer_state.clone();
                let cancel_state = peer_state.clone();
                let close_state = peer_state.clone();
                let list_state = peer_state.clone();
                let mode_state = peer_state.clone();
                let prompt_changed = peer_changed.clone();
                let load_changed = peer_changed.clone();
                let config_changed = peer_changed.clone();
                let cancel_changed = peer_changed.clone();
                Agent.v1()
                .on_receive_request(async move |request: InitializeRequest, responder: Responder<InitializeResponse>, _: ConnectionTo<Client>| {
                    peer_lock(&init_state).initialize_request = Some(request.clone());
                    peer_lock(&init_state).boolean_advertised = request.client_capabilities.session.and_then(|session| session.config_options)
                        .is_some_and(|config| config.boolean.is_some());
                    responder.respond(InitializeResponse::new(ProtocolVersion::V1)
                        .auth_methods(vec![
                            AuthMethod::Agent(AuthMethodAgent::new("agent-login", "Agent sign in").description("Use the server login")),
                            AuthMethod::Terminal(AuthMethodTerminal::new("terminal-login", "Terminal sign in")),
                        ])
                        .agent_info(init_scenario.server_info.clone())
                        .agent_capabilities(init_scenario.capabilities.clone()))
                }, agent_client_protocol::on_receive_request!())
                .on_receive_request(async move |request: NewSessionRequest, responder: Responder<NewSessionResponse>, connection: ConnectionTo<Client>| {
                    assert_eq!(request.cwd.to_str(), Some("/workspace/real-business"));
                    peer_lock(&new_state).opens.push("new");
                    peer_lock(&new_state).setup_requests.push(serde_json::to_value(&request).unwrap());
                    peer_lock(&new_state).setups.push((request.mcp_servers, request.system_prompt));
                    if new_scenario.auth_required { return responder.respond_with_error(RpcError::auth_required()); }
                    connection.send_notification(update("business", text("unbound must not be claimed")))?;
                    connection.send_notification(title_update("business", SessionInfoUpdate::new().title("unbound title must not be claimed")))?;
                    responder.respond(NewSessionResponse::new("business")
                        .config_options(new_scenario.config.clone()).modes(new_scenario.modes.clone()))
                }, agent_client_protocol::on_receive_request!())
                .on_receive_request(async move |request: LoadSessionRequest, responder: Responder<LoadSessionResponse>, connection: ConnectionTo<Client>| {
                    assert_eq!(request.session_id.to_string(), "business");
                    peer_lock(&load_state).opens.push("load");
                    peer_lock(&load_state).setup_requests.push(serde_json::to_value(&request).unwrap());
                    peer_lock(&load_state).setups.push((request.mcp_servers, request.system_prompt));
                    if load_scenario.load_replay {
                        connection.send_notification(update("foreign", text("must not bind")))?;
                        connection.send_notification(update("business", text("replayed before response")))?;
                        connection.send_notification(config_update(configs("b")))?;
                        peer_lock(&load_state).held_load = Some((responder,
                            LoadSessionResponse::new().config_options(load_scenario.config.clone())
                                .modes(load_scenario.modes.clone())));
                        load_changed.notify_one();
                        return Ok(());
                    }
                    responder.respond(LoadSessionResponse::new().config_options(load_scenario.config.clone())
                        .modes(load_scenario.modes.clone()))
                }, agent_client_protocol::on_receive_request!())
                .on_receive_request(async move |request: ResumeSessionRequest, responder: Responder<ResumeSessionResponse>, _: ConnectionTo<Client>| {
                    peer_lock(&resume_state).opens.push("resume");
                    peer_lock(&resume_state).setup_requests.push(serde_json::to_value(&request).unwrap());
                    peer_lock(&resume_state).setups.push((request.mcp_servers, request.system_prompt));
                    responder.respond(ResumeSessionResponse::new().config_options(resume_scenario.config.clone())
                        .modes(resume_scenario.modes.clone()))
                }, agent_client_protocol::on_receive_request!())
                .on_receive_request(async move |request: PromptRequest, responder: Responder<PromptResponse>, _: ConnectionTo<Client>| {
                    let mut state = peer_lock(&prompt_state);
                    state.prompt_requests.push(request);
                    state.prompts.push(responder);
                    prompt_changed.notify_one();
                    Ok(())
                }, agent_client_protocol::on_receive_request!())
                .on_receive_request(async move |request: SetSessionConfigOptionRequest, responder: Responder<SetSessionConfigOptionResponse>, _: ConnectionTo<Client>| {
                    let mut state = peer_lock(&config_state);
                    state.config_requests.push(request);
                    state.configs.push(responder);
                    config_changed.notify_one();
                    Ok(())
                }, agent_client_protocol::on_receive_request!())
                .on_receive_request(async move |request: SetSessionModeRequest, responder: Responder<SetSessionModeResponse>, _: ConnectionTo<Client>| {
                    peer_lock(&mode_state).modes.push(request.mode_id);
                    responder.respond(SetSessionModeResponse::new())
                }, agent_client_protocol::on_receive_request!())
                .on_receive_notification(async move |_: CancelNotification, _: ConnectionTo<Client>| {
                    peer_lock(&cancel_state).cancels += 1;
                    cancel_changed.notify_one();
                    Ok(())
                }, agent_client_protocol::on_receive_notification!())
                .on_receive_request(async move |_: CloseSessionRequest, responder: Responder<CloseSessionResponse>, _: ConnectionTo<Client>| {
                    peer_lock(&close_state).closes += 1;
                    if scenario.close_hangs { peer_lock(&close_state).held_closes.push(responder); Ok(()) }
                    else if scenario.close_failure { responder.respond_with_error(RpcError::method_not_found()) }
                    else { responder.respond(CloseSessionResponse::new()) }
                }, agent_client_protocol::on_receive_request!())
                .on_receive_request(async move |_: ListSessionsRequest, responder: Responder<ListSessionsResponse>, _: ConnectionTo<Client>| {
                    peer_lock(&list_state).lists += 1;
                    responder.respond(ListSessionsResponse::new(vec![]))
                }, agent_client_protocol::on_receive_request!())
                .connect_with(ByteStreams::new(agent_writer.compat_write(), agent_reader.compat()), async move |connection| {
                    loop {
                        tokio::select! {
                            () = connection.incoming_closed() => break,
                            command = controls.recv() => match command {
                                Some(PeerCommand::Updates(updates, reply)) => {
                                    for update in updates { connection.send_notification(update)?; }
                                    let _ = reply.send(());
                                }
                                Some(PeerCommand::Complete(reason, reply)) => {
                                    peer_lock(&peer_state).prompts.remove(0).respond(PromptResponse::new(reason))?;
                                    let _ = reply.send(());
                                }
                                Some(PeerCommand::FailPrompt(error)) => {
                                    peer_lock(&peer_state).prompts.remove(0).respond_with_error(error)?;
                                }
                                Some(PeerCommand::Config { before, result, after }) => {
                                    if let Some(before) = before { connection.send_notification(config_update(before))?; }
                                    let responder = peer_lock(&peer_state).configs.remove(0);
                                    match result {
                                        Ok(options) => responder.respond(SetSessionConfigOptionResponse::new(options))?,
                                        Err(error) => responder.respond_with_error(error)?,
                                    }
                                    if let Some(after) = after { connection.send_notification(config_update(after))?; }
                                }
                                Some(PeerCommand::Permission) => {
                                    send_permission(&connection, peer_state.clone(), peer_changed.clone(),
                                        vec![PermissionOption::new("allow", "Allow", PermissionOptionKind::AllowOnce)])?;
                                }
                                Some(PeerCommand::PermissionOptions(options)) => {
                                    send_permission(&connection, peer_state.clone(), peer_changed.clone(), options)?;
                                }
                                Some(PeerCommand::PermissionToolCall(tool_call, options)) => {
                                    send_permission_tool_call(&connection, peer_state.clone(), peer_changed.clone(), *tool_call, options)?;
                                }
                                Some(PeerCommand::ReleaseLoad) => {
                                    let (responder, response) = peer_lock(&peer_state).held_load.take().unwrap();
                                    responder.respond(response)?;
                                }
                                Some(PeerCommand::FailLoad(error)) => {
                                    let (responder, _) = peer_lock(&peer_state).held_load.take().unwrap();
                                    responder.respond_with_error(error)?;
                                }
                                Some(PeerCommand::Eof) | None => break,
                            }
                        }
                    }
                    Ok(())
                }).await
            });
            Self {
                session,
                observer,
                initialized: false,
                page: VecDeque::new(),
                driver,
                peer,
                state,
                changed,
                control,
            }
        }

        async fn wait(&self, predicate: impl Fn(&PeerState) -> bool) {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let notified = self.changed.notified();
                    if predicate(&peer_lock(&self.state)) {
                        break;
                    }
                    notified.await;
                }
            })
            .await
            .expect("peer received expected real SDK request");
        }

        async fn frame(&mut self) -> Event {
            let event = receive(&mut self.observer).await;
            if matches!(event, Event::Initialized { .. }) {
                assert!(
                    !self.initialized,
                    "initialize must be published exactly once"
                );
                self.initialized = true;
            }
            event
        }

        async fn event(&mut self) -> Event {
            loop {
                let event = self.event_including_samples().await;
                if !matches!(event, Event::TextPerformance(_) | Event::RunStopping { .. }) {
                    return event;
                }
            }
        }

        // Existing protocol-control tests read individual remote text/tool changes.
        // Tests of the entry contract use frame() and assert the actual positions.
        async fn event_including_samples(&mut self) -> Event {
            while self.page.is_empty() {
                match self.frame().await {
                    Event::EntryPage { changes } => {
                        self.page.extend(remote_display_updates(changes))
                    }
                    event => return event,
                }
            }
            Event::Update(self.page.pop_front().expect("nonempty content page"), None)
        }

        async fn ready(&mut self) -> NewSessionResponse {
            let event = self.event().await;
            let event = if matches!(event, Event::Initialized { .. }) {
                self.event().await
            } else {
                event
            };
            assert!(self.initialized, "Ready must follow initialize");
            match event {
                Event::Ready(response) => response,
                event => panic!("{event:?}"),
            }
        }

        async fn updates(&self, updates: Vec<SessionNotification>) {
            let (tx, rx) = oneshot::channel();
            self.control
                .send(PeerCommand::Updates(updates, tx))
                .await
                .unwrap();
            rx.await.unwrap();
        }

        async fn complete(&self, reason: StopReason) {
            let (tx, rx) = oneshot::channel();
            self.control
                .send(PeerCommand::Complete(reason, tx))
                .await
                .unwrap();
            rx.await.unwrap();
        }

        async fn finish(self) -> Exit {
            self.session.close().await.unwrap();
            self.join().await
        }

        async fn join(self) -> Exit {
            let exit = tokio::time::timeout(Duration::from_secs(5), self.driver)
                .await
                .unwrap()
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), self.peer)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            exit
        }
    }

    async fn receive(observer: &mut Observer) -> Event {
        tokio::time::timeout(Duration::from_secs(5), observer.recv())
            .await
            .expect("observer must produce a frame")
            .expect("observer must still be active")
    }

    fn remote_display_updates(changes: Vec<EntryChange>) -> Vec<SessionNotification> {
        let mut result = Vec::new();
        for change in changes {
            match change {
                EntryChange::Message {
                    kind: EntryKind::User,
                    ..
                } => {}
                EntryChange::Message { kind, chunks, .. } => {
                    result.extend(chunks.into_iter().map(|chunk| {
                        update(
                            "business",
                            if kind == EntryKind::Text {
                                SessionUpdate::AgentMessageChunk(chunk)
                            } else {
                                SessionUpdate::AgentThoughtChunk(chunk)
                            },
                        )
                    }))
                }
                EntryChange::Tool { call, .. } => {
                    result.push(update("business", SessionUpdate::ToolCall(call)))
                }
                EntryChange::Other { update: note, .. } => result.push(update("business", note)),
            }
        }
        result
    }

    async fn entry_page(observer: &mut Observer) -> Vec<EntryChange> {
        let Event::EntryPage { changes } = receive(observer).await else {
            panic!("expected an entry page");
        };
        assert!(!changes.is_empty());
        changes
    }

    fn message_entry(
        index: u64,
        part: u64,
        kind: EntryKind,
        chunks: Vec<ContentChunk>,
    ) -> EntryChange {
        EntryChange::Message {
            index,
            part,
            kind,
            client_input_id: None,
            chunks,
        }
    }

    fn chunk(text: &str) -> ContentChunk {
        ContentChunk::new(ContentBlock::Text(TextContent::new(text)))
    }

    fn send_permission(
        connection: &ConnectionTo<Client>,
        state: PeerShared,
        changed: Arc<Notify>,
        options: Vec<PermissionOption>,
    ) -> Result<(), RpcError> {
        send_permission_tool_call(
            connection,
            state,
            changed,
            ToolCallUpdate::new("tool-1", ToolCallUpdateFields::new()),
            options,
        )
    }

    fn send_permission_tool_call(
        connection: &ConnectionTo<Client>,
        state: PeerShared,
        changed: Arc<Notify>,
        tool_call: ToolCallUpdate,
        options: Vec<PermissionOption>,
    ) -> Result<(), RpcError> {
        connection
            .prepare_request(RequestPermissionRequest::new(
                "business", tool_call, options,
            ))
            .on_receiving_result(async move |result| {
                peer_lock(&state).permission_results.push(result?.outcome);
                changed.notify_one();
                Ok(())
            })
    }

    fn text(value: &str) -> SessionUpdate {
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            value,
        ))))
    }

    fn update(id: &str, update: SessionUpdate) -> SessionNotification {
        SessionNotification::new(id.to_owned(), update)
    }

    fn config_update(options: Vec<SessionConfigOption>) -> SessionNotification {
        update(
            "business",
            SessionUpdate::ConfigOptionUpdate(ConfigOptionUpdate::new(options)),
        )
    }

    fn title_update(id: &str, info: SessionInfoUpdate) -> SessionNotification {
        update(id, SessionUpdate::SessionInfoUpdate(info))
    }

    fn input(value: &str) -> Vec<ContentBlock> {
        vec![ContentBlock::Text(TextContent::new(value))]
    }

    fn http_server() -> McpServer {
        McpServer::Http(
            McpServerHttp::new("host-tools", "http://127.0.0.1:43129/mcp")
                .headers(vec![HttpHeader::new("Authorization", "Bearer test-secret")]),
        )
    }

    async fn completion_changed(
        changes: &mut watch::Receiver<u64>,
    ) -> Result<(), watch::error::RecvError> {
        tokio::time::timeout(Duration::from_secs(5), changes.changed())
            .await
            .expect("completion or driver closure must wake waiter")
    }

    #[tokio::test]
    async fn title_updates_preserve_typed_values_and_original_observer_order() {
        let mut harness = Harness::new(Open::New, Scenario::default());
        harness.ready().await;
        let mut titles = harness.session.title_changes();
        assert_eq!(*titles.borrow_and_update(), None);
        let full_title = format!("  {}\n\t", "服务端标题".repeat(100));
        let cases = [
            (
                SessionInfoUpdate::new().updated_at("2026-01-01T00:00:00Z"),
                None,
            ),
            (
                SessionInfoUpdate::new().title(full_title.clone()),
                Some(SessionTitleUpdate::Set(full_title.clone())),
            ),
            (
                SessionInfoUpdate::new(),
                Some(SessionTitleUpdate::Set(full_title)),
            ),
            (
                SessionInfoUpdate::new().title(""),
                Some(SessionTitleUpdate::Set(String::new())),
            ),
            (
                SessionInfoUpdate::new().title(None),
                Some(SessionTitleUpdate::Clear),
            ),
            (SessionInfoUpdate::new(), Some(SessionTitleUpdate::Clear)),
            (
                SessionInfoUpdate::new().title("renamed"),
                Some(SessionTitleUpdate::Set("renamed".into())),
            ),
        ];
        for (info, expected) in cases {
            let explicit = !info.title.is_undefined();
            let before = update("business", text("before title"));
            let notification = title_update("business", info);
            let after = update("business", text("after title"));
            harness
                .updates(vec![
                    title_update("foreign", SessionInfoUpdate::new().title("wrong session")),
                    before.clone(),
                    notification.clone(),
                    after.clone(),
                ])
                .await;
            if explicit {
                // The title is projected before the UI consumes any Observer event.
                tokio::time::timeout(Duration::from_secs(5), titles.changed())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(*titles.borrow_and_update(), expected);
            }
            for expected_event in [before, notification, after] {
                match harness.event().await {
                    Event::Update(actual, None) => assert_eq!(actual, expected_event),
                    event => panic!("original ordered update expected: {event:?}"),
                }
            }
            assert_eq!(*titles.borrow_and_update(), expected);
            assert!(
                !titles.has_changed().unwrap(),
                "omitted and foreign titles must not notify"
            );
            // A new subscriber reads the latest value without replaying intermediate updates.
            assert_eq!(*harness.session.title_changes().borrow(), expected);
        }
        let session = harness.session.clone();
        harness.finish().await;
        assert_eq!(
            *session.title_changes().borrow(),
            Some(SessionTitleUpdate::Set("renamed".into()))
        );
    }

    #[tokio::test]
    async fn title_projection_survives_slow_observation_and_late_subscription() {
        let mut harness = Harness::new(Open::New, Scenario::default());
        harness.ready().await;
        let mut updates: Vec<_> = (0..70)
            .map(|_| update("business", text("unconsumed")))
            .collect();
        updates.push(title_update(
            "business",
            SessionInfoUpdate::new().title("after unread content"),
        ));
        harness.updates(updates).await;
        let mut titles = harness.session.title_changes();
        tokio::time::timeout(
            Duration::from_secs(5),
            titles.wait_for(|value| value.is_some()),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            *titles.borrow_and_update(),
            Some(SessionTitleUpdate::Set("after unread content".into()))
        );
        assert!(harness.session.has_observation());
        harness
            .updates(vec![title_update(
                "business",
                SessionInfoUpdate::new().title(None),
            )])
            .await;
        tokio::time::timeout(Duration::from_secs(5), titles.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(*titles.borrow_and_update(), Some(SessionTitleUpdate::Clear));
        assert_eq!(
            *harness.session.title_changes().borrow(),
            Some(SessionTitleUpdate::Clear)
        );
        harness.finish().await;
    }

    #[tokio::test(start_paused = true)]
    async fn snapshot_reads_original_completion_after_driver_exit_before_join() {
        for ending in ["close", "eof", "driver-drop", "close-timeout"] {
            let mut harness = Harness::with_cleanup(
                Open::New,
                Scenario {
                    close_hangs: ending == "close-timeout",
                    ..Scenario::default()
                },
                CleanupBudget::new(Duration::from_millis(50)),
            );
            harness.ready().await;
            let session = harness.session.clone();
            let mut changes = session.completion_changes();
            let mut titles = session.title_changes();
            harness
                .updates(vec![title_update(
                    "business",
                    SessionInfoUpdate::new().title("retained"),
                )])
                .await;
            tokio::time::timeout(Duration::from_secs(5), titles.changed())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                *titles.borrow_and_update(),
                Some(SessionTitleUpdate::Set("retained".into()))
            );
            let run = session
                .submit(input("complete before shutdown"))
                .await
                .unwrap();
            harness.wait(|peer| !peer.prompts.is_empty()).await;
            harness
                .updates(vec![update("business", text("original completed summary"))])
                .await;
            harness.complete(StopReason::EndTurn).await;
            completion_changed(&mut changes).await.unwrap();
            changes.borrow_and_update();
            let before = session.snapshot().await.unwrap().last_completed.unwrap();
            assert_eq!(before.run, run);
            assert_eq!(before.summary, "original completed summary");
            match ending {
                "close" | "close-timeout" => session.close().await.unwrap(),
                "eof" => harness.control.send(PeerCommand::Eof).await.unwrap(),
                "driver-drop" => harness.driver.abort(),
                _ => unreachable!(),
            }
            // Observe closure and read the source before the resource owner receives Exit.
            assert!(completion_changed(&mut changes).await.is_err());
            assert!(
                tokio::time::timeout(Duration::from_secs(5), titles.changed())
                    .await
                    .unwrap()
                    .is_err()
            );
            // A retained original State cannot accept a late notification after driver teardown.
            lock(&session.state).update(title_update(
                "business",
                SessionInfoUpdate::new().title("too late"),
            ));
            assert_eq!(
                *session.title_changes().borrow(),
                Some(SessionTitleUpdate::Set("retained".into()))
            );
            let after = session.snapshot().await.unwrap();
            assert!(after.closing, "{ending}");
            assert!(!after.ready, "{ending}");
            assert!(after.active_run.is_none());
            let completed = after.last_completed.unwrap();
            assert_eq!(completed.run, before.run);
            assert_eq!(completed.completion_sequence, before.completion_sequence);
            assert_eq!(completed.result, before.result);
            assert_eq!(completed.summary, before.summary);
            assert_eq!(completed.truncated, before.truncated);
            let mut ui_completions = 0;
            while let Some(event) =
                tokio::time::timeout(Duration::from_secs(5), harness.observer.recv())
                    .await
                    .unwrap()
            {
                if matches!(event, Event::Completed(value) if value.run == run) {
                    ui_completions += 1;
                }
            }
            assert_eq!(ui_completions, 1, "original observer must drain and close");
            if ending == "driver-drop" {
                assert!(harness.driver.await.unwrap_err().is_cancelled());
                tokio::time::timeout(Duration::from_secs(5), harness.peer)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
            } else {
                let exit = harness.join().await;
                assert_eq!(exit.cleanup_timed_out, ending == "close-timeout");
                let terminal = exit.last_completed.unwrap();
                assert_eq!(completed.run, terminal.run);
                assert_eq!(completed.completion_sequence, terminal.completion_sequence);
                assert_eq!(completed.result, terminal.result);
                assert_eq!(completed.summary, terminal.summary);
                assert_eq!(completed.truncated, terminal.truncated);
            }
            assert!(matches!(
                session.submit(input("after exit")).await,
                Err(Error::Closed)
            ));
        }
    }

    #[tokio::test]
    async fn prepared_lifecycle_mcp_and_instructions_reach_real_sdk_requests() {
        for system_prompt in [false, true] {
            for intent in [
                Open::New,
                Open::Load("business".into()),
                Open::Resume("business".into()),
                Open::Recover("business".into()),
            ] {
                let calls = Arc::new(AtomicU64::new(0));
                let callback_calls = calls.clone();
                let mut scenario = Scenario::default();
                scenario.capabilities.mcp_capabilities.http = true;
                if system_prompt {
                    scenario.capabilities.session_capabilities.system_prompt =
                        Some(SessionSystemPromptCapabilities::new());
                }
                scenario.prepare = Some(Arc::new(move |capabilities| {
                    assert!(capabilities.mcp_capabilities.http);
                    assert_eq!(
                        capabilities.session_capabilities.system_prompt.is_some(),
                        system_prompt
                    );
                    callback_calls.fetch_add(1, Ordering::SeqCst);
                    Box::pin(async {
                        Ok(OpenSetup {
                            mcp_servers: vec![http_server()],
                            instructions: Some("Host instructions\n保持原文".into()),
                            ..OpenSetup::default()
                        })
                    })
                }));
                let mut harness = Harness::new(intent, scenario.clone());
                harness.ready().await;
                let expected_instructions = HostInstructionsSnapshot {
                    text: Arc::from("Host instructions\n保持原文"),
                    delivery: if system_prompt {
                        HostInstructionsDelivery::SystemPromptAppend
                    } else {
                        HostInstructionsDelivery::PromptAssistantContext
                    },
                    sent: system_prompt,
                };
                let ready = harness.session.snapshot().await.unwrap();
                assert!(ready.ready);
                assert!(ready.active_run.is_none());
                assert!(ready.last_completed.is_none());
                assert_eq!(ready.host_instructions, Some(expected_instructions.clone()));
                {
                    let peer = peer_lock(&harness.state);
                    assert_eq!(peer.setups.len(), 1);
                    assert_eq!(peer.setups[0].0, vec![http_server()]);
                    let expected = system_prompt.then(|| {
                        SystemPrompt::new(input("Host instructions\n保持原文"))
                            .mode(SystemPromptMode::Append)
                    });
                    assert_eq!(peer.setups[0].1, expected);
                }
                let source = input("first user input");
                let run = harness.session.submit(source.clone()).await.unwrap();
                harness.wait(|peer| peer.prompts.len() == 1).await;
                let admitted = harness.session.snapshot().await.unwrap();
                assert_eq!(admitted.active_run, Some(run));
                assert!(admitted.last_completed.is_none());
                assert_eq!(
                    admitted.host_instructions,
                    Some(HostInstructionsSnapshot {
                        sent: system_prompt,
                        ..expected_instructions.clone()
                    })
                );
                assert_eq!(ready.host_instructions, Some(expected_instructions));
                let session = harness.session.clone();
                let replacement_source = input("second user input");
                let replacement_content = replacement_source.clone();
                let replacement =
                    tokio::spawn(async move { session.replace(run, replacement_content).await });
                harness.wait(|peer| peer.cancels == 1).await;
                let mut changes = harness.session.completion_changes();
                assert_eq!(*changes.borrow_and_update(), 0);
                assert!(
                    harness
                        .session
                        .snapshot()
                        .await
                        .unwrap()
                        .last_completed
                        .is_none()
                );
                assert!(
                    !changes.has_changed().unwrap(),
                    "cancel is not a prompt terminal"
                );
                harness.complete(StopReason::Cancelled).await;
                completion_changed(&mut changes).await.unwrap();
                assert_eq!(*changes.borrow_and_update(), 1);
                let completed = harness
                    .session
                    .snapshot()
                    .await
                    .unwrap()
                    .last_completed
                    .unwrap();
                assert_eq!(completed.run, run);
                let second = replacement.await.unwrap().unwrap();
                harness.wait(|peer| peer.prompt_requests.len() == 2).await;
                {
                    let peer = peer_lock(&harness.state);
                    for (index, (request, original)) in peer
                        .prompt_requests
                        .iter()
                        .zip([&source, &replacement_source])
                        .enumerate()
                    {
                        let mut expected = Vec::new();
                        if !system_prompt && index == 0 {
                            expected.push(ContentBlock::Text(
                                TextContent::new("Host instructions\n保持原文").annotations(
                                    Annotations::new().audience(vec![Role::Assistant]),
                                ),
                            ));
                        }
                        expected.extend(original.clone());
                        assert_eq!(request.prompt, expected);
                    }
                }
                assert_eq!(source, input("first user input"));
                assert_eq!(replacement_source, input("second user input"));
                harness.complete(StopReason::EndTurn).await;
                completion_changed(&mut changes).await.unwrap();
                assert_eq!(*changes.borrow_and_update(), 2);
                assert_eq!(
                    harness
                        .session
                        .snapshot()
                        .await
                        .unwrap()
                        .last_completed
                        .unwrap()
                        .run,
                    second
                );
                // Completion watch does not take the UI's ordered events.
                assert!(
                    matches!(harness.event().await, Event::Completed(value) if value.run == run)
                );
                assert!(
                    matches!(harness.event().await, Event::Completed(value) if value.run == second)
                );
                assert_eq!(calls.load(Ordering::SeqCst), 1);
                let third = input("third user input");
                harness.session.submit(third.clone()).await.unwrap();
                harness.wait(|peer| peer.prompt_requests.len() == 3).await;
                assert_eq!(peer_lock(&harness.state).prompt_requests[2].prompt, third);
                harness.complete(StopReason::EndTurn).await;
                completion_changed(&mut changes).await.unwrap();
                harness.finish().await;
                assert!(completion_changed(&mut changes).await.is_err());

                // Opening the same remote session creates a fresh delivery snapshot.
                let mut reopened = Harness::new(Open::Recover("business".into()), scenario);
                reopened.ready().await;
                let source = input("first user input after reopen");
                reopened.session.submit(source.clone()).await.unwrap();
                reopened.wait(|peer| peer.prompt_requests.len() == 1).await;
                let mut expected = Vec::new();
                if !system_prompt {
                    expected.push(ContentBlock::Text(
                        TextContent::new("Host instructions\n保持原文")
                            .annotations(Annotations::new().audience(vec![Role::Assistant])),
                    ));
                }
                expected.extend(source);
                assert_eq!(
                    peer_lock(&reopened.state).prompt_requests[0].prompt,
                    expected
                );
                assert_eq!(calls.load(Ordering::SeqCst), 2);
                reopened.complete(StopReason::EndTurn).await;
                reopened.finish().await;
            }
        }
    }

    fn antigravity_meta(append: serde_json::Value) -> Meta {
        Meta::from_iter([(
            "antigravity".into(),
            serde_json::json!({"systemPrompt": {"append": append}}),
        )])
    }

    #[tokio::test]
    async fn antigravity_append_negotiates_strictly_and_never_stacks_on_reopen() {
        for meta in [
            None,
            Some(Meta::new()),
            Some(Meta::from_iter([(
                "antigravity".into(),
                serde_json::json!(true),
            )])),
            Some(Meta::from_iter([(
                "antigravity".into(),
                serde_json::json!({"systemPrompt": true}),
            )])),
            Some(antigravity_meta(serde_json::Value::Null)),
            Some(antigravity_meta(serde_json::json!("true"))),
            Some(antigravity_meta(serde_json::json!(false))),
            Some(antigravity_meta(serde_json::json!(true))),
        ] {
            for standard in [false, true] {
                for intent in [
                    Open::New,
                    Open::Load("business".into()),
                    Open::Resume("business".into()),
                    Open::Recover("business".into()),
                ] {
                    let private = !standard
                        && matches!(intent, Open::New)
                        && meta == Some(antigravity_meta(serde_json::json!(true)));
                    let mut scenario = fallback_instruction_scenario();
                    scenario.capabilities.meta = meta.clone();
                    if standard {
                        scenario.capabilities.session_capabilities.system_prompt =
                            Some(SessionSystemPromptCapabilities::new());
                    }
                    let mut harness = Harness::new(intent, scenario);
                    harness.ready().await;
                    let delivery = if standard {
                        HostInstructionsDelivery::SystemPromptAppend
                    } else if private {
                        HostInstructionsDelivery::AntigravitySystemPromptAppend
                    } else {
                        HostInstructionsDelivery::PromptAssistantContext
                    };
                    let snapshot = harness.session.host_instructions().unwrap();
                    assert_eq!(snapshot.delivery, delivery);
                    assert_eq!(snapshot.sent, standard || private);
                    {
                        let peer = peer_lock(&harness.state);
                        let request = &peer.setup_requests[0];
                        if standard {
                            assert_eq!(
                                request["systemPrompt"],
                                serde_json::json!({
                                    "mode": "append",
                                    "content": [{"type": "text", "text": "Host instructions"}]
                                })
                            );
                        } else {
                            assert!(request.get("systemPrompt").is_none(), "{request}");
                        }
                        if private {
                            assert_eq!(
                                request["_meta"],
                                serde_json::json!({
                                    "antigravity": {"systemPrompt": {"append": "Host instructions"}}
                                })
                            );
                        } else {
                            assert!(request.get("_meta").is_none(), "{request}");
                        }
                    }
                    let mut changes = harness.session.completion_changes();
                    for (index, text) in ["first", "second"].into_iter().enumerate() {
                        harness.session.submit(input(text)).await.unwrap();
                        harness
                            .wait(|peer| peer.prompt_requests.len() == index + 1)
                            .await;
                        {
                            let peer = peer_lock(&harness.state);
                            let request = &peer.prompt_requests[index];
                            let expected = if index == 0 && !standard && !private {
                                fallback_prompt(text)
                            } else {
                                input(text)
                            };
                            assert_eq!(request.prompt, expected);
                            assert!(request.meta.is_none());
                        }
                        harness.complete(StopReason::EndTurn).await;
                        completion_changed(&mut changes).await.unwrap();
                        assert!(harness.session.host_instructions().unwrap().sent);
                    }
                    harness.finish().await;
                }
            }
        }
    }

    #[tokio::test]
    async fn host_instructions_retry_rpc_errors_but_accept_every_business_stop_reason() {
        for reason in [
            StopReason::EndTurn,
            StopReason::MaxTokens,
            StopReason::Refusal,
            StopReason::Cancelled,
        ] {
            let mut harness = Harness::new(Open::New, fallback_instruction_scenario());
            harness.ready().await;
            let mut changes = harness.session.completion_changes();
            harness.session.submit(input("rejected")).await.unwrap();
            harness.wait(|peer| peer.prompt_requests.len() == 1).await;
            assert!(!harness.session.host_instructions().unwrap().sent);
            assert!(matches!(
                harness.session.submit(input("busy")).await,
                Err(Error::Busy)
            ));
            let failure = RpcError::internal_error().data("peer rejected prompt");
            harness
                .control
                .send(PeerCommand::FailPrompt(failure.clone()))
                .await
                .unwrap();
            completion_changed(&mut changes).await.unwrap();
            let snapshot = harness.session.snapshot().await.unwrap();
            assert!(
                matches!(snapshot.last_completed.unwrap().result, Err(error) if error == failure)
            );
            assert!(!snapshot.host_instructions.unwrap().sent);

            harness.session.submit(input("retry")).await.unwrap();
            harness.wait(|peer| peer.prompt_requests.len() == 2).await;
            {
                let peer = peer_lock(&harness.state);
                for (request, user) in peer.prompt_requests.iter().zip(["rejected", "retry"]) {
                    assert_eq!(request.prompt, fallback_prompt(user));
                }
            }
            harness.complete(reason).await;
            completion_changed(&mut changes).await.unwrap();
            assert!(harness.session.host_instructions().unwrap().sent);
            harness
                .session
                .submit(input("after confirmation"))
                .await
                .unwrap();
            harness.wait(|peer| peer.prompt_requests.len() == 3).await;
            assert_eq!(
                peer_lock(&harness.state).prompt_requests[2].prompt,
                input("after confirmation")
            );
            harness.complete(StopReason::EndTurn).await;
            harness.finish().await;
        }
    }

    fn fallback_instruction_scenario() -> Scenario {
        Scenario {
            prepare: Some(Arc::new(|_| {
                Box::pin(async {
                    Ok(OpenSetup {
                        instructions: Some("Host instructions".into()),
                        ..OpenSetup::default()
                    })
                })
            })),
            ..Scenario::default()
        }
    }

    async fn observe_compaction(harness: &mut Harness, notification_update: SessionUpdate) {
        harness
            .updates(vec![update("business", notification_update.clone())])
            .await;
        loop {
            if let Event::Update(notification, _) = harness.event().await
                && notification.update == notification_update
            {
                break;
            }
        }
    }

    #[tokio::test]
    async fn completed_compaction_resends_instructions_next_turn_once_even_during_a_prompt() {
        for delivery in ["prompt", "standard", "antigravity"] {
            let mut scenario = fallback_instruction_scenario();
            if delivery == "standard" {
                scenario.capabilities.session_capabilities.system_prompt =
                    Some(SessionSystemPromptCapabilities::new());
            } else if delivery == "antigravity" {
                scenario.capabilities.meta = Some(antigravity_meta(serde_json::json!(true)));
            }
            let mut harness = Harness::new(Open::New, scenario);
            harness.ready().await;
            let mut changes = harness.session.completion_changes();
            harness.session.submit(input("first")).await.unwrap();
            harness.wait(|peer| peer.prompt_requests.len() == 1).await;
            harness.complete(StopReason::EndTurn).await;
            completion_changed(&mut changes).await.unwrap();

            for status in [
                CompactionStatus::InProgress,
                CompactionStatus::Failed,
                CompactionStatus::Cancelled,
            ] {
                observe_compaction(
                    &mut harness,
                    SessionUpdate::CompactionUpdate(CompactionUpdate::new("compact-1", status)),
                )
                .await;
                assert!(harness.session.host_instructions().unwrap().sent);
            }
            observe_compaction(
                &mut harness,
                SessionUpdate::CompactionSummaryChunk(CompactionSummaryChunk::new(
                    "compact-1",
                    ContentBlock::from("summary"),
                )),
            )
            .await;
            assert!(harness.session.host_instructions().unwrap().sent);
            let completed = |id| {
                SessionUpdate::CompactionUpdate(CompactionUpdate::new(
                    id,
                    CompactionStatus::Completed,
                ))
            };
            observe_compaction(&mut harness, completed("compact-1")).await;
            assert!(!harness.session.host_instructions().unwrap().sent);
            harness.session.submit(input("second")).await.unwrap();
            harness.wait(|peer| peer.prompt_requests.len() == 2).await;
            assert_eq!(
                peer_lock(&harness.state).prompt_requests[1].prompt,
                fallback_prompt("second")
            );

            // This reset must survive the response to the already dispatched prompt.
            observe_compaction(&mut harness, completed("compact-2")).await;
            assert_eq!(peer_lock(&harness.state).prompt_requests.len(), 2);
            harness.complete(StopReason::Cancelled).await;
            completion_changed(&mut changes).await.unwrap();
            assert!(!harness.session.host_instructions().unwrap().sent);
            harness.session.submit(input("third")).await.unwrap();
            harness.wait(|peer| peer.prompt_requests.len() == 3).await;
            assert_eq!(
                peer_lock(&harness.state).prompt_requests[2].prompt,
                fallback_prompt("third")
            );
            harness.complete(StopReason::EndTurn).await;
            completion_changed(&mut changes).await.unwrap();
            observe_compaction(&mut harness, completed("compact-2")).await;
            assert!(harness.session.host_instructions().unwrap().sent);
            harness.session.submit(input("fourth")).await.unwrap();
            harness.wait(|peer| peer.prompt_requests.len() == 4).await;
            assert_eq!(
                peer_lock(&harness.state).prompt_requests[3].prompt,
                input("fourth")
            );
            harness.complete(StopReason::EndTurn).await;
            harness.finish().await;
        }
    }

    fn fallback_prompt(user: &str) -> Vec<ContentBlock> {
        vec![
            ContentBlock::Text(
                TextContent::new("Host instructions")
                    .annotations(Annotations::new().audience(vec![Role::Assistant])),
            ),
            ContentBlock::Text(TextContent::new(user)),
        ]
    }

    #[tokio::test]
    async fn host_instructions_remain_pending_after_transport_loss_and_recover_on_reopen() {
        let mut harness = Harness::new(Open::New, fallback_instruction_scenario());
        harness.ready().await;
        let session = harness.session.clone();
        session.submit(input("response lost")).await.unwrap();
        harness.wait(|peer| peer.prompt_requests.len() == 1).await;
        assert_eq!(
            peer_lock(&harness.state).prompt_requests[0].prompt,
            fallback_prompt("response lost")
        );
        harness.control.send(PeerCommand::Eof).await.unwrap();
        harness.join().await;
        let snapshot = session.snapshot().await.unwrap();
        assert!(snapshot.last_completed.unwrap().result.is_err());
        assert!(!snapshot.host_instructions.unwrap().sent);

        let mut reopened = Harness::new(
            Open::Recover("business".into()),
            fallback_instruction_scenario(),
        );
        reopened.ready().await;
        reopened
            .session
            .submit(input("after transport loss"))
            .await
            .unwrap();
        reopened.wait(|peer| peer.prompt_requests.len() == 1).await;
        assert_eq!(
            peer_lock(&reopened.state).prompt_requests[0].prompt,
            fallback_prompt("after transport loss")
        );
        reopened.complete(StopReason::EndTurn).await;
        reopened.finish().await;
    }

    #[tokio::test]
    async fn host_instructions_retry_after_real_sdk_publication_failure() {
        // Keep the SDK close callback open: its consumer queue still accepts
        // callbacks, but EOF makes RequestPublication reject the outgoing request.
        let (closing, closed) = oneshot::channel();
        let release = Arc::new(Notify::new());
        let gate = release.clone();
        let sdk = tokio::spawn(async move {
            Client
                .v1()
                .on_close(async move |connection| {
                    closing.send(connection).unwrap();
                    gate.notified().await;
                    Ok(())
                })
                .connect_to(ByteStreams::new(
                    tokio::io::sink().compat_write(),
                    tokio::io::empty().compat(),
                ))
                .await
        });
        let closing = tokio::time::timeout(Duration::from_secs(5), closed)
            .await
            .unwrap()
            .unwrap();
        let deliveries = Arc::new(Mutex::new(Vec::new()));
        let delivered = deliveries.clone();
        let mut scenario = fallback_instruction_scenario();
        scenario.prepare = Some(Arc::new(move |_| {
            let delivered = delivered.clone();
            Box::pin(async move {
                Ok(OpenSetup {
                    instructions: Some("Host instructions".into()),
                    on_host_context: Some(Box::new(move |event| {
                        if let HostContextEvent::Responded { received, .. } = event {
                            delivered.lock().unwrap().push(received);
                        }
                    })),
                    ..OpenSetup::default()
                })
            })
        }));
        let mut harness = Harness::new(Open::New, scenario);
        harness.ready().await;
        let mut changes = harness.session.completion_changes();
        // Inject only the failing transport handle at the real session/SDK
        // boundary; the original owner and its subsequent public submit stay live.
        {
            let mut owner = lock(&harness.session.state);
            start_prompt(
                &closing,
                &harness.session.state,
                &mut owner,
                PromptContent {
                    user: input("not enqueued"),
                    host: input("unpublished host state"),
                    client_input_id: None,
                },
                PromptOrigin::User(None),
                &mut Vec::new(),
            )
            .unwrap();
        }
        completion_changed(&mut changes).await.unwrap();
        let snapshot = harness.session.snapshot().await.unwrap();
        assert!(snapshot.ready);
        assert!(
            matches!(snapshot.last_completed.unwrap().result, Err(error) if agent_client_protocol::is_incoming_transport_closed(&error))
        );
        assert!(!snapshot.host_instructions.unwrap().sent);
        assert!(peer_lock(&harness.state).prompt_requests.is_empty());
        assert_eq!(
            *deliveries.lock().unwrap(),
            [false],
            "SDK publication failure must not confirm business-owned context"
        );
        harness
            .session
            .submit(input("retry after enqueue failure"))
            .await
            .unwrap();
        harness.wait(|peer| peer.prompt_requests.len() == 1).await;
        assert_eq!(
            peer_lock(&harness.state).prompt_requests[0].prompt,
            fallback_prompt("retry after enqueue failure")
        );
        harness.complete(StopReason::EndTurn).await;
        completion_changed(&mut changes).await.unwrap();
        assert!(harness.session.host_instructions().unwrap().sent);
        assert_eq!(*deliveries.lock().unwrap(), [false, true]);
        harness.finish().await;
        release.notify_one();
        tokio::time::timeout(Duration::from_secs(5), sdk)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn asynchronous_prepare_keeps_receiving_and_does_not_open_until_success() {
        let release = Arc::new(Notify::new());
        let gate = release.clone();
        let calls = Arc::new(AtomicU64::new(0));
        let callback_calls = calls.clone();
        let mut harness = Harness::new(
            Open::Load("business".into()),
            Scenario {
                prepare: Some(Arc::new(move |_| {
                    callback_calls.fetch_add(1, Ordering::SeqCst);
                    let gate = gate.clone();
                    Box::pin(async move {
                        gate.notified().await;
                        Ok(OpenSetup {
                            instructions: Some(String::new()),
                            ..OpenSetup::default()
                        })
                    })
                })),
                ..Scenario::default()
            },
        );
        assert!(matches!(harness.event().await, Event::Initialized { .. }));
        harness
            .updates(vec![update(
                "business",
                text("received during host preparation"),
            )])
            .await;
        assert!(matches!(harness.event().await, Event::Update(..)));
        assert!(!harness.session.snapshot().await.unwrap().ready);
        assert!(matches!(
            harness.session.submit(input("too early")).await,
            Err(Error::NotReady)
        ));
        assert!(peer_lock(&harness.state).opens.is_empty());
        release.notify_one();
        harness.ready().await;
        assert_eq!(harness.session.host_instructions(), None);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(peer_lock(&harness.state).opens, vec!["load"]);
        harness
            .session
            .submit(input("no empty instruction block"))
            .await
            .unwrap();
        harness.wait(|peer| !peer.prompts.is_empty()).await;
        assert_eq!(
            peer_lock(&harness.state).prompt_requests[0].prompt,
            input("no empty instruction block")
        );
        harness.complete(StopReason::EndTurn).await;
        assert!(matches!(harness.event().await, Event::Completed(_)));
        harness.finish().await;
    }

    #[tokio::test]
    async fn invalid_protocol_is_rejected_before_preparation() {
        use agent_client_protocol::UntypedRole;
        let (client_writer, agent_reader) = tokio::io::duplex(64 * 1024);
        let (agent_writer, client_reader) = tokio::io::duplex(64 * 1024);
        // Agent.v1 normalizes initialize responses; the SDK raw role preserves an invalid version.
        let peer = tokio::spawn(
        UntypedRole
            .builder()
            .on_receive_request(
                async |_: InitializeRequest,
                       responder: agent_client_protocol::Responder<InitializeResponse>,
                       _: agent_client_protocol::ConnectionTo<UntypedRole>| {
                    responder.respond(InitializeResponse::new(ProtocolVersion::V0))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async |_: NewSessionRequest,
                       _: agent_client_protocol::Responder<NewSessionResponse>,
                       _: agent_client_protocol::ConnectionTo<UntypedRole>|
                       -> Result<(), RpcError> {
                    panic!("invalid protocol must not send session/new")
                },
                agent_client_protocol::on_receive_request!(),
            )
            .connect_with(
                ByteStreams::new(agent_writer.compat_write(), agent_reader.compat()),
                async |connection| {
                    connection.incoming_closed().await;
                    Ok(())
                },
            ),
    );
        let (session, _observer, driver) = channel(OpenRequest {
            cwd: "/unused".into(),
            intent: Open::New,
            cleanup: CleanupBudget::new(Duration::from_secs(2)),
            on_text_performance: None,
            on_statistics_observation: None,
            expected_server_version: None,
            prepare: Some(Arc::new(|_| {
                panic!("invalid protocol must not invoke prepare")
            })),
        });
        let driver = tokio::spawn(driver.run_isolated(client_writer, client_reader));
        // The official client rejects V0 before producing a typed InitializeResponse.
        match opened(&session).await {
            Err(Error::Rpc(error)) => assert_eq!(
                error.code,
                agent_client_protocol::ErrorCode::INVALID_REQUEST
            ),
            result => panic!("invalid protocol must fail at initialize: {result:?}"),
        }
        let exit = tokio::time::timeout(Duration::from_secs(5), driver)
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(exit.reason, ExitReason::OpenFailed(Error::Rpc(error))
        if error.code == agent_client_protocol::ErrorCode::INVALID_REQUEST)
        );
        tokio::time::timeout(Duration::from_secs(5), peer)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn preparation_errors_and_version_rejections_never_send_lifecycle_requests() {
        for failure in [
            "server-version",
            "prepare",
            "host-preparation",
            "http-capability",
        ] {
            let calls = Arc::new(AtomicU64::new(0));
            let callback_calls = calls.clone();
            let mut scenario = Scenario {
                prepare: Some(Arc::new(move |_| {
                    callback_calls.fetch_add(1, Ordering::SeqCst);
                    Box::pin(async move {
                        if failure == "prepare" {
                            Err(Error::Rpc(
                                RpcError::invalid_params().data("host preparation failed"),
                            ))
                        } else if failure == "host-preparation" {
                            Err(Error::Preparation("native helper asset is missing".into()))
                        } else {
                            Ok(OpenSetup {
                                mcp_servers: vec![http_server()],
                                ..OpenSetup::default()
                            })
                        }
                    })
                })),
                ..Scenario::default()
            };
            if failure == "server-version" {
                scenario.expected_server_version = Some("required".into());
            }
            let harness = Harness::new(Open::New, scenario);
            let session = harness.session.clone();
            let state = harness.state.clone();
            let mut changes = session.completion_changes();
            let error = opened(&session).await.unwrap_err();
            match (failure, error) {
                ("server-version", Error::ServerVersionMismatch)
                | ("http-capability", Error::Unsupported) => {}
                ("prepare", Error::Rpc(error)) => assert_eq!(
                    error,
                    RpcError::invalid_params().data("host preparation failed")
                ),
                ("host-preparation", Error::Preparation(message)) => {
                    assert_eq!(message, "native helper asset is missing");
                }
                (_, error) => panic!("unexpected {failure} result: {error:?}"),
            }
            let exit = harness.join().await;
            assert!(matches!(exit.reason, ExitReason::OpenFailed(_)));
            assert!(peer_lock(&state).opens.is_empty());
            assert_eq!(
                calls.load(Ordering::SeqCst),
                u64::from(matches!(
                    failure,
                    "prepare" | "host-preparation" | "http-capability"
                ))
            );
            assert!(completion_changed(&mut changes).await.is_err());
            assert_eq!(*changes.borrow(), 0);
            let snapshot = session.snapshot().await.unwrap();
            assert!(snapshot.closing);
            assert!(!snapshot.ready);
            assert!(snapshot.last_completed.is_none());
        }
    }

    #[tokio::test]
    async fn close_eof_and_driver_cancellation_drop_pending_preparation_and_wake_waiters() {
        for ending in ["close", "eof", "driver-drop"] {
            let (dropped, cancelled) = oneshot::channel::<()>();
            let dropped = Arc::new(Mutex::new(Some(dropped)));
            let started = Arc::new(Notify::new());
            let entered = started.clone();
            let harness = Harness::new(
                Open::New,
                Scenario {
                    prepare: Some(Arc::new(move |_| {
                        let guard = dropped.lock().unwrap().take().expect("prepare called once");
                        let entered = entered.clone();
                        Box::pin(async move {
                            let _guard = guard;
                            entered.notify_one();
                            std::future::pending::<Result<OpenSetup, Error>>().await
                        })
                    })),
                    ..Scenario::default()
                },
            );
            tokio::time::timeout(Duration::from_secs(5), started.notified())
                .await
                .unwrap();
            let session = harness.session.clone();
            let state = harness.state.clone();
            let mut changes = session.completion_changes();
            assert!(session.snapshot().await.unwrap().last_completed.is_none());
            match ending {
                "close" => session.close().await.unwrap(),
                "eof" => harness.control.send(PeerCommand::Eof).await.unwrap(),
                "driver-drop" => harness.driver.abort(),
                _ => unreachable!(),
            }
            if ending == "driver-drop" {
                assert!(harness.driver.await.unwrap_err().is_cancelled());
                tokio::time::timeout(Duration::from_secs(5), harness.peer)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
            } else {
                let exit = harness.join().await;
                assert!(!exit.cleanup_timed_out);
            }
            assert!(
                tokio::time::timeout(Duration::from_secs(5), cancelled)
                    .await
                    .unwrap()
                    .is_err()
            );
            assert!(matches!(
                opened(&session).await,
                Err(Error::Closed | Error::Rpc(_))
            ));
            assert!(peer_lock(&state).opens.is_empty());
            assert_eq!(peer_lock(&state).closes, 0);
            assert!(completion_changed(&mut changes).await.is_err());
            assert_eq!(*changes.borrow(), 0);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn text_performance_counts_only_the_active_pure_text_turn() {
        let mut harness = Harness::new(Open::New, Scenario::default());
        harness.ready().await;

        let mut previous = None;
        for (index, disqualify) in [false, true].into_iter().enumerate() {
            let run = harness.session.submit(input("text")).await.unwrap();
            if let Some(previous) = previous {
                harness.session.with_idle_completion(previous, || {
                    panic!("an older completion must not publish while a newer turn is active");
                });
            }
            harness
                .wait(|state| state.prompt_requests.len() == index + 1)
                .await;
            tokio::time::advance(Duration::from_millis(300)).await;
            harness.updates(vec![update("business", text("风🌧"))]).await;
            assert!(
                matches!(harness.event_including_samples().await, Event::Update(update, None) if update.update == text("风🌧"))
            );
            let Event::TextPerformance(live) = harness.event_including_samples().await else {
                panic!("expected live sample before the prompt response");
            };
            assert_eq!(
                live.performance,
                TextPerformance {
                    characters: 2,
                    response_millis: 300
                }
            );

            if disqualify {
                harness.control.send(PeerCommand::Permission).await.unwrap();
                let Event::Permission { id, .. } = harness.event().await else {
                    panic!("expected permission request");
                };
                harness.session.answer_permission(id, None).await.unwrap();
            }
            tokio::time::advance(Duration::from_millis(200)).await;
            harness
                .updates(vec![update("business", text("云雨雪"))])
                .await;
            assert!(
                matches!(harness.event_including_samples().await, Event::Update(update, None) if update.update == text("云雨雪"))
            );
            if !disqualify {
                let Event::TextPerformance(sample) = harness.event_including_samples().await else {
                    panic!("expected the second live sample");
                };
                assert_eq!(
                    sample.performance,
                    TextPerformance {
                        characters: 5,
                        response_millis: 500
                    }
                );
            }
            tokio::time::advance(Duration::from_millis(100)).await;
            harness.complete(StopReason::EndTurn).await;
            let Event::Completed(completed) = harness.event().await else {
                panic!("expected the real prompt response");
            };
            assert_eq!(completed.run, run);
            let window = completed
                .successful_prompt_window
                .expect("successful text prompt window");
            assert_eq!(window.text.last_user_text.bytes, 4);
            assert!(window.started_at <= window.finished_at);
            let mut published = false;
            harness
                .session
                .with_idle_completion(run, || published = true);
            assert!(published);
            previous = Some(run);
            assert_eq!(
                completed.text_performance,
                (!disqualify).then_some(TextPerformance {
                    characters: 5,
                    response_millis: 600,
                })
            );
        }
        harness.finish().await;
    }

    #[test]
    fn prompt_fingerprints_cover_the_terminal_text_and_complete_wire_text() {
        let host = ContentBlock::Text(
            TextContent::new("Host context\n")
                .annotations(Annotations::new().audience(vec![Role::Assistant])),
        );
        let mut content = vec![host, ContentBlock::Text(TextContent::new(" 用户输入 "))];
        let fingerprint = |text: &str| PromptTextFingerprint {
            bytes: text.len(),
            sha256: Sha256::digest(text).into(),
        };
        let text = PromptTextFingerprints::from_content(&content).unwrap();
        assert_eq!(text.last_user_text, fingerprint("用户输入"));
        assert_eq!(
            text.space_joined_text,
            Some(fingerprint("Host context\n  用户输入 "))
        );
        content.insert(
            1,
            ContentBlock::ResourceLink(schema::ResourceLink::new("asset", "file:///asset")),
        );
        let text = PromptTextFingerprints::from_content(&content).unwrap();
        assert_eq!(text.last_user_text, fingerprint("用户输入"));
        assert_eq!(text.space_joined_text, None);
    }

    #[tokio::test]
    async fn official_new_load_resume_and_realtime_load_replay() {
        for intent in [
            Open::New,
            Open::Load("business".into()),
            Open::Resume("business".into()),
            Open::Recover("business".into()),
        ] {
            let mut harness = Harness::new(
                intent.clone(),
                Scenario {
                    load_replay: true,
                    ..Scenario::default()
                },
            );
            let Event::Initialized { capabilities, .. } = harness.event().await else {
                panic!("initialize must precede every setup or replay event");
            };
            assert_eq!(*capabilities, Scenario::default().capabilities);
            if matches!(intent, Open::Load(_) | Open::Recover(_)) {
                assert!(matches!(
                    harness.event().await,
                    Event::Update(
                        SessionNotification {
                            update: SessionUpdate::AgentMessageChunk(_),
                            ..
                        },
                        _
                    )
                ));
                assert!(matches!(
                    harness.event().await,
                    Event::Update(
                        SessionNotification {
                            update: SessionUpdate::ConfigOptionUpdate(_),
                            ..
                        },
                        _
                    )
                ));
                let replaying = harness.session.snapshot().await.unwrap();
                assert!(
                    !replaying.ready,
                    "history must arrive while Load response is still held"
                );
                assert_eq!(replaying.config_options, Some(configs("b")));
                harness
                    .control
                    .send(PeerCommand::ReleaseLoad)
                    .await
                    .unwrap();
            }
            let ready = harness.ready().await;
            assert_eq!(ready.session_id.to_string(), "business");
            assert_eq!(
                harness.session.opened().await.unwrap().to_string(),
                "business"
            );
            assert!(
                harness
                    .session
                    .snapshot()
                    .await
                    .unwrap()
                    .server_info
                    .is_none()
            );
            assert_eq!(ready.config_options, Some(configs("a")));
            let snapshot = harness.session.snapshot().await.unwrap();
            assert_eq!(
                snapshot.resumed_without_history,
                matches!(intent, Open::Resume(_))
            );
            assert_eq!(
                snapshot.config_options,
                Some(configs("a")),
                "setup response follows pre-load update"
            );
            assert!(peer_lock(&harness.state).boolean_advertised);
            let initialize = peer_lock(&harness.state)
                .initialize_request
                .as_ref()
                .unwrap()
                .to_untyped_message()
                .unwrap();
            assert!(
                initialize.params["clientCapabilities"]["session"]["compaction"]
                    .as_object()
                    .unwrap()
                    .is_empty()
            );
            assert!(
                initialize.params["clientCapabilities"]["session"]["configOptions"]["boolean"]
                    .as_object()
                    .unwrap()
                    .is_empty()
            );
            assert_eq!(
                peer_lock(&harness.state).opens,
                vec![match intent {
                    Open::New => "new",
                    Open::Load(_) => "load",
                    Open::Resume(_) => "resume",
                    Open::Recover(_) => "load",
                }]
            );
            let exit = harness.finish().await;
            assert!(exit.sdk_finished && !exit.cleanup_timed_out);
        }
    }

    #[tokio::test]
    async fn recover_uses_only_the_negotiated_method_and_preserves_load_rejection() {
        let mut resume = Harness::new(
            Open::Recover("business".into()),
            Scenario {
                capabilities: Scenario::default().capabilities.load_session(false),
                ..Scenario::default()
            },
        );
        assert_eq!(resume.ready().await.session_id, SessionId::new("business"));
        assert_eq!(peer_lock(&resume.state).opens, ["resume"]);
        resume.finish().await;

        let mut unsupported = Harness::new(
            Open::Recover("business".into()),
            Scenario {
                capabilities: AgentCapabilities::new(),
                ..Scenario::default()
            },
        );
        assert!(matches!(
            unsupported.event().await,
            Event::Initialized { .. }
        ));
        assert!(matches!(
            opened(&unsupported.session).await,
            Err(Error::Unsupported)
        ));
        assert!(peer_lock(&unsupported.state).opens.is_empty());
        unsupported.join().await;

        let mut reject = Harness::new(
            Open::Recover("business".into()),
            Scenario {
                load_replay: true,
                ..Scenario::default()
            },
        );
        reject.wait(|state| state.held_load.is_some()).await;
        let failure = RpcError::invalid_params().data("retained peer detail");
        reject
            .control
            .send(PeerCommand::FailLoad(failure.clone()))
            .await
            .unwrap();
        assert!(
            matches!(opened(&reject.session).await, Err(Error::Rpc(error)) if error == failure)
        );
        assert!(matches!(reject.frame().await, Event::Initialized { .. }));
        assert_eq!(
            entry_page(&mut reject.observer).await,
            [message_entry(
                0,
                0,
                EntryKind::Text,
                vec![chunk("replayed before response")]
            )]
        );
        assert!(
            matches!(reject.frame().await, Event::Update(actual, None) if actual == config_update(configs("b")))
        );
        assert!(matches!(
            reject.frame().await,
            Event::Failed(Error::Rpc(error)) if error == failure
        ));
        assert!(reject.observer.recv().await.is_none());
        assert_eq!(peer_lock(&reject.state).opens, ["load"]);
        reject.join().await;
    }

    async fn opened(session: &Session) -> Result<SessionId, Error> {
        tokio::time::timeout(Duration::from_secs(5), session.opened())
            .await
            .expect("open must settle")
    }

    #[tokio::test]
    async fn initialized_capabilities_survive_a_payload_above_the_old_byte_window() {
        let mut meta = Meta::new();
        meta.insert("large".into(), "x".repeat(8 * 1024 * 1024).into());
        let mut harness = Harness::new(
            Open::New,
            Scenario {
                capabilities: Scenario::default().capabilities.meta(meta),
                ..Scenario::default()
            },
        );
        let Event::Initialized { capabilities, .. } = harness.frame().await else {
            panic!("initialize capabilities must be delivered");
        };
        assert_eq!(
            capabilities.meta.as_ref().unwrap()["large"]
                .as_str()
                .unwrap()
                .len(),
            8 * 1024 * 1024
        );
        assert!(matches!(harness.frame().await, Event::Ready(_)));
        assert_eq!(
            opened(&harness.session).await.unwrap().to_string(),
            "business"
        );
        assert_eq!(peer_lock(&harness.state).opens, vec!["new"]);
        let exit = harness.finish().await;
        assert_eq!(exit.observation_gap, None);
    }

    #[tokio::test]
    async fn expected_server_version_is_checked_before_every_business_open() {
        for intent in [
            Open::New,
            Open::Load("business".into()),
            Open::Resume("business".into()),
        ] {
            for version in [None, Some("other"), Some("1.2.3")] {
                let mut harness = Harness::new(
                    intent.clone(),
                    Scenario {
                        expected_server_version: Some("1.2.3".into()),
                        server_info: version
                            .map(|version| Implementation::new("any-agent", version)),
                        ..Scenario::default()
                    },
                );
                if version == Some("1.2.3") {
                    assert_eq!(
                        opened(&harness.session).await.unwrap().to_string(),
                        "business"
                    );
                    harness.ready().await;
                    assert_eq!(peer_lock(&harness.state).opens.len(), 1);
                    harness.finish().await;
                } else {
                    assert!(matches!(
                        opened(&harness.session).await,
                        Err(Error::ServerVersionMismatch)
                    ));
                    assert!(matches!(
                        harness.event().await,
                        Event::Failed(Error::ServerVersionMismatch)
                    ));
                    let session = harness.session.clone();
                    let state = harness.state.clone();
                    let exit = harness.join().await;
                    assert!(peer_lock(&state).opens.is_empty());
                    assert!(matches!(
                        exit.reason,
                        ExitReason::OpenFailed(Error::ServerVersionMismatch)
                    ));
                    assert_eq!(
                        exit.server_info.as_ref().map(|info| info.version.as_str()),
                        version
                    );
                    assert!(!exit.auth_methods.is_empty());
                    assert!(matches!(
                        opened(&session).await,
                        Err(Error::ServerVersionMismatch)
                    ));
                }
            }
        }
    }

    #[tokio::test]
    async fn load_replays_both_large_backlogs_before_ready_and_boundary_live() {
        for chunks in [
            (0..70)
                .map(|index| update("business", text(&format!("history {index}"))))
                .collect::<Vec<_>>(),
            ["a", "b", "c"]
                .map(|symbol| update("business", text(&symbol.repeat(3 * 1024 * 1024))))
                .to_vec(),
        ] {
            let mut harness = Harness::new(
                Open::Load("business".into()),
                Scenario {
                    load_replay: true,
                    ..Scenario::default()
                },
            );
            harness.wait(|state| state.held_load.is_some()).await;
            harness.updates(chunks.clone()).await;
            let replayed_tool = update(
                "business",
                SessionUpdate::ToolCall(
                    ToolCall::new("tool", "Replayed tool").raw_output("before Ready"),
                ),
            );
            let title = title_update(
                "business",
                SessionInfoUpdate::new().title("load replay title"),
            );
            harness
                .updates(vec![replayed_tool.clone(), title.clone()])
                .await;
            let mut titles = harness.session.title_changes();
            tokio::time::timeout(
                Duration::from_secs(5),
                titles.wait_for(|title| title.is_some()),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(
                *titles.borrow_and_update(),
                Some(SessionTitleUpdate::Set("load replay title".into()))
            );
            assert!(
                !harness.session.snapshot().await.unwrap().ready,
                "Load title arrives before its held response"
            );
            harness
                .control
                .send(PeerCommand::ReleaseLoad)
                .await
                .unwrap();
            let live_tool = update(
                "business",
                SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                    "tool",
                    ToolCallUpdateFields::new().raw_output("after Ready"),
                )),
            );
            let live = update("business", text("first live after the load response"));
            harness.updates(vec![live_tool.clone(), live.clone()]).await;
            assert_eq!(
                opened(&harness.session).await.unwrap().to_string(),
                "business"
            );
            harness
                .session
                .list(ListSessionsRequest::new())
                .await
                .unwrap();
            assert!(harness.session.has_observation());
            assert!(matches!(harness.frame().await, Event::Initialized { .. }));
            let expected = [
                update("business", text("replayed before response")),
                config_update(configs("b")),
            ]
            .into_iter()
            .chain(chunks)
            .chain([replayed_tool, title])
            .collect::<Vec<_>>();
            let mut received = Vec::new();
            let mut pages = 0;
            loop {
                match harness.frame().await {
                    Event::EntryPage { changes } => {
                        assert!(!changes.is_empty());
                        pages += 1;
                        received.extend(remote_display_updates(changes));
                    }
                    Event::Update(update, None) => received.push(update),
                    Event::Ready(response) => {
                        assert_eq!(response.session_id, SessionId::new("business"));
                        break;
                    }
                    other => panic!("unexpected frame in load replay: {other:?}"),
                }
            }
            assert!(pages > 1);
            assert!(received == expected, "replay order or payload changed");
            assert_eq!(
                entry_page(&mut harness.observer).await,
                [EntryChange::Tool {
                    index: 1,
                    call: ToolCall::new("tool", "Replayed tool").raw_output("after Ready"),
                }]
            );
            assert!(matches!(harness.event().await, Event::Update(actual, None) if actual == live));
            let session = harness.session.clone();
            harness.finish().await;
            assert_eq!(opened(&session).await.unwrap().to_string(), "business");
        }
    }

    #[tokio::test]
    async fn observer_dropped_before_load_does_not_lose_replayed_history() {
        let mut harness = Harness::new(
            Open::Load("business".into()),
            Scenario {
                load_replay: true,
                ..Scenario::default()
            },
        );
        drop(std::mem::replace(
            &mut harness.observer,
            observe::channel().1,
        ));
        harness.wait(|state| state.held_load.is_some()).await;
        harness
            .control
            .send(PeerCommand::ReleaseLoad)
            .await
            .unwrap();
        assert_eq!(
            opened(&harness.session).await.unwrap(),
            SessionId::new("business")
        );
        let (mut restored, snapshot) = harness.session.reobserve().unwrap().unwrap();
        assert!(!snapshot.resumed_without_history);
        assert!(matches!(
            receive(&mut restored).await,
            Event::Initialized { .. }
        ));
        assert_eq!(
            entry_page(&mut restored).await,
            [message_entry(
                0,
                0,
                EntryKind::Text,
                vec![chunk("replayed before response")]
            )]
        );
        assert!(matches!(receive(&mut restored).await, Event::Ready(_)));
        assert_eq!(peer_lock(&harness.state).opens, ["load"]);
        harness.finish().await;
    }

    #[tokio::test]
    async fn optimistic_user_entry_matches_structured_echoes_and_claims_compatible_ids() {
        fn echo(content: ContentBlock, id: Option<&str>) -> SessionNotification {
            update(
                "business",
                SessionUpdate::UserMessageChunk(
                    ContentChunk::new(content).message_id(id.map(MessageId::new)),
                ),
            )
        }
        let mut harness = Harness::new(
            Open::New,
            Scenario {
                prepare: Some(Arc::new(|_| {
                    Box::pin(async {
                        Ok(OpenSetup {
                            instructions: Some("SDK instructions".into()),
                            ..OpenSetup::default()
                        })
                    })
                })),
                ..Scenario::default()
            },
        );
        harness.ready().await;
        let user = ContentBlock::Text(TextContent::new("same text"));
        let annotated = ContentBlock::Text(
            TextContent::new("same text")
                .annotations(Annotations::new().audience(vec![Role::User])),
        );
        let host = ContentBlock::Text(
            TextContent::new("host workflow")
                .annotations(Annotations::new().audience(vec![Role::Assistant])),
        );
        harness
            .session
            .submit_with_host_context(vec![user.clone()], vec![host.clone()])
            .await
            .unwrap();
        harness.wait(|peer| peer.prompt_requests.len() == 1).await;
        assert_eq!(
            peer_lock(&harness.state).prompt_requests[0].prompt,
            [
                ContentBlock::Text(
                    TextContent::new("SDK instructions")
                        .annotations(Annotations::new().audience(vec![Role::Assistant]))
                ),
                host,
                user.clone(),
            ]
        );
        assert_eq!(
            entry_page(&mut harness.observer).await,
            [message_entry(
                0,
                0,
                EntryKind::User,
                vec![ContentChunk::new(user.clone())]
            )]
        );
        harness
            .updates(vec![
                echo(user.clone(), None),
                echo(user.clone(), Some("claimed")),
                echo(annotated.clone(), Some("claimed")),
                echo(user.clone(), Some("other")),
                echo(user.clone(), Some("other")),
            ])
            .await;
        harness
            .session
            .list(ListSessionsRequest::new())
            .await
            .unwrap();
        assert_eq!(
            entry_page(&mut harness.observer).await,
            [
                message_entry(
                    0,
                    0,
                    EntryKind::User,
                    vec![ContentChunk::new(annotated).message_id("claimed")]
                ),
                message_entry(
                    1,
                    0,
                    EntryKind::User,
                    vec![ContentChunk::new(user.clone()).message_id("other"); 2]
                ),
            ]
        );
        harness.complete(StopReason::EndTurn).await;
        assert!(matches!(harness.frame().await, Event::Completed(_)));

        harness.session.submit(vec![user.clone()]).await.unwrap();
        harness.wait(|peer| peer.prompt_requests.len() == 2).await;
        assert_eq!(
            entry_page(&mut harness.observer).await,
            [message_entry(
                2,
                0,
                EntryKind::User,
                vec![ContentChunk::new(user.clone())]
            )]
        );
        let unmatched = ContentBlock::Text(TextContent::new("different text"));
        harness
            .updates(vec![
                echo(unmatched.clone(), Some("new")),
                echo(user.clone(), Some("new")),
            ])
            .await;
        harness
            .session
            .list(ListSessionsRequest::new())
            .await
            .unwrap();
        assert_eq!(
            entry_page(&mut harness.observer).await,
            [message_entry(
                3,
                0,
                EntryKind::User,
                vec![
                    ContentChunk::new(unmatched).message_id("new"),
                    ContentChunk::new(user).message_id("new"),
                ]
            ),]
        );
        harness.complete(StopReason::EndTurn).await;
        assert!(matches!(harness.frame().await, Event::Completed(_)));
        harness.finish().await;
    }

    #[tokio::test]
    async fn cold_load_keeps_repeated_blocks_and_adjacent_assistant_parts() {
        let mut harness = Harness::new(
            Open::Load("business".into()),
            Scenario {
                load_replay: true,
                ..Scenario::default()
            },
        );
        harness.wait(|peer| peer.held_load.is_some()).await;
        let repeat = chunk("same old block");
        let thought = chunk("thinking").message_id("thought");
        let first = chunk("first").message_id("answer");
        let second = chunk("second");
        let third = chunk("third").message_id("new answer");
        let last = chunk("thinking again").message_id("thought");
        harness
            .updates(
                [
                    SessionUpdate::UserMessageChunk(repeat.clone()),
                    SessionUpdate::UserMessageChunk(repeat.clone()),
                    SessionUpdate::AgentThoughtChunk(thought.clone()),
                    SessionUpdate::AgentMessageChunk(first.clone()),
                    SessionUpdate::AgentMessageChunk(second.clone()),
                    SessionUpdate::AgentMessageChunk(third.clone()),
                    SessionUpdate::AgentThoughtChunk(last.clone()),
                ]
                .into_iter()
                .map(|note| update("business", note))
                .collect(),
            )
            .await;
        harness
            .control
            .send(PeerCommand::ReleaseLoad)
            .await
            .unwrap();
        opened(&harness.session).await.unwrap();

        assert!(matches!(harness.frame().await, Event::Initialized { .. }));
        assert_eq!(
            entry_page(&mut harness.observer).await,
            [message_entry(
                0,
                0,
                EntryKind::Text,
                vec![chunk("replayed before response")]
            )]
        );
        assert!(
            matches!(harness.frame().await, Event::Update(update, None) if update == config_update(configs("b")))
        );
        assert_eq!(
            entry_page(&mut harness.observer).await,
            [
                message_entry(1, 0, EntryKind::User, vec![repeat.clone(), repeat]),
                message_entry(2, 0, EntryKind::Thought, vec![thought]),
                message_entry(2, 1, EntryKind::Text, vec![first, second]),
                message_entry(2, 2, EntryKind::Text, vec![third]),
                message_entry(2, 3, EntryKind::Thought, vec![last]),
            ]
        );
        assert!(matches!(harness.frame().await, Event::Ready(_)));
        harness.finish().await;
    }

    #[tokio::test]
    async fn unknown_tool_patch_creates_zed_diagnostic_then_official_call_replaces_it() {
        let mut harness = Harness::new(Open::New, Scenario::default());
        harness.ready().await;
        harness
            .updates(vec![update(
                "business",
                SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                    "tool",
                    ToolCallUpdateFields::new()
                        .title("ignored")
                        .status(ToolCallStatus::Completed)
                        .raw_output("must not be applied"),
                )),
            )])
            .await;
        let diagnosis = "Tool call not found";
        assert_eq!(
            entry_page(&mut harness.observer).await,
            [EntryChange::Tool {
                index: 0,
                call: ToolCall::new("tool", diagnosis)
                    .kind(ToolKind::Fetch)
                    .status(ToolCallStatus::Failed)
                    .content(vec![diagnosis.into()]),
            }]
        );
        let actual = ToolCall::new("tool", "Actual call")
            .kind(ToolKind::Read)
            .raw_output("official result");
        harness
            .updates(vec![update(
                "business",
                SessionUpdate::ToolCall(actual.clone()),
            )])
            .await;
        assert_eq!(
            entry_page(&mut harness.observer).await,
            [EntryChange::Tool {
                index: 0,
                call: actual
            }]
        );
        harness.finish().await;
    }

    #[tokio::test]
    async fn reattach_reads_folded_tools_at_its_cut_then_live_updates_and_preserves_history_origin()
    {
        for (intent, load_supported, resumed) in [
            (Open::New, false, false),
            (Open::Resume("business".into()), true, true),
            (Open::Recover("business".into()), false, true),
        ] {
            let scenario = Scenario {
                capabilities: Scenario::default()
                    .capabilities
                    .load_session(load_supported),
                ..Scenario::default()
            };
            let mut harness = Harness::new(intent, scenario);
            harness.ready().await;
            let run = harness.session.submit(input("do the work")).await.unwrap();
            harness.wait(|state| !state.prompts.is_empty()).await;

            let initial = ToolCall::new("code", "Original title")
                .name("test_tool")
                .kind(ToolKind::Execute);
            harness
                .updates(vec![update(
                    "business",
                    SessionUpdate::ToolCall(initial.clone()),
                )])
                .await;
            assert!(
                matches!(harness.event().await, Event::Update(actual, None) if actual.update == SessionUpdate::ToolCall(initial.clone()))
            );
            harness
                .updates(vec![update(
                    "business",
                    SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                        "code",
                        ToolCallUpdateFields::new().status(ToolCallStatus::InProgress),
                    )),
                )])
                .await;
            assert!(
                matches!(harness.event().await, Event::Update(actual, None) if actual.update == SessionUpdate::ToolCall(initial.clone().status(ToolCallStatus::InProgress)))
            );
            drop(std::mem::replace(
                &mut harness.observer,
                observe::channel().1,
            ));

            let answer = update("business", text("answer"));
            let terminal = update(
                "business",
                SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                    "code",
                    ToolCallUpdateFields::new()
                        .status(ToolCallStatus::Completed)
                        .raw_output("saved output"),
                )),
            );
            let after_tool = update("business", text("after the tool"));
            harness
                .updates(vec![answer.clone(), terminal, after_tool.clone()])
                .await;
            harness.complete(StopReason::EndTurn).await;
            harness
                .session
                .list(ListSessionsRequest::new())
                .await
                .unwrap();
            assert!(!harness.session.has_observation());
            assert!(matches!(
                harness.session.interrupt(run).await,
                Err(Error::Stale)
            ));
            let (mut restored, cut) = harness.session.reobserve().unwrap().unwrap();
            assert_eq!(cut.resumed_without_history, resumed);
            assert!(cut.active_run.is_none());
            let completed = cut.last_completed.unwrap();
            assert_eq!(completed.run, run);
            assert_eq!(completed.result.unwrap().stop_reason, StopReason::EndTurn);
            assert_eq!(completed.summary, "answerafter the tool");

            let after_cut = update(
                "business",
                SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                    "code",
                    ToolCallUpdateFields::new().title("Updated title"),
                )),
            );
            harness.updates(vec![after_cut.clone()]).await;
            harness
                .session
                .list(ListSessionsRequest::new())
                .await
                .unwrap();
            assert!(matches!(
                receive(&mut restored).await,
                Event::Initialized { .. }
            ));
            assert_eq!(
                entry_page(&mut restored).await,
                [message_entry(
                    0,
                    0,
                    EntryKind::User,
                    vec![chunk("do the work")]
                )]
            );
            let folded = initial
                .status(ToolCallStatus::Completed)
                .raw_output("saved output");
            assert_eq!(
                entry_page(&mut restored).await,
                [EntryChange::Tool {
                    index: 1,
                    call: folded.clone()
                }]
            );
            assert_eq!(
                entry_page(&mut restored).await,
                [message_entry(
                    2,
                    0,
                    EntryKind::Text,
                    vec![chunk("answer"), chunk("after the tool")]
                )]
            );
            assert!(matches!(
                receive(&mut restored).await,
                Event::Completed(done) if done.run == run && done.completion_sequence == 1
            ));
            assert!(matches!(receive(&mut restored).await, Event::Ready(_)));
            let mut edited = folded;
            edited.title = "Updated title".into();
            assert_eq!(
                entry_page(&mut restored).await,
                [EntryChange::Tool {
                    index: 1,
                    call: edited
                }]
            );
            assert_eq!(
                peer_lock(&harness.state).opens,
                if resumed { ["resume"] } else { ["new"] }
            );
            harness.finish().await;
        }
    }

    #[tokio::test]
    async fn cancelled_opened_waiter_preserves_same_success_or_rpc_failure() {
        for fail in [false, true] {
            let harness = Harness::new(
                Open::Load("business".into()),
                Scenario {
                    load_replay: true,
                    ..Scenario::default()
                },
            );
            harness.wait(|state| state.held_load.is_some()).await;
            let mut waiter = Box::pin(harness.session.opened());
            tokio::select! {
                biased;
                result = &mut waiter => panic!("open is still held: {result:?}"),
                () = std::future::ready(()) => {}
            }
            drop(waiter);
            harness
                .control
                .send(if fail {
                    PeerCommand::FailLoad(RpcError::auth_required())
                } else {
                    PeerCommand::ReleaseLoad
                })
                .await
                .unwrap();
            let session = harness.session.clone();
            for _ in 0..2 {
                match opened(&session).await {
                    Err(Error::Rpc(error)) if fail => {
                        assert_eq!(error, RpcError::auth_required());
                    }
                    Ok(id) if !fail => assert_eq!(id.to_string(), "business"),
                    result => panic!("unexpected open result: {result:?}"),
                }
            }
            if fail {
                let exit = harness.join().await;
                assert!(matches!(exit.reason, ExitReason::OpenFailed(Error::Rpc(_))));
                assert!(matches!(opened(&session).await, Err(Error::Rpc(_))));
            } else {
                harness.finish().await;
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn opened_ends_on_eof_close_or_driver_cancellation_before_ready() {
        for ending in ["eof", "close", "close-then-response", "driver-drop"] {
            let mut harness = Harness::new(
                Open::Load("business".into()),
                Scenario {
                    load_replay: true,
                    ..Scenario::default()
                },
            );
            harness.wait(|state| state.held_load.is_some()).await;
            let title = title_update("business", SessionInfoUpdate::new().title("before failure"));
            harness.updates(vec![title.clone()]).await;
            tokio::time::timeout(
                Duration::from_secs(5),
                harness
                    .session
                    .title_changes()
                    .wait_for(|value| value.is_some()),
            )
            .await
            .unwrap()
            .unwrap();
            let mut observer = std::mem::replace(&mut harness.observer, observe::channel().1);
            match ending {
                "eof" => harness.control.send(PeerCommand::Eof).await.unwrap(),
                "close" | "close-then-response" => {
                    harness.session.close().await.unwrap();
                    assert!(matches!(opened(&harness.session).await, Err(Error::Closed)));
                    if ending == "close-then-response" {
                        harness
                            .control
                            .send(PeerCommand::ReleaseLoad)
                            .await
                            .unwrap();
                    }
                }
                "driver-drop" => harness.driver.abort(),
                _ => unreachable!(),
            }
            let session = harness.session.clone();
            if ending == "driver-drop" {
                assert!(harness.driver.await.unwrap_err().is_cancelled());
                tokio::time::timeout(Duration::from_secs(5), harness.peer)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
            } else {
                harness.join().await;
            }
            assert!(matches!(
                receive(&mut observer).await,
                Event::Initialized { .. }
            ));
            assert_eq!(
                entry_page(&mut observer).await,
                [message_entry(
                    0,
                    0,
                    EntryKind::Text,
                    vec![chunk("replayed before response")]
                )]
            );
            for expected in [config_update(configs("b")), title] {
                assert!(
                    matches!(receive(&mut observer).await, Event::Update(actual, None) if actual == expected)
                );
            }
            let Event::Failed(observed_failure) = receive(&mut observer).await else {
                panic!("unfinished Load must deliver its actual failure after the replay");
            };
            assert!(observer.recv().await.is_none());
            for _ in 0..2 {
                let result = opened(&session).await;
                if ending == "eof" {
                    match (result, &observed_failure) {
                        (Err(Error::Closed), Error::Closed) => {}
                        (Err(Error::Rpc(error)), Error::Rpc(observed)) => {
                            assert_eq!(error, *observed)
                        }
                        other => panic!("observation disagrees with open result: {other:?}"),
                    }
                } else {
                    assert!(matches!(result, Err(Error::Closed)));
                    assert!(matches!(observed_failure, Error::Closed));
                }
            }
        }
        let (session, observer, driver) = channel(OpenRequest {
            cwd: "/unused".into(),
            intent: Open::New,
            cleanup: CleanupBudget::new(Duration::from_secs(1)),
            on_text_performance: None,
            on_statistics_observation: None,
            expected_server_version: None,
            prepare: None,
        });
        drop(driver);
        drop(observer);
        assert!(matches!(opened(&session).await, Err(Error::Closed)));
        let mut titles = session.title_changes();
        assert_eq!(*titles.borrow_and_update(), None);
        assert!(titles.changed().await.is_err());
    }

    #[tokio::test]
    async fn opened_preserves_real_sdk_io_failure() {
        struct BrokenReader;
        impl tokio::io::AsyncRead for BrokenReader {
            fn poll_read(
                self: std::pin::Pin<&mut Self>,
                _: &mut std::task::Context<'_>,
                _: &mut tokio::io::ReadBuf<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Ready(Err(std::io::Error::other("open input failed")))
            }
        }
        let (session, _observer, driver) = channel(OpenRequest {
            cwd: "/unused".into(),
            intent: Open::New,
            cleanup: CleanupBudget::new(Duration::from_secs(1)),
            on_text_performance: None,
            on_statistics_observation: None,
            expected_server_version: None,
            prepare: None,
        });
        let exit = tokio::time::timeout(
            Duration::from_secs(5),
            driver.run_isolated(tokio::io::sink(), BrokenReader),
        )
        .await
        .unwrap();
        let sdk_error = exit.sdk_error.expect("real SDK read error");
        for _ in 0..2 {
            match opened(&session).await {
                Err(Error::Rpc(error)) => assert_eq!(error, sdk_error),
                result => panic!("SDK error must remain observable: {result:?}"),
            }
        }
    }

    #[tokio::test]
    async fn capabilities_fail_before_open_without_fallback() {
        for intent in [
            Open::Load("business".into()),
            Open::Resume("business".into()),
        ] {
            let mut harness = Harness::new(
                intent,
                Scenario {
                    capabilities: AgentCapabilities::default(),
                    ..Scenario::default()
                },
            );
            assert!(matches!(harness.event().await, Event::Initialized { .. }));
            assert!(matches!(
                harness.event().await,
                Event::Failed(Error::Unsupported)
            ));
            let exit = harness.driver.await.unwrap();
            harness.peer.await.unwrap().unwrap();
            assert!(matches!(
                exit.reason,
                ExitReason::OpenFailed(Error::Unsupported)
            ));
            assert!(peer_lock(&harness.state).opens.is_empty());
        }
    }

    #[tokio::test]
    async fn configuration_full_lists_follow_wire_order_and_failure_keeps_push() {
        let mut harness = Harness::new(Open::New, Scenario::default());
        harness.ready().await;
        for (before, result, after, expected) in [
            (Some(configs("b")), Ok(configs("a")), None, configs("a")),
            (None, Ok(configs("a")), Some(configs("b")), configs("b")),
            (
                Some(configs("b")),
                Err(RpcError::invalid_params()),
                None,
                configs("b"),
            ),
        ] {
            let session = harness.session.clone();
            let call = tokio::spawn(async move {
                session
                    .set_config("model".into(), SessionConfigOptionValue::value_id("b"))
                    .await
            });
            harness.wait(|state| !state.configs.is_empty()).await;
            assert!(matches!(
                harness
                    .session
                    .set_config("effort".into(), SessionConfigOptionValue::value_id("fast"))
                    .await,
                Err(Error::Busy)
            ));
            let events = usize::from(before.is_some())
                + usize::from(result.is_ok())
                + usize::from(after.is_some());
            let success = result.is_ok();
            harness
                .control
                .send(PeerCommand::Config {
                    before,
                    result,
                    after,
                })
                .await
                .unwrap();
            assert_eq!(call.await.unwrap().is_ok(), success);
            for _ in 0..events {
                let _ = harness.event().await;
            }
            assert_eq!(
                harness.session.snapshot().await.unwrap().config_options,
                Some(expected)
            );
        }
        // Distinct typed boolean and effort IDs must survive the production request entry.
        for (id, value) in [
            ("safe", SessionConfigOptionValue::boolean(false)),
            ("effort", SessionConfigOptionValue::value_id("fast")),
        ] {
            let session = harness.session.clone();
            let expected = value.clone();
            let call = tokio::spawn(async move { session.set_config(id.into(), value).await });
            harness.wait(|state| !state.configs.is_empty()).await;
            let request = peer_lock(&harness.state)
                .config_requests
                .last()
                .unwrap()
                .clone();
            assert_eq!(request.config_id.to_string(), id);
            assert_eq!(request.value, expected);
            let wire = request.to_untyped_message().unwrap();
            assert_eq!(wire.params["configId"].as_str(), Some(id));
            if id == "safe" {
                assert_eq!(wire.params["type"].as_str(), Some("boolean"));
                assert_eq!(wire.params["value"].as_bool(), Some(false));
            } else {
                assert_eq!(wire.params["value"].as_str(), Some("fast"));
            }
            harness
                .control
                .send(PeerCommand::Config {
                    before: None,
                    result: Ok(configs("a")),
                    after: None,
                })
                .await
                .unwrap();
            call.await.unwrap().unwrap();
            assert!(matches!(harness.event().await, Event::Configured(_)));
        }
        harness.finish().await;
    }

    #[tokio::test]
    async fn history_and_pending_reads_leave_the_original_observer_and_permission_intact() {
        let mut harness = Harness::new(Open::New, Scenario::default());
        let remote = harness.ready().await.session_id;
        harness.session.submit(input("user text")).await.unwrap();
        harness.wait(|state| state.prompts.len() == 1).await;
        let notify = |text| {
            SessionNotification::new(
                remote.clone(),
                SessionUpdate::AgentMessageChunk(chunk(text)),
            )
        };
        harness.updates(vec![notify("before")]).await;
        harness.control.send(PeerCommand::Permission).await.unwrap();
        harness
            .session
            .activity_changes()
            .wait_for(|status| *status == Some(PromptActivity::WaitingInteraction))
            .await
            .unwrap();
        let pending = harness.session.pending_permissions();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].request.tool_call.tool_call_id, "tool-1".into());
        assert!(!pending[0].request.options.is_empty());
        let page = harness.session.history_page(None, None, 1).unwrap();
        assert_eq!(page.entries[0].preview, "before");
        let index = page.entries[0].index;
        harness.updates(vec![notify(" after")]).await;

        assert_eq!(
            harness
                .session
                .history_page(Some(page.cut), page.before, 1)
                .unwrap()
                .entries[0]
                .preview,
            "user text"
        );
        let HistoryEntry::Message(chunks) = harness.session.history_entry(page.cut, index).unwrap()
        else {
            panic!("expected a message entry");
        };
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].1.content, chunk("before").content);

        assert!(matches!(harness.event().await, Event::Update(update, _)
            if update.update == SessionUpdate::AgentMessageChunk(chunk("before"))));
        assert!(
            matches!(harness.event().await, Event::Permission { id, .. } if id == pending[0].id)
        );
        assert!(matches!(harness.event().await, Event::Update(update, _)
            if update.update == SessionUpdate::AgentMessageChunk(chunk(" after"))));
        assert_eq!(harness.session.pending_permissions()[0].id, pending[0].id);
        harness
            .session
            .answer_permission(pending[0].id, Some("allow".into()))
            .await
            .unwrap();
        harness
            .wait(|state| state.permission_results.len() == 1)
            .await;
        assert!(matches!(&peer_lock(&harness.state).permission_results[0],
            RequestPermissionOutcome::Selected(choice) if choice.option_id == "allow".into()));
        assert!(harness.session.pending_permissions().is_empty());
        harness.complete(StopReason::EndTurn).await;
        assert!(matches!(harness.event().await, Event::Completed(_)));
        harness.finish().await;
    }

    #[tokio::test]
    async fn prompt_busy_permissions_cancel_tail_replacement_and_stale_interrupt() {
        let mut harness = Harness::new(Open::New, Scenario::default());
        harness.ready().await;
        let mut activity = harness.session.activity_changes();
        assert_eq!(*activity.borrow_and_update(), None);
        let first = harness.session.submit(input("first")).await.unwrap();
        assert_eq!(*activity.borrow_and_update(), Some(PromptActivity::Running));
        let mut host_input = harness.session.active_prompt_input().unwrap();
        host_input.publish_wait().unwrap();
        assert_eq!(
            *activity.borrow_and_update(),
            Some(PromptActivity::WaitingInteraction)
        );
        harness.wait(|state| state.prompts.len() == 1).await;
        assert!(matches!(
            harness
                .session
                .interrupt(RunId {
                    instance: first.instance + 1,
                    ..first
                })
                .await,
            Err(Error::Stale)
        ));
        assert!(matches!(
            harness
                .session
                .submit_with_admission(input("busy"), Vec::new(), None, None, |_| {
                    panic!("rejected prompt received an admission")
                })
                .await,
            Err(Error::Busy)
        ));
        harness.control.send(PeerCommand::Permission).await.unwrap();
        let permission = match harness.event().await {
            Event::Permission { id, .. } => id,
            event => panic!("{event:?}"),
        };
        host_input.clear_wait();
        assert_eq!(
            *activity.borrow_and_update(),
            Some(PromptActivity::WaitingInteraction),
            "the pending SDK permission keeps the original prompt waiting"
        );
        assert!(matches!(
            harness
                .session
                .answer_permission(
                    PermissionId {
                        instance: permission.instance + 1,
                        ..permission
                    },
                    Some("allow".into())
                )
                .await,
            Err(Error::Stale)
        ));
        assert!(matches!(
            harness
                .session
                .answer_permission(permission, Some("wrong".into()))
                .await,
            Err(Error::InvalidOption)
        ));
        harness
            .session
            .answer_permission(permission, Some("allow".into()))
            .await
            .unwrap();
        assert_eq!(*activity.borrow_and_update(), Some(PromptActivity::Running));
        harness
            .wait(|state| state.permission_results.len() == 1)
            .await;
        assert!(matches!(
            peer_lock(&harness.state).permission_results[0],
            RequestPermissionOutcome::Selected(_)
        ));
        harness.control.send(PeerCommand::Permission).await.unwrap();
        assert!(matches!(harness.event().await, Event::Permission { .. }));
        let session = harness.session.clone();
        let (admission, mut admitted) = oneshot::channel();
        let (release_cleanup, wait_for_cleanup) = oneshot::channel();
        let replacement = tokio::spawn(async move {
            session
                .replace_with_admission(
                    first,
                    input("replacement"),
                    Vec::new(),
                    ReplaceOptions {
                        client_input_id: Some("replacement-id".into()),
                        cancel_cleanup: Some(Box::pin(async {
                            wait_for_cleanup.await.expect("test releases host cleanup");
                            Ok(())
                        })),
                        ..ReplaceOptions::default()
                    },
                    move |run| {
                        let _ = admission.send(run);
                    },
                )
                .await
        });
        harness
            .wait(|state| state.cancels == 1 && state.permission_results.len() == 2)
            .await;
        assert_eq!(
            *activity.borrow_and_update(),
            Some(PromptActivity::Cancelling)
        );
        assert!(matches!(
            peer_lock(&harness.state).permission_results[1],
            RequestPermissionOutcome::Cancelled
        ));
        assert!(matches!(
            harness.session.replace(first, input("busy")).await,
            Err(Error::Busy)
        ));
        // The cancel notification alone cannot complete or start another prompt.
        assert_eq!(
            harness.session.snapshot().await.unwrap().active_run,
            Some(first)
        );
        assert!(matches!(
            admitted.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        replacement.abort();
        assert!(replacement.await.unwrap_err().is_cancelled());
        harness.control.send(PeerCommand::Permission).await.unwrap();
        harness
            .wait(|state| state.permission_results.len() == 3)
            .await;
        assert!(matches!(
            peer_lock(&harness.state).permission_results[2],
            RequestPermissionOutcome::Cancelled
        ));
        harness
            .updates(vec![update("business", text("legal tail"))])
            .await;
        assert!(matches!(harness.event().await, Event::Update(..)));
        harness.complete(StopReason::Cancelled).await;
        let stopped = match harness.event().await {
            Event::Completed(completed) => completed,
            event => panic!("{event:?}"),
        };
        assert_eq!(stopped.run, first);
        assert_eq!(stopped.local_stop, Some(LocalStop::Replacement));
        assert!(
            matches!(stopped.result, Ok(response) if response.stop_reason == StopReason::Cancelled)
        );
        assert!(
            stopped.successful_prompt_window.is_none(),
            "the observed tail is not a successful reply"
        );
        assert!(matches!(
            harness
                .session
                .replace(first, input("blocked by cleanup"))
                .await,
            Err(Error::Busy)
        ));
        assert!(matches!(
            admitted.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        release_cleanup.send(()).unwrap();
        let second = tokio::time::timeout(Duration::from_secs(5), admitted)
            .await
            .expect("accepted replacement admission")
            .unwrap();
        assert_ne!(first, second);
        assert!(matches!(host_input.publish_wait(), Err(Error::Stale)));
        assert_eq!(*activity.borrow_and_update(), Some(PromptActivity::Running));
        harness.wait(|state| state.prompt_requests.len() == 2).await;
        assert!(matches!(
            harness.session.interrupt(first).await,
            Err(Error::Stale)
        ));
        assert_eq!(peer_lock(&harness.state).cancels, 1);
        harness.complete(StopReason::EndTurn).await;
        let completed = match harness.event().await {
            Event::Completed(completed) => completed,
            event => panic!("{event:?}"),
        };
        assert_eq!(completed.run, second);
        assert_eq!(completed.completion_sequence, 2);
        assert!(completed.summary.is_empty());
        tokio::time::timeout(Duration::from_secs(5), activity.wait_for(Option::is_none))
            .await
            .unwrap()
            .unwrap();
        {
            let peer = peer_lock(&harness.state);
            let prompt = &peer.prompt_requests[1].prompt;
            assert!(
                matches!(
                    prompt.first(),
                    Some(ContentBlock::Text(fact))
                        if fact.annotations.as_ref().and_then(|a| a.audience.as_deref())
                            == Some(&[Role::Assistant])
                        && fact.text == "The previous prompt was stopped locally. Keep confirmed results and verify any interrupted tool effects before repeating them."
                ),
                "the stopped predecessor supplies exactly one assistant-only recovery fact before user input: {prompt:?}"
            );
            assert_eq!(&prompt[1..], input("replacement").as_slice());
        }
        let exit = harness.finish().await;
        assert_eq!(exit.last_completed.unwrap().run, second);
    }

    #[tokio::test]
    async fn replace_after_completion_only_accepts_the_latest_run_of_this_instance() {
        let mut harness = Harness::new(Open::New, Scenario::default());
        harness.ready().await;
        let first = harness.session.submit(input("first")).await.unwrap();
        harness.wait(|peer| peer.prompt_requests.len() == 1).await;
        harness.complete(StopReason::EndTurn).await;
        assert!(matches!(harness.event().await, Event::Completed(done) if done.run == first));

        let foreign = RunId {
            instance: first.instance + 1,
            ..first
        };
        assert!(matches!(
            harness.session.replace(foreign, input("foreign")).await,
            Err(Error::Stale)
        ));
        let second = harness.session.replace(first, input("next")).await.unwrap();
        assert_eq!(second.sequence, first.sequence + 1);
        assert!(matches!(
            harness.session.replace(first, input("too late")).await,
            Err(Error::Stale)
        ));
        harness.wait(|peer| peer.prompt_requests.len() == 2).await;
        harness.complete(StopReason::EndTurn).await;
        assert!(matches!(harness.event().await, Event::Completed(done) if done.run == second));
        assert!(matches!(
            harness
                .session
                .replace(first, input("still too late"))
                .await,
            Err(Error::Stale)
        ));
        assert_eq!(peer_lock(&harness.state).cancels, 0);
        assert_eq!(
            peer_lock(&harness.state).prompt_requests[1].prompt,
            input("next")
        );
        harness.finish().await;
    }

    #[tokio::test]
    async fn cancelled_replacement_does_not_publish_a_user_entry_or_hold_the_slot() {
        let mut harness = Harness::new(Open::New, Scenario::default());
        harness.ready().await;
        let first = harness.session.submit(input("first")).await.unwrap();
        harness.wait(|peer| peer.prompt_requests.len() == 1).await;
        let admission = UserPromptAdmission::new(CancellationToken::new());
        let session = harness.session.clone();
        let replace = session.replace_with_admission(
            first,
            input("discarded"),
            Vec::new(),
            ReplaceOptions {
                client_input_id: Some("discarded-id".into()),
                admission: Some(admission.clone()),
                ..ReplaceOptions::default()
            },
            |_| panic!("cancelled replacement must not be admitted"),
        );
        let cancel = async {
            harness.wait(|peer| peer.cancels == 1).await;
            assert!(admission.cancel());
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(replace, cancel)
        })
        .await
        .unwrap();
        assert!(matches!(result, Err(Error::Cancelled)));
        assert_eq!(
            harness.session.snapshot().await.unwrap().active_run,
            Some(first)
        );
        let entries = entry_page(&mut harness.observer).await;
        assert!(matches!(
            &entries[..],
            [EntryChange::Message {
                client_input_id: None,
                ..
            }]
        ));
        harness.complete(StopReason::Cancelled).await;
        assert!(matches!(harness.event().await, Event::Completed(done) if done.run == first));
        let second = harness
            .session
            .replace(first, input("retry"))
            .await
            .unwrap();
        assert_eq!(second.sequence, first.sequence + 1);
        harness.wait(|peer| peer.prompt_requests.len() == 2).await;
        assert_eq!(
            peer_lock(&harness.state).prompt_requests[1].prompt,
            input("retry")
        );
        harness.complete(StopReason::EndTurn).await;
        harness.finish().await;
    }

    #[tokio::test]
    async fn second_stop_revokes_only_the_queued_replacement_after_peer_completion() {
        let mut harness = Harness::new(Open::New, Scenario::default());
        harness.ready().await;
        let session = harness.session.clone();
        let first = session.submit(input("first")).await.unwrap();
        harness.wait(|peer| peer.prompt_requests.len() == 1).await;
        let cleanup_started = CancellationToken::new();
        let release_cleanup = CancellationToken::new();
        let replace = {
            let session = session.clone();
            let cleanup_started = cleanup_started.clone();
            let release_cleanup = release_cleanup.clone();
            tokio::spawn(async move {
                session
                    .replace_with_admission(
                        first,
                        input("revoked"),
                        Vec::new(),
                        ReplaceOptions {
                            cancel_cleanup: Some(Box::pin(async move {
                                cleanup_started.cancel();
                                release_cleanup.cancelled().await;
                                Ok(())
                            })),
                            ..ReplaceOptions::default()
                        },
                        |_| panic!("revoked replacement reached the peer"),
                    )
                    .await
            })
        };
        tokio::time::timeout(Duration::from_secs(5), cleanup_started.cancelled())
            .await
            .unwrap();
        harness.wait(|peer| peer.cancels == 1).await;
        harness.complete(StopReason::EndTurn).await;
        assert!(matches!(harness.event().await, Event::Completed(done)
            if done.run == first
                && done.local_stop == Some(LocalStop::Replacement)
                && done.result.as_ref().is_ok_and(|result| result.stop_reason == StopReason::EndTurn)));
        let settling = session.snapshot().await.unwrap();
        assert!(settling.active_run.is_none());
        assert_eq!(settling.stopping_run, Some(first));
        session.interrupt(first).await.unwrap();
        assert!(matches!(replace.await.unwrap(), Err(Error::Cancelled)));
        assert!(matches!(
            session.submit(input("too early")).await,
            Err(Error::Busy)
        ));
        release_cleanup.cancel();
        let mut activity = session.activity_changes();
        tokio::time::timeout(Duration::from_secs(5), activity.wait_for(Option::is_none))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(peer_lock(&harness.state).prompt_requests.len(), 1);
        let next = session.submit(input("next")).await.unwrap();
        assert!(matches!(session.interrupt(first).await, Err(Error::Stale)));
        harness.wait(|peer| peer.prompt_requests.len() == 2).await;
        harness.complete(StopReason::EndTurn).await;
        assert!(matches!(harness.event().await, Event::Completed(done) if done.run == next));
        assert_eq!(peer_lock(&harness.state).cancels, 1);
        harness.finish().await;
    }

    #[tokio::test]
    async fn replace_settles_host_cleanup_when_the_peer_disconnects_after_cancel() {
        let mut harness = Harness::new(Open::New, Scenario::default());
        harness.ready().await;
        let first = harness.session.submit(input("first")).await.unwrap();
        harness.wait(|peer| peer.prompt_requests.len() == 1).await;
        let (release, cleanup) = oneshot::channel();
        let session = harness.session.clone();
        let replacement = tokio::spawn(async move {
            session
                .replace_with_admission(
                    first,
                    input("never sent"),
                    Vec::new(),
                    ReplaceOptions {
                        cancel_cleanup: Some(Box::pin(async {
                            cleanup.await.expect("test settles cleanup");
                            Ok(())
                        })),
                        ..ReplaceOptions::default()
                    },
                    |_| panic!("replacement cannot be admitted on a dead connection"),
                )
                .await
        });
        harness.wait(|peer| peer.cancels == 1).await;
        harness.control.send(PeerCommand::Eof).await.unwrap();
        // Synchronize with the driver's decision to begin its terminal cleanup,
        // not just with the peer closing its end of the transport.
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if matches!(
                    lock(&harness.session.state).reason,
                    Some(ExitReason::IncomingClosed)
                ) {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        release
            .send(())
            .expect("admitted host cleanup must survive EOF");
        let exit = harness.join().await;
        assert!(matches!(exit.reason, ExitReason::IncomingClosed));
        assert!(!exit.cleanup_timed_out);
        assert!(matches!(replacement.await.unwrap(), Err(Error::Closed)));
    }

    #[tokio::test]
    async fn pending_config_does_not_block_prompt_permission_or_interrupt() {
        let mut harness = Harness::new(Open::New, Scenario::default());
        harness.ready().await;
        let session = harness.session.clone();
        let config = tokio::spawn(async move {
            session
                .set_config("effort".into(), SessionConfigOptionValue::value_id("fast"))
                .await
        });
        harness.wait(|state| !state.configs.is_empty()).await;
        let run = harness
            .session
            .submit(input("can run while config waits"))
            .await
            .unwrap();
        harness.wait(|state| !state.prompts.is_empty()).await;
        harness.control.send(PeerCommand::Permission).await.unwrap();
        let id = match harness.event().await {
            Event::Permission { id, .. } => id,
            event => panic!("{event:?}"),
        };
        harness
            .session
            .answer_permission(id, Some("allow".into()))
            .await
            .unwrap();
        harness
            .wait(|state| !state.permission_results.is_empty())
            .await;
        harness.session.interrupt(run).await.unwrap();
        harness.wait(|state| state.cancels == 1).await;
        harness.complete(StopReason::Cancelled).await;
        assert!(matches!(harness.event().await, Event::Completed(_)));
        harness
            .control
            .send(PeerCommand::Config {
                before: Some(configs("b")),
                result: Err(RpcError::invalid_params()),
                after: None,
            })
            .await
            .unwrap();
        assert!(matches!(config.await.unwrap(), Err(Error::Rpc(_))));
        assert!(matches!(harness.event().await, Event::Update(..)));
        assert_eq!(
            harness.session.snapshot().await.unwrap().config_options,
            Some(configs("b"))
        );
        harness.finish().await;
    }

    #[tokio::test]
    async fn slow_observer_keeps_permission_eligibility_until_the_prompt_completes() {
        let mut harness = Harness::new(Open::New, Scenario::default());
        harness.ready().await;
        let run = harness
            .session
            .submit(input("keep the prompt active"))
            .await
            .unwrap();
        harness.wait(|state| !state.prompts.is_empty()).await;
        harness.control.send(PeerCommand::Permission).await.unwrap();
        let id = match harness.event().await {
            Event::Permission { id, .. } => id,
            event => panic!("{event:?}"),
        };
        // Delay reading a second permission until its run has already finished.
        harness
            .updates((0..64).map(|_| update("business", text("x"))).collect())
            .await;
        harness.control.send(PeerCommand::Permission).await.unwrap();
        assert_eq!(
            harness.session.snapshot().await.unwrap().active_run,
            Some(run)
        );
        harness
            .session
            .answer_permission(id, Some("allow".into()))
            .await
            .unwrap();
        harness.complete(StopReason::EndTurn).await;
        harness
            .wait(|state| state.permission_results.len() == 2)
            .await;
        assert!(harness.session.has_observation());
        assert_eq!(peer_lock(&harness.state).cancels, 0);
        assert!(matches!(
            &peer_lock(&harness.state).permission_results[..],
            [
                RequestPermissionOutcome::Selected(_),
                RequestPermissionOutcome::Cancelled
            ]
        ));
        let mut received = 0;
        loop {
            match harness.frame().await {
                Event::EntryPage { changes } => received += remote_display_updates(changes).len(),
                Event::TextPerformance(_) => {}
                Event::Completed(completed) => {
                    assert_eq!(completed.run, run);
                    assert_eq!(completed.result.unwrap().stop_reason, StopReason::EndTurn);
                    break;
                }
                other => panic!("stale permission or unexpected event {other:?}"),
            }
        }
        assert_eq!(received, 64);
        assert!(matches!(
            harness.session.answer_permission(id, None).await,
            Err(Error::Stale)
        ));
        assert_eq!(
            harness
                .session
                .snapshot()
                .await
                .unwrap()
                .last_completed
                .unwrap()
                .run,
            run
        );
        assert_eq!(
            peer_lock(&harness.state).permission_results.len(),
            2,
            "no duplicate answers"
        );
        harness.finish().await;
    }

    #[tokio::test]
    async fn permission_receiver_drop_cancels_pending_without_any_new_protocol_traffic() {
        let mut harness = Harness::new(Open::New, Scenario::default());
        harness.ready().await;
        let run = harness.session.submit(input("quiet prompt")).await.unwrap();
        harness.wait(|state| !state.prompts.is_empty()).await;
        harness.control.send(PeerCommand::Permission).await.unwrap();
        assert!(matches!(harness.event().await, Event::Permission { .. }));
        let (_, other) = observe::channel();
        drop(std::mem::replace(&mut harness.observer, other));
        // No notification, command or second permission is sent to make the driver notice the drop.
        harness
            .wait(|state| state.permission_results.len() == 1)
            .await;
        harness.control.send(PeerCommand::Permission).await.unwrap();
        harness
            .wait(|state| state.permission_results.len() == 2)
            .await;
        let snapshot = harness.session.snapshot().await.unwrap();
        assert_eq!(snapshot.observation_gap, Some(Gap::Disconnected));
        assert_eq!(snapshot.active_run, Some(run));
        assert_eq!(peer_lock(&harness.state).cancels, 0);
        assert!(
            peer_lock(&harness.state)
                .permission_results
                .iter()
                .all(|outcome| matches!(outcome, RequestPermissionOutcome::Cancelled))
        );
        harness.complete(StopReason::EndTurn).await;
        harness
            .session
            .list(ListSessionsRequest::new())
            .await
            .unwrap();
        assert!(
            harness
                .session
                .snapshot()
                .await
                .unwrap()
                .active_run
                .is_none()
        );
        harness.finish().await;
    }

    #[tokio::test]
    async fn permission_pending_count_is_bounded_after_consumption_and_reusable_after_answers() {
        let mut harness = Harness::new(Open::New, Scenario::default());
        harness.ready().await;
        let run = harness
            .session
            .submit(input("many permissions"))
            .await
            .unwrap();
        harness.wait(|state| !state.prompts.is_empty()).await;
        let mut ids = Vec::new();
        for _ in 0..64 {
            harness.control.send(PeerCommand::Permission).await.unwrap();
            match harness.event().await {
                Event::Permission { id, .. } => ids.push(id),
                event => panic!("{event:?}"),
            }
        }
        harness.control.send(PeerCommand::Permission).await.unwrap();
        harness
            .wait(|state| state.permission_results.len() == 1)
            .await;
        assert!(matches!(
            peer_lock(&harness.state).permission_results[0],
            RequestPermissionOutcome::Cancelled
        ));
        assert_eq!(
            harness.session.snapshot().await.unwrap().observation_gap,
            None
        );
        harness
            .session
            .answer_permission(ids[0], Some("allow".into()))
            .await
            .unwrap();
        harness
            .wait(|state| state.permission_results.len() == 2)
            .await;
        assert!(matches!(
            peer_lock(&harness.state).permission_results[1],
            RequestPermissionOutcome::Selected(_)
        ));
        harness.control.send(PeerCommand::Permission).await.unwrap();
        let id = match harness.event().await {
            Event::Permission { id, .. } => id,
            event => panic!("{event:?}"),
        };
        harness.session.answer_permission(id, None).await.unwrap();
        harness.session.interrupt(run).await.unwrap();
        harness
            .wait(|state| state.permission_results.len() == 66 && state.cancels == 1)
            .await;
        assert!(matches!(
            harness
                .session
                .answer_permission(ids[1], Some("allow".into()))
                .await,
            Err(Error::Stale)
        ));
        harness.complete(StopReason::Cancelled).await;
        assert!(matches!(harness.event().await, Event::Completed(_)));
        assert_eq!(
            peer_lock(&harness.state).permission_results.len(),
            66,
            "each request answered once"
        );
        harness.finish().await;
    }

    #[tokio::test]
    async fn permission_pending_bytes_are_bounded_after_consumption_and_released_on_answer() {
        let cancelled = Arc::new(Mutex::new(Vec::new()));
        let mut harness = Harness::new(
            Open::New,
            Scenario {
                prepare: Some(Arc::new({
                    let cancelled = cancelled.clone();
                    move |_| {
                        let cancelled = cancelled.clone();
                        Box::pin(async move {
                            Ok(OpenSetup {
                                on_permission_cancelled: Some(Box::new(move |id| {
                                    cancelled.lock().unwrap().push(id);
                                })),
                                ..OpenSetup::default()
                            })
                        })
                    }
                })),
                ..Scenario::default()
            },
        );
        harness.ready().await;
        let run = harness
            .session
            .submit(input("large legal option IDs"))
            .await
            .unwrap();
        harness.wait(|state| !state.prompts.is_empty()).await;
        let options = vec![PermissionOption::new(
            "a".repeat(3 * 1024 * 1024),
            "Allow",
            PermissionOptionKind::AllowOnce,
        )];
        let mut ids = Vec::new();
        for _ in 0..2 {
            harness
                .control
                .send(PeerCommand::PermissionOptions(options.clone()))
                .await
                .unwrap();
            match harness.event().await {
                Event::Permission { id, request } => {
                    assert_eq!(request.options[0].option_id, options[0].option_id);
                    ids.push(id);
                }
                event => panic!("{event:?}"),
            }
        }
        harness
            .control
            .send(PeerCommand::PermissionOptions(options.clone()))
            .await
            .unwrap();
        harness
            .wait(|state| state.permission_results.len() == 1)
            .await;
        assert_eq!(
            harness.session.snapshot().await.unwrap().observation_gap,
            None
        );
        assert!(matches!(
            peer_lock(&harness.state).permission_results[0],
            RequestPermissionOutcome::Cancelled
        ));
        assert_eq!(
            *cancelled.lock().unwrap(),
            [PermissionId {
                sequence: ids[1].sequence + 1,
                ..ids[1]
            }],
            "the over-budget manual permission has a cancelled terminal receipt"
        );
        harness
            .session
            .answer_permission(ids[0], None)
            .await
            .unwrap();
        harness
            .wait(|state| state.permission_results.len() == 2)
            .await;
        harness
            .control
            .send(PeerCommand::PermissionOptions(options))
            .await
            .unwrap();
        let id = match harness.event().await {
            Event::Permission { id, .. } => id,
            event => panic!("{event:?}"),
        };
        harness.session.answer_permission(id, None).await.unwrap();
        harness.session.interrupt(run).await.unwrap();
        harness
            .wait(|state| state.permission_results.len() == 4 && state.cancels == 1)
            .await;
        harness.complete(StopReason::Cancelled).await;
        assert!(matches!(harness.event().await, Event::Completed(_)));
        assert!(
            peer_lock(&harness.state)
                .permission_results
                .iter()
                .all(|outcome| matches!(outcome, RequestPermissionOutcome::Cancelled))
        );
        harness.finish().await;
    }

    #[tokio::test]
    async fn reading_permissions_releases_payload_bytes_and_keeps_responders_answerable() {
        let mut harness = Harness::new(Open::New, Scenario::default());
        harness.ready().await;
        harness
            .session
            .submit(input("large raw inputs"))
            .await
            .unwrap();
        harness.wait(|state| !state.prompts.is_empty()).await;
        let label = "x".repeat(3 * 1024 * 1024);
        let mut pending = Vec::new();
        for index in 0..3 {
            harness
                .control
                .send(PeerCommand::PermissionToolCall(
                    Box::new(ToolCallUpdate::new(
                        "tool",
                        ToolCallUpdateFields::new().raw_input(label.clone()),
                    )),
                    vec![PermissionOption::new(
                        "allow",
                        "Allow",
                        PermissionOptionKind::AllowOnce,
                    )],
                ))
                .await
                .unwrap();
            let Event::Permission { id, request } = harness.event().await else {
                panic!("a previous delivered raw input must not use the remaining payload budget");
            };
            assert_eq!(
                request
                    .tool_call
                    .fields
                    .raw_input
                    .as_ref()
                    .and_then(|value| value.as_str()),
                Some(label.as_str())
            );
            let projected = harness
                .session
                .pending_permissions()
                .into_iter()
                .find(|permission| permission.id == id)
                .unwrap();
            assert_eq!(
                projected
                    .request
                    .tool_call
                    .fields
                    .raw_input
                    .as_ref()
                    .and_then(|value| value.as_str()),
                (index == 0).then_some(label.as_str()),
                "only the first input fits in the responder table while its observation is queued"
            );
            pending.push(id);
        }
        for id in pending {
            harness
                .session
                .answer_permission(id, Some("allow".into()))
                .await
                .unwrap();
        }
        harness
            .wait(|state| state.permission_results.len() == 3)
            .await;
        assert!(
            peer_lock(&harness.state)
                .permission_results
                .iter()
                .all(|outcome| matches!(outcome, RequestPermissionOutcome::Selected(_)))
        );
        harness.complete(StopReason::EndTurn).await;
        assert!(matches!(harness.event().await, Event::Completed(_)));
        harness.finish().await;
    }

    #[tokio::test]
    async fn close_cancels_permission_and_waits_for_real_prompt_tail() {
        let mut harness = Harness::new(Open::New, Scenario::default());
        harness.ready().await;
        let mut titles = harness.session.title_changes();
        let mut activity = harness.session.activity_changes();
        let run = harness.session.submit(input("active close")).await.unwrap();
        harness.wait(|state| !state.prompts.is_empty()).await;
        harness.control.send(PeerCommand::Permission).await.unwrap();
        let id = match harness.event().await {
            Event::Permission { id, .. } => id,
            event => panic!("{event:?}"),
        };
        harness.session.close().await.unwrap();
        assert_eq!(*activity.borrow_and_update(), None);
        harness
            .wait(|state| state.cancels == 1 && state.permission_results.len() == 1)
            .await;
        assert!(matches!(
            peer_lock(&harness.state).permission_results[0],
            RequestPermissionOutcome::Cancelled
        ));
        assert_eq!(
            peer_lock(&harness.state).closes,
            0,
            "close must not discard the live prompt tail"
        );
        assert!(matches!(
            harness
                .session
                .answer_permission(id, Some("allow".into()))
                .await,
            Err(Error::Closed)
        ));
        assert!(matches!(
            harness.session.submit(input("closed")).await,
            Err(Error::Closed)
        ));
        let late_title = title_update("business", SessionInfoUpdate::new().title("closing title"));
        harness
            .updates(vec![
                late_title.clone(),
                update("business", text("final tail")),
            ])
            .await;
        match harness.event().await {
            Event::Update(actual, None) => assert_eq!(actual, late_title),
            event => panic!("original title event must survive closing: {event:?}"),
        }
        assert!(matches!(harness.event().await, Event::Update(..)));
        assert_eq!(*titles.borrow_and_update(), None);
        assert!(
            !titles.has_changed().unwrap(),
            "closing does not end the title sender before the driver exits"
        );
        harness.complete(StopReason::Cancelled).await;
        assert!(matches!(harness.event().await, Event::Completed(_)));
        let exit = harness.driver.await.unwrap();
        harness.peer.await.unwrap().unwrap();
        assert!(titles.changed().await.is_err());
        assert!(exit.unfinished_prompt.is_none());
        assert_eq!(exit.last_completed.as_ref().unwrap().run, run);
        assert_eq!(exit.last_completed.unwrap().summary, "final tail");
        assert_eq!(peer_lock(&harness.state).closes, 1);
    }

    #[tokio::test]
    async fn prompt_capabilities_and_list_are_checked_before_publication() {
        for image_supported in [false, true] {
            let mut harness = Harness::new(
                Open::New,
                Scenario {
                    capabilities: AgentCapabilities::new()
                        .prompt_capabilities(PromptCapabilities::new().image(image_supported)),
                    ..Scenario::default()
                },
            );
            harness.ready().await;
            assert_eq!(
                harness
                    .session
                    .snapshot()
                    .await
                    .unwrap()
                    .capabilities
                    .prompt_capabilities
                    .image,
                image_supported
            );
            assert!(matches!(
                harness.session.list(ListSessionsRequest::new()).await,
                Err(Error::Unsupported)
            ));
            let content = vec![ContentBlock::Image(ImageContent::new(
                "aGVsbG8=",
                "image/png",
            ))];
            let result = harness.session.submit(content.clone()).await;
            assert_eq!(result.is_ok(), image_supported);
            if image_supported {
                harness.wait(|state| !state.prompts.is_empty()).await;
                assert_eq!(peer_lock(&harness.state).prompt_requests[0].prompt, content);
                harness.complete(StopReason::EndTurn).await;
                assert!(matches!(harness.event().await, Event::Completed(_)));
            } else {
                assert!(matches!(result, Err(Error::Unsupported)));
                assert!(peer_lock(&harness.state).prompt_requests.is_empty());
            }
            assert_eq!(peer_lock(&harness.state).lists, 0);
            harness.finish().await;
        }
    }

    #[tokio::test]
    async fn auth_required_keeps_actual_agent_guidance_without_auth_or_usage() {
        let mut harness = Harness::new(
            Open::New,
            Scenario {
                auth_required: true,
                ..Scenario::default()
            },
        );
        assert!(matches!(harness.event().await, Event::Initialized { .. }));
        assert!(
            matches!(harness.event().await, Event::Failed(Error::Rpc(error)) if error.code == agent_client_protocol::ErrorCode::AUTH_REQUIRED)
        );
        let exit = harness.driver.await.unwrap();
        harness.peer.await.unwrap().unwrap();
        assert_eq!(
            exit.auth_methods,
            vec![crate::auth::AuthMethod {
                id: "agent-login".into(),
                name: "Agent sign in".into(),
                description: Some("Use the server login".into()),
                kind: crate::auth::AuthMethodKind::Agent,
            }]
        );
        assert!(peer_lock(&harness.state).prompt_requests.is_empty());
    }

    #[tokio::test]
    async fn disconnected_observer_is_explicit_but_business_remains_live() {
        let mut harness = Harness::new(Open::New, Scenario::default());
        harness.ready().await;
        let run = harness.session.submit(input("no observer")).await.unwrap();
        harness.wait(|state| !state.prompts.is_empty()).await;
        let mut old_input = harness.session.active_prompt_input().unwrap();
        old_input.publish_wait().unwrap();
        let (_, other_observer) = observe::channel();
        drop(std::mem::replace(&mut harness.observer, other_observer));
        harness
            .updates(vec![update("business", text("still driven"))])
            .await;
        harness
            .session
            .list(ListSessionsRequest::new())
            .await
            .unwrap();
        let snapshot = harness.session.snapshot().await.unwrap();
        assert_eq!(snapshot.observation_gap, Some(Gap::Disconnected));
        assert_eq!(snapshot.active_run, Some(run));
        let (mut restored, current) = harness.session.reobserve().unwrap().unwrap();
        assert_eq!(current.active_run, Some(run));
        assert!(harness.session.reobserve().unwrap().is_none());
        assert!(matches!(
            restored.recv().await,
            Some(Event::Initialized { .. })
        ));
        assert_eq!(
            entry_page(&mut restored).await,
            [
                message_entry(0, 0, EntryKind::User, vec![chunk("no observer")]),
                message_entry(1, 0, EntryKind::Text, vec![chunk("still driven")]),
            ]
        );
        assert!(
            matches!(restored.recv().await, Some(Event::Ready(response)) if response.session_id == SessionId::new("business"))
        );
        assert!(old_input.cancellation().is_cancelled());
        let mut fresh_input = harness.session.active_prompt_input().unwrap();
        fresh_input.publish_wait().unwrap();
        drop(old_input);
        assert_eq!(
            *harness.session.activity_changes().borrow(),
            Some(PromptActivity::WaitingInteraction),
            "late cleanup of the original interaction must leave the new interaction waiting"
        );
        drop(fresh_input);
        let mut changes = harness.session.completion_changes();
        assert!(
            harness
                .session
                .snapshot()
                .await
                .unwrap()
                .last_completed
                .is_none()
        );
        harness
            .control
            .send(PeerCommand::FailPrompt(RpcError::invalid_params()))
            .await
            .unwrap();
        completion_changed(&mut changes).await.unwrap();
        assert_eq!(*changes.borrow_and_update(), 1);
        assert_eq!(
            harness
                .session
                .snapshot()
                .await
                .unwrap()
                .last_completed
                .unwrap()
                .result
                .unwrap_err(),
            RpcError::invalid_params()
        );
        harness
            .session
            .list(ListSessionsRequest::new())
            .await
            .unwrap();
        assert_eq!(
            harness
                .session
                .snapshot()
                .await
                .unwrap()
                .last_completed
                .unwrap()
                .summary,
            "still driven"
        );
        assert!(
            matches!(restored.recv().await, Some(Event::Completed(completed)) if completed.run == run)
        );
        assert_eq!(peer_lock(&harness.state).cancels, 0);
        harness.finish().await;
        assert!(completion_changed(&mut changes).await.is_err());
    }

    #[tokio::test]
    async fn reattach_recovers_a_completion_after_a_lost_submit_reply_before_ready() {
        for newer_active_at_cut in [false, true] {
            let mut harness = Harness::new(Open::New, Scenario::default());
            harness.ready().await;
            let first_input = input("first draft with a lost submit reply");
            let next_input = input("different draft");
            let mut lost_reply = Box::pin(harness.session.submit(first_input.clone()));
            tokio::select! {
                biased;
                result = &mut lost_reply => panic!("driver has not yet read the command: {result:?}"),
                () = std::future::ready(()) => {}
            }
            harness.wait(|state| state.prompt_requests.len() == 1).await;
            drop(lost_reply);
            let first_run = harness
                .session
                .snapshot()
                .await
                .unwrap()
                .active_run
                .unwrap();
            drop(std::mem::replace(
                &mut harness.observer,
                observe::channel().1,
            ));
            assert!(!harness.session.has_observation());

            let offline_text = update("business", text("output before reattachment"));
            harness.updates(vec![offline_text.clone()]).await;
            let mut completions = harness.session.completion_changes();
            let failure = RpcError::invalid_params().data("actual prompt failure");
            if newer_active_at_cut {
                harness
                    .control
                    .send(PeerCommand::FailPrompt(failure.clone()))
                    .await
                    .unwrap();
            } else {
                harness.complete(StopReason::EndTurn).await;
            }
            completion_changed(&mut completions).await.unwrap();
            assert_eq!(*completions.borrow_and_update(), 1);
            assert!(matches!(
                harness.session.interrupt(first_run).await,
                Err(Error::Stale)
            ));

            let next_started = if newer_active_at_cut {
                Some(harness.session.submit(next_input.clone()).await.unwrap())
            } else {
                None
            };
            let (mut restored, cut) = harness.session.reobserve().unwrap().unwrap();
            assert_eq!(cut.active_run, next_started);
            assert_eq!(cut.last_completed.unwrap().run, first_run);
            assert_eq!(cut.completed_turns, u64::from(!newer_active_at_cut));
            let live_text = update("business", text("output after reattachment"));
            if next_started.is_some() {
                harness.wait(|state| state.prompt_requests.len() == 2).await;
                harness.updates(vec![live_text.clone()]).await;
                harness.complete(StopReason::EndTurn).await;
                completion_changed(&mut completions).await.unwrap();
            }

            assert!(matches!(
                receive(&mut restored).await,
                Event::Initialized { .. }
            ));
            let mut history = vec![
                message_entry(
                    0,
                    0,
                    EntryKind::User,
                    vec![chunk("first draft with a lost submit reply")],
                ),
                message_entry(
                    1,
                    0,
                    EntryKind::Text,
                    vec![chunk("output before reattachment")],
                ),
            ];
            if newer_active_at_cut {
                history.push(message_entry(
                    2,
                    0,
                    EntryKind::User,
                    vec![chunk("different draft")],
                ));
            }
            assert_eq!(entry_page(&mut restored).await, history);
            let Event::Completed(recovered) = receive(&mut restored).await else {
                panic!("the lost completion must be delivered before Ready");
            };
            assert_eq!(recovered.run, first_run);
            assert_eq!(recovered.completion_sequence, 1);
            assert_eq!(recovered.summary, "output before reattachment");
            if newer_active_at_cut {
                assert_eq!(recovered.result.unwrap_err(), failure);
            } else {
                assert_eq!(recovered.result.unwrap().stop_reason, StopReason::EndTurn);
            }
            assert!(matches!(receive(&mut restored).await, Event::Ready(_)));

            let next_run = match next_started {
                Some(run) => run,
                None => {
                    let run = harness.session.submit(next_input.clone()).await.unwrap();
                    harness.wait(|state| state.prompt_requests.len() == 2).await;
                    harness.updates(vec![live_text.clone()]).await;
                    harness.complete(StopReason::EndTurn).await;
                    run
                }
            };
            assert_eq!(next_run.instance, first_run.instance);
            assert!(next_run.sequence > first_run.sequence);
            let mut live_entries = Vec::new();
            let live = loop {
                match receive(&mut restored).await {
                    Event::EntryPage { changes } => live_entries.extend(changes),
                    Event::TextPerformance(sample) => assert_eq!(sample.run, next_run),
                    Event::Completed(completion) => break completion,
                    event => panic!("unexpected new run event: {event:?}"),
                }
            };
            let mut expected = Vec::new();
            if !newer_active_at_cut {
                expected.push(message_entry(
                    2,
                    0,
                    EntryKind::User,
                    vec![chunk("different draft")],
                ));
            }
            expected.push(message_entry(
                3,
                0,
                EntryKind::Text,
                vec![chunk("output after reattachment")],
            ));
            assert_eq!(live_entries, expected);
            assert_eq!(live.run, next_run);
            assert_eq!(live.completion_sequence, 2);
            assert_eq!(live.result.unwrap().stop_reason, StopReason::EndTurn);
            let request_inputs: Vec<_> = peer_lock(&harness.state)
                .prompt_requests
                .iter()
                .map(|request| request.prompt.clone())
                .collect();
            assert_eq!(request_inputs, [first_input, next_input]);
            assert_eq!(
                harness.session.snapshot().await.unwrap().completed_turns,
                cut.completed_turns + 1,
            );
            harness.finish().await;
        }
    }

    #[tokio::test]
    async fn reattach_keeps_the_same_message_contiguous_across_ready() {
        let mut harness = Harness::new(Open::New, Scenario::default());
        harness.ready().await;
        let earlier = harness.session.submit(input("earlier run")).await.unwrap();
        harness.wait(|state| state.prompt_requests.len() == 1).await;
        harness.complete(StopReason::EndTurn).await;
        assert!(matches!(harness.event().await, Event::Completed(done) if done.run == earlier));

        let active = harness.session.submit(input("active run")).await.unwrap();
        harness.wait(|state| state.prompt_requests.len() == 2).await;
        drop(std::mem::replace(
            &mut harness.observer,
            observe::channel().1,
        ));
        let before_cut = update("business", text("same message, first chunk"));
        harness.updates(vec![before_cut.clone()]).await;
        harness
            .session
            .list(ListSessionsRequest::new())
            .await
            .unwrap();
        let (mut restored, cut) = harness.session.reobserve().unwrap().unwrap();
        assert_eq!(cut.active_run, Some(active));
        assert_eq!(cut.last_completed.unwrap().run, earlier);
        let after_cut = update("business", text("same message, second chunk"));
        harness.updates(vec![after_cut.clone()]).await;
        harness
            .session
            .list(ListSessionsRequest::new())
            .await
            .unwrap();

        assert!(matches!(
            receive(&mut restored).await,
            Event::Initialized { .. }
        ));
        assert_eq!(
            entry_page(&mut restored).await,
            [
                message_entry(0, 0, EntryKind::User, vec![chunk("earlier run")]),
                message_entry(1, 0, EntryKind::User, vec![chunk("active run")]),
                message_entry(
                    2,
                    0,
                    EntryKind::Text,
                    vec![chunk("same message, first chunk")]
                ),
            ]
        );
        assert!(
            matches!(receive(&mut restored).await, Event::Completed(done) if done.run == earlier)
        );
        assert!(matches!(receive(&mut restored).await, Event::Ready(_)));
        assert_eq!(
            entry_page(&mut restored).await,
            [message_entry(
                2,
                0,
                EntryKind::Text,
                vec![chunk("same message, second chunk")]
            )]
        );
        harness.complete(StopReason::EndTurn).await;
        let completion = receive(&mut restored).await;
        let completion = if let Event::TextPerformance(sample) = completion {
            assert_eq!(sample.run, active);
            receive(&mut restored).await
        } else {
            completion
        };
        assert!(matches!(completion, Event::Completed(done) if done.run == active));
        harness.finish().await;
    }

    #[tokio::test]
    async fn slow_observation_preserves_prompt_control_and_host_input() {
        let mut harness = Harness::new(Open::New, Scenario::default());
        harness.ready().await;
        let run = harness.session.submit(input("long")).await.unwrap();
        let mut activity = harness.session.activity_changes();
        let mut host_input = harness.session.active_prompt_input().unwrap();
        host_input.publish_wait().unwrap();
        assert_eq!(
            *activity.borrow_and_update(),
            Some(PromptActivity::WaitingInteraction)
        );
        harness.wait(|state| !state.prompts.is_empty()).await;
        harness
            .updates((0..65).map(|_| update("business", text("x"))).collect())
            .await;
        // A real list response is a wire barrier after all preceding updates.
        harness
            .session
            .list(ListSessionsRequest::new())
            .await
            .unwrap();
        assert!(!host_input.cancellation().is_cancelled());
        assert_eq!(
            *activity.borrow_and_update(),
            Some(PromptActivity::WaitingInteraction)
        );
        assert!(harness.session.has_observation());
        assert_eq!(
            harness.session.snapshot().await.unwrap().active_run,
            Some(run)
        );
        harness.session.interrupt(run).await.unwrap();
        harness.wait(|state| state.cancels == 1).await;
        assert!(host_input.cancellation().is_cancelled());
        harness.complete(StopReason::Cancelled).await;
        // Wait for the true completion via protocol-ordered list, not an idle hint.
        harness
            .session
            .list(ListSessionsRequest::new())
            .await
            .unwrap();
        let snapshot = harness.session.snapshot().await.unwrap();
        assert!(snapshot.active_run.is_none());
        assert_eq!(snapshot.last_completed.unwrap().summary, "x".repeat(65));
        for _ in 0..65 {
            assert!(
                matches!(harness.event().await, Event::Update(actual, _) if actual == update("business", text("x")))
            );
        }
        assert!(
            matches!(harness.event().await, Event::Completed(done) if done.run == run && done.result.as_ref().is_ok_and(|result| result.stop_reason == StopReason::Cancelled))
        );
        harness.finish().await;
    }

    #[tokio::test]
    async fn an_indivisible_update_above_eight_mib_and_the_utf8_bounded_summary_are_delivered() {
        let mut harness = Harness::new(Open::New, Scenario::default());
        harness.ready().await;
        harness.session.submit(input("long")).await.unwrap();
        harness.wait(|state| !state.prompts.is_empty()).await;
        for _ in 0..3 {
            harness
                .updates(vec![update("business", text(&"界".repeat(1024 * 1024)))])
                .await;
            assert!(matches!(harness.event().await, Event::Update(..)));
        }
        let large = update("business", text(&"x".repeat(8 * 1024 * 1024 + 1)));
        harness.updates(vec![large.clone()]).await;
        harness.complete(StopReason::EndTurn).await;
        harness
            .session
            .list(ListSessionsRequest::new())
            .await
            .unwrap();
        let completed = harness
            .session
            .snapshot()
            .await
            .unwrap()
            .last_completed
            .unwrap();
        assert!(completed.truncated);
        assert!(completed.summary.len() <= SUMMARY_LIMIT);
        assert_eq!(completed.summary.chars().last(), Some('界'));
        assert!(matches!(harness.event().await, Event::Update(actual, _) if actual == large));
        assert!(
            matches!(harness.event().await, Event::Completed(done) if done.run == completed.run)
        );
        assert_eq!(
            harness.session.snapshot().await.unwrap().observation_gap,
            None
        );
        harness.finish().await;
    }

    #[tokio::test]
    async fn eof_terminates_live_prompt_without_fabricated_completion() {
        let mut harness = Harness::new(Open::New, Scenario::default());
        harness.ready().await;
        let run = harness.session.submit(input("pending")).await.unwrap();
        let mut activity = harness.session.activity_changes();
        assert_eq!(*activity.borrow_and_update(), Some(PromptActivity::Running));
        harness.wait(|state| !state.prompts.is_empty()).await;
        let mut changes = harness.session.completion_changes();
        harness.control.send(PeerCommand::Eof).await.unwrap();
        let exit = tokio::time::timeout(Duration::from_secs(5), harness.driver)
            .await
            .unwrap()
            .unwrap();
        harness.peer.await.unwrap().unwrap();
        assert_eq!(*activity.borrow_and_update(), None);
        assert!(activity.changed().await.is_err());
        assert!(matches!(exit.reason, ExitReason::IncomingClosed));
        assert!(
            exit.last_completed.is_none() || exit.last_completed.as_ref().unwrap().result.is_err()
        );
        assert!(exit.unfinished_prompt == Some(run) || exit.last_completed.is_some());
        let snapshot = harness.session.snapshot().await.unwrap();
        assert!(snapshot.closing);
        assert!(!snapshot.ready);
        assert_eq!(snapshot.active_run, exit.unfinished_prompt);
        assert_eq!(
            snapshot
                .last_completed
                .as_ref()
                .map(|completed| (&completed.run, &completed.result)),
            exit.last_completed
                .as_ref()
                .map(|completed| (&completed.run, &completed.result)),
        );
        let sequence = exit
            .last_completed
            .map_or(0, |completed| completed.completion_sequence);
        // SDK EOF may settle an RPC error, but closure must never invent a completion.
        if completion_changed(&mut changes).await.is_ok() {
            assert_eq!(*changes.borrow_and_update(), sequence);
            assert!(completion_changed(&mut changes).await.is_err());
        }
        assert_eq!(*changes.borrow(), sequence);
    }

    #[tokio::test(start_paused = true)]
    async fn close_capability_failure_and_shared_budget_report_local_facts() {
        for (capability, failure, hangs) in [
            (false, false, false),
            (true, true, false),
            (true, false, true),
        ] {
            let capabilities = if capability {
                Scenario::default().capabilities
            } else {
                AgentCapabilities::default()
            };
            let mut harness = Harness::new(
                Open::New,
                Scenario {
                    capabilities,
                    close_failure: failure,
                    close_hangs: hangs,
                    ..Scenario::default()
                },
            );
            harness.ready().await;
            let state = harness.state.clone();
            let exit = harness.finish().await;
            assert_eq!(peer_lock(&state).closes, usize::from(capability));
            assert_eq!(exit.close_error.is_some(), failure || !capability);
            assert_eq!(exit.cleanup_timed_out, hangs);
            assert_eq!(exit.sdk_finished, !hangs);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn close_uses_one_deadline_across_prompt_tail_and_close_rpc() {
        let budget = CleanupBudget::new(Duration::from_secs(5));
        let mut harness = Harness::with_cleanup(
            Open::New,
            Scenario {
                close_hangs: true,
                ..Scenario::default()
            },
            budget.clone(),
        );
        harness.ready().await;
        harness
            .session
            .submit(input("tail uses cleanup time"))
            .await
            .unwrap();
        harness.wait(|state| !state.prompts.is_empty()).await;
        harness.session.close().await.unwrap();
        harness.wait(|state| state.cancels == 1).await;
        let deadline = budget.deadline();
        tokio::time::advance(Duration::from_secs(4)).await;
        harness.complete(StopReason::Cancelled).await;
        assert!(matches!(harness.event().await, Event::Completed(_)));
        let exit = harness.driver.await.unwrap();
        harness.peer.await.unwrap().unwrap();
        assert_eq!(tokio::time::Instant::now(), deadline);
        assert!(exit.cleanup_timed_out && !exit.sdk_finished);
        assert!(exit.unfinished_prompt.is_none());
        assert!(exit.unfinished_controls);
        assert!(
            exit.close_error.is_none(),
            "no fabricated protocol error for missing close response"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn close_timeout_reports_unfinished_prompt_instead_of_success() {
        let mut harness = Harness::new(Open::New, Scenario::default());
        harness.ready().await;
        let run = harness
            .session
            .submit(input("never terminal"))
            .await
            .unwrap();
        harness.wait(|state| !state.prompts.is_empty()).await;
        harness.session.close().await.unwrap();
        let exit = harness.driver.await.unwrap();
        harness.peer.await.unwrap().unwrap();
        assert!(exit.cleanup_timed_out && !exit.sdk_finished);
        assert_eq!(exit.unfinished_prompt, Some(run));
        assert!(exit.last_completed.is_none());
        assert_eq!(peer_lock(&harness.state).closes, 0);
    }

    #[tokio::test]
    async fn only_missing_configuration_uses_real_legacy_mode() {
        for config in [None, Some(vec![])] {
            let mut harness = Harness::new(
                Open::New,
                Scenario {
                    config: config.clone(),
                    modes: Some(SessionModeState::new(
                        "ask",
                        vec![
                            SessionMode::new("ask", "Ask"),
                            SessionMode::new("act", "Act"),
                        ],
                    )),
                    ..Scenario::default()
                },
            );
            harness.ready().await;
            let result = harness.session.set_mode("act".into()).await;
            assert_eq!(result.is_ok(), config.is_none());
            if config.is_none() {
                assert!(
                    matches!(harness.event().await, Event::ModeSet(id) if id.to_string() == "act")
                );
                assert_eq!(
                    peer_lock(&harness.state).modes,
                    vec![SessionModeId::new("act")]
                );
                harness
                    .updates(vec![update(
                        "business",
                        SessionUpdate::CurrentModeUpdate(CurrentModeUpdate::new("ask")),
                    )])
                    .await;
                assert!(matches!(harness.event().await, Event::Update(..)));
                assert_eq!(
                    harness
                        .session
                        .snapshot()
                        .await
                        .unwrap()
                        .modes
                        .unwrap()
                        .current_mode_id
                        .to_string(),
                    "ask"
                );
            } else {
                assert!(matches!(result, Err(Error::Unsupported)));
                assert!(peer_lock(&harness.state).modes.is_empty());
            }
            harness.finish().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn snapshot_retains_latest_usage_cost_speed_server_info_and_turns() {
        let mut harness = Harness::new(
            Open::New,
            Scenario {
                server_info: Some(Implementation::new("claude-code", "1.4.5").title("Claude Code")),
                ..Scenario::default()
            },
        );
        let Event::Initialized { server_info, .. } = harness.event().await else {
            panic!("expected Initialized event");
        };
        let server_info = server_info.expect("server_info must be published on Initialized");
        assert_eq!(server_info.name, "claude-code");
        assert_eq!(server_info.version, "1.4.5");
        assert_eq!(server_info.title.as_deref(), Some("Claude Code"));
        let Event::Ready(_) = harness.event().await else {
            panic!("expected Ready event");
        };

        // Turn 1: pure text + usage with cost
        harness.session.submit(input("first")).await.unwrap();
        harness.wait(|state| state.prompt_requests.len() == 1).await;
        tokio::time::advance(Duration::from_millis(250)).await;
        harness
            .updates(vec![
                update("business", text("hello world")),
                update(
                    "business",
                    SessionUpdate::UsageUpdate(
                        UsageUpdate::new(1_200, 200_000).cost(Cost::new(0.42, "USD")),
                    ),
                ),
            ])
            .await;
        assert!(
            matches!(harness.event_including_samples().await, Event::Update(actual, None) if actual.update == text("hello world"))
        );
        assert!(matches!(
            harness.event_including_samples().await,
            Event::TextPerformance(_)
        ));
        assert!(matches!(harness.event().await, Event::Update(_, None)));
        tokio::time::advance(Duration::from_millis(250)).await;
        harness.complete(StopReason::EndTurn).await;
        assert!(matches!(harness.event().await, Event::Completed(_)));

        let snap1 = harness.session.snapshot().await.unwrap();
        assert_eq!(snap1.completed_turns, 1);
        assert_eq!(
            snap1.latest_usage.map(|u| (u.used, u.size)),
            Some((1_200, 200_000))
        );
        assert_eq!(
            snap1
                .latest_cost
                .as_ref()
                .map(|c| (c.amount, c.currency.as_str())),
            Some((0.42, "USD"))
        );
        let perf1 = snap1.latest_text_performance.expect("retained speed");
        assert_eq!(perf1.performance.characters, 11);
        assert_eq!(perf1.performance.response_millis, 500);

        // Turn 2: permission disqualifies benchmark speed, usage omits cost -> retains previous speed & cost
        harness.session.submit(input("second")).await.unwrap();
        harness.wait(|state| state.prompt_requests.len() == 2).await;
        harness.control.send(PeerCommand::Permission).await.unwrap();
        let Event::Permission { id, .. } = harness.event().await else {
            panic!("expected permission");
        };
        harness.session.answer_permission(id, None).await.unwrap();
        harness
            .updates(vec![update(
                "business",
                SessionUpdate::UsageUpdate(UsageUpdate::new(3_400, 200_000)),
            )])
            .await;
        assert!(matches!(harness.event().await, Event::Update(_, None)));
        harness.complete(StopReason::EndTurn).await;
        let Event::Completed(completed2) = harness.event().await else {
            panic!("expected second completion");
        };
        assert!(completed2.text_performance.is_none());

        let snap2 = harness.session.snapshot().await.unwrap();
        assert_eq!(snap2.completed_turns, 2);
        assert_eq!(
            snap2.latest_usage.map(|u| (u.used, u.size)),
            Some((3_400, 200_000))
        );
        assert_eq!(
            snap2
                .latest_cost
                .as_ref()
                .map(|c| (c.amount, c.currency.as_str())),
            Some((0.42, "USD")),
            "cost omitted on subsequent usage_update must keep last valid cost"
        );
        assert_eq!(
            snap2.latest_text_performance.map(|p| p.performance),
            Some(perf1.performance),
            "tool/permission turn without text_performance must retain last valid speed"
        );
        assert!(snap2.updated_at.is_some());

        harness.finish().await;
    }

    type StatisticsLog = Arc<Mutex<Vec<StatisticsObservation>>>;

    fn statistics_recorder() -> (OnStatisticsObservation, StatisticsLog) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let sink = log.clone();
        (
            Arc::new(move |observation| sink.lock().unwrap().push(observation)),
            log,
        )
    }

    #[tokio::test]
    async fn statistics_settled_waits_for_a_terminal_claimed_before_the_driver_finished() {
        let (hook, log) = statistics_recorder();
        let (session, _observer, driver) = channel(OpenRequest {
            cwd: "/workspace/real-business".into(),
            intent: Open::New,
            cleanup: CleanupBudget::new(Duration::from_secs(2)),
            on_text_performance: None,
            on_statistics_observation: Some(hook),
            expected_server_version: None,
            prepare: None,
        });
        let started = || {
            StatisticsObservation::PromptStarted(PromptStarted {
                run: RunId {
                    instance: 1,
                    sequence: 1,
                },
                started_at: SystemTime::UNIX_EPOCH,
                model: None,
                effort: None,
            })
        };
        // A claim dropped while the lock is still held must not take that lock again.
        drop(lock(&driver.state).pending(started));
        // A claim stays in flight across the driver's finish: the session is settled
        // only once the delivering task handed the observation over.
        let pending = {
            let mut owner = lock(&driver.state);
            let pending = owner.pending(started).expect("a hook is installed");
            assert!(owner.finish_driver().is_none(), "no prompt was admitted");
            pending
        };
        assert!(
            tokio::time::timeout(Duration::ZERO, session.statistics_settled())
                .await
                .is_err(),
            "the finished driver still waits for its in-flight claim"
        );
        assert!(log.lock().unwrap().is_empty());
        pending.deliver();
        tokio::time::timeout(Duration::from_secs(5), session.statistics_settled())
            .await
            .expect("the delivered claim settles the session");
        assert_eq!(log.lock().unwrap().len(), 1);
    }

    /// The hook runs after the command reply and the observer frame, so tests wait
    /// for the log instead of reading it once.
    async fn statistics_until(
        log: &StatisticsLog,
        ready: impl Fn(&[StatisticsObservation]) -> bool,
    ) -> Vec<StatisticsObservation> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let observations = log.lock().unwrap().clone();
                if ready(&observations) {
                    return observations;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("statistics hook must receive the expected observation")
    }

    fn completed(observation: &StatisticsObservation) -> &PromptCompleted {
        let StatisticsObservation::PromptCompleted(completed) = observation else {
            panic!("expected PromptCompleted, got {observation:?}");
        };
        completed
    }

    /// Model and thought-level options both carry values the hook must freeze.
    fn frozen_configs(model: &str) -> Vec<SessionConfigOption> {
        vec![
            SessionConfigOption::new(
                "model",
                "Model",
                SessionConfigKind::Select(SessionConfigSelect::new(
                    model.to_owned(),
                    SessionConfigSelectOptions::Ungrouped(vec![
                        SessionConfigSelectOption::new("m-7", "M7"),
                        SessionConfigSelectOption::new("m-8", "M8"),
                    ]),
                )),
            )
            .category(SessionConfigOptionCategory::Model),
            SessionConfigOption::new(
                "effort",
                "Thinking",
                SessionConfigKind::Select(SessionConfigSelect::new(
                    "high".to_owned(),
                    SessionConfigSelectOptions::Ungrouped(vec![SessionConfigSelectOption::new(
                        "high", "High",
                    )]),
                )),
            )
            .category(SessionConfigOptionCategory::ThoughtLevel),
        ]
    }

    #[tokio::test(start_paused = true)]
    async fn statistics_hook_reports_start_progress_usage_and_a_successful_terminal() {
        let (hook, log) = statistics_recorder();
        let mut harness = Harness::with_hooks(
            Open::New,
            Scenario {
                config: Some(frozen_configs("m-7")),
                ..Scenario::default()
            },
            CleanupBudget::new(Duration::from_secs(2)),
            None,
            Some(hook),
        );
        harness.ready().await;
        let run = harness.session.submit(input("first")).await.unwrap();
        let started = statistics_until(&log, |observations| !observations.is_empty()).await;
        let [StatisticsObservation::PromptStarted(started)] = started.as_slice() else {
            panic!("{started:?}");
        };
        assert_eq!(started.run, run);
        assert_eq!(
            (started.model.as_deref(), started.effort.as_deref()),
            (Some("m-7"), Some("high"))
        );
        assert!(started.started_at <= SystemTime::now());

        harness.wait(|state| state.prompt_requests.len() == 1).await;
        tokio::time::advance(Duration::from_millis(250)).await;
        harness
            .updates(vec![
                update("business", text("hello world")),
                update(
                    "business",
                    SessionUpdate::UsageUpdate(
                        UsageUpdate::new(1_200, 200_000).cost(Cost::new(0.42, "USD")),
                    ),
                ),
            ])
            .await;
        let observations = statistics_until(&log, |observations| observations.len() == 3).await;
        let [
            _,
            StatisticsObservation::TextProgress(progress),
            StatisticsObservation::UsageUpdate(usage),
        ] = observations.as_slice()
        else {
            panic!("{observations:?}");
        };
        assert_eq!(progress.run, run);
        assert_eq!(
            progress.performance,
            TextPerformance {
                characters: 11,
                response_millis: 250,
            }
        );
        assert_eq!(usage.run, Some(run));
        assert_eq!((usage.usage.used, usage.usage.size), (1_200, 200_000));
        assert_eq!(
            usage
                .cost
                .as_ref()
                .map(|cost| (cost.amount, cost.currency.as_str())),
            Some((0.42, "USD"))
        );
        assert!(
            matches!(harness.event_including_samples().await, Event::Update(update, None) if update.update == text("hello world"))
        );
        assert!(matches!(
            harness.event_including_samples().await,
            Event::TextPerformance(_)
        ));
        assert!(matches!(harness.event().await, Event::Update(_, None)));

        // A later configuration push must not rewrite the frozen prompt values.
        harness
            .updates(vec![config_update(frozen_configs("m-8"))])
            .await;
        assert!(matches!(harness.event().await, Event::Update(..)));

        tokio::time::advance(Duration::from_millis(250)).await;
        harness.complete(StopReason::EndTurn).await;
        let Event::Completed(done) = harness.event().await else {
            panic!("expected the real prompt response");
        };
        let observations = statistics_until(&log, |observations| observations.len() == 4).await;
        let terminal = completed(&observations[3]);
        assert_eq!(terminal.run, run);
        assert_eq!(terminal.outcome, PromptOutcome::Succeeded);
        assert!(terminal.success());
        assert_eq!(
            (terminal.model.as_deref(), terminal.effort.as_deref()),
            (Some("m-7"), Some("high"))
        );
        assert_eq!(terminal.started_at, started.started_at);
        let window = terminal
            .successful_prompt_window
            .as_ref()
            .expect("successful text prompt window");
        assert_eq!(*window, done.successful_prompt_window.unwrap());
        assert_eq!(window.finished_at, terminal.completed_at);
        assert_eq!(
            terminal.text_performance,
            Some(TextPerformance {
                characters: 11,
                response_millis: 500,
            })
        );
        assert_eq!(
            terminal.usage.map(|usage| (usage.used, usage.size)),
            Some((1_200, 200_000))
        );
        assert_eq!(
            terminal
                .cost
                .as_ref()
                .map(|cost| (cost.amount, cost.currency.as_str())),
            Some((0.42, "USD"))
        );

        // The next prompt freezes the updated configuration.
        harness.session.submit(input("second")).await.unwrap();
        let observations = statistics_until(&log, |observations| observations.len() == 5).await;
        let [.., StatisticsObservation::PromptStarted(started)] = observations.as_slice() else {
            panic!("{observations:?}");
        };
        assert_eq!(
            (started.model.as_deref(), started.effort.as_deref()),
            (Some("m-8"), Some("high"))
        );
        harness.wait(|state| state.prompt_requests.len() == 2).await;
        harness.complete(StopReason::EndTurn).await;
        assert!(matches!(harness.event().await, Event::Completed(_)));
        harness.finish().await;
    }

    #[tokio::test(start_paused = true)]
    async fn statistics_hook_completes_an_empty_success_without_the_text_hook() {
        let text_reports = Arc::new(Mutex::new(Vec::new()));
        let text_sink = text_reports.clone();
        let on_text_performance: OnTextPerformance =
            Arc::new(move |run, performance, model, effort| {
                text_sink
                    .lock()
                    .unwrap()
                    .push((run, performance, model, effort));
            });
        let (hook, log) = statistics_recorder();
        let mut harness = Harness::with_hooks(
            Open::New,
            Scenario::default(),
            CleanupBudget::new(Duration::from_secs(2)),
            Some(on_text_performance),
            Some(hook),
        );
        harness.ready().await;

        // A text prompt whose turn produces no visible text still has a window.
        let silent = harness.session.submit(input("silent")).await.unwrap();
        harness.wait(|state| state.prompt_requests.len() == 1).await;
        harness.complete(StopReason::EndTurn).await;
        assert!(matches!(harness.event().await, Event::Completed(_)));
        let observations = statistics_until(&log, |observations| observations.len() == 2).await;
        let terminal = completed(&observations[1]);
        assert_eq!(terminal.run, silent);
        assert_eq!(terminal.outcome, PromptOutcome::Succeeded);
        assert!(terminal.success());
        assert_eq!(terminal.text_performance, None);
        assert!(terminal.successful_prompt_window.is_some());

        // A prompt without any text has neither a window nor a text sample.
        let empty = harness.session.submit(input("")).await.unwrap();
        harness.wait(|state| state.prompt_requests.len() == 2).await;
        harness.complete(StopReason::EndTurn).await;
        assert!(matches!(harness.event().await, Event::Completed(_)));
        let observations = statistics_until(&log, |observations| observations.len() == 4).await;
        let terminal = completed(&observations[3]);
        assert_eq!(terminal.run, empty);
        assert_eq!(terminal.outcome, PromptOutcome::Succeeded);
        assert_eq!(terminal.text_performance, None);
        assert_eq!(terminal.successful_prompt_window, None);
        assert!(
            text_reports.lock().unwrap().is_empty(),
            "the text hook keeps its successful-visible-text-only semantics"
        );
        harness.finish().await;
    }

    #[tokio::test]
    async fn statistics_hook_reports_failed_and_cancelled_terminals() {
        let (hook, log) = statistics_recorder();
        let mut harness = Harness::with_hooks(
            Open::New,
            Scenario::default(),
            CleanupBudget::new(Duration::from_secs(2)),
            None,
            Some(hook),
        );
        harness.ready().await;

        // The request fails with an RPC error.
        let failed = harness.session.submit(input("fails")).await.unwrap();
        harness.wait(|state| state.prompts.len() == 1).await;
        harness
            .control
            .send(PeerCommand::FailPrompt(RpcError::internal_error()))
            .await
            .unwrap();
        assert!(matches!(harness.event().await, Event::Completed(_)));
        let observations = statistics_until(&log, |observations| observations.len() == 2).await;
        let terminal = completed(&observations[1]);
        assert_eq!(terminal.run, failed);
        assert_eq!(terminal.outcome, PromptOutcome::Failed);
        assert!(!terminal.success());
        assert_eq!(terminal.successful_prompt_window, None);
        assert_eq!(terminal.text_performance, None);

        // A local cancel wins even though the agent answers with EndTurn.
        let cancelled = harness.session.submit(input("cancelled")).await.unwrap();
        harness.wait(|state| state.prompt_requests.len() == 2).await;
        harness.session.interrupt(cancelled).await.unwrap();
        harness.wait(|state| state.cancels == 1).await;
        harness.complete(StopReason::EndTurn).await;
        assert!(matches!(harness.event().await, Event::Completed(_)));
        let observations = statistics_until(&log, |observations| observations.len() == 4).await;
        let terminal = completed(&observations[3]);
        assert_eq!(terminal.run, cancelled);
        assert_eq!(terminal.outcome, PromptOutcome::Cancelled);
        assert!(!terminal.success());
        assert_eq!(terminal.successful_prompt_window, None);

        // An agent-reported cancellation without a local cancel is still a cancel.
        let refused = harness.session.submit(input("agent cancel")).await.unwrap();
        harness.wait(|state| state.prompt_requests.len() == 3).await;
        harness.complete(StopReason::Cancelled).await;
        assert!(matches!(harness.event().await, Event::Completed(_)));
        let observations = statistics_until(&log, |observations| observations.len() == 6).await;
        let terminal = completed(&observations[5]);
        assert_eq!(terminal.run, refused);
        assert_eq!(terminal.outcome, PromptOutcome::Cancelled);
        assert!(!terminal.success());
        assert_eq!(terminal.successful_prompt_window, None);
        harness.finish().await;
    }

    #[tokio::test(start_paused = true)]
    async fn statistics_hook_closes_an_unfinished_prompt_without_a_fabricated_terminal() {
        let (hook, log) = statistics_recorder();
        let mut harness = Harness::with_hooks(
            Open::New,
            Scenario::default(),
            CleanupBudget::new(Duration::from_millis(500)),
            None,
            Some(hook),
        );
        harness.ready().await;
        let run = harness
            .session
            .submit(input("never terminal"))
            .await
            .unwrap();
        harness.wait(|state| !state.prompts.is_empty()).await;
        harness.session.close().await.unwrap();
        let exit = harness.driver.await.unwrap();
        harness.peer.await.unwrap().unwrap();
        assert!(exit.cleanup_timed_out && !exit.sdk_finished);
        assert_eq!(exit.unfinished_prompt, Some(run));
        assert!(exit.last_completed.is_none());
        let observations = statistics_until(&log, |observations| observations.len() == 2).await;
        let [
            StatisticsObservation::PromptStarted(_),
            StatisticsObservation::SessionClosed(closed),
        ] = observations.as_slice()
        else {
            panic!("{observations:?}");
        };
        assert_eq!(closed.run, run);
        assert_eq!(closed.reason, SessionCloseReason::Closed);
        assert!(
            closed.cancel_requested,
            "close sent session/cancel before the deadline expired"
        );
        assert_eq!(
            (closed.model.as_deref(), closed.effort.as_deref()),
            (Some("a"), None)
        );
        assert!(closed.started_at <= closed.closed_at);
        // The driver and SDK tasks have joined: nothing else can arrive.
        assert_eq!(log.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn statistics_hook_emits_exactly_one_non_success_terminal_on_eof() {
        let (hook, log) = statistics_recorder();
        let mut harness = Harness::with_hooks(
            Open::New,
            Scenario::default(),
            CleanupBudget::new(Duration::from_secs(2)),
            None,
            Some(hook),
        );
        harness.ready().await;
        let run = harness.session.submit(input("pending")).await.unwrap();
        harness.wait(|state| !state.prompts.is_empty()).await;
        harness.control.send(PeerCommand::Eof).await.unwrap();
        harness.driver.await.unwrap();
        harness.peer.await.unwrap().unwrap();
        fn terminal(observation: &StatisticsObservation) -> bool {
            matches!(
                observation,
                StatisticsObservation::PromptCompleted(_) | StatisticsObservation::SessionClosed(_)
            )
        }
        let observations =
            statistics_until(&log, |observations| observations.iter().any(terminal)).await;
        let terminals: Vec<_> = observations
            .iter()
            .filter(|observation| terminal(observation))
            .collect();
        assert_eq!(terminals.len(), 1, "{observations:?}");
        match terminals[0] {
            StatisticsObservation::PromptCompleted(done) => {
                assert_eq!(done.run, run);
                assert_ne!(done.outcome, PromptOutcome::Succeeded);
                assert!(!done.success());
            }
            StatisticsObservation::SessionClosed(closed) => {
                assert_eq!(closed.run, run);
                assert_eq!(closed.reason, SessionCloseReason::IncomingClosed);
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn statistics_hook_keeps_consecutive_prompts_distinct() {
        let (hook, log) = statistics_recorder();
        let mut harness = Harness::with_hooks(
            Open::New,
            Scenario::default(),
            CleanupBudget::new(Duration::from_secs(2)),
            None,
            Some(hook),
        );
        harness.ready().await;
        let mut runs = Vec::new();
        for (index, prompt) in ["one", "two"].into_iter().enumerate() {
            runs.push(harness.session.submit(input(prompt)).await.unwrap());
            harness
                .wait(|state| state.prompt_requests.len() == index + 1)
                .await;
            harness.complete(StopReason::EndTurn).await;
            assert!(matches!(harness.event().await, Event::Completed(_)));
        }
        let observations = statistics_until(&log, |observations| observations.len() == 4).await;
        let [first_start, first_done, second_start, second_done] = observations.as_slice() else {
            panic!("{observations:?}");
        };
        assert!(matches!(
            first_start,
            StatisticsObservation::PromptStarted(_)
        ));
        assert!(matches!(
            second_start,
            StatisticsObservation::PromptStarted(_)
        ));
        assert_ne!(runs[0], runs[1]);
        for (done, run) in [(first_done, runs[0]), (second_done, runs[1])] {
            let done = completed(done);
            assert_eq!(done.run, run);
            assert_eq!(done.outcome, PromptOutcome::Succeeded);
            assert!(done.successful_prompt_window.is_some());
        }
        harness.finish().await;
    }

    #[tokio::test(start_paused = true)]
    async fn statistics_hook_runs_after_the_result_without_holding_the_session_lock() {
        type Seen = Arc<Mutex<Vec<(StatisticsObservation, Option<RunId>, Option<RunId>)>>>;
        let session_slot: Arc<Mutex<Option<Session>>> = Default::default();
        let seen: Seen = Default::default();
        let slot = session_slot.clone();
        let sink = seen.clone();
        // Blocks briefly and re-enters the session lock: both would stall the
        // driver or deadlock if the hook ran under the lock.
        let hook: OnStatisticsObservation = Arc::new(move |observation| {
            std::thread::sleep(Duration::from_millis(20));
            let session = slot
                .lock()
                .unwrap()
                .clone()
                .expect("session is installed before the first observation");
            let snapshot = lock(&session.state).snapshot();
            sink.lock().unwrap().push((
                observation,
                snapshot.active_run,
                snapshot.last_completed.as_ref().map(|done| done.run),
            ));
        });
        let mut harness = Harness::with_hooks(
            Open::New,
            Scenario::default(),
            CleanupBudget::new(Duration::from_secs(2)),
            None,
            Some(hook),
        );
        *session_slot.lock().unwrap() = Some(harness.session.clone());
        harness.ready().await;
        let run = harness.session.submit(input("slow hook")).await.unwrap();
        harness.wait(|state| !state.prompts.is_empty()).await;
        tokio::time::advance(Duration::from_millis(300)).await;
        harness.updates(vec![update("business", text("风🌧"))]).await;
        assert!(
            matches!(harness.event_including_samples().await, Event::Update(update, None) if update.update == text("风🌧"))
        );
        assert!(matches!(
            harness.event_including_samples().await,
            Event::TextPerformance(_)
        ));
        harness.complete(StopReason::EndTurn).await;
        let Event::Completed(done) = harness.event().await else {
            panic!("expected the real prompt response");
        };
        assert_eq!(done.run, run);
        assert_eq!(
            done.text_performance,
            Some(TextPerformance {
                characters: 2,
                response_millis: 300,
            })
        );
        let mut published = false;
        harness
            .session
            .with_idle_completion(run, || published = true);
        assert!(published);
        let seen = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let snapshot = seen.lock().unwrap().clone();
                if snapshot.iter().any(|(observation, _, _)| {
                    matches!(observation, StatisticsObservation::PromptCompleted(_))
                }) {
                    break snapshot;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the terminal observation must be delivered");
        assert_eq!(seen.len(), 3, "{seen:?}");
        for (observation, active, last) in &seen {
            match observation {
                StatisticsObservation::PromptStarted(_)
                | StatisticsObservation::TextProgress(_) => {
                    assert_eq!((*active, *last), (Some(run), None));
                }
                StatisticsObservation::PromptCompleted(terminal) => {
                    assert_eq!(terminal.run, run);
                    // The result is already recorded when the hook runs.
                    assert_eq!((*active, *last), (None, Some(run)));
                }
                other => panic!("{other:?}"),
            }
        }
        harness.finish().await;
    }

    #[tokio::test]
    async fn statistics_hook_closes_an_unfinished_prompt_when_the_driver_is_dropped() {
        let (hook, log) = statistics_recorder();
        let mut harness = Harness::with_hooks(
            Open::New,
            Scenario::default(),
            CleanupBudget::new(Duration::from_secs(2)),
            None,
            Some(hook),
        );
        harness.ready().await;
        let run = harness.session.submit(input("abandoned")).await.unwrap();
        harness.wait(|state| !state.prompts.is_empty()).await;
        // Dropping the run future settles the retained original state.
        harness.driver.abort();
        assert!(harness.driver.await.unwrap_err().is_cancelled());
        tokio::time::timeout(Duration::from_secs(5), harness.peer)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let snapshot = harness.session.snapshot().await.unwrap();
        assert!(snapshot.closing && !snapshot.ready);
        assert_eq!(snapshot.active_run, Some(run));
        assert!(snapshot.last_completed.is_none());
        let observations = statistics_until(&log, |observations| observations.len() == 2).await;
        let [
            StatisticsObservation::PromptStarted(_),
            StatisticsObservation::SessionClosed(closed),
        ] = observations.as_slice()
        else {
            panic!("{observations:?}");
        };
        assert_eq!(closed.run, run);
        assert_eq!(closed.reason, SessionCloseReason::DriverEnded);
        assert!(!closed.cancel_requested);
    }

    fn permission_filter_scenario(filter: AllowOnceForTool) -> Scenario {
        Scenario {
            prepare: Some(Arc::new(move |_| {
                let filter = filter.clone();
                Box::pin(async move {
                    Ok(OpenSetup {
                        allow_once_for_tool: Some(filter),
                        ..OpenSetup::default()
                    })
                })
            })),
            ..Scenario::default()
        }
    }

    #[tokio::test]
    async fn cancellation_wins_against_a_queued_user_prompt_and_loses_after_send() {
        use std::{future::Future, task::Poll};

        let mut harness = Harness::new(
            Open::New,
            Scenario {
                prepare: Some(Arc::new(|_| {
                    Box::pin(async {
                        Ok(OpenSetup {
                            instructions: Some("Host instructions".into()),
                            ..OpenSetup::default()
                        })
                    })
                })),
                ..Scenario::default()
            },
        );
        harness.ready().await;
        let admission = UserPromptAdmission::new(CancellationToken::new());
        let session = harness.session.clone();
        let mut queued = std::pin::pin!(session.submit_with_admission(
            input("cancelled"),
            Vec::new(),
            Some("cancelled-id".into()),
            Some(admission.clone()),
            |_| panic!("a cancelled prompt cannot commit host state"),
        ));
        std::future::poll_fn(|cx| {
            let capacity = session.commands.capacity();
            assert!(queued.as_mut().poll(cx).is_pending());
            assert_eq!(session.commands.capacity(), capacity - 1);
            assert!(admission.cancel());
            Poll::Ready(())
        })
        .await;
        assert!(matches!(queued.await, Err(Error::Cancelled)));
        assert!(!session.host_instructions().unwrap().sent);
        assert!(peer_lock(&harness.state).prompt_requests.is_empty());

        let admission = UserPromptAdmission::new(CancellationToken::new());
        let (admitted, callback) = oneshot::channel();
        let run = session
            .submit_with_admission(
                input("sent"),
                Vec::new(),
                Some("sent-id".into()),
                Some(admission.clone()),
                move |run| {
                    let _ = admitted.send(run);
                },
            )
            .await
            .unwrap();
        assert_eq!(callback.await.unwrap(), run);
        assert!(!admission.cancel());
        assert_eq!(run.sequence, 1);
        harness.wait(|peer| !peer.prompt_requests.is_empty()).await;
        assert_eq!(
            peer_lock(&harness.state).prompt_requests[0].prompt,
            vec![
                ContentBlock::Text(
                    TextContent::new("Host instructions")
                        .annotations(Annotations::new().audience(vec![Role::Assistant])),
                ),
                input("sent").remove(0),
            ]
        );
        assert_eq!(
            entry_page(&mut harness.observer).await,
            [EntryChange::Message {
                index: 0,
                part: 0,
                kind: EntryKind::User,
                client_input_id: Some(Arc::from("sent-id")),
                chunks: vec![chunk("sent")],
            }]
        );
        harness.complete(StopReason::EndTurn).await;
        harness.finish().await;
    }

    #[tokio::test]
    async fn host_prompt_before_user_input_preserves_pending_host_instructions() {
        let mut harness = Harness::new(
            Open::New,
            Scenario {
                prepare: Some(Arc::new(|_| {
                    Box::pin(async {
                        Ok(OpenSetup {
                            instructions: Some("Host instructions".into()),
                            ..OpenSetup::default()
                        })
                    })
                })),
                ..Scenario::default()
            },
        );
        harness.ready().await;
        let mut changes = harness.session.completion_changes();
        let reminder = input("Host reminder");
        harness
            .session
            .submit_host_prompt(reminder.clone(), &CancellationToken::new())
            .await
            .unwrap();
        harness.wait(|peer| peer.prompt_requests.len() == 1).await;
        assert_eq!(
            peer_lock(&harness.state).prompt_requests[0].prompt,
            reminder
        );
        assert!(!harness.session.host_instructions().unwrap().sent);
        harness.complete(StopReason::EndTurn).await;
        completion_changed(&mut changes).await.unwrap();
        harness
            .session
            .submit(input("First user input"))
            .await
            .unwrap();
        harness.wait(|peer| peer.prompt_requests.len() == 2).await;
        assert_eq!(
            peer_lock(&harness.state).prompt_requests[1].prompt,
            vec![
                ContentBlock::Text(
                    TextContent::new("Host instructions")
                        .annotations(Annotations::new().audience(vec![Role::Assistant])),
                ),
                ContentBlock::Text(TextContent::new("First user input")),
            ]
        );
        harness.complete(StopReason::EndTurn).await;
        harness.finish().await;
    }

    #[tokio::test]
    async fn host_prompt_uses_original_peer_session_and_rechecks_queued_admission() {
        use std::{future::Future, task::Poll};

        let mut harness = Harness::new(
            Open::New,
            Scenario {
                prepare: Some(Arc::new(|_| {
                    Box::pin(async {
                        Ok(OpenSetup {
                            instructions: Some("Fallback for user input".into()),
                            ..OpenSetup::default()
                        })
                    })
                })),
                ..Scenario::default()
            },
        );
        let remote_id = harness.ready().await.session_id;
        let original = harness.session.submit(input("Original")).await.unwrap();
        harness.wait(|peer| peer.prompt_requests.len() == 1).await;
        let admission = CancellationToken::new();
        let reminder = input("Call anywork_interaction_status with interactionId `example`.");
        assert!(matches!(
            harness
                .session
                .submit_host_prompt(reminder.clone(), &admission)
                .await,
            Err(Error::Busy)
        ));
        assert!(
            harness
                .session
                .snapshot()
                .await
                .unwrap()
                .last_completed
                .is_none()
        );

        let mut completions = harness.session.completion_changes();
        harness
            .updates(vec![update("business", text("Original reply"))])
            .await;
        harness.complete(StopReason::EndTurn).await;
        completion_changed(&mut completions).await.unwrap();
        assert_eq!(
            harness
                .session
                .snapshot()
                .await
                .unwrap()
                .last_completed
                .unwrap()
                .run,
            original
        );

        let retired = CancellationToken::new();
        let session = harness.session.clone();
        let mut late = Box::pin(session.submit_host_prompt(reminder.clone(), &retired));
        std::future::poll_fn(|cx| {
            assert!(late.as_mut().poll(cx).is_pending());
            retired.cancel();
            Poll::Ready(())
        })
        .await;
        assert!(matches!(late.await, Err(Error::Stale)));

        let wakeup = harness
            .session
            .submit_host_prompt(reminder.clone(), &admission)
            .await
            .unwrap();
        assert_eq!(wakeup.instance, original.instance);
        assert_eq!(wakeup.sequence, original.sequence + 1);
        harness.wait(|peer| peer.prompt_requests.len() == 2).await;
        {
            let peer = peer_lock(&harness.state);
            assert_eq!(peer.prompt_requests[1].session_id, remote_id);
            assert_eq!(peer.prompt_requests[1].prompt, reminder);
        }
        assert_eq!(
            entry_page(&mut harness.observer).await,
            [
                message_entry(0, 0, EntryKind::User, vec![chunk("Original")]),
                message_entry(1, 0, EntryKind::Text, vec![chunk("Original reply")]),
            ]
        );
        assert!(matches!(harness.event().await, Event::Completed(done) if done.run == original));
        assert!(matches!(harness.event().await, Event::HostPromptStarted(run) if run == wakeup));
        harness
            .updates(vec![update("business", text("Reminder reply"))])
            .await;
        assert_eq!(
            entry_page(&mut harness.observer).await,
            [message_entry(
                2,
                0,
                EntryKind::Text,
                vec![chunk("Reminder reply")]
            )]
        );
        assert!(matches!(
            harness.session.submit(input("Competing user prompt")).await,
            Err(Error::Busy)
        ));
        harness.session.interrupt(wakeup).await.unwrap();
        harness.wait(|peer| peer.cancels == 1).await;
        harness.complete(StopReason::Cancelled).await;
        assert!(matches!(
            harness.event().await,
            Event::Completed(done)
                if done.run == wakeup
                    && done.result.as_ref().is_ok_and(|r| r.stop_reason == StopReason::Cancelled)
        ));
        harness.finish().await;
    }

    fn permission_tool_call(tool_call: ToolCallUpdate) -> PeerCommand {
        PeerCommand::PermissionToolCall(
            Box::new(tool_call),
            vec![PermissionOption::new(
                "allow",
                "Allow",
                PermissionOptionKind::AllowOnce,
            )],
        )
    }

    #[tokio::test]
    async fn automatic_permission_resolves_delta_tool_name_and_respects_overrides() {
        let mut harness = Harness::new(
            Open::New,
            permission_filter_scenario(Arc::new(|tool_call| {
                tool_call.name == Some("mcp_anywork_exec")
            })),
        );
        harness.ready().await;

        harness.session.submit(input("run tools")).await.unwrap();
        harness.wait(|state| state.prompt_requests.len() == 1).await;

        // ToolCall carries programmatic name; subsequent RequestPermissionRequest omits name.
        harness
            .updates(vec![update(
                "business",
                SessionUpdate::ToolCall(
                    ToolCall::new("tc-delta", "Run exec").name("mcp_anywork_exec"),
                ),
            )])
            .await;
        assert!(matches!(harness.event().await, Event::Update(..)));

        harness
            .control
            .send(permission_tool_call(ToolCallUpdate::new(
                "tc-delta",
                ToolCallUpdateFields::new(),
            )))
            .await
            .unwrap();
        harness
            .wait(|state| state.permission_results.len() == 1)
            .await;
        assert!(matches!(
            &peer_lock(&harness.state).permission_results[0],
            RequestPermissionOutcome::Selected(selected) if selected.option_id.0.as_ref() == "allow"
        ));

        // ToolCallUpdate overrides cached name to a disallowed tool; next omission must prompt.
        harness
            .updates(vec![update(
                "business",
                SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                    "tc-delta",
                    ToolCallUpdateFields::new().name("bash"),
                )),
            )])
            .await;
        assert!(matches!(harness.event().await, Event::Update(..)));

        harness
            .control
            .send(permission_tool_call(ToolCallUpdate::new(
                "tc-delta",
                ToolCallUpdateFields::new(),
            )))
            .await
            .unwrap();
        let permission = match harness.event().await {
            Event::Permission { id, request } => {
                assert_eq!(request.tool_call.tool_call_id.0.as_ref(), "tc-delta");
                id
            }
            event => panic!("expected Event::Permission, got {event:?}"),
        };
        harness
            .session
            .answer_permission(permission, None)
            .await
            .unwrap();
        harness
            .wait(|state| state.permission_results.len() == 2)
            .await;
        assert!(matches!(
            peer_lock(&harness.state).permission_results[1],
            RequestPermissionOutcome::Cancelled
        ));

        // Explicit disallowed name on RequestPermissionRequest overrides cached allowed name.
        harness
            .updates(vec![update(
                "business",
                SessionUpdate::ToolCall(
                    ToolCall::new("tc-override", "Run exec").name("mcp_anywork_exec"),
                ),
            )])
            .await;
        assert!(matches!(harness.event().await, Event::Update(..)));

        harness
            .control
            .send(permission_tool_call(ToolCallUpdate::new(
                "tc-override",
                ToolCallUpdateFields::new().name("bash"),
            )))
            .await
            .unwrap();
        let permission = match harness.event().await {
            Event::Permission { id, request } => {
                assert_eq!(request.tool_call.tool_call_id.0.as_ref(), "tc-override");
                id
            }
            event => panic!("expected Event::Permission, got {event:?}"),
        };
        harness
            .session
            .answer_permission(permission, Some("allow".into()))
            .await
            .unwrap();
        harness
            .wait(|state| state.permission_results.len() == 3)
            .await;
        assert!(matches!(
            &peer_lock(&harness.state).permission_results[2],
            RequestPermissionOutcome::Selected(selected) if selected.option_id.0.as_ref() == "allow"
        ));

        harness.complete(StopReason::EndTurn).await;
        assert!(matches!(harness.event().await, Event::Completed(_)));
        harness.finish().await;
    }

    #[tokio::test]
    async fn automatic_permission_clears_tool_name_on_terminal_status_and_run_boundary() {
        let mut harness = Harness::new(
            Open::New,
            permission_filter_scenario(Arc::new(|tool_call| {
                tool_call.name == Some("mcp_anywork_exec")
            })),
        );
        harness.ready().await;

        harness.session.submit(input("run 1")).await.unwrap();
        harness.wait(|state| state.prompt_requests.len() == 1).await;

        // Terminal Completed status evicts cached tool name for the same toolCallId.
        harness
            .updates(vec![
                update(
                    "business",
                    SessionUpdate::ToolCall(
                        ToolCall::new("tc-done", "Done").name("mcp_anywork_exec"),
                    ),
                ),
                update(
                    "business",
                    SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                        "tc-done",
                        ToolCallUpdateFields::new().status(ToolCallStatus::Completed),
                    )),
                ),
                update(
                    "business",
                    SessionUpdate::ToolCall(
                        ToolCall::new("tc-cross", "Cross").name("mcp_anywork_exec"),
                    ),
                ),
            ])
            .await;
        harness
            .session
            .list(ListSessionsRequest::new())
            .await
            .unwrap();
        assert!(
            matches!(harness.event().await, Event::Update(actual, None) if actual.update ==
            SessionUpdate::ToolCall(ToolCall::new("tc-done", "Done").name("mcp_anywork_exec").status(ToolCallStatus::Completed)))
        );
        assert!(
            matches!(harness.event().await, Event::Update(actual, None) if actual.update ==
            SessionUpdate::ToolCall(ToolCall::new("tc-cross", "Cross").name("mcp_anywork_exec")))
        );

        harness
            .control
            .send(permission_tool_call(ToolCallUpdate::new(
                "tc-done",
                ToolCallUpdateFields::new(),
            )))
            .await
            .unwrap();
        let permission = match harness.event().await {
            Event::Permission { id, request } => {
                assert_eq!(request.tool_call.tool_call_id.0.as_ref(), "tc-done");
                id
            }
            event => panic!("expected Event::Permission for evicted tc-done, got {event:?}"),
        };
        harness
            .session
            .answer_permission(permission, None)
            .await
            .unwrap();
        harness
            .wait(|state| state.permission_results.len() == 1)
            .await;

        harness.complete(StopReason::EndTurn).await;
        assert!(matches!(harness.event().await, Event::Completed(_)));

        // Run 2 must not reuse tc-cross recorded in Run 1.
        harness.session.submit(input("run 2")).await.unwrap();
        harness.wait(|state| state.prompt_requests.len() == 2).await;

        harness
            .control
            .send(permission_tool_call(ToolCallUpdate::new(
                "tc-cross",
                ToolCallUpdateFields::new(),
            )))
            .await
            .unwrap();
        let permission = match harness.event().await {
            Event::Permission { id, request } => {
                assert_eq!(request.tool_call.tool_call_id.0.as_ref(), "tc-cross");
                id
            }
            event => panic!("expected Event::Permission across run boundary, got {event:?}"),
        };
        harness
            .session
            .answer_permission(permission, None)
            .await
            .unwrap();
        harness
            .wait(|state| state.permission_results.len() == 2)
            .await;
        assert!(matches!(
            peer_lock(&harness.state).permission_results[1],
            RequestPermissionOutcome::Cancelled
        ));

        harness.complete(StopReason::EndTurn).await;
        assert!(matches!(harness.event().await, Event::Completed(_)));
        harness.finish().await;
    }

    #[tokio::test]
    async fn automatic_permission_passes_tool_call_meta_when_name_is_omitted() {
        let mut harness = Harness::new(
            Open::New,
            permission_filter_scenario(Arc::new(|tool_call| {
                if tool_call.name.is_some() {
                    return false;
                }
                let Some(meta) = tool_call.meta else {
                    return false;
                };
                meta.get("is_mcp_tool_call").and_then(|v| v.as_bool()) == Some(true)
                    && meta
                        .get("mcp")
                        .and_then(|v| v.as_object())
                        .is_some_and(|mcp| {
                            mcp.get("server").and_then(|v| v.as_str()) == Some("anywork")
                                && mcp.get("tool").and_then(|v| v.as_str())
                                    == Some("anywork_exec_command")
                        })
            })),
        );
        harness.ready().await;

        harness.session.submit(input("meta call")).await.unwrap();
        harness.wait(|state| state.prompt_requests.len() == 1).await;

        let mut mcp = Meta::new();
        mcp.insert("server".into(), "anywork".into());
        mcp.insert("tool".into(), "anywork_exec_command".into());
        let mut meta = Meta::new();
        meta.insert("mcp".into(), mcp.into());
        meta.insert("is_mcp_tool_call".into(), true.into());

        harness
            .control
            .send(permission_tool_call(
                ToolCallUpdate::new("tc-meta", ToolCallUpdateFields::new()).meta(meta),
            ))
            .await
            .unwrap();
        harness
            .wait(|state| state.permission_results.len() == 1)
            .await;
        assert!(matches!(
            &peer_lock(&harness.state).permission_results[0],
            RequestPermissionOutcome::Selected(selected) if selected.option_id.0.as_ref() == "allow"
        ));

        harness.complete(StopReason::EndTurn).await;
        assert!(matches!(harness.event().await, Event::Completed(_)));
        harness.finish().await;
    }

    #[tokio::test]
    async fn automatic_permission_requires_one_unambiguous_allow_once() {
        let mut harness = Harness::new(
            Open::New,
            permission_filter_scenario(Arc::new(|tool_call| tool_call.name == Some("host-tool"))),
        );
        harness.ready().await;
        harness.session.submit(input("options")).await.unwrap();
        harness.wait(|state| state.prompt_requests.len() == 1).await;

        let cases = [
            (
                "durable",
                vec![PermissionOption::new(
                    "remember",
                    "Remember",
                    PermissionOptionKind::AllowAlways,
                )],
            ),
            (
                "duplicate",
                vec![
                    PermissionOption::new("allow", "Allow", PermissionOptionKind::AllowOnce),
                    PermissionOption::new("allow", "Deny", PermissionOptionKind::RejectOnce),
                ],
            ),
            (
                "multiple",
                vec![
                    PermissionOption::new("allow", "Allow", PermissionOptionKind::AllowOnce),
                    PermissionOption::new("other", "Other", PermissionOptionKind::AllowOnce),
                ],
            ),
        ];
        for (index, (id, options)) in cases.into_iter().enumerate() {
            harness
                .control
                .send(PeerCommand::PermissionToolCall(
                    Box::new(ToolCallUpdate::new(
                        id,
                        ToolCallUpdateFields::new().name("host-tool"),
                    )),
                    options,
                ))
                .await
                .unwrap();
            let permission = match harness.event().await {
                Event::Permission {
                    id: permission_id,
                    request,
                } => {
                    assert_eq!(request.tool_call.tool_call_id.0.as_ref(), id);
                    permission_id
                }
                event => panic!("{id} was selected automatically: {event:?}"),
            };
            harness
                .session
                .answer_permission(permission, None)
                .await
                .unwrap();
            harness
                .wait(|state| state.permission_results.len() == index + 1)
                .await;
            assert!(matches!(
                peer_lock(&harness.state).permission_results[index],
                RequestPermissionOutcome::Cancelled
            ));
        }

        harness.complete(StopReason::EndTurn).await;
        assert!(matches!(harness.event().await, Event::Completed(_)));
        harness.finish().await;
    }

    #[test]
    fn active_tool_name_cache_bounds_entries_and_bytes() {
        let mut active = Active {
            host_prompt: false,
            id: RunId {
                instance: 1,
                sequence: 1,
            },
            input_lifetime: CancellationToken::new(),
            waiting_for_host_input: false,
            summary: String::new(),
            truncated: false,
            local_stop: None,
            started: tokio::time::Instant::now(),
            started_at: SystemTime::now(),
            prompt_text: None,
            text_characters: None,
            model: None,
            effort: None,
            tool_names: HashMap::new(),
            tool_name_order: VecDeque::new(),
            tool_name_bytes: 0,
        };

        // Count limit evicts oldest entry.
        for i in 0..=MAX_TRACKED_TOOL_NAMES {
            let id = ToolCallId::new(format!("tc-{i}"));
            active.track_tool_call(&id, None, Some("mcp_anywork_stat"));
        }
        assert_eq!(active.tool_names.len(), MAX_TRACKED_TOOL_NAMES);
        assert_eq!(active.tool_name_order.len(), MAX_TRACKED_TOOL_NAMES);
        assert_eq!(active.tool_name(&ToolCallId::new("tc-0")), None);
        assert_eq!(
            active.tool_name(&ToolCallId::new(format!("tc-{MAX_TRACKED_TOOL_NAMES}"))),
            Some("mcp_anywork_stat")
        );

        // Oversized update on an existing id must drop stale prior name instead of keeping it.
        let replaced_id = ToolCallId::new(format!("tc-{MAX_TRACKED_TOOL_NAMES}"));
        let oversized = "x".repeat(MAX_TRACKED_TOOL_NAME_BYTES);
        active.track_tool_call(&replaced_id, None, Some(&oversized));
        assert_eq!(active.tool_name(&replaced_id), None);

        // Byte limit keeps total tracked bytes <= MAX_TRACKED_TOOL_NAME_BYTES.
        let chunk = "n".repeat(20 * 1024);
        for i in 0..5 {
            let id = ToolCallId::new(format!("big-{i}"));
            active.track_tool_call(&id, None, Some(&chunk));
            assert!(active.tool_name_bytes <= MAX_TRACKED_TOOL_NAME_BYTES);
            assert_eq!(active.tool_names.len(), active.tool_name_order.len());
        }
        assert_eq!(active.tool_name(&ToolCallId::new("big-0")), None);
        assert_eq!(
            active.tool_name(&ToolCallId::new("big-4")),
            Some(chunk.as_str())
        );
    }
}
