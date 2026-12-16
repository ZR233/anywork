//! Owner-side arbitration of Process terminal delivery and Lua observations.
use super::cold::ColdStoreError;
use super::current::{ProcessObservationPersistence, ProcessObservationSave, ProcessReceiver};
use super::execution::MaintenanceCompletion;
use super::*;
use crate::tool::opaque::{ExecutionAuthority, ToolAuthorization};
use futures::stream::FuturesUnordered;
use std::collections::BTreeMap;
use std::sync::Mutex;
use tokio::sync::{OwnedRwLockReadGuard, RwLock};

pub(super) type CommitResult = Option<Result<CommitOutcome, Arc<ColdStoreError>>>;
#[derive(Debug, Clone, Copy)]
pub(super) enum CommitOutcome {
    Saved,
    Abandoned,
}
pub(super) enum CommitWait {
    Receiver(watch::Receiver<CommitResult>),
    Other(watch::Receiver<CommitResult>, Option<ToolAuthorization>),
}

#[derive(Debug)]
pub(super) struct ProcessCommit {
    pid: String,
    receiver: ProcessReceiver,
    done: watch::Sender<CommitResult>,
    _handoff: Option<OwnedRwLockReadGuard<()>>,
    running: Option<Arc<RwLock<bool>>>,
    sealed_frame: Option<OwnedRwLockReadGuard<bool>>,
}

pub(super) type ObservationReply = oneshot::Sender<Result<ObservationReceipt, ThreadError>>;

#[derive(Debug)]
pub(super) struct ObservationReceipt {
    disposition: Option<Arc<Mutex<NoticeDisposition>>>,
    authorization: Option<ToolAuthorization>,
    pub(super) original_fence: Option<u64>,
}

impl ObservationReceipt {
    pub(super) fn receive(
        self,
        observation: &ProcessObservation,
        receiver: ProcessReceiver,
        permit: mpsc::Permit<'_, LoopEvent>,
        handoffs: Option<&Arc<RwLock<()>>>,
        running: Option<&Arc<RwLock<bool>>>,
    ) -> Result<Option<CommitWait>, ThreadError> {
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
            match &*disposition {
                NoticeDisposition::Enqueued => return Err(ThreadError::TaskAccessExpired),
                NoticeDisposition::Committing(done) => {
                    return Ok(Some(CommitWait::Other(done.clone(), self.authorization)));
                }
                NoticeDisposition::Pending if self.original_fence.is_some() => {
                    let handoff = handoffs
                        .map(|handoffs| handoffs.clone().try_read_owned())
                        .transpose()
                        .map_err(|_| ThreadError::Cancelled)?;
                    let (done, verdict) = watch::channel(None);
                    *disposition = NoticeDisposition::Committing(verdict.clone());
                    permit.send(LoopEvent::CommitProcessObservation(ProcessCommit {
                        pid: observation.task().id.clone(),
                        receiver,
                        done,
                        _handoff: handoff,
                        running: running.cloned(),
                        sealed_frame: None,
                    }));
                    return Ok(Some(CommitWait::Receiver(verdict)));
                }
                _ => {}
            }
            *disposition = NoticeDisposition::Received;
        }
        Ok(None)
    }
}

#[derive(Default)]
pub(super) struct ProcessDelivery {
    sequence: u64,
    waits: BTreeMap<u64, ProcessWaiter>,
    persistence: Option<ProcessObservationPersistence>,
    observations: BTreeMap<String, ActiveObservationSave>,
    pending: BTreeMap<String, PendingProcessNotice>,
    pub(super) last_received_revision: Option<u64>,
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

    pub(super) fn observation_saves(&self) -> BTreeMap<String, ProcessObservationSave> {
        self.observations
            .iter()
            .map(|(pid, active)| (pid.clone(), active.token.clone()))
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

struct ActiveObservationSave {
    token: ProcessObservationSave,
    sealed: bool,
    waiters: BTreeMap<u64, ObservationWaiter>,
    commit: Option<ProcessCommit>,
    _finished: tokio_util::sync::DropGuard,
}

struct ObservationWaiter {
    authority: ExecutionAuthority,
    reply: ObservationReply,
}

enum ObservationVerdict {
    Saved,
    Failed(Arc<ColdStoreError>),
    Abandoned,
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
    prepared: bool,
    disposition: Arc<Mutex<NoticeDisposition>>,
}

#[derive(Debug, Default)]
enum NoticeDisposition {
    #[default]
    Pending,
    Committing(watch::Receiver<CommitResult>),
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
            self.process_delivery.last_received_revision = Some(*self.current_dirty.borrow());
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
            original_fence: self
                .process_delivery
                .persistence
                .as_ref()
                .and(pending)
                .filter(|pending| pending.notice.received_by.is_none())
                .map(|_| self.state.commit_sequence),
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

    pub(super) fn attach_process_observation_persistence(
        &mut self,
        persistence: ProcessObservationPersistence,
    ) -> Result<(), ThreadError> {
        if self.interrupt.is_closing() || self.state.lifecycle != ThreadLifecycle::Open {
            return Err(ThreadError::Closed);
        }
        if self.process_delivery.persistence.is_some() {
            return Err(ThreadError::InvalidIdentity);
        }
        self.process_delivery.persistence = Some(persistence);
        Ok(())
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
        let target = match self.process_observation_target(caller, &authority, token) {
            Ok(target) => target,
            Err(error) => {
                let _ = reply.send(Err(error));
                return;
            }
        };
        let Some(persistence) = self.process_delivery.persistence.clone().filter(|_| {
            self.process_delivery
                .pending
                .get(&target)
                .is_some_and(|pending| !pending.prepared)
        }) else {
            let _ = reply.send(self.process_receipt(token));
            return;
        };
        let observer = ObservationWaiter { authority, reply };
        if let Some(active) = self.process_delivery.observations.get_mut(&target) {
            active.waiters.insert(token, observer);
            return;
        }

        self.start_process_observation_save(
            target,
            token,
            persistence,
            BTreeMap::from([(token, observer)]),
            None,
        );
    }

    pub(super) fn commit_process_observation(&mut self, commit: ProcessCommit) {
        let persistence = self
            .process_delivery
            .persistence
            .clone()
            .expect("receipt from this writer");
        self.start_process_observation_save(
            commit.pid.clone(),
            commit.receiver.wait,
            persistence,
            BTreeMap::new(),
            Some(commit),
        );
    }

    fn start_process_observation_save(
        &mut self,
        target: String,
        token: u64,
        persistence: ProcessObservationPersistence,
        waiters: BTreeMap<u64, ObservationWaiter>,
        commit: Option<ProcessCommit>,
    ) {
        self.mark_current_dirty();
        let save = ProcessObservationSave {
            epoch: self.runtime_epoch,
            revision: *self.current_dirty.borrow(),
            pid: target.clone(),
            nonce: token,
            receiver: commit.as_ref().map(|commit| commit.receiver.clone()),
        };
        let finished = CancellationToken::new();
        self.process_delivery.observations.insert(
            target,
            ActiveObservationSave {
                token: save.clone(),
                sealed: false,
                waiters,
                commit,
                _finished: finished.clone().drop_guard(),
            },
        );
        self.publish_current();
        self.maintenance.push(Box::pin(async move {
            let result = tokio::select! {
                biased;
                () = finished.cancelled() => Ok(()),
                result = crate::error_record::catch_boundary(
                    "persist Process observation",
                    persistence.save(save.clone()),
                ) => result.unwrap_or_else(|source| Err(Arc::new(ColdStoreError {
                    source: Box::new(source),
                }))),
            };
            MaintenanceCompletion::ProcessObservationCallback { save, result }
        }));
    }

    fn authorize_observation_waiter(
        &self,
        id: u64,
        observer: &ObservationWaiter,
    ) -> Result<(), ThreadError> {
        let waiter = self
            .process_delivery
            .waits
            .get(&id)
            .filter(|waiter| !waiter.dropped.is_cancelled() && !observer.reply.is_closed())
            .ok_or(ThreadError::Cancelled)?;
        self.authorize_process(&waiter.caller, &observer.authority, &waiter.tool_id)
    }

    pub(super) fn admit_process_observation_save(
        &mut self,
        save: &ProcessObservationSave,
        reply: oneshot::Sender<Result<bool, ThreadError>>,
    ) {
        let running = self
            .process_delivery
            .observations
            .get(save.pid())
            .filter(|active| active.token == *save && !active.sealed)
            .and_then(|active| active.commit.as_ref()?.running.clone());
        if let Some(running) = running {
            let save = save.clone();
            self.maintenance.push(Box::pin(async move {
                MaintenanceCompletion::ProcessFrameReady {
                    save,
                    guard: running.read_owned().await,
                    reply,
                }
            }));
        } else {
            self.seal_process_observation(save, None, reply);
        }
    }

    pub(super) fn seal_process_observation(
        &mut self,
        save: &ProcessObservationSave,
        frame: Option<OwnedRwLockReadGuard<bool>>,
        reply: oneshot::Sender<Result<bool, ThreadError>>,
    ) {
        let Some(active) = self
            .process_delivery
            .observations
            .get(save.pid())
            .filter(|active| active.token == *save && !active.sealed)
        else {
            let _ = reply.send(Ok(false));
            return;
        };
        let admitted = !reply.is_closed()
            && match &active.commit {
                Some(commit) => {
                    frame.as_ref().is_none_or(|alive| **alive)
                        && self
                            .process_delivery
                            .waits
                            .get(&commit.receiver.wait)
                            .is_some_and(|waiter| !waiter.dropped.is_cancelled())
                }
                None => active
                    .waiters
                    .iter()
                    .any(|(&id, observer)| self.authorize_observation_waiter(id, observer).is_ok()),
            };
        if admitted {
            let active = self
                .process_delivery
                .observations
                .get_mut(save.pid())
                .unwrap();
            active.sealed = true;
            if let Some(commit) = &mut active.commit {
                commit.sealed_frame = frame;
            }
            if reply.send(Ok(true)).is_ok() {
                return;
            }
        } else {
            let _ = reply.send(Ok(false));
        }
        self.settle_process_observation(save.pid(), ObservationVerdict::Abandoned);
    }

    pub(super) fn finish_process_observation_save(
        &mut self,
        save: &ProcessObservationSave,
        result: Result<(), Arc<ColdStoreError>>,
    ) -> Result<(), ThreadError> {
        let Some(active) = self
            .process_delivery
            .observations
            .get(save.pid())
            .filter(|active| active.token == *save)
        else {
            return Ok(());
        };
        let verdict = match result {
            Ok(()) if active.sealed => ObservationVerdict::Saved,
            Ok(()) => return Err(ThreadError::InvalidIdentity),
            Err(error) => ObservationVerdict::Failed(error),
        };
        self.settle_process_observation(save.pid(), verdict);
        Ok(())
    }

    pub(super) fn finish_process_observation_callback(
        &mut self,
        save: &ProcessObservationSave,
        result: Result<(), Arc<ColdStoreError>>,
    ) {
        if self
            .process_delivery
            .observations
            .get(save.pid())
            .is_none_or(|active| active.token != *save)
        {
            return;
        }
        let error = result.err().unwrap_or_else(|| {
            Arc::new(ColdStoreError {
                source: Box::new(std::io::Error::other(
                    "Current writer returned without deciding the Process observation save",
                )),
            })
        });
        self.settle_process_observation(save.pid(), ObservationVerdict::Failed(error));
    }

    pub(super) fn abandon_unsealed_process_observations(&mut self) {
        let unsealed = self
            .process_delivery
            .observations
            .values()
            .filter(|active| !active.sealed)
            .map(|active| active.token.pid.clone())
            .collect::<Vec<_>>();
        for pid in unsealed {
            self.settle_process_observation(&pid, ObservationVerdict::Abandoned);
        }
    }

    fn settle_process_observation(&mut self, pid: &str, verdict: ObservationVerdict) {
        let Some(active) = self.process_delivery.observations.remove(pid) else {
            return;
        };
        if let Some(commit) = active.commit {
            let result = match &verdict {
                ObservationVerdict::Saved => Ok(CommitOutcome::Saved),
                ObservationVerdict::Failed(error) => Err(error.clone()),
                ObservationVerdict::Abandoned => Ok(CommitOutcome::Abandoned),
            };
            if let Some(pending) = self.process_delivery.pending.get_mut(pid) {
                let mut disposition = pending
                    .disposition
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                *disposition = if matches!(verdict, ObservationVerdict::Saved) {
                    pending.notice.received_by = Some(commit.receiver);
                    NoticeDisposition::Received
                } else {
                    NoticeDisposition::Pending
                };
            }
            self.publish_current();
            commit.done.send_replace(Some(result));
        } else {
            self.publish_current();
        }
        if matches!(verdict, ObservationVerdict::Saved)
            && let Some(pending) = self.process_delivery.pending.get_mut(pid)
        {
            pending.prepared = true;
        }
        for (id, observer) in active.waiters {
            let result = self
                .authorize_observation_waiter(id, &observer)
                .and_then(|()| match &verdict {
                    ObservationVerdict::Saved => self.process_receipt(id),
                    ObservationVerdict::Failed(error) => Err(ThreadError::Storage(error.clone())),
                    ObservationVerdict::Abandoned => Err(ThreadError::Cancelled),
                });
            let _ = observer.reply.send(result);
        }
        let reevaluated = self
            .stage_process_notices()
            .and_then(|staged| if staged { self.publish() } else { Ok(()) });
        if let Err(error) = reevaluated {
            self.fail_owner_work(error);
        }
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
        if let Some(active) = self.process_delivery.observations.get_mut(&waiter.target) {
            active.waiters.remove(&token);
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
                prepared: false,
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
                if self.process_delivery.observations.contains_key(*id) {
                    return false;
                }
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
