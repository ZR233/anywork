//! Fixed write targets over the Calls writer's existing admission and commit progress.
use super::*;

#[derive(Default)]
pub(super) struct CallsLosses {
    any: Loss,
    unattributed: Loss,
    by_run: BTreeMap<String, Loss>,
}

#[derive(Default)]
struct Loss {
    rejected: Option<u64>,
    before_admission: bool,
}

impl CallsLosses {
    pub(super) fn record(&mut self, run_id: Option<&str>, rejected: Option<u64>) {
        let scoped = match run_id {
            Some(id)
                if self.by_run.contains_key(id) || (self.by_run.len() < 256 && id.len() <= 128) =>
            {
                self.by_run.entry(id.to_owned()).or_default()
            }
            // Conservative global loss: no later run may claim a complete export when its
            // identity could not be retained inside the process-local budget.
            None => &mut self.unattributed,
            Some(_) => &mut self.unattributed,
        };
        for loss in [&mut self.any, scoped] {
            if let Some(ticket) = rejected {
                loss.rejected = Some(loss.rejected.map_or(ticket, |old| old.min(ticket)));
            } else {
                loss.before_admission = true;
            }
        }
    }

    fn scope(&self, run_id: Option<&str>) -> Option<&Loss> {
        match run_id {
            Some(id) => self.by_run.get(id),
            None => Some(&self.any),
        }
    }
}

#[cfg(test)]
mod loss_tests {
    use super::*;

    #[test]
    fn overflowing_run_identities_become_unattributed_instead_of_falsely_complete() {
        let mut losses = CallsLosses::default();
        for i in 0..257 {
            losses.record(Some(&format!("run-{i}")), Some(i + 1));
        }
        assert_eq!(losses.by_run.len(), 256);
        assert_eq!(losses.unattributed.rejected, Some(257));
        losses.record(Some(&"x".repeat(129)), None);
        assert!(losses.unattributed.before_admission);
    }
}

#[derive(Default)]
pub(super) struct WriterTask {
    running: Option<tokio::task::JoinHandle<()>>,
    joined: Option<std::result::Result<(), Arc<tokio::task::JoinError>>>,
}

#[derive(Debug, Clone)]
pub struct CallsWriteTarget {
    owner: std::sync::Weak<CallsWriter>,
    ticket: u64,
    run_id: Option<String>,
    lost_before_admission: bool,
    unattributed_before_admission: bool,
}

impl CallsWriteTarget {
    pub fn ticket(&self) -> u64 {
        self.ticket
    }
}

/// Settlement through a fixed prefix. For a run target, only facts attributable to
/// that run (and potential unattributed losses) affect the verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallsWriteReceipt {
    pub through_ticket: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum CallsWriteError {
    #[error("calls target belongs to another writer")]
    WrongOwner,
    #[error("calls writer stopped after processing {processed}, before target {target}")]
    Unsettled { target: u64, processed: u64 },
    #[error(
        "calls target {target} has a statistics gap (first rejected ticket: {first_rejected:?}, loss before admission: {lost_before_admission}, unattributed: {unattributed})"
    )]
    Gap {
        target: u64,
        first_rejected: Option<u64>,
        lost_before_admission: bool,
        unattributed: bool,
    },
}

impl CallsWriter {
    #[cfg(any(test, feature = "benchmarks"))]
    pub(super) fn record_admission_loss(&self, run_id: Option<&str>) {
        self.record_admission_loss_detailed(
            None,
            run_id,
            crate::AdmissionGapReason::PostLeaseRejected,
            None,
        );
    }

    /// Synchronously records a bounded process-local loss; no SQL or durable retry ticket.
    pub(super) fn record_admission_loss_detailed(
        &self,
        agent: Option<&CallAgentKey>,
        run_id: Option<&str>,
        reason: crate::AdmissionGapReason,
        _record_id: Option<&str>,
    ) {
        let exhausted = {
            let _queue = self
                .queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut progress = self.progress();
            if let Some(agent) = agent {
                progress.agents.entry(agent.clone()).or_default().gap = true;
            }
            progress.gap_records.record(agent, reason);
            progress.losses.record(run_id, None);
            let error = progress.last_error.clone();
            progress.update_health(true, error)
        };
        publish_status(self);
        self.wake_observation_exhaustion(exhausted);
        self.materials.send_modify(|_| {});
    }
}

impl CallsStore {
    fn write_target(&self, run_id: Option<&str>, seal: bool) -> CallsWriteTarget {
        let mut queue = self
            .writer
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let progress = self.writer.progress();
        if seal {
            self.writer.stopping.store(true, Ordering::Release);
        }
        if progress.admitted > progress.processed {
            queue.cuts.insert(progress.admitted);
        }
        let target = CallsWriteTarget {
            owner: Arc::downgrade(&self.writer),
            ticket: progress.admitted,
            run_id: run_id.map(str::to_owned),
            lost_before_admission: progress
                .losses
                .scope(run_id)
                .is_some_and(|loss| loss.before_admission),
            unattributed_before_admission: progress.losses.unattributed.before_admission,
        };
        drop(progress);
        drop(queue);
        self.writer.work_notify.notify_one();
        if seal {
            self.writer.retry_notify.notify_one();
        }
        target
    }

    /// Freeze the writer's currently admitted prefix without revoking producer access.
    pub fn freeze_write_target(&self) -> CallsWriteTarget {
        self.write_target(None, false)
    }

    /// Freeze the current prefix for one export run. Only call it a final target when
    /// that run's producers (including terminal receipt forwarding) have actually settled.
    pub fn freeze_run_write_target(&self, run_id: &str) -> CallsWriteTarget {
        self.write_target(Some(run_id), false)
    }

    /// Atomically revoke writer admission and capture the final writer-wide prefix.
    /// Call only after all producers have handed off their last write.
    pub fn seal_writer(&self) -> CallsWriteTarget {
        self.write_target(None, true)
    }

    /// Await writer settlement outside the admission lock. A successful per-run
    /// receipt must still be reconciled with expected inference IDs in the ledger.
    pub async fn flush_write_target(
        &self,
        target: &CallsWriteTarget,
    ) -> Result<CallsWriteReceipt, CallsWriteError> {
        if !target.owner.ptr_eq(&Arc::downgrade(&self.writer)) {
            return Err(CallsWriteError::WrongOwner);
        }
        let mut changed = self.writer.processed_ticket.subscribe();
        loop {
            let processed = *changed.borrow_and_update();
            if processed >= target.ticket {
                break;
            }
            tokio::select! {
                biased;
                result = changed.changed() => {
                    if result.is_err() {
                        return Err(CallsWriteError::Unsettled { target: target.ticket, processed });
                    }
                }
                () = self.writer.finished.cancelled() => {
                    let processed = *changed.borrow();
                    if processed < target.ticket {
                        return Err(CallsWriteError::Unsettled { target: target.ticket, processed });
                    }
                }
            }
        }
        let progress = self.writer.progress();
        let within = |ticket: Option<u64>| ticket.filter(|ticket| *ticket <= target.ticket);
        let unknown_rejected = within(progress.losses.unattributed.rejected);
        let first_rejected = within(
            progress
                .losses
                .scope(target.run_id.as_deref())
                .and_then(|loss| loss.rejected),
        )
        .into_iter()
        .chain(unknown_rejected)
        .min();
        let unattributed = target.unattributed_before_admission || unknown_rejected.is_some();
        let lost_before_admission =
            target.lost_before_admission || target.unattributed_before_admission;
        if first_rejected.is_some() || lost_before_admission {
            return Err(CallsWriteError::Gap {
                target: target.ticket,
                first_rejected,
                lost_before_admission,
                unattributed,
            });
        }
        Ok(CallsWriteReceipt {
            through_ticket: target.ticket,
        })
    }

    pub async fn start(&self) {
        let mut task = self.task.lock().await;
        if !self.is_stopping() && task.running.is_none() && task.joined.is_none() {
            task.running = Some(self.spawn_writer());
        }
    }

    fn spawn_writer(&self) -> tokio::task::JoinHandle<()> {
        let finished = self.writer.finished.clone().drop_guard();
        let writer = self.writer.clone();
        tokio::spawn(async move {
            let _finished = finished;
            supervise_writer(writer).await;
        })
    }

    /// Join the sealed writer and diagnostics without closing the ledger's readers.
    /// A cancelled waiter leaves the join handle in this owner.
    pub async fn join_writer(&self) -> Result<()> {
        ensure!(self.is_stopping(), "calls writer has not been sealed");
        let mut task = self.task.lock().await;
        if task.joined.is_none() {
            if task.running.is_none() && self.admitted_ticket() != 0 {
                task.running = Some(self.spawn_writer());
            }
            task.joined = Some(match task.running.as_mut() {
                Some(handle) => handle.await.map_err(Arc::new),
                None => Ok(()),
            });
            task.running.take();
            self.writer.finished.cancel();
        }
        task.joined
            .as_ref()
            .expect("join result retained")
            .clone()
            .context("failed to join calls writer")?;
        Ok(())
    }

    /// Compatibility for projection publication while the runtime still controls sealing.
    pub(crate) async fn join_stopped_writer(&self) -> Result<()> {
        if self.is_stopping() {
            self.join_writer().await?;
        }
        Ok(())
    }

    /// Close physical pools after the writer has joined and the caller has released
    /// all ledger readers, including any run export lease. No writes are acknowledged here.
    pub async fn close_databases(&self) -> Result<()> {
        ensure!(
            self.task.lock().await.joined.is_some(),
            "calls writer has not joined"
        );
        ensure!(
            self.writer
                .queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty(),
            "calls writer retains unprocessed mutations after join"
        );
        let mut log = self.writer.log.lock().await;
        if self.writer.db.get_sqlite_connection_pool().is_closed() {
            return Ok(());
        }
        log.close();
        let reads = self.reads.close_by_ref().await;
        let checkpoint = self
            .writer
            .db
            .execute_unprepared("PRAGMA wal_checkpoint(PASSIVE)")
            .await;
        let database = self.writer.db.close_by_ref().await;
        reads?;
        checkpoint?;
        database?;
        Ok(())
    }

    /// Legacy combined close used by callers that do not retain a ledger reader.
    pub async fn close(&self) -> Result<()> {
        self.seal_writer();
        let completion = self.join_writer().await;
        let database = self.close_databases().await;
        completion?;
        database
    }
}
