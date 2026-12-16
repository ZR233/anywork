//! Owner-side arbitration of Process terminal delivery and Lua observations.
use super::*;
use crate::tool::opaque::{ExecutionAuthority, ToolAuthorization};
use futures::stream::FuturesUnordered;
use std::collections::BTreeMap;
use std::sync::Mutex;
/// Identifies the particular installed return. Its enclosing notice holds the original
/// Process Task (including the reliable result's call ID).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::thread) struct ProcessReceiver {
    pub(in crate::thread) program: String,
    pub(in crate::thread) wait: u64,
}

pub(super) type ObservationReply = oneshot::Sender<Result<ObservationReceipt, ThreadError>>;

#[derive(Debug)]
pub(super) struct ObservationReceipt {
    disposition: Option<Arc<Mutex<NoticeDisposition>>>,
    authorization: Option<ToolAuthorization>,
}

impl ObservationReceipt {
    pub(super) fn receive(self, observation: &ProcessObservation) -> Result<(), ThreadError> {
        let disposition = self.disposition.as_ref().map(|notice| {
            notice
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        observation.validate_receiver()?;
        if self
            .authorization
            .as_ref()
            .is_some_and(|grant| !grant.is_active())
        {
            return Err(ThreadError::ToolPermissionRevoked);
        }
        if let Some(mut disposition) = disposition {
            if matches!(*disposition, NoticeDisposition::Enqueued) {
                return Err(ThreadError::TaskAccessExpired);
            }
            *disposition = NoticeDisposition::Received;
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct ProcessDelivery {
    sequence: u64,
    waits: BTreeMap<u64, ProcessWaiter>,

    pending: BTreeMap<String, PendingProcessNotice>,

    pub(super) dropped: FuturesUnordered<futures::future::BoxFuture<'static, u64>>,
}

impl ProcessDelivery {
    /// Snapshot only the reporting Program's own live wait, never another observer's.
    pub(super) fn is_waiting(&self, program: &str, pid: &str) -> bool {
        self.waits.values().any(|wait| {
            wait.caller == program && wait.target == pid && !wait.dropped.is_cancelled()
        })
    }

    // The frame already has its own deadline. Hand just this idle reminder to the
    // live registration. Never hide another tool's progress or a different observer.
    pub(super) fn defer_idle(&mut self, state: &ThreadSnapshot, program: &str) -> bool {
        let mut waits = self
            .waits
            .values_mut()
            .filter(|wait| wait.caller == program && !wait.dropped.is_cancelled());
        let Some(wait) = waits.next() else {
            return false;
        };
        // A process may have been launched by a previous program. Only the current
        // caller's own live, bounded wait can postpone its reminder.
        if !matches!(wait.idle, WaitIdle::Bounded)
            || waits.next().is_some()
            || state
                .tasks
                .get(&wait.target)
                .is_none_or(|task| task.status.is_terminal())
            || state.tasks.values().any(|task| {
                task.origin_program_id.as_deref() == Some(program)
                    && task.id != wait.target
                    && !task.status.is_terminal()
            })
        {
            return false;
        }
        wait.idle = WaitIdle::Deferred;
        true
    }

    pub(super) fn pending_notices(&self) -> Vec<ProcessNotice> {
        self.pending
            .values()
            .map(|pending| pending.notice.clone())
            .collect()
    }
}

enum WaitIdle {
    Unbounded,
    Bounded,
    Deferred,
}

struct ProcessWaiter {
    idle: WaitIdle,
    caller: String,
    target: String,
    tool_id: String,
    dropped: CancellationToken,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ProcessNotice {
    pub(super) task: task::TaskRecord,
    pub(super) context: Vec<ContextContent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) received_by: Option<ProcessReceiver>,
}

struct PendingProcessNotice {
    notice: ProcessNotice,

    disposition: Arc<Mutex<NoticeDisposition>>,
}

#[derive(Debug, Default)]
enum NoticeDisposition {
    #[default]
    Pending,

    Received,
    Enqueued,
}

pub(super) fn validate_target(
    record: &task::TaskRecord,
    domain: Option<&str>,
) -> Result<(), ThreadError> {
    if record.kind != task::TaskKind::Process {
        return Err(ThreadError::TaskNotFound {
            task_id: record.id.clone(),
        });
    }
    if domain.is_some_and(|domain| record.process_domain.as_deref() != Some(domain)) {
        return Err(ThreadError::ProcessDomainMismatch);
    }
    Ok(())
}

impl Owner {
    pub(super) fn retire_received_process_notices(&mut self) {
        let previous = self.process_delivery.pending.len();
        self.process_delivery.pending.retain(|_, pending| {
            if let Some(receiver) = &pending.notice.received_by {
                return self
                    .state
                    .tasks
                    .get(&receiver.program)
                    .is_some_and(|task| !task.status.is_terminal());
            }
            !matches!(
                *pending
                    .disposition
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                NoticeDisposition::Received
            )
        });
        if self.process_delivery.pending.len() != previous {
            self.mark_current_dirty();

            self.publish_current();
        }
    }

    fn process_receipt(&self, token: u64) -> Result<ObservationReceipt, ThreadError> {
        let waiter = self
            .process_delivery
            .waits
            .get(&token)
            .ok_or(ThreadError::Cancelled)?;
        let binding = self
            .nested_plans
            .get(&waiter.caller)
            .and_then(|scope| scope.plan.nested_get(&waiter.tool_id))
            .ok_or(ThreadError::ToolPermissionRevoked)?;
        let pending = self.process_delivery.pending.get(&waiter.target);
        Ok(ObservationReceipt {
            authorization: binding.task_permissions().authorization,
            disposition: pending.map(|pending| pending.disposition.clone()),
        })
    }

    fn process_target(&self, id: &str) -> Result<&task::TaskRecord, ThreadError> {
        self.state
            .tasks
            .get(id)
            .or_else(|| self.state.terminal_tasks.iter().find(|task| task.id == id))
            .or_else(|| {
                self.process_delivery
                    .pending
                    .get(id)
                    .map(|pending| &pending.notice.task)
            })
            .ok_or_else(|| ThreadError::TaskNotFound {
                task_id: id.to_owned(),
            })
    }

    pub(super) fn register_process_wait(
        &mut self,
        bounded: bool,
        caller: String,
        authority: &ExecutionAuthority,
        target: String,
        domain: Option<&str>,
        dropped: CancellationToken,
    ) -> Result<u64, ThreadError> {
        if dropped.is_cancelled() {
            return Err(ThreadError::Cancelled);
        }
        if caller == target {
            return Err(ThreadError::TaskSelfWait);
        }
        let task = self.process_target(&target)?;
        self.authorize_process(&caller, authority, &task.tool_id)?;
        validate_target(task, domain)?;
        let tool_id = task.tool_id.clone();
        let token = self
            .process_delivery
            .sequence
            .checked_add(1)
            .ok_or(ThreadError::RevisionExhausted)?;
        self.process_delivery.sequence = token;
        let cancellation = dropped.clone();
        self.process_delivery.dropped.push(Box::pin(async move {
            cancellation.cancelled().await;
            token
        }));
        self.process_delivery.waits.insert(
            token,
            ProcessWaiter {
                idle: if bounded {
                    WaitIdle::Bounded
                } else {
                    WaitIdle::Unbounded
                },
                caller,
                target,
                tool_id,
                dropped,
            },
        );
        Ok(token)
    }

    pub(super) fn cancel_process(
        &mut self,
        caller: &str,
        authority: &ExecutionAuthority,
        id: &str,
        domain: Option<&str>,
    ) -> Result<task::TaskCancellationReceipt, ThreadError> {
        let task = self.process_target(id)?;
        self.authorize_process(caller, authority, &task.tool_id)?;
        validate_target(task, domain)?;
        if task.status.is_terminal() {
            return Ok(task::TaskCancellationReceipt::AlreadyFinished);
        }
        self.cancel_task(id)
    }

    fn process_observation_target(
        &self,
        caller: &str,
        authority: &ExecutionAuthority,
        token: u64,
    ) -> Result<String, ThreadError> {
        let waiter = self
            .process_delivery
            .waits
            .get(&token)
            .filter(|waiter| waiter.caller == caller && !waiter.dropped.is_cancelled())
            .ok_or(ThreadError::TaskAccessExpired)?;
        // A previously resolved terminal delivery can outlive the bounded task ledger.
        self.authorize_process(caller, authority, &waiter.tool_id)?;
        let target = waiter.target.clone();
        if let Ok(task) = self.process_target(&target) {
            if task.tool_id != waiter.tool_id {
                return Err(ThreadError::InvalidIdentity);
            }
            if !task.status.is_terminal() {
                return Err(ThreadError::TaskNotAvailable);
            }
        }
        Ok(target)
    }

    pub(super) fn observe_process_terminal(
        &mut self,
        caller: &str,
        authority: ExecutionAuthority,
        token: u64,
        reply: ObservationReply,
    ) {
        if reply.is_closed() {
            return;
        }
        let receipt = self
            .process_observation_target(caller, &authority, token)
            .and_then(|_| self.process_receipt(token));
        let _ = reply.send(receipt);
    }

    pub(super) fn drop_process_wait(&mut self, token: u64) -> Result<(), ThreadError> {
        let Some(waiter) = self.process_delivery.waits.remove(&token) else {
            return Ok(());
        };
        // This path also runs on timeout and frame cancellation. A surviving program
        // gets a fresh idle window without extending the process or program deadline.
        if matches!(waiter.idle, WaitIdle::Deferred)
            && let Some(clock) = self.program_clocks.get_mut(&waiter.caller)
        {
            clock.tool_finished();
        }
        if self.stage_process_notices()? {
            self.publish()?;
        }
        Ok(())
    }

    pub(super) fn retain_process_notice(
        &mut self,
        task: task::TaskRecord,
        context: Vec<ContextContent>,
    ) {
        self.process_delivery
            .pending
            .entry(task.id.clone())
            .or_insert_with(|| PendingProcessNotice {
                notice: ProcessNotice {
                    task,
                    context,
                    received_by: None,
                },

                disposition: Arc::default(),
            });
    }

    pub(super) fn stage_process_notices(&mut self) -> Result<bool, ThreadError> {
        self.retire_received_process_notices();
        if self.interrupt.is_closing() {
            return Ok(false);
        }
        let ready = self
            .process_delivery
            .pending
            .iter()
            .filter(|(id, pending)| {
                let notice = &pending.notice;

                let creator_active = notice
                    .task
                    .origin_program_id
                    .as_ref()
                    .is_some_and(|origin| {
                        self.state
                            .tasks
                            .get(origin)
                            .is_some_and(|task| !task.status.is_terminal())
                    });
                let observed = self.process_delivery.waits.values().any(|waiter| {
                    &waiter.target == *id
                        && !waiter.dropped.is_cancelled()
                        && self
                            .state
                            .tasks
                            .get(&waiter.caller)
                            .is_some_and(|task| !task.status.is_terminal())
                });
                !creator_active && !observed
            })
            // The Owner is the only participant that can lock multiple PIDs, in map order.
            // Keep the enqueue decision atomic with a receiver polling an outstanding verdict.
            .filter_map(|(id, pending)| {
                let disposition = pending
                    .disposition
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                matches!(*disposition, NoticeDisposition::Pending)
                    .then(|| (id.clone(), disposition))
            })
            .collect::<Vec<_>>();
        if ready.is_empty() {
            return Ok(false);
        }
        let mut state = self.state.clone();
        for (id, _) in &ready {
            let notice = &self.process_delivery.pending[id].notice;
            super::background::append_result_message(
                &mut state,
                &notice.task,
                notice.context.clone(),
            )?;
        }
        self.state = state;
        // A reliable Inbox fact is published, so the delivery frontier moves.
        self.bump_delivery();
        let enqueued = ready
            .into_iter()
            .map(|(id, mut disposition)| {
                *disposition = NoticeDisposition::Enqueued;
                id
            })
            .collect::<Vec<_>>();
        for id in enqueued {
            self.process_delivery.pending.remove(&id);
        }
        Ok(true)
    }
}
