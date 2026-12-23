//! Poll the same event sources both between batches and while waiting.
use super::*;

enum OwnerEvent {
    TurnCancelled,
    /// The shared business buffer holds at least one command; the loop swaps it at the top.
    CommandsReady,
    HandlesGone,
    PrimaryCompleted(Box<super::execution::PrimaryCompletion>),
    ModelMember(crate::model::ModelMemberAdmission),
    CompactionReply(context_preparation::CompactionAdmission),
    TurnAdmissionReleased,
    AuxiliarySettlementReady,
    BackgroundCompleted(Box<super::tool_execution::ToolExecutionCompletion>),
    MaintenanceCompleted(super::execution::MaintenanceCompletion),
    AuxiliaryMaintenanceCompleted(String),
    InteractionWake,
    ProcessWaitDropped(u64),
    WakeRegistryChanged(bool),
    WakeTimerElapsed,
    ModelProgressChanged(bool),
    PreviewDue,
    ToolCleanupReady,
    StorageSignalChanged(bool),
}

impl Owner {
    pub(super) fn settle_ready_primary(&mut self) {
        use futures::FutureExt;
        if let Some(completion) = self
            .primary
            .as_mut()
            .and_then(|work| (&mut work.future).now_or_never())
        {
            self.complete_primary(completion);
        }
    }

    fn complete_primary(&mut self, completion: execution::PrimaryCompletion) {
        self.primary = None;
        if self.active.is_some() {
            self.handle_run_primary_completion(completion);
        } else if let Err(error) = self.finish_close_work(completion) {
            self.fail_owner_work(error);
        }
    }

    pub(super) async fn wait_for_event(&mut self, io: &mut OwnerIo) {
        let event = self.next_event(io, true).await;
        self.apply_event(io, event);
    }

    pub(super) fn reconcile_ready_events(&mut self, io: &mut OwnerIo) {
        use futures::FutureExt;
        if let Some(event) = self.next_event(io, false).now_or_never() {
            self.apply_event(io, event);
        }
        self.observe_handle_release(io);
        #[cfg(test)]
        let reconcile_started = io
            .commands
            .phase_start(command_queue::OwnerPhase::Reconcile);
        self.reconcile_post_events(io);
        #[cfg(test)]
        io.commands
            .phase_record(command_queue::OwnerPhase::Reconcile, reconcile_started);
    }

    fn observe_handle_release(&mut self, io: &mut OwnerIo) {
        // Only the explicit handle-release token means every host clone is gone; the business
        // queue has no EOF of its own because background senders may outlive the hosts.
        if io.handles_alive && io.handles_gone.is_cancelled() {
            io.handles_alive = false;
            self.begin_closing(ClosePurpose::Preserve, None);
        }
    }

    fn reconcile_post_events(&mut self, io: &mut OwnerIo) {
        io.stop_seen = self
            .interrupt
            .active_token()
            .is_some_and(|token| token.is_cancelled());
        if let Err(error) = self.observe_turn_stop() {
            self.fail_owner_work(error);
        }
        self.poll_due_timers();
        self.sync_wake_updates(io);
        // A due Program tick is an Inbox fact for both drivers: a native request frozen later
        // must see the tick as an accepted message, and an external driver must be offered it.
        if let Err(error) = self.prepare_inbox_delivery() {
            self.fail_owner_work(error);
        }
        if let Err(error) = self.settle_nested_interactions() {
            self.fail_owner_work(error);
        }
        self.subscribe_storage(io);
        self.cleanup_tools();
    }

    fn poll_due_timers(&mut self) {
        if let Err(error) = self.poll_program_clocks() {
            self.fail_owner_work(error);
        }
        if let Err(error) = self.poll_wake_timers() {
            self.fail_owner_work(error);
        }
    }

    fn subscribe_storage(&mut self, io: &mut OwnerIo) {
        if !io.signal_subscribed
            && let Some(link) = &self.cold
        {
            io.signal_updates = Some(link.subscribe_signal());
            io.signal_subscribed = true;
            self.admit_cold();
            self.sync_storage_signal();
            self.publish_snapshot();
        }
    }

    fn cleanup_tools(&mut self) {
        if self.tools.poll_cleanup() {
            self.publish_snapshot();
        }
        if let Err(error) = self.retire_revoked_runtime_tools() {
            self.fail_owner_work(error);
        }
    }

    fn sync_wake_updates(&mut self, io: &mut OwnerIo) {
        if io.wake_open && io.wake_updates.has_changed().unwrap_or(false) {
            self.apply_wake_update(io);
        }
    }

    fn apply_wake_update(&mut self, io: &mut OwnerIo) {
        let _ = io.wake_updates.borrow_and_update();
        // A wake source appeared or disappeared, so the delivery frontier moves.
        self.bump_delivery();
    }

    async fn next_event(&mut self, io: &mut OwnerIo, include_commands: bool) -> OwnerEvent {
        use futures::StreamExt;
        let settlements = Arc::clone(&self.auxiliary_settlements);
        let cancelled = self.interrupt.active_token().filter(|_| !io.stop_seen);
        let wake_deadline = self.next_wake_deadline();
        let deadline = io.arm_timer(wake_deadline, self.preview_deadline.get());
        let has_model_members = self
            .model_members
            .as_ref()
            .is_some_and(|call| !call.receiver.is_closed() || !call.receiver.is_empty());
        let has_compaction_call = self
            .compaction_call
            .as_ref()
            .is_some_and(|call| !call.receiver.is_closed() || !call.receiver.is_empty());
        tokio::select! {
            () = async {
                match cancelled {
                    Some(token) => token.cancelled().await,
                    None => std::future::pending().await,
                }
            }, if cancelled.is_some() => OwnerEvent::TurnCancelled,
            () = io.commands.wait_ready(), if include_commands => OwnerEvent::CommandsReady,
            () = io.handles_gone.cancelled(), if io.handles_alive => OwnerEvent::HandlesGone,
            completion = async {
                match self.primary.as_mut() {
                    Some(work) => (&mut work.future).await,
                    None => std::future::pending().await,
                }
            }, if self.primary.is_some() => OwnerEvent::PrimaryCompleted(Box::new(completion)),
            Some(admission) = async {
                match self.model_members.as_mut() {
                    Some(call) => call.receiver.recv().await,
                    None => std::future::pending().await,
                }
            }, if has_model_members => OwnerEvent::ModelMember(admission),
            Some(reply) = async {
                match self.compaction_call.as_mut() {
                    Some(call) => call.receiver.recv().await,
                    None => std::future::pending().await,
                }
            }, if has_compaction_call => OwnerEvent::CompactionReply(reply),
            () = self.turn_admission.released.notified() => OwnerEvent::TurnAdmissionReleased,
            () = settlements.ready.notified() => OwnerEvent::AuxiliarySettlementReady,
            Some(completion) = self.background.next(), if !self.background.is_empty() => {
                OwnerEvent::BackgroundCompleted(Box::new(completion))
            }
            Some(completion) = self.maintenance.next(), if !self.maintenance.is_empty() => {
                OwnerEvent::MaintenanceCompleted(completion)
            }
            Some(attempt) = self.auxiliary_maintenance.next(), if !self.auxiliary_maintenance.is_empty() => {
                OwnerEvent::AuxiliaryMaintenanceCompleted(attempt)
            }
            Some(()) = self.interaction_wakes.next(), if !self.interaction_wakes.is_empty() => {
                OwnerEvent::InteractionWake
            }
            Some(wait) = self.process_delivery.dropped.next(), if !self.process_delivery.dropped.is_empty() => {
                OwnerEvent::ProcessWaitDropped(wait)
            }
            changed = io.wake_updates.changed(), if io.wake_open => {
                OwnerEvent::WakeRegistryChanged(changed.is_ok())
            }
            () = io.wake_sleep.as_mut(), if deadline.is_some() => {
                io.wake_sleep_deadline = None;
                if deadline == wake_deadline {
                    OwnerEvent::WakeTimerElapsed
                } else {
                    OwnerEvent::PreviewDue
                }
            },
            changed = async {
                match self.model_progress.as_mut() {
                    Some((_, receiver)) => receiver.changed().await.is_ok(),
                    None => std::future::pending::<bool>().await,
                }
            }, if self.model_progress.is_some() => OwnerEvent::ModelProgressChanged(changed),
            () = self.tools.next_cleanup(), if self.tools.has_cleanup() => OwnerEvent::ToolCleanupReady,
            changed = async {
                match io.signal_updates.as_mut() {
                    Some(updates) => updates.changed().await.is_ok(),
                    None => std::future::pending::<bool>().await,
                }
            }, if io.signal_updates.is_some() => OwnerEvent::StorageSignalChanged(changed),
            event = std::future::pending::<OwnerEvent>() => event,
        }
    }

    /// Settles one event without moving validation or receipt boundaries into the transport.
    fn apply_event(&mut self, io: &mut OwnerIo, event: OwnerEvent) {
        match event {
            OwnerEvent::TurnCancelled => {
                io.stop_seen = true;
                self.publish_snapshot();
            }
            // Nothing is moved out here; the loop top swaps the whole batch.
            OwnerEvent::CommandsReady => {}
            OwnerEvent::HandlesGone => self.observe_handle_release(io),
            OwnerEvent::PrimaryCompleted(completion) => self.complete_primary(*completion),
            OwnerEvent::ModelMember(admission) => {
                self.admit_model_member(admission);
                self.observe_sampling_content();
            }
            OwnerEvent::CompactionReply(reply) => self.admit_context_compaction(reply),
            OwnerEvent::TurnAdmissionReleased | OwnerEvent::InteractionWake => {}
            OwnerEvent::AuxiliarySettlementReady => {
                if let Err(error) = self.publish() {
                    self.fail_owner_work(error);
                }
            }
            OwnerEvent::BackgroundCompleted(completion) => self.finish_background(*completion),
            OwnerEvent::MaintenanceCompleted(completion) => self.finish_maintenance(completion),
            OwnerEvent::AuxiliaryMaintenanceCompleted(attempt) => {
                self.finish_maintenance(
                    super::execution::MaintenanceCompletion::RetireAuxiliaryModel(attempt),
                );
            }
            OwnerEvent::ProcessWaitDropped(wait) => {
                if let Err(error) = self.drop_process_wait(wait) {
                    self.fail_owner_work(error);
                }
            }
            OwnerEvent::WakeRegistryChanged(ok) => {
                if ok {
                    self.apply_wake_update(io);
                } else {
                    io.wake_open = false;
                }
            }
            OwnerEvent::WakeTimerElapsed => self.poll_due_timers(),
            OwnerEvent::ModelProgressChanged(ok) => self.accept_model_progress(ok),
            OwnerEvent::PreviewDue => self.publish_observation(),
            OwnerEvent::ToolCleanupReady => self.publish_observation(),
            OwnerEvent::StorageSignalChanged(ok) => {
                if !ok {
                    io.signal_updates = None;
                }
                self.admit_cold();
                self.sync_storage_signal();
                self.publish_observation();
            }
        }
    }

    /// Admission and steering see every change immediately. Only redundant
    /// display publications in the same generation can wait.
    fn accept_model_progress(&mut self, open: bool) {
        self.observe_sampling_content();
        if !open {
            self.finish_model_progress();
            return;
        }
        let Some((id, receiver)) = &self.model_progress else {
            return;
        };
        let boundary = {
            let current = receiver.borrow();
            let published = self.publish.borrow();
            published.model_progress.as_ref().is_none_or(|last| {
                last.attempt_id != *id
                    || last.progress.observation().generation != current.observation().generation
                    || last.progress.observation().recovery != current.observation().recovery
                    || (last.progress.parts().is_empty() && !current.parts().is_empty())
            })
        };
        if boundary {
            self.publish_observation();
        } else {
            self.schedule_preview(std::time::Duration::from_millis(24));
        }
    }

    pub(in crate::thread) fn finish_model_progress(&mut self) {
        if let Some((attempt_id, receiver)) = self.model_progress.take() {
            let progress = receiver.borrow().clone();
            if let Some(call) = self.model_members.as_mut() {
                call.generation = progress.observation().generation;
            }
            self.pending_events.get_mut().terminal = Some(crate::model::ActiveModelProgress {
                attempt_id,
                progress,
            });
        }
    }

    pub(in crate::thread) fn schedule_preview(&self, interval: std::time::Duration) {
        let now = tokio::time::Instant::now();
        let deadline = self
            .preview_deadline
            .get()
            .map_or(now + interval, |d| d.min(now + interval));
        if deadline <= now {
            self.publish_observation();
        } else {
            self.preview_deadline.set(Some(deadline));
        }
    }
}

impl OwnerIo {
    fn arm_timer(
        &mut self,
        wake: Option<tokio::time::Instant>,
        preview: Option<tokio::time::Instant>,
    ) -> Option<tokio::time::Instant> {
        let deadline = wake.into_iter().chain(preview).min();
        if let Some(next) = deadline
            && self.wake_sleep_deadline != Some(next)
        {
            self.wake_sleep.as_mut().reset(next);
        }
        self.wake_sleep_deadline = deadline;
        deadline
    }
}
