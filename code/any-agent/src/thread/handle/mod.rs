//! Single-FIFO command submission and independent snapshot/event/interrupt handles.
use super::*;

mod commands;
mod inputs;
mod operations;
pub(super) use commands::{LoopEvent, OwnerCommand, UserCommand};

/// A command handle; mutable Thread state is owned exclusively by its actor.
///
/// The command FIFO is one unbounded shared `Vec`. Hosts limit producer concurrency before
/// spawning work; successful enqueue is not acceptance, model consumption or durable publication.
#[derive(Debug, Clone)]
pub struct AgentHost {
    pub(in crate::thread) runtime_epoch: current::RuntimeEpoch,
    pub(in crate::thread) final_current:
        watch::Receiver<Option<Result<current::ThreadCurrent, Arc<current::CurrentError>>>>,
    pub(in crate::thread) published_current: watch::Receiver<current::CurrentPublication>,
    pub(in crate::thread) current_dirty: watch::Receiver<u64>,
    _lifetime: Arc<HandleLifetime>,
    pub(in crate::thread) commands: command_queue::CommandSender,
    call_events: super::model_calls::CallEvents,
    api_stats: Arc<super::api_stats::ApiTelemetryBus>,
    domain_events: Arc<super::loop_events::LoopEventBus>,
    interrupt: cancellation::InterruptHandle,
    pub(in crate::thread) snapshots: watch::Receiver<super::subscription::OwnerPublication>,
    /// Notification-only frontier of the facts another observer can see.
    pub(in crate::thread) delivery: watch::Receiver<u64>,
    authorization_dirty: Arc<std::sync::atomic::AtomicBool>,
    effect_window: Arc<EffectWindow>,
    wake_registry: Arc<super::wake::WakeRegistry>,
}

#[derive(Debug)]
struct HandleLifetime {
    interrupt: cancellation::InterruptHandle,
    handles_gone: CancellationToken,
    owner_exit: watch::Receiver<Option<Result<current::ThreadCurrent, Arc<current::CurrentError>>>>,
    runtime: tokio::runtime::Handle,
}
impl Drop for HandleLifetime {
    fn drop(&mut self) {
        self.interrupt.begin_close();
        self.handles_gone.cancel();
        if self.interrupt.has_owned_resources() {
            let interrupt = self.interrupt.clone();
            let mut owner_exit = self.owner_exit.clone();
            self.runtime.spawn(async move {
                // A final Current may be published just before the actor exits. Wait for the
                // channel to close, including the failed-close path, before releasing captures.
                while owner_exit.changed().await.is_ok() {}
                interrupt.release_owned_resources().await;
            });
        }
    }
}
