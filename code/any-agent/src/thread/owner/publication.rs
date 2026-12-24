//! Publish resident state and commit effects at the owner boundary.
use super::*;

impl Owner {
    pub(in crate::thread) fn publish_snapshot(&self) {
        self.mark_current_dirty();
        self.publish_observation();
    }

    pub(in crate::thread) fn publish_observation(&self) {
        self.announce_inbox_delivery();
        self.preview_deadline.set(None);
        let withdrawn = self.state.model_execution == Some(ModelExecutionPhase::Steering)
            || self.stopping_turn.is_some()
            || self.interrupt.is_closing()
            || self.interrupt.active_cancelled();
        let snapshot = Arc::new(self.observation_snapshot(withdrawn));
        if withdrawn || snapshot.execution.is_none() {
            self.observation.clear_active_api_sample();
        }
        self.observation
            .publish_events(Arc::clone(&snapshot), self.pending_events.take());
        self.publish
            .send_replace(super::subscription::OwnerPublication {
                snapshot,
                binding: self.runtime_binding.clone(),
            });
    }

    fn announce_inbox_delivery(&self) {
        // A reliable Inbox fact is now visible to every observer, so the delivery frontier
        // moves. A publication that carries no new fact never moves it.
        let announced = self.announced_inbox_sequence.get();
        if self.state.inbox_sequence != announced {
            self.announced_inbox_sequence.set(self.state.inbox_sequence);
            self.bump_delivery();
        }
    }

    /// Freeze the producer once. Both the incremental projector and the
    /// subscription baseline will use this exact snapshot.
    fn observation_snapshot(&self, live_measurement_withdrawn: bool) -> ThreadSnapshot {
        let mut snapshot = self.state.clone();
        snapshot.tool_cleanup = self.tools.cleanup_state();
        snapshot.tool_progress.retain(|id, _| {
            snapshot.lifecycle == ThreadLifecycle::Open
                && snapshot
                    .tasks
                    .get(id)
                    .is_some_and(|task| !task.status.is_terminal())
        });
        // 正在被取消或关闭的尝试不产生任何可确认的速度：这类快照保留观察到的内容与失败
        // 观察，但撤销整组 live 用量与耗时，消费者因此回退到 canonical 成对样本。门控在
        // 每次发布时重新计算，所以随后到达的在途观察也无法把这个代次的 pair 复活。
        snapshot.execution_followup_pending = self.stopped_followup.is_some();
        snapshot.model_progress = self
            .model_progress
            .as_ref()
            .filter(|(id, _)| {
                snapshot.attempts.last().is_some_and(|attempt| {
                    &attempt.attempt_id == id && attempt.status == AttemptStatus::Running
                })
            })
            .map(|(id, receiver)| {
                let mut progress = receiver.borrow().clone();
                if live_measurement_withdrawn {
                    progress.withdraw_live_usage();
                }
                crate::model::ActiveModelProgress {
                    attempt_id: id.clone(),
                    progress,
                }
            });
        snapshot.input_execution = self.input_execution();
        snapshot.model_available = self.model.as_ref().map_or(
            self.primary
                .as_ref()
                .is_some_and(|work| work.model_available),
            DynModelSession::is_available,
        );

        snapshot.observation_revision = self
            .publish
            .borrow()
            .observation_revision
            .checked_add(1)
            .expect("Thread observation revision exhausted");
        snapshot
    }

    fn input_execution(&self) -> input::InputExecution {
        if let Some(error) = self.driver.error() {
            input::InputExecution::Failed {
                error: error.clone(),
            }
        } else if let Some(turn_id) = &self.stopping_turn {
            input::InputExecution::Interrupting {
                turn_id: Some(turn_id.clone()),
            }
        } else if self
            .state
            .execution
            .as_ref()
            .is_some_and(|execution| execution.phase == ExecutionPhase::Stopping)
        {
            input::InputExecution::Interrupting {
                turn_id: self
                    .state
                    .execution
                    .as_ref()
                    .and_then(|execution| execution.turn_id.clone()),
            }
        } else if let Some(input_id) = self.active.as_ref().and_then(|run| {
            run.primary_input_id
                .clone()
                .or_else(|| run.current_step_inputs.first().cloned())
        }) {
            input::InputExecution::Running { input_id }
        } else if self.driver.options().is_some()
            && self.state.lifecycle == ThreadLifecycle::Open
            && !self.interrupt.is_closing()
        {
            input::InputExecution::Ready
        } else {
            input::InputExecution::Paused
        }
    }

    pub(in crate::thread) fn mark_current_dirty(&self) {
        self.publish_current();
        self.current_dirty.send_modify(|revision| {
            *revision = revision
                .checked_add(1)
                .expect("current dirty revision exhausted");
        });
    }

    pub(in crate::thread) fn publish(&mut self) -> Result<(), ThreadError> {
        self.publish_primary()?;
        if self.interrupt.is_deleting() {
            return Ok(());
        }
        // The repair supplements a result that must already be committed. Keep it in its
        // own effect so the snapshot of the original result never includes the supplement.
        if self.flush_pending_output_repairs() {
            self.publish_once(self.next_interaction_revision()?)?;
        }
        Ok(())
    }

    /// Publishes the effect carrying this mutation and returns its exact sequence.
    pub(in crate::thread) fn publish_primary(&mut self) -> Result<Option<u64>, ThreadError> {
        // Reserve both resource cuts before consuming effect buffers, claims or sequence numbers.
        let revision = self.next_interaction_revision()?;
        if self.interrupt.is_deleting() {
            // Deletion still publishes real execution/resource state to resident waiters, but
            // never creates a new cold-store obligation for the content being removed.
            self.state.interaction_collection_revision = revision;
            self.published = self.state.clone();
            self.publish_snapshot();
            return Ok(None);
        }
        if self.retry_plan.as_ref().is_some_and(|(id, plan)| {
            !self.state.attempts.last().is_some_and(|attempt| {
                &attempt.attempt_id == id
                    && match attempt.status {
                        AttemptStatus::Running => true,
                        AttemptStatus::Failed | AttemptStatus::Cancelled => {
                            attempt.input_revision == self.state.context.revision
                                && plan.retry_compatible(&self.tools.freeze())
                        }
                        _ => false,
                    }
            })
        }) {
            self.retry_plan = None;
        }
        let previous = self.state.commit_sequence;
        self.publish_once(revision)?;
        Ok((self.state.commit_sequence > previous).then_some(self.state.commit_sequence))
    }

    fn next_interaction_revision(&self) -> Result<u64, ThreadError> {
        self.state.interaction_collection_revision_for(
            &self.published,
            &self.state.interactions,
            &self.state.permissions,
        )
    }

    /// Commits the resident facts as exactly one effect batch and records its live summary.
    fn publish_once(&mut self, revision: u64) -> Result<(), ThreadError> {
        let history_progress = self.state.tool_progress.clone();
        for (id, progress) in &self.state.tool_progress {
            if let Some(task) = self.state.tasks.get(id)
                && (self.state.lifecycle != ThreadLifecycle::Open || task.status.is_terminal())
            {
                self.current_retired_previews.insert(
                    task.call_id.clone(),
                    current::SavedToolProgress::capture(self.runtime_epoch, progress),
                );
            }
        }
        self.state.tool_progress.retain(|id, _| {
            self.state.lifecycle == ThreadLifecycle::Open
                && self
                    .state
                    .tasks
                    .get(id)
                    .is_some_and(|task| !task.status.is_terminal())
        });
        let sequence = self.state.commit_sequence.saturating_add(1);
        let Some(effect) = ThreadEffectBatch::between(
            &self.id,
            &self.published,
            &self.state,
            sequence,
            super::model_members::MemberEffects {
                completed: std::mem::take(&mut self.pending_model_members).into(),
                started: std::mem::take(&mut self.pending_model_member_starts).into(),
                content_available: std::mem::take(&mut self.pending_model_member_content_available),
                connections: std::mem::take(&mut self.pending_model_connection_events).into(),
                auxiliary_settlements: self.auxiliary_settlements.take(),
            },
            std::mem::take(&mut self.pending_context_compactions).into(),
        ) else {
            self.pending_output_claim = None;
            return Ok(());
        };
        let effect = Arc::new(effect);
        self.state.interaction_collection_revision = revision;
        self.state.commit_sequence = sequence;
        super::usage::fold_effect(&mut self.state.usage_summary, &effect);
        // Only newly committed terminal revisions belong here. Republishing unrelated work must
        // never overwrite an original delivery after retain_live_facts has pruned it.
        {
            let mut ledger = self
                .completed_tasks
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for task in effect.tasks.iter() {
                if task.status.is_terminal() {
                    let delivery = effect
                        .deliveries
                        .iter()
                        .find(|d| d.call_id == task.call_id)
                        .cloned();
                    ledger.record(task.clone(), delivery);
                }
            }
        }
        if !self.output_obligations.is_empty() {
            self.repair_deliveries.extend(
                effect
                    .deliveries
                    .iter()
                    .map(|delivery| delivery.call_id.clone()),
            );
        }
        let mut history_state = self.state.clone();
        history_state.tool_progress = history_progress;
        history_state.model_progress =
            self.model_progress
                .as_ref()
                .map(|(id, receiver)| crate::model::ActiveModelProgress {
                    attempt_id: id.clone(),
                    progress: receiver.borrow().clone(),
                });
        let export = HistoryExport::new(effect, history_state, self.pending_output_claim.take());
        if let Some(attempt) = &export.effect.attempt
            && matches!(attempt.outcome, super::AttemptOutcome::Running)
            && let Some(budget) = self.operation_budgets.get(&attempt.attempt_id)
            && let Some(bytes) = export.encoded_effect_bytes()
        {
            budget.observe_input(bytes);
        }
        let export = Arc::new(export);
        self.retain_live_facts()?;
        self.published = self.state.clone();
        self.effect_window.push_current(export.clone());
        self.pending_effects.push_back(export.clone());
        self.bound_memory_history();
        self.pending_events.get_mut().commit = Some(export.effect.as_ref().into());
        self.admit_cold();
        self.publish_snapshot();
        if tracing::enabled!(target: "any_agent::program_terminal_evidence", tracing::Level::TRACE)
        {
            for task in export.effect.tasks.iter().filter(|task| {
                task.kind == task::TaskKind::Program
                    && task.external_epoch == Some(self.runtime_epoch)
                    && task.origin_program_id.is_none()
                    && task.status.is_terminal()
                    && export
                        .effect
                        .deliveries
                        .iter()
                        .any(|d| d.call_id == task.call_id)
            }) {
                tracing::trace!(
                    target: "any_agent::program_terminal_evidence",
                    record_json = %serde_json::json!({
                        "kind": "acp_wait_fact",
                        "version": 1,
                        "fact": "programTerminalPublished",
                        "taskId": task.id,
                        "status": task.status,
                    }),
                    "external_program_terminal_published"
                );
            }
        }
        Ok(())
    }

    fn bound_memory_history(&mut self) {
        const MAX_BATCHES: usize = 512;
        const MAX_BYTES: u64 = 16 * 1024 * 1024;

        if self.cold.is_some() {
            return;
        }
        let newest = self.pending_effects.back().expect("just published");
        let bytes = newest.retained_bytes().unwrap_or(MAX_BYTES);
        self.memory_history_bytes = self.memory_history_bytes.saturating_add(bytes);
        while self.pending_effects.len() > MAX_BATCHES
            || (self.pending_effects.len() > 1 && self.memory_history_bytes > MAX_BYTES)
        {
            let retired = self.pending_effects.pop_front().expect("nonempty history");
            self.memory_history_bytes -= retired.retained_bytes().unwrap_or(MAX_BYTES);
            self.memory_history_evicted = true;
            self.effect_window.release_through(retired.effect.sequence);
        }
    }

    fn retain_live_facts(&mut self) -> Result<(), ThreadError> {
        self.state.retain_live_facts()?;
        self.current_retired_previews.retain(|call_id, _| {
            self.state
                .tasks
                .values()
                .any(|task| &task.call_id == call_id)
        });
        Ok(())
    }

    /// Names the reservation that funds the facts the next [`Owner::publish`] commits.
    ///
    /// An in-flight model/tool call holds a reliable output ceiling (see
    /// [`Owner::reserve_operation_budget`]) that funds *everything* that call commits on this
    /// owner's stack — its task/attempt lifecycle rows as well as the eventual result. Naming the
    /// operation here is what lets the reliable channel take those bytes over from that one ceiling:
    /// without it a routine intermediate row (a task turning `Running`) would have to fit unrelated
    /// free headroom and could be refused — and latched as a storage fault — while the very ceiling
    /// reserved for it sat unused. The claim is consumed by exactly one publish, so a commit that
    /// turns out to produce no fact simply drops it.
    pub(in crate::thread) fn claim_output(&mut self, operation: impl Into<String>) {
        self.pending_output_claim = Some(operation.into());
    }
}
