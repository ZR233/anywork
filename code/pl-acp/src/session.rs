//! 单个 ACP 业务会话；内容随实例驻留内存，历史由对端 Load 提供。
//!
//! [`channel`] 在发出 open 请求前交付观察入口。宿主必须恰好一次运行 [`Driver::run`]，
//! 自行 spawn/join 该 future，并拥有 OS 进程、stderr 和最终回收。句柄方法只等待该命令的
//! 协议结果；丢弃调用 future 不取消已经受理的命令，丢弃 driver 更不表示进程已回收。
//! [`Session::close`] 只确认开始关闭；完整关闭事实从 driver join 的 [`Exit`] 读取。

use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::SystemTime;

use agent_client_protocol::schema::MaybeUndefined;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::{Agent, JsonRpcMessage, JsonRpcResponse};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

use crate::connection::{Connection, OpenRejection, Registration};
use inbound::{Inbox, PermissionReply};

/// 公开接口直接消费同一版本的官方协议类型。
pub use agent_client_protocol::v1::schema;
use schema::*;

mod entries;
pub(crate) mod inbound;
mod observe;
#[cfg(test)]
mod tests;
mod types;
pub use entries::{
    EntryChange, EntryKind, HistoryCut, HistoryEntry, HistoryHead, HistoryKind, HistoryPage,
    HistoryText,
};
pub use observe::{Event, Gap, Observer};
pub use types::Error;
pub use types::*;

static NEXT_INSTANCE: AtomicU64 = AtomicU64::new(1);
const SUMMARY_LIMIT: usize = 16 * 1024;
const PERMISSIONS: usize = 64;
const PERMISSION_BYTES: usize = 8 * 1024 * 1024;
const MAX_TRACKED_TOOL_NAMES: usize = 256;
const MAX_TRACKED_TOOL_NAME_BYTES: usize = 64 * 1024;
const MAX_SESSION_ALLOW_ONCE: usize = 128;
const MAX_SESSION_ALLOW_KEY_BYTES: usize = 512;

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
        owner: &mut State,
        origin: PromptOrigin,
        pending_statistics: &mut Vec<PendingStatistics>,
    ) {
        let result = start_prompt(connection, owner, self.content, origin, pending_statistics);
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
        bool,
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
        self.submit_host_prompt_with_admission(content, admission, |_| {})
            .await
    }

    /// Receives the exact run at the same cut as SDK Host prompt admission.
    /// The callback must be short and must not reenter this Session.
    pub async fn submit_host_prompt_with_admission(
        &self,
        content: Vec<ContentBlock>,
        admission: &CancellationToken,
        admitted: impl FnOnce(RunId) + Send + 'static,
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
                admitted: Box::new(admitted),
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
    /// `remember_for_session` 为 true 时仅允许搭配唯一的 `allow_once` 选项，并在当前会话内存中记忆该精确工具身份。
    pub async fn answer_permission(
        &self,
        permission: PermissionId,
        option: Option<PermissionOptionId>,
        remember_for_session: bool,
    ) -> Result<(), Error> {
        self.call(|reply| {
            Command::Permission(permission, option, remember_for_session, None, reply)
        })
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
        remember_for_session: bool,
        on_answered: impl FnOnce(AcceptedPermission) + Send + 'static,
    ) -> Result<(), Error> {
        self.call(|reply| {
            Command::Permission(
                permission,
                option,
                remember_for_session,
                Some(Box::new(on_answered)),
                reply,
            )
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
    inbound: mpsc::Receiver<inbound::Work>,
    state: Shared,
    lifetime: Option<Arc<DriverLifetime>>,
    connection: Option<crate::connection::Connection>,
}

// Transferred from the unrun driver into run's outer future, so normal exit,
// cancellation and dropping an unrun driver all close the original state's signals.
struct DriverLifetime {
    state: Shared,
    lease: OnceLock<(Registration, OwnedSemaphorePermit)>,
}

impl Drop for DriverLifetime {
    fn drop(&mut self) {
        // Binding first releases the guard before the hook runs; an `if let`
        // temporary would keep it locked in the body.
        let pending = lock(&self.state).finish_driver();
        if let Some(pending) = pending {
            let _ = catch_unwind(AssertUnwindSafe(|| pending.deliver()));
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
    let (inbox, inbound) = Inbox::channel();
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
        open_sent: false,
        open_request: None,
        open_rejection: OpenRejection::default(),
        inbox,
        dispatch_error: None,
        connection_lifetime: CancellationToken::new(),
        initialized: None,
        capabilities: AgentCapabilities::default(),
        config_options: None,
        legacy_available_models: Vec::new(),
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
        statistics_port: request.statistics.clone(),
        statistics,
        next_run: 0,
        permission_policy: AutomaticPermissionPolicy::Manual,
        session_allow_once: HashSet::new(),
        session_allow_once_order: VecDeque::new(),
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
        close_reply: None,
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
            inbound,
            lifetime: Some(Arc::new(DriverLifetime {
                state: state.clone(),
                lease: OnceLock::new(),
            })),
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

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum SessionAllowKey {
    NamedTool(String),
    McpTool {
        name: String,
        server: String,
        tool: String,
    },
}

fn unique_allow_once_option_id(options: &[PermissionOption]) -> Option<&PermissionOptionId> {
    let mut allow_once = options
        .iter()
        .filter(|option| option.kind == PermissionOptionKind::AllowOnce);
    let selected = allow_once.next()?;
    if allow_once.next().is_some() {
        return None;
    }
    let ambiguous_id = options
        .iter()
        .filter(|option| option.option_id == selected.option_id)
        .nth(1)
        .is_some();
    (!ambiguous_id).then_some(&selected.option_id)
}

/// Selects the preferred unambiguous allow option for [`AutomaticPermissionPolicy::AllowAll`].
///
/// Any `option_id` duplicated across conflicting `PermissionOptionKind`s is treated as ambiguous
/// and excluded. Prefers the first unambiguous `AllowOnce` option (avoiding silent mutation of
/// external CLI persistent allowlists) and falls back to the first unambiguous `AllowAlways`.
fn preferred_allow_option_id(options: &[PermissionOption]) -> Option<&PermissionOptionId> {
    let is_unambiguous = |candidate: &PermissionOption| {
        !options
            .iter()
            .any(|other| other.option_id == candidate.option_id && other.kind != candidate.kind)
    };
    options
        .iter()
        .find(|option| option.kind == PermissionOptionKind::AllowOnce && is_unambiguous(option))
        .or_else(|| {
            options.iter().find(|option| {
                option.kind == PermissionOptionKind::AllowAlways && is_unambiguous(option)
            })
        })
        .map(|option| &option.option_id)
}

fn meta_mcp_identity(meta: &Meta) -> Option<(&str, &str)> {
    let mcp = meta.get("mcp")?.as_object()?;
    let server = mcp
        .get("server")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())?;
    let tool = mcp
        .get("tool")
        .and_then(serde_json::Value::as_str)
        .filter(|value| !value.trim().is_empty())?;
    Some((server, tool))
}

struct Permission {
    pending: PendingPermission,
    run: RunId,
    responder: PermissionReply,
    position: usize,
    session_allow_key: Option<SessionAllowKey>,
    can_remember_for_session: bool,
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
    open_sent: bool,
    open_request: Option<agent_client_protocol::RawJsonRpcId>,
    open_rejection: OpenRejection,
    inbox: Inbox,
    dispatch_error: Option<Error>,
    connection_lifetime: CancellationToken,
    initialized: Option<InitializeResponse>,
    capabilities: AgentCapabilities,
    config_options: Option<Vec<SessionConfigOption>>,
    legacy_available_models: Vec<String>,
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
    statistics_port: Option<Arc<dyn AcpStatisticsPort>>,
    /// Statistics hook settlement: claims are counted under this lock and
    /// completions are published by the delivering task; see [`PendingStatistics`].
    statistics: watch::Sender<StatisticsSettlement>,
    next_run: u64,
    permission_policy: AutomaticPermissionPolicy,
    session_allow_once: HashSet<SessionAllowKey>,
    session_allow_once_order: VecDeque<SessionAllowKey>,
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
    close_reply: Option<oneshot::Receiver<Result<(), Error>>>,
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
    fn prompt_activity(&self) -> Option<PromptActivity> {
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
        activity.or_else(|| {
            self.stopping_run
                .filter(|_| !self.closing && !self.finished)
                .map(|_| PromptActivity::Cancelling)
        })
    }

    fn publish_activity(&self) {
        let activity = self.prompt_activity();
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

    fn fail_dispatch(&mut self, error: Error) {
        if self.finished || self.dispatch_error.is_some() {
            return;
        }
        self.closing = true;
        self.reason.get_or_insert(ExitReason::Closed);
        self.accepting_updates = false;
        self.cancel_prompt_input();
        self.settle_open(Err(error.clone()));
        self.dispatch_error = Some(error);
    }

    /// Settles the driver once. Returns the [`SessionClosed`] observation to
    /// deliver after the lock is released when a prompt never got a result.
    fn finish_driver(&mut self) -> Option<PendingStatistics> {
        if self.finished {
            return None;
        }
        self.settle_open(Err(Error::Closed));
        self.closing = true;
        self.ready = false;
        self.cancel_prompt_input();
        self.cancel_permissions();
        let failure = self
            .opened
            .borrow()
            .as_ref()
            .and_then(OpenOutcome::error)
            .cloned();
        if let Some(error) = self.dispatch_error.clone().or(failure) {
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
                    text: run.prompt_text,
                    model: run.model.clone(),
                    effort: run.effort.clone(),
                    reason,
                    cancel_requested: run.local_stop.is_some(),
                    closed_at: SystemTime::now(),
                })
            })
        });
        self.finished = true;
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
        let rejection = self
            .open_rejection
            .lock()
            .expect("ACP open rejection poisoned");
        let result = match (result, rejection.as_ref()) {
            (Ok(response), _) => OpenOutcome::Opened(response),
            (Err(_), Some(error)) => OpenOutcome::ExplicitlyRejected(error.clone().into()),
            (Err(error), None) if self.open_request.is_some() => OpenOutcome::Unknown(error),
            (Err(error), None) => OpenOutcome::NotDispatched(error),
        };
        drop(rejection);
        publish_open(&self.opened, result);
    }

    /// Builds the hook invocation for a fact observed under the lock and
    /// counts it in flight until delivered or dropped. The observation is only
    /// constructed when a hook is installed.
    fn pending(
        &self,
        observation: impl FnOnce() -> StatisticsObservation,
    ) -> Option<PendingStatistics> {
        let observer = self.statistics_port.clone()?;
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
            legacy_available_models: self.legacy_available_models.clone(),
            modes: self.modes.clone(),
            active_run: self.active.as_ref().map(|run| run.id),
            stopping_run: self.stopping_run,
            prompt_activity: self.prompt_activity(),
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
        if let Some(error) = &self.dispatch_error {
            return Err(error.clone());
        }
        if self.inbox.is_overloaded() {
            return Err(inbound::overload_error());
        }
        if self.closing || self.connection_lifetime.is_cancelled() {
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
        let mut callback_panicked = false;
        for permission in self.permissions.drain(..) {
            self.events.retire_permission(permission.position);
            if let Err(error) = permission.responder.respond(RequestPermissionResponse::new(
                RequestPermissionOutcome::Cancelled,
            )) {
                self.close_error.get_or_insert(error.into());
            }
            if let Some(on_cancelled) = &self.on_permission_cancelled
                && catch_unwind(AssertUnwindSafe(|| on_cancelled(permission.pending.id))).is_err()
            {
                self.on_permission_cancelled = None;
                // Send every pending responder before recording the failed hook.
                callback_panicked = true;
            }
        }
        if callback_panicked {
            self.fail_dispatch(inbound::callback_error());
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
            active.input_lifetime = self.connection_lifetime.child_token();
        }
    }

    fn emit(&mut self, event: Event) {
        if self.events.send(event, None).is_none() {
            self.lose_observation();
        }
    }

    fn reply_permission(&mut self, responder: PermissionReply, outcome: RequestPermissionOutcome) {
        if let Err(error) = responder.respond(RequestPermissionResponse::new(outcome)) {
            self.close_error.get_or_insert(error.into());
        }
    }

    fn cancel_manual_permission(&mut self, id: PermissionId, responder: PermissionReply) {
        if let Some(on_cancelled) = &self.on_permission_cancelled {
            on_cancelled(id);
        }
        self.reply_permission(responder, RequestPermissionOutcome::Cancelled);
    }

    fn resolved_permission_tool_name<'a>(
        &'a self,
        request: &'a RequestPermissionRequest,
    ) -> Option<&'a str> {
        request.tool_call.fields.name.as_deref().or_else(|| {
            self.active
                .as_ref()
                .and_then(|run| run.tool_name(&request.tool_call.tool_call_id))
        })
    }

    fn session_allow_key_for_request(
        &self,
        request: &RequestPermissionRequest,
    ) -> Option<SessionAllowKey> {
        let name = self.resolved_permission_tool_name(request);
        if name == Some("call_mcp_tool") {
            let (server, tool) = wrapped_mcp_tool_identity(request)?;
            let bytes = "call_mcp_tool"
                .len()
                .saturating_add(server.len())
                .saturating_add(tool.len());
            if bytes > MAX_SESSION_ALLOW_KEY_BYTES {
                return None;
            }
            return Some(SessionAllowKey::McpTool {
                name: "call_mcp_tool".to_owned(),
                server: server.to_owned(),
                tool: tool.to_owned(),
            });
        }
        if let Some(name) = name.filter(|name| !name.trim().is_empty()) {
            if name.len() > MAX_SESSION_ALLOW_KEY_BYTES {
                return None;
            }
            return Some(SessionAllowKey::NamedTool(name.to_owned()));
        }
        let tool_meta_id = request.tool_call.meta.as_ref().and_then(meta_mcp_identity);
        let req_meta_id = request.meta.as_ref().and_then(meta_mcp_identity);
        let (server, tool) = match (tool_meta_id, req_meta_id) {
            (Some(a), Some(b)) if a != b => return None,
            (Some(a), _) => a,
            (None, Some(b)) => b,
            (None, None) => return None,
        };
        if server.len().saturating_add(tool.len()) > MAX_SESSION_ALLOW_KEY_BYTES {
            return None;
        }
        Some(SessionAllowKey::McpTool {
            name: String::new(),
            server: server.to_owned(),
            tool: tool.to_owned(),
        })
    }

    fn remember_session_allow_once(&mut self, key: SessionAllowKey) {
        if self.session_allow_once.contains(&key) {
            return;
        }
        while self.session_allow_once.len() >= MAX_SESSION_ALLOW_ONCE {
            let Some(oldest) = self.session_allow_once_order.pop_front() else {
                break;
            };
            self.session_allow_once.remove(&oldest);
        }
        self.session_allow_once_order.push_back(key.clone());
        self.session_allow_once.insert(key);
    }

    fn automatic_permission_option(
        &self,
        request: &RequestPermissionRequest,
        session_allow_key: Option<&SessionAllowKey>,
    ) -> Option<PermissionOptionId> {
        if matches!(self.permission_policy, AutomaticPermissionPolicy::AllowAll) {
            return preferred_allow_option_id(&request.options).cloned();
        }
        let name = self.resolved_permission_tool_name(request);
        let wrapped = wrapped_mcp_server(request);
        let host_matched = match &self.permission_policy {
            AutomaticPermissionPolicy::AllowOnceMatching(matches_tool) => {
                matches_tool(PermissionToolCall {
                    name,
                    wrapped_mcp_server: wrapped,
                    meta: request.tool_call.meta.as_ref(),
                    request_meta: request.meta.as_ref(),
                })
            }
            AutomaticPermissionPolicy::Manual | AutomaticPermissionPolicy::AllowAll => false,
        };
        let session_matched = !host_matched
            && session_allow_key.is_some_and(|key| self.session_allow_once.contains(key));
        if !host_matched && !session_matched {
            if matches!(
                self.permission_policy,
                AutomaticPermissionPolicy::AllowOnceMatching(_)
            ) {
                tracing::debug!(
                    tool_call_id = %request.tool_call.tool_call_id.0,
                    tool_name = ?name,
                    has_wrapped_server = wrapped.is_some(),
                    has_tool_meta = request.tool_call.meta.is_some(),
                    has_request_meta = request.meta.as_ref().is_some(),
                    option_count = request.options.len(),
                    "ACP permission request did not match automatic allow-once policy"
                );
            }
            return None;
        }
        unique_allow_once_option_id(&request.options).cloned()
    }

    pub(crate) fn permission(
        &mut self,
        mut request: RequestPermissionRequest,
        responder: PermissionReply,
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
                && !self.connection_lifetime.is_cancelled()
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
        let session_allow_key = self.session_allow_key_for_request(&request);
        let automatic_option =
            self.automatic_permission_option(&request, session_allow_key.as_ref());
        let can_remember_for_session =
            session_allow_key.is_some() && unique_allow_once_option_id(&request.options).is_some();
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
        let identity_bytes = match responder.responder().raw_id() {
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
                    .saturating_add(responder.responder().method().len())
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
        if let Some(position) = self.events.send(
            Event::Permission {
                id,
                request,
                can_remember_for_session,
            },
            Some(delivery),
        ) {
            self.permissions.push(Permission {
                pending: PendingPermission {
                    id,
                    request: Arc::new(pending_request),
                },
                run,
                responder,
                position,
                session_allow_key,
                can_remember_for_session,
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

fn publish_open(opened: &watch::Sender<Option<OpenOutcome>>, result: OpenOutcome) {
    opened.send_if_modified(|current| {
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

fn decode_new_session(
    value: serde_json::Value,
) -> Result<(NewSessionResponse, Vec<String>), agent_client_protocol::Error> {
    let legacy_available_models = value
        .pointer("/models/availableModels")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|model| model.get("modelId")?.as_str())
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .collect();
    let response = NewSessionResponse::from_json("session/new", value)?;
    Ok((response, legacy_available_models))
}

/// New is the only open whose remote identity is assigned by the response.
/// If local shutdown beats delivery, retain the confirmed side effect and
/// close that exact remote session, without entering the retired State.
struct NewResult {
    result: Option<NewSessionResponse>,
    account: Connection,
    instance: u64,
    opened: watch::Sender<Option<OpenOutcome>>,
}

impl NewResult {
    fn take(&mut self) -> NewSessionResponse {
        self.result.take().expect("unapplied new result")
    }
}

impl Drop for NewResult {
    fn drop(&mut self) {
        if let Some(response) = self.result.take() {
            self.opened.send_if_modified(|outcome| {
                if !matches!(outcome, Some(OpenOutcome::Unknown(Error::Closed))) {
                    return false;
                }
                *outcome = Some(OpenOutcome::Opened(Arc::new(response.clone())));
                true
            });
            self.account
                .close_late_new(self.instance, response.session_id);
        }
    }
}

impl Driver {
    /// 租用已登记的账户连接；只驱动自身 session，不排空共享 SDK。
    pub async fn run(mut self, shared: crate::connection::Connection) -> Exit {
        let lifetime = self.lifetime.take().expect("unrun session driver");
        let state = self.state.clone();
        self.connection = Some(shared.clone());
        let drive = async {
            let ready = loop {
                tokio::select! {
                    result = shared.ready() => break result?,
                    command = self.commands.recv() => {
                        match command {
                            Some(Command::Close(reply)) => { let _ = reply.send(Ok(())); return Ok(false); }
                            None => return Ok(false),
                            Some(command) => reject_unready(command),
                        }
                    }
                }
            };
            let lease = shared.lease()?;
            let (instance, id, inbox) = {
                let mut owner = lock(&state);
                owner.connection_lifetime = shared.member_lifetime();
                owner.initialized = Some(ready.initialize);
                (
                    owner.instance,
                    owner.session_id.clone(),
                    owner.inbox.clone(),
                )
            };
            let registration = shared.register(instance, id, inbox.clone())?;
            // A running callback retains this lease even if the future driving
            // it is dropped. The last owner seals state before releasing it.
            assert!(lifetime.lease.set((registration, lease)).is_ok());
            Ok(self.drive(ready.sdk, &shared, inbox, &lifetime).await)
        };
        let (cleanup_timed_out, failure) = match drive.await {
            Ok(timed_out) => (timed_out, None),
            Err(error) => (false, Some(error)),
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
        // EOF or the cleanup deadline can win before the ordered queue marker
        // applies a receipt already delivered by the SDK.
        Self::collect_close_reply(&mut state);
        let pending = state.finish_driver();
        let sdk_error = sdk_error.or_else(|| match &state.dispatch_error {
            Some(Error::Rpc(error)) => Some(error.clone()),
            _ => None,
        });
        let mut exit = Exit {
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
        self.inbound.close();
        while let Ok(work) = self.inbound.try_recv() {
            drop(work);
        }
        if let Some(pending) = pending
            && catch_unwind(AssertUnwindSafe(|| pending.deliver())).is_err()
        {
            exit.close_error.get_or_insert_with(inbound::callback_error);
        }
        exit
    }

    async fn drive(
        &mut self,
        connection: ConnectionTo<Agent>,
        shared: &Connection,
        inbox: Inbox,
        lifetime: &Arc<DriverLifetime>,
    ) -> bool {
        let state = self.state.clone();
        let wake = lock(&state).wake.clone();
        let mut preparing: Option<OpenSetupFuture> = None;
        let mut cleaning_run: Option<RunCleanup> = None;
        let mut stop_deadline = None;
        let mut close_deadline = None;
        loop {
            if inbox.is_overloaded() {
                lock(&state).fail_dispatch(inbound::overload_error());
            }
            if lock(&state).dispatch_error.is_some() {
                // Retire the stream instead of applying an incoherent suffix.
                // Dropping queued permission envelopes answers them Cancelled.
                self.inbound.close();
                while let Ok(work) = self.inbound.try_recv() {
                    drop(work);
                }
                let deadline = self.request.cleanup.deadline();
                let close_reply = {
                    let mut owner = lock(&state);
                    if let Some(run) = owner.active.as_ref().map(|run| run.id) {
                        let _ = cancel_owned_run(&connection, &mut owner, run, LocalStop::Closing);
                    }
                    owner.cancel_permissions();
                    if owner.open_sent && owner.session_id.is_some() && !owner.close_sent {
                        self.close_peer(&connection, &mut owner);
                    }
                    owner.close_reply.take()
                };
                if let Some(close_reply) = close_reply {
                    // The broken queue cannot apply the ordered marker. Wait
                    // on the original receipt without sending another RPC.
                    let Ok(result) = tokio::time::timeout_at(deadline, close_reply).await else {
                        return true;
                    };
                    // A dropped callback without a reply leaves the request unfinished.
                    if let Ok(result) = result {
                        Self::settle_close_reply(&mut lock(&state), result);
                    }
                }
                break;
            }
            let mut prepare_capabilities = None;
            let observation_lost;
            let mut replacement_cancellation = None;
            let mut pending_statistics = Vec::new();
            {
                let mut owner = lock(&state);
                if let Some(initialize) = owner.initialized.take() {
                    // Connection::ready already verified ACP v1. This request can
                    // still impose its own exact server-version requirement.
                    let version = crate::connection::verify_server_version(
                        &initialize,
                        self.request.expected_server_version.as_deref(),
                    );
                    owner.auth_methods = crate::auth::declared_methods(&initialize.auth_methods);
                    owner.server_info = initialize.agent_info;
                    owner.capabilities = initialize.agent_capabilities;
                    owner.updated_at = Some(unix_seconds());
                    if let Err(error) = version {
                        owner.fail_open(error);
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
                    close_deadline = Some(self.request.cleanup.deadline());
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
                () = inbox.overloaded() => {}
                () = async { tokio::time::sleep_until(close_deadline.expect("guarded close deadline")).await },
                    if close_deadline.is_some() => return true,
                Some(work) = self.inbound.recv() => inbound::apply(lifetime.clone(), work).await,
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
                () = shared.cancelled(), if !lock(&state).closing && !connection.is_incoming_closed() => {
                    // Account shutdown is also signalled on EOF. In that case
                    // do not stamp an earlier queued result as locally stopped.
                    if !connection.is_incoming_closed() {
                        begin_close(&connection, &mut lock(&state));
                    }
                }
                () = connection.incoming_closed() => {
                    // SDK has passed all actual wire responses through their
                    // ordering barriers before reporting EOF. Drain that prefix.
                    self.inbound.close();
                    while let Some(work) = self.inbound.recv().await {
                        inbound::apply(lifetime.clone(), work).await;
                    }
                    let mut owner = lock(&state);
                    if owner.dispatch_error.is_none() && inbox.is_overloaded() {
                        owner.fail_dispatch(inbound::overload_error());
                    }
                    if owner.dispatch_error.is_none()
                        && !matches!(owner.reason, Some(ExitReason::OpenFailed(_)))
                    {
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
            match tokio::time::timeout_at(self.request.cleanup.deadline(), cleanup).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    lock(&state).close_error.get_or_insert(error);
                }
                Err(_) => return true,
            }
        }
        false
    }

    fn collect_close_reply(owner: &mut State) {
        if let Some(reply) = &mut owner.close_reply
            && let Ok(result) = reply.try_recv()
        {
            owner.close_reply = None;
            Self::settle_close_reply(owner, result);
        }
    }

    fn settle_close_reply(owner: &mut State, result: Result<(), Error>) {
        if let Err(error) = result {
            owner.close_error = Some(error);
        }
        owner.close_done = true;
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
        owner.permission_policy = setup.permission_policy;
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
        let inbox = owner.inbox.clone();
        let cwd = &self.request.cwd;
        let result = match &self.request.intent {
            Open::New => {
                let account = self.connection.clone().expect("registered connection");
                let instance = owner.instance;
                let opened = owner.opened.clone();
                let request = NewSessionRequest::new(cwd)
                    .mcp_servers(setup.mcp_servers)
                    .system_prompt(system_prompt)
                    .meta(meta);
                // The current SDK schema omits legacy `models`, but its untyped
                // request adapter preserves the same ordered dispatch and wire method.
                let request = match request.to_untyped_message() {
                    Ok(request) => connection.prepare_request(request),
                    Err(error) => {
                        owner.fail_open(error.into());
                        return;
                    }
                };
                owner.open_request = Some(request.raw_id().clone());
                account.register_new(
                    instance,
                    request.raw_id().clone(),
                    owner.open_rejection.clone(),
                );
                let result = request.on_receiving_result(async move |result| {
                    match result.and_then(decode_new_session) {
                        Ok((response, legacy_available_models)) => {
                            match account.bind_new(instance, &response.session_id) {
                                Ok(()) => {
                                    let mut received = NewResult {
                                        result: Some(response),
                                        account,
                                        instance,
                                        opened,
                                    };
                                    inbox.control(move |owner| {
                                        owner.legacy_available_models = legacy_available_models;
                                        owner.setup(Ok(received.take()));
                                    });
                                }
                                Err(error) => inbox.control(move |owner| owner.fail_open(error)),
                            }
                        }
                        Err(error) => inbox.control(move |owner| owner.setup(Err(error))),
                    }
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
                        inbox.control(move |owner| {
                            owner.setup(result.map(|r| {
                                NewSessionResponse::new(id)
                                    .config_options(r.config_options)
                                    .modes(r.modes)
                                    .meta(r.meta)
                            }))
                        });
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
                        inbox.control(move |owner| {
                            owner.setup(result.map(|r| {
                                NewSessionResponse::new(id)
                                    .config_options(r.config_options)
                                    .modes(r.modes)
                                    .meta(r.meta)
                            }))
                        });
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
        match result {
            Ok(()) => owner.open_sent = true,
            Err(error) => owner.fail_open(error.into()),
        }
    }

    fn close_peer(&self, connection: &ConnectionTo<Agent>, owner: &mut State) {
        owner.close_sent = true;
        if owner.capabilities.session_capabilities.close.is_none() {
            owner.close_error.get_or_insert(Error::Unsupported);
            owner.close_done = true;
            return;
        }
        let inbox = owner.inbox.clone();
        let (send, reply) = oneshot::channel();
        let result = connection
            .prepare_request(CloseSessionRequest::new(
                owner.session_id.clone().expect("ready session"),
            ))
            .on_receiving_result(async move |result| {
                // Keep the wire result even if the ordered business queue is
                // full, closed, or will discard its suffix during teardown.
                let _ = send.send(result.map(|_| ()).map_err(Error::from));
                inbox.control(Self::collect_close_reply);
                Ok(())
            });
        match result {
            Ok(()) => owner.close_reply = Some(reply),
            Err(error) => Self::settle_close_reply(owner, Err(error.into())),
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
                    prompt.start(connection, owner, origin, pending_statistics);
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
            Command::Permission(id, option, remember_for_session, on_answered, reply) => {
                let result =
                    answer_permission(owner, id, option, remember_for_session, on_answered);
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
                let inbox = owner.inbox.clone();
                let reply = Arc::new(Mutex::new(Some(reply)));
                owner.list_reply = Some(reply.clone());
                let callback_reply = reply.clone();
                let result =
                    connection
                        .prepare_request(request)
                        .on_receiving_result(async move |result| {
                            inbox.control(move |owner| {
                                owner.list_pending = false;
                                deliver(&callback_reply, result.map_err(Error::from));
                            });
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
        input_lifetime: owner.connection_lifetime.child_token(),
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
    let inbox = owner.inbox.clone();
    let request = connection.prepare_request(PromptRequest::new(session_id, content));
    let send = || {
        request
            .on_receiving_result(async move |result| {
                inbox.push(move |owner| {
                    if owner.active.as_ref().map(|run| run.id) != Some(id) {
                        return None;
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
                    owner.cancel_permissions();
                    if owner.dispatch_error.is_some() {
                        return None;
                    }
                    let active = owner.active.as_ref().expect("matched run");
                    let success = result
                        .as_ref()
                        .ok()
                        .is_some_and(|response| response.stop_reason == StopReason::EndTurn)
                        && active.local_stop.is_none();
                    let text_performance = success.then(|| active.text_performance()).flatten();
                    if let (Some(report), Some(performance)) =
                        (&owner.on_text_performance, text_performance)
                    {
                        report(id, performance, active.model.clone(), active.effort.clone());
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
                            text: active.prompt_text,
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
                    if success {
                        owner.events.finish_text(completed_at);
                    }
                    owner.emit(Event::Completed(completed.clone()));
                    let sequence = completed.completion_sequence;
                    owner.last_completed = Some(completed);
                    owner.publish_activity();
                    if let Some(changes) = &owner.completion_changes {
                        changes.send_replace(sequence);
                    }
                    owner.wake.notify_one();
                    pending
                });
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
                text: active.prompt_text,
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
    remember_for_session: bool,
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
    if remember_for_session {
        let valid_session_allow = permission.can_remember_for_session
            && permission.session_allow_key.is_some()
            && option.as_ref().is_some_and(|selected| {
                unique_allow_once_option_id(&permission.pending.request.options) == Some(selected)
            });
        if !valid_session_allow {
            return Err(Error::InvalidOption);
        }
    }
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
        if remember_for_session && let Some(key) = permission.session_allow_key {
            owner.remember_session_allow_once(key);
        }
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
        let inbox = owner.inbox.clone();
        let reply = Arc::new(Mutex::new(Some(reply)));
        owner.config_reply = Some(reply.clone());
        let callback_reply = reply.clone();
        let result = connection
            .prepare_request(SetSessionConfigOptionRequest::new(session, id, value))
            .on_receiving_result(async move |result| {
                inbox.control(move |owner| {
                    owner.config_pending = false;
                    if let Ok(response) = &result {
                        owner.config_options = Some(response.config_options.clone());
                        owner.updated_at = Some(unix_seconds());
                        owner.emit(Event::Configured(response.clone()));
                    }
                    deliver(&callback_reply, result.map(|_| ()).map_err(Error::from));
                });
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
        let inbox = owner.inbox.clone();
        let reply = Arc::new(Mutex::new(Some(reply)));
        owner.config_reply = Some(reply.clone());
        let callback_reply = reply.clone();
        let result = connection
            .prepare_request(SetSessionModeRequest::new(session, id.clone()))
            .on_receiving_result(async move |result| {
                inbox.control(move |owner| {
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
                });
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
        | Command::Permission(_, _, _, _, reply)
        | Command::Close(reply) => {
            let _ = reply.send(Err(Error::NotReady));
        }
        Command::List(_, reply) => {
            let _ = reply.send(Err(Error::NotReady));
        }
    }
}
