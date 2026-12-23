//! Runtime events share the command FIFO and keep their own admission and reply contracts.
use super::*;
use crate::thread::execution::RunReply;
use crate::tool::opaque::{
    DiscoveryPlan, ExecutionAuthority, Registration, RegistrationBatch, ToolAuthorization,
    ToolCatalogEntry,
};

impl Owner {
    pub(super) fn handle_loop_event(&mut self, event: LoopEvent) {
        if let Err(error) = event.check_admission(self) {
            event.reject_with(error);
            return;
        }
        match event {
            LoopEvent::ReadResume(request, reply) => {
                let _ = reply.send(self.read_resume(&request));
            }
            LoopEvent::InvokeNested {
                caller,
                executor,
                tool_id,
                arguments,
                cancellation,
                reply,
            } => match self.begin_nested(caller, executor, tool_id, arguments, cancellation, false)
            {
                Ok(receipt) => {
                    self.nested_replies.insert(receipt.id, reply);
                }
                Err(error) => {
                    let _ = reply.send(Err(error));
                }
            },
            LoopEvent::SpawnNested {
                caller,
                executor,
                tool_id,
                arguments,
                cancellation,
                reply,
            } => {
                if !reply.is_closed() {
                    let _ = reply.send(self.begin_nested(
                        caller,
                        executor,
                        tool_id,
                        arguments,
                        cancellation,
                        true,
                    ));
                }
            }
            LoopEvent::AuthorizeProcess {
                caller,
                executor,
                tool_id,
                reply,
            } => {
                let _ = reply.send(self.authorize_process_read(&caller, &executor, &tool_id));
            }
            LoopEvent::RegisterProcessWait {
                bounded,
                caller,
                executor,
                target,
                domain,
                dropped,
                reply,
            } => {
                let _ = reply.send(self.register_process_wait(
                    bounded,
                    caller,
                    &executor,
                    target,
                    domain.as_deref(),
                    dropped,
                ));
            }
            LoopEvent::ObserveProcessTerminal {
                caller,
                executor,
                observation,
                reply,
            } => {
                self.observe_process_terminal(&caller, executor, observation, reply);
            }
            LoopEvent::CancelProcess {
                caller,
                executor,
                target,
                domain,
                reply,
            } => {
                let _ =
                    reply.send(self.cancel_process(&caller, &executor, &target, domain.as_deref()));
            }
            LoopEvent::InstallRuntimeBundle(update, batch, reply) => {
                let result = if self.interrupt.is_closing()
                    || self.state.lifecycle != ThreadLifecycle::Open
                {
                    Err(ThreadError::Closed)
                } else {
                    self.queue_runtime_bundle(*update, batch.take().unwrap_or_default())
                };
                let _ = reply.send(result);
            }
            LoopEvent::RuntimeAuthorizationChanged => {
                if let Err(error) = self.retire_revoked_runtime_tools() {
                    self.fail_owner_work(error);
                }
            }
            LoopEvent::RegisterTools(batch, reply) => {
                let result = self.register_tools(&batch);
                if result.is_err() {
                    self.publish_snapshot();
                }
                let _ = reply.send(result);
            }
            LoopEvent::RetryToolCleanup(reply) => {
                self.tools.retry_cleanup();
                self.retry_retired_runtime_models();
                self.publish_snapshot();
                let _ = reply.send(Ok(()));
            }
            LoopEvent::RetireTools(batch, reply) => {
                let _ = reply.send(self.retire_tools(&batch));
            }
            LoopEvent::QueueRuntimeFacts(facts, reply) => {
                let _ = reply.send(self.queue_runtime_facts(facts));
            }
            LoopEvent::ToolProgress {
                caller,
                executor,
                update,
                reply,
            } => {
                let _ = reply.send(self.report_tool_progress(caller, executor, update));
            }
            LoopEvent::ToolExecutionMetadata {
                caller,
                executor,
                execution,
                reply,
            } => {
                let _ =
                    reply.send(self.report_tool_execution_metadata(caller, executor, execution));
            }
            LoopEvent::ToolOutputStorageFault {
                caller,
                executor,
                fault,
                reply,
            } => {
                let _ = reply.send(self.report_tool_output_storage_fault(caller, executor, fault));
            }
            LoopEvent::LiveInteraction {
                caller,
                authority,
                payload,
                cancellation,
                reply,
            } => {
                self.park_live_interaction(caller, authority, payload, cancellation, reply);
            }
            LoopEvent::RequestPermission {
                caller,
                authority,
                payload,
                reply,
            } => {
                let _ = reply.send(self.request_execution_permission(caller, authority, payload));
            }
            LoopEvent::OpenAuxiliaryModel {
                caller,
                turn_id,
                reply,
            } => {
                let _ = reply.send(self.open_auxiliary_model_call(caller, turn_id));
            }
            LoopEvent::RecordTaskObservation {
                caller,
                payload,
                reply,
            } => {
                let _ = reply.send(self.record_task_observation(&caller, payload));
            }
            LoopEvent::ValidateExecution {
                caller,
                executor,
                discovery,
                reply,
            } => {
                let _ = reply.send(self.validate_execution(&caller, &executor, discovery));
            }
            LoopEvent::ToolCancelTask {
                caller,
                authorization,
                target,
                reply,
            } => {
                let _ = reply.send(self.cancel_program(&caller, authorization.as_ref(), target));
            }
            LoopEvent::ResumeStorage { generation, reply } => {
                let _ = reply.send(self.resume_storage(generation));
            }
            LoopEvent::RetryOutputStorage(reply) => {
                self.start_output_retry(reply);
            }
            LoopEvent::Message(message, wake, reply) => {
                let _ = reply.send(self.receive_message(message, wake, None));
            }
            LoopEvent::MessageWithExtensions {
                message,
                mutations,
                reply,
            } => {
                let _ = reply.send(self.receive_message_with_extensions(message, mutations));
            }
            LoopEvent::MutateExtensions(mutations, reply) => {
                let _ = reply.send(self.mutate_extensions(mutations));
            }
            LoopEvent::WakeAcceptedMessage {
                id,
                sequence,
                wake,
                reply,
            } => {
                let _ = reply.send(self.wake_accepted_message(&id, sequence, wake));
            }
            LoopEvent::RequestPreparation(preparation, reply) => {
                let result = self
                    .ensure_idle()
                    .map(|()| self.request_preparation = Some(preparation));
                let _ = reply.send(result);
            }
            LoopEvent::ContextPreparation(preparation, reply) => {
                self.context_preparation = preparation;
                let _ = reply.send(Ok(()));
            }
            LoopEvent::RequestInteraction(request, reply) => {
                let _ = reply.send(self.request_interaction(request));
            }
            LoopEvent::Application(update, reply) => {
                let _ = reply.send(self.update_application(update));
            }
            LoopEvent::Resources(resources, reply) => {
                let _ = reply.send(self.replace_resources(resources));
            }
            LoopEvent::Retry {
                source,
                attempt,
                cancellation,
                reply,
            } => {
                self.schedule_retry(source, attempt, cancellation, reply);
            }
            LoopEvent::AttachHistory(store, reply) => {
                let _ = reply.send(self.attach_history(store));
            }
            LoopEvent::Capacity(capacity, reply) => {
                let result = if self.state.lifecycle == ThreadLifecycle::Open {
                    self.capacity = capacity;
                    Ok(())
                } else {
                    Err(ThreadError::Closed)
                };
                let _ = reply.send(result);
            }
            LoopEvent::PatchRuntimeFacts(facts, reply) => {
                let _ = reply.send(self.patch_runtime_facts(facts));
            }
            LoopEvent::UpdateFacts(facts, reply) => {
                let _ = reply.send(self.update_facts(facts));
            }
            LoopEvent::ReplaceContext(replacement, reply) => {
                let _ = reply.send(self.replace_context(replacement));
            }
            LoopEvent::CompactContext(revision, cancellation, reply) => {
                self.schedule_compaction(revision, cancellation, reply);
            }
            LoopEvent::Step(input, reply) => {
                self.schedule_step(input, None, RunReply::Step(reply));
            }
        }
    }

    fn take_tool_candidates(
        &mut self,
        batch: &RegistrationBatch,
    ) -> Result<Vec<Registration>, ThreadError> {
        if self.state.lifecycle != ThreadLifecycle::Open || self.interrupt.is_closing() {
            return Err(ThreadError::Closed);
        }
        let tools = batch.take().unwrap_or_default();
        self.tools.retain_candidates(&tools);
        Ok(tools)
    }

    fn retire_tools(&mut self, batch: &RegistrationBatch) -> Result<(), ThreadError> {
        drop(self.take_tool_candidates(batch)?);
        self.publish_snapshot();
        Ok(())
    }

    fn register_tools(&mut self, batch: &RegistrationBatch) -> Result<(), ThreadError> {
        let tools = self.take_tool_candidates(batch)?;
        self.tools.replace(tools)?;
        self.revoke_stale_permissions()?;
        self.publish()
    }

    fn record_task_observation(
        &mut self,
        caller: &str,
        payload: OpaquePayload,
    ) -> Result<(), ThreadError> {
        if self
            .state
            .tasks
            .get(caller)
            .is_none_or(|task| task.status.is_terminal())
        {
            return Err(ThreadError::TaskAccessExpired);
        }
        let id = format!("tool-observation:{}", payload.format());
        let expected_revision = self.state.extensions.get(&id).map(|record| record.revision);
        self.mutate_extensions(vec![extensions::ExtensionMutation::Put {
            id,
            expected_revision,
            payload,
        }])
        .map(|_| ())
    }

    fn validate_execution(
        &self,
        caller: &str,
        executor: &ExecutionAuthority,
        discovery: Option<DiscoveryPlan>,
    ) -> Result<Arc<[ToolCatalogEntry]>, ThreadError> {
        if self.state.lifecycle != ThreadLifecycle::Open || self.interrupt.is_closing() {
            return Err(ThreadError::Closed);
        }
        if !self.executing_authorities.contains_key(caller)
            || self
                .executions
                .token(caller)
                .is_some_and(|token| token.is_cancelled())
        {
            return Err(ThreadError::TaskAccessExpired);
        }
        if !executor.authorization_active() {
            return Err(ThreadError::ToolPermissionRevoked);
        }
        if self
            .state
            .tasks
            .get(caller)
            .is_some_and(|task| task.kind == task::TaskKind::Process)
            && let Some(error) = &self.cold_error
        {
            return Err(ThreadError::Storage(error.clone()));
        }
        Ok(discovery
            .map(|plan| plan.catalog(&self.tools))
            .unwrap_or_else(|| Arc::from([])))
    }

    fn cancel_program(
        &mut self,
        caller: &str,
        authorization: Option<&ToolAuthorization>,
        target: String,
    ) -> Result<task::TaskCancellationReceipt, ThreadError> {
        if self
            .executions
            .token(caller)
            .is_none_or(|token| token.is_cancelled())
        {
            return Err(ThreadError::TaskAccessExpired);
        }
        if !self.tools.permits_task_cancellation("task", authorization) {
            return Err(ThreadError::TaskAccessDenied);
        }
        if self
            .state
            .tasks
            .get(&target)
            .or_else(|| {
                self.state
                    .terminal_tasks
                    .iter()
                    .find(|task| task.id == target)
            })
            .is_some_and(|task| task.kind != task::TaskKind::Program)
        {
            return Err(ThreadError::TaskNotFound { task_id: target });
        }
        self.cancel_task(&target)
    }

    fn replace_resources(
        &mut self,
        resources: crate::context::ResourceAccess,
    ) -> Result<(), ThreadError> {
        if self.state.lifecycle != ThreadLifecycle::Open {
            return Err(ThreadError::Closed);
        }
        if self
            .resources
            .as_ref()
            .is_none_or(|current| !current.same_service(&resources))
        {
            self.retry_plan = None;
        }
        self.resources = Some(resources);
        Ok(())
    }

    fn attach_history(
        &mut self,
        store: history_sink::ThreadPersistenceLink,
    ) -> Result<(), ThreadError> {
        if self.cold.is_some() || self.state.lifecycle != ThreadLifecycle::Open {
            return Err(ThreadError::InvalidIdentity);
        }
        if self.memory_history_evicted {
            return Err(ThreadError::HistoryAlreadyEvicted);
        }
        self.cold = Some(store);
        self.memory_history_bytes = 0;
        self.admit_cold();
        self.sync_storage_signal();
        self.publish_snapshot();
        Ok(())
    }
}

impl LoopEvent {
    fn check_admission(&self, owner: &Owner) -> Result<(), ThreadError> {
        if owner.driver_mode.is_external()
            && matches!(
                self,
                LoopEvent::Step(_, _)
                    | LoopEvent::CompactContext(_, _, _)
                    | LoopEvent::Retry { .. }
                    | LoopEvent::RequestPreparation(_, _)
                    | LoopEvent::InstallRuntimeBundle(_, _, _)
                    | LoopEvent::Message(
                        _,
                        inbox::MessageWake::ActiveTurnOnly | inbox::MessageWake::Resume(_),
                        _,
                    )
                    | LoopEvent::WakeAcceptedMessage { .. }
            )
        {
            return Err(ThreadError::InvalidDriver);
        }
        if owner.interrupt.is_closing()
            && matches!(
                self,
                LoopEvent::ResumeStorage { .. }
                    | LoopEvent::Message(..)
                    | LoopEvent::MessageWithExtensions { .. }
                    | LoopEvent::MutateExtensions(..)
                    | LoopEvent::RequestPreparation(_, _)
                    | LoopEvent::ContextPreparation(_, _)
                    | LoopEvent::RequestInteraction(_, _)
                    | LoopEvent::Application(_, _)
                    | LoopEvent::Resources(_, _)
                    | LoopEvent::Retry { .. }
                    | LoopEvent::AttachHistory(_, _)
                    | LoopEvent::Capacity(_, _)
                    | LoopEvent::PatchRuntimeFacts(_, _)
                    | LoopEvent::UpdateFacts(_, _)
                    | LoopEvent::ReplaceContext(_, _)
                    | LoopEvent::CompactContext(_, _, _)
                    | LoopEvent::Step(_, _)
            )
        {
            return Err(ThreadError::Closed);
        }
        Ok(())
    }
}
