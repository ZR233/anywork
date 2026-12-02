//! Owner 确认的临时 Turn 准入原因。
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Notify;

use super::*;

#[derive(Debug, Default)]
pub(super) struct TurnAdmission {
    // 只有 owner 增加计数。每个 guard 在任意线程上释放自己的原因。
    holds: AtomicUsize,
    pub(super) released: Notify,
}

/// 当前 owner 持有的一项 Turn 准入原因。
///
/// 丢弃即释放这一项原因，并唤醒 owner。其他原因仍然有效。
#[must_use = "dropping the guard releases this Turn admission hold"]
#[derive(Debug)]
pub struct TurnAdmissionHold {
    admission: Arc<TurnAdmission>,
}

impl Drop for TurnAdmissionHold {
    fn drop(&mut self) {
        if self.admission.holds.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.admission.released.notify_one();
        }
    }
}

impl AgentHost {
    /// 等待 owner 确认一项独立的 Turn 准入原因。
    ///
    /// 持有期间，输入仍按原有规则接收和排队。owner 延后新轮及普通输入搭载到旧执行，
    /// 持有期间收到的 inbox 消息也继续排队。显式启动 Turn 或 Resume 会返回
    /// [`ThreadError::TurnAdmissionHeld`]。最后一项原因释放后，owner 继续按当前驱动条件调度。
    ///
    /// # Errors
    /// owner 已开始关闭或不可达时返回 [`ThreadError::Closed`]。
    pub async fn hold_turn_admission(&self) -> Result<TurnAdmissionHold, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.user_commands
            .send(UserCommand::HoldTurnAdmission(reply))
            .await
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }
}

impl Owner {
    pub(super) fn hold_turn_admission(&mut self) -> Result<TurnAdmissionHold, ThreadError> {
        if self.state.lifecycle != ThreadLifecycle::Open || self.interrupt.is_closing() {
            return Err(ThreadError::Closed);
        }
        if self.turn_admission.holds.fetch_add(1, Ordering::AcqRel) == 0 {
            self.turn_admission_inbox_through = self
                .state
                .inbox
                .last()
                .map_or(self.state.consumed_messages, |record| record.sequence);
        }
        Ok(TurnAdmissionHold {
            admission: Arc::clone(&self.turn_admission),
        })
    }

    pub(super) fn turn_admission_held(&self) -> bool {
        self.turn_admission.holds.load(Ordering::Acquire) != 0
    }
}
