//! Close in resource ownership order. Failed stages retain their resources for retry.
use super::*;

impl Owner {
    pub(in crate::thread) fn begin_closing(
        &mut self,
        purpose: owner::ClosePurpose,
        reply: Option<oneshot::Sender<Result<(), ThreadError>>>,
    ) {
        // The owner is closing, so the delivery frontier moves and every waiting observer
        // learns that no further fact can arrive.
        self.bump_delivery();
        match &mut self.lifecycle {
            LifecycleControl::Closed => {
                if self.primary.is_none()
                    && self.active.is_none()
                    && self.final_current.borrow().is_some()
                {
                    if let Some(reply) = reply {
                        let _ = reply.send(Ok(()));
                    }
                    return;
                }
            }
            LifecycleControl::Closing(machine) => {
                if purpose == owner::ClosePurpose::Delete
                    && machine.purpose != owner::ClosePurpose::Delete
                {
                    machine.purpose = owner::ClosePurpose::Delete;
                    self.interrupt.begin_delete();
                }
                let retrying = machine.paused_on_error;
                machine.paused_on_error = false;
                if let Some(reply) = reply {
                    machine.waiters.push(reply);
                }
                if retrying {
                    self.retry_retired_runtime_models();
                }
                return;
            }
            LifecycleControl::Open => {}
        }
        self.state.lifecycle = ThreadLifecycle::Closing;
        self.lifecycle = LifecycleControl::Closing(CloseMachine {
            purpose,
            waiters: reply.into_iter().collect(),
            stage: CloseStage::DrainExecution,
            paused_on_error: false,
        });
        let deleting = purpose == owner::ClosePurpose::Delete || self.interrupt.is_deleting();
        let _ = self.apply_execution_stop(StopScope::Shutdown { deleting });
        if deleting {
            self.publish_snapshot();
        } else if let Err(error) = self.publish() {
            self.fail_owner_work(error);
        }
    }

    fn advance_close_stage(&mut self, expected: CloseStage, next: CloseStage) {
        if let LifecycleControl::Closing(machine) = &mut self.lifecycle
            && machine.stage == expected
        {
            machine.stage = next;
        }
    }

    pub(in crate::thread) fn advance_close(&mut self) -> Result<bool, ThreadError> {
        let LifecycleControl::Closing(machine) = &self.lifecycle else {
            return Ok(false);
        };
        if machine.paused_on_error {
            return Ok(false);
        }
        let stage = machine.stage;
        let deleting =
            machine.purpose == owner::ClosePurpose::Delete || self.interrupt.is_deleting();
        match stage {
            CloseStage::DrainExecution => {
                if self.active.is_some() || self.state.execution.is_some() {
                    return Ok(false);
                }
                self.settle_drain_waiters();
                self.advance_close_stage(CloseStage::DrainExecution, CloseStage::JoinTasks);
                Ok(true)
            }
            CloseStage::JoinTasks => self.join_tasks_for_close(deleting),
            CloseStage::CloseModel => self.close_model(),
            CloseStage::CloseTools => {
                let mut tools = std::mem::take(&mut self.tools);
                self.primary = Some(PrimaryWork::new(false, async move {
                    let result = tools.close().await;
                    PrimaryCompletion::ClosedTools { tools, result }
                }));
                Ok(false)
            }
            CloseStage::Flush => self.flush_for_close(deleting),
            CloseStage::Finish => self.finish_close(deleting),
        }
    }

    fn join_tasks_for_close(&mut self, deleting: bool) -> Result<bool, ThreadError> {
        if !self.background.is_empty() {
            return Ok(false);
        }
        if !deleting {
            self.cancel_pending_calls(None)?;
        }
        self.pending.clear();
        self.retry_plan = None;
        let executions = std::mem::take(&mut self.executions);
        let interrupt = self.interrupt.clone();
        self.primary = Some(PrimaryWork::new(false, async move {
            tokio::join!(executions.join(), interrupt.join_owned_resources());
            PrimaryCompletion::ExecutionsJoined(executions)
        }));
        Ok(false)
    }

    fn close_model(&mut self) -> Result<bool, ThreadError> {
        if self.runtime_model_jobs != 0 {
            return Ok(false);
        }
        if let Some((_, error)) = self.retired_runtime_models.first() {
            return Err(ThreadError::Model(error.clone()));
        }
        if let Some(mut model) = self.model.take() {
            self.primary = Some(PrimaryWork::new(false, async move {
                let result = model.close().await;
                PrimaryCompletion::ClosedModel { model, result }
            }));
            Ok(false)
        } else {
            self.advance_close_stage(CloseStage::CloseModel, CloseStage::CloseTools);
            Ok(true)
        }
    }

    fn flush_for_close(&mut self, deleting: bool) -> Result<bool, ThreadError> {
        if !deleting && !self.auxiliary_model_calls.is_empty() {
            return Ok(false);
        }
        self.resources = None;
        if deleting {
            // All original producers have returned and resource cleanup has completed.
            self.operation_budgets.clear();
            self.publish_snapshot();
        } else {
            if self.published.lifecycle != ThreadLifecycle::Closed {
                self.state.lifecycle = ThreadLifecycle::Closed;
                let publication = self.publish();
                self.state.lifecycle = ThreadLifecycle::Closing;
                self.publish_snapshot();
                publication?;
            } else {
                self.publish()?;
            }
            if matches!(
                self.check_flush_health()?,
                cold::FlushHealth::DeletionSealed
            ) {
                // Preserve was upgraded while flushing. Revisit this stage as Delete.
                return Ok(true);
            }
        }
        self.advance_close_stage(CloseStage::Flush, CloseStage::Finish);
        Ok(true)
    }

    fn finish_close(&mut self, deleting: bool) -> Result<bool, ThreadError> {
        if !self.maintenance.is_empty() || (!deleting && !self.auxiliary_maintenance.is_empty()) {
            return Ok(false);
        }
        if deleting && self.interrupt.has_owned_resources() {
            let interrupt = self.interrupt.clone();
            self.primary = Some(PrimaryWork::new(false, async move {
                interrupt.release_owned_resources().await;
                PrimaryCompletion::OwnedResourcesReleased
            }));
            return Ok(false);
        }
        self.state.lifecycle = ThreadLifecycle::Closed;
        let waiters = match std::mem::replace(&mut self.lifecycle, LifecycleControl::Closed) {
            LifecycleControl::Closing(machine) => machine.waiters,
            LifecycleControl::Closed | LifecycleControl::Open => Vec::new(),
        };
        self.publish_snapshot();
        self.handoff_final_current();
        self.observation.close();
        self.settle_drain_waiters();
        reply_close_waiters(waiters, Ok(()));
        Ok(false)
    }

    pub(in crate::thread) fn finish_close_work(
        &mut self,
        completion: PrimaryCompletion,
    ) -> Result<(), ThreadError> {
        match completion {
            PrimaryCompletion::ExecutionsJoined(executions) => {
                self.executions = executions;
                self.nested_plans.clear();
                self.executing_authorities.clear();
                self.advance_close_stage(CloseStage::JoinTasks, CloseStage::CloseModel);
            }
            PrimaryCompletion::OwnedResourcesReleased => {}
            PrimaryCompletion::ClosedModel { model, result } => {
                if let Err(error) = result {
                    self.model = Some(model);
                    return Err(ThreadError::Model(Arc::new(error)));
                }
                self.advance_close_stage(CloseStage::CloseModel, CloseStage::CloseTools);
            }
            PrimaryCompletion::ClosedTools { tools, result } => {
                self.tools = tools;
                result.map_err(|error| ThreadError::Tool(Arc::new(error)))?;
                self.advance_close_stage(CloseStage::CloseTools, CloseStage::Flush);
            }
            _ => unreachable!("close owns the primary operation"),
        }
        Ok(())
    }
}

pub(super) fn reply_close_waiters(
    mut waiters: Vec<oneshot::Sender<Result<(), ThreadError>>>,
    result: Result<(), ThreadError>,
) {
    match result {
        Ok(()) => {
            for reply in waiters {
                let _ = reply.send(Ok(()));
            }
        }
        Err(error) => {
            let Some(last) = waiters.pop() else {
                tracing::error!(%error, "abandoned owner shutdown failed");
                return;
            };
            for reply in waiters {
                let _ = reply.send(Err(clone_close_error(&error)));
            }
            let _ = last.send(Err(error));
        }
    }
}

fn clone_close_error(error: &ThreadError) -> ThreadError {
    match error {
        ThreadError::CurrentPaused => ThreadError::CurrentPaused,
        ThreadError::CurrentResume(inner) => ThreadError::CurrentResume(inner.clone()),
        ThreadError::InputRequiresIdle => ThreadError::InputRequiresIdle,
        ThreadError::TurnAdmissionHeld => ThreadError::TurnAdmissionHeld,
        ThreadError::InputInUse => ThreadError::InputInUse,
        ThreadError::InvalidControlInput => ThreadError::InvalidControlInput,
        ThreadError::StaleContinuation => ThreadError::StaleContinuation,
        ThreadError::InputConsumed => ThreadError::InputConsumed,
        ThreadError::ModelUnavailable => ThreadError::ModelUnavailable,
        ThreadError::MissingNativeControls => ThreadError::MissingNativeControls,
        ThreadError::RequiredReviewReportMissing => ThreadError::RequiredReviewReportMissing,
        ThreadError::ToolPermissionRevoked => ThreadError::ToolPermissionRevoked,
        ThreadError::TaskAccessDenied => ThreadError::TaskAccessDenied,
        ThreadError::TaskAccessExpired => ThreadError::TaskAccessExpired,
        ThreadError::TaskSelfWait => ThreadError::TaskSelfWait,
        ThreadError::InvalidWaitTimeout => ThreadError::InvalidWaitTimeout,
        ThreadError::InvalidExecutionMode => ThreadError::InvalidExecutionMode,
        ThreadError::InvalidToolArguments(error) => {
            ThreadError::InvalidToolArguments(error.clone())
        }
        ThreadError::ProcessAdmission(error) => ThreadError::ProcessAdmission(error.clone()),
        ThreadError::ProcessDomainMismatch => ThreadError::ProcessDomainMismatch,
        ThreadError::TaskNotAvailable => ThreadError::TaskNotAvailable,
        ThreadError::TaskTimedOut => ThreadError::TaskTimedOut,
        ThreadError::TaskInterrupted => ThreadError::TaskInterrupted,
        ThreadError::Closed => ThreadError::Closed,
        ThreadError::Cancelled => ThreadError::Cancelled,
        ThreadError::InvalidIdentity => ThreadError::InvalidIdentity,
        ThreadError::ExtensionConflict {
            id,
            expected,
            actual,
        } => ThreadError::ExtensionConflict {
            id: id.clone(),
            expected: *expected,
            actual: *actual,
        },
        ThreadError::StaleRuntimeBundle => ThreadError::StaleRuntimeBundle,
        ThreadError::RuntimeInstallation(inner) => ThreadError::RuntimeInstallation(inner.clone()),
        ThreadError::InvalidOutput => ThreadError::InvalidOutput,
        ThreadError::InvalidToolExecutionMetadata => ThreadError::InvalidToolExecutionMetadata,
        ThreadError::TaskNotFound { task_id } => ThreadError::TaskNotFound {
            task_id: task_id.clone(),
        },
        ThreadError::RevisionExhausted => ThreadError::RevisionExhausted,
        ThreadError::ContextConflict { expected, actual } => ThreadError::ContextConflict {
            expected: *expected,
            actual: *actual,
        },
        ThreadError::InvalidContext => ThreadError::InvalidContext,
        ThreadError::Storage(inner) => ThreadError::Storage(inner.clone()),
        ThreadError::StaleStorageRecovery {
            requested,
            recorded,
        } => ThreadError::StaleStorageRecovery {
            requested: *requested,
            recorded: *recorded,
        },
        ThreadError::StorageRecoveryPending { durable, required } => {
            ThreadError::StorageRecoveryPending {
                durable: *durable,
                required: *required,
            }
        }
        ThreadError::StorageRecoveryUnverified { generation } => {
            ThreadError::StorageRecoveryUnverified {
                generation: *generation,
            }
        }
        ThreadError::UnknownCapacity => ThreadError::UnknownCapacity,
        ThreadError::ContextCapacity { estimate, limit } => ThreadError::ContextCapacity {
            estimate: *estimate,
            limit: *limit,
        },
        ThreadError::MissingCall => ThreadError::MissingCall,
        ThreadError::PendingTools => ThreadError::PendingTools,
        ThreadError::PendingInteraction => ThreadError::PendingInteraction,
        ThreadError::Tool(inner) => ThreadError::Tool(inner.clone()),
        ThreadError::Model(inner) => ThreadError::Model(inner.clone()),
        ThreadError::ModelRepair { primary, repair } => ThreadError::ModelRepair {
            primary: primary.clone(),
            repair: repair.clone(),
        },
        other => ThreadError::Storage(Arc::new(cold::ColdStoreError {
            source: Box::new(std::io::Error::other(other.to_string())),
        })),
    }
}
