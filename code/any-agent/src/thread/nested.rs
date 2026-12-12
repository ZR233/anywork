//! Program invocations reuse the Owner's reliable admission and execution registry.
use super::*;
use crate::tool::opaque::{BindingExecution, ExecutionAuthority, ProcessAdmissionContext};

impl Owner {
    pub(super) fn begin_nested(
        &mut self,
        caller: String,
        authority: ExecutionAuthority,
        tool_id: String,
        arguments: OpaquePayload,
        cancellation: CancellationToken,
        spawned: bool,
    ) -> Result<task::TaskReceipt, ThreadError> {
        if self.interrupt.execution_is_sealed() {
            return Err(ThreadError::Closed);
        }
        self.ensure_program_caller(&caller, &authority)?;
        let parent = self
            .state
            .tasks
            .get(&caller)
            .ok_or(ThreadError::TaskAccessExpired)?
            .clone();
        let scope = self
            .nested_plans
            .get(&caller)
            .ok_or(ThreadError::TaskAccessExpired)?;
        let executor = scope
            .plan
            .nested_get(&tool_id)
            .filter(|tool| tool.remains_authorized(&self.tools))
            .ok_or(ThreadError::ToolPermissionRevoked)?
            .clone();
        let process = match (executor.execution(), spawned) {
            (BindingExecution::Awaited, false) => None,
            (BindingExecution::Process(admission), true) => {
                Some((admission.clone(), admission.validate(&arguments)?))
            }
            _ => return Err(ThreadError::InvalidExecutionMode),
        };
        let context = scope.context.clone();
        let model_projection = scope.model_projection.clone();
        let invocations = scope.invocations.clone();
        if cancellation.is_cancelled() {
            return Err(ThreadError::Cancelled);
        }
        if !self.storage_admission_ready() {
            return Err(ThreadError::StoragePressure);
        }
        let id = format!("nested:{}", uuid::Uuid::new_v4());
        let task_id = super::tool_execution::tool_output_operation(&id);
        self.pending.insert(
            id.clone(),
            PendingCall {
                context,
                model_projection,
                turn_id: parent.turn_id,
                call: crate::model::ModelToolCall {
                    call_id: id.clone(),
                    tool_id,
                    presentation_contract: executor.declaration().presentation_contract.clone(),
                    arguments,
                    rejection: None,
                },
                executor,
                parent_call_id: Some(parent.call_id),
                nested_plan: None,
                discovery_plan: None,
            },
        );
        let execution = (|| {
            self.reserve_tool_output(&id)
                .map_err(super::tool_admission::ToolStartError::into_thread_error)?;
            let preflight = (|| {
                let bootstrap = process
                    .map(|(admission, domain)| {
                        admission.reserve(
                            ProcessAdmissionContext {
                                thread_id: &self.id,
                                task_id: &task_id,
                            },
                            &domain,
                        )
                    })
                    .transpose()?;
                if cancellation.is_cancelled() {
                    return Err(ThreadError::Cancelled);
                }
                self.ensure_program_caller(&caller, &authority)?;
                let admission = match &bootstrap {
                    Some(bootstrap) => task::TaskAdmission {
                        kind: task::TaskKind::Process,
                        lifetime_owner: task::LifetimeOwner::Thread,
                        origin_program_id: Some(caller),
                        process_domain: Some(bootstrap.domain().to_owned()),
                        ..Default::default()
                    },
                    None => task::TaskAdmission {
                        lifetime_owner: task::LifetimeOwner::Program(caller.clone()),
                        origin_program_id: Some(caller),
                        ..Default::default()
                    },
                };
                Ok::<_, ThreadError>((admission, bootstrap))
            })();
            let (admission, bootstrap) = match preflight {
                Ok(preflight) => preflight,
                Err(error) => {
                    self.release_tool_admission(&id);
                    return Err(error);
                }
            };
            self.start_admitted_tool(id.clone(), cancellation, admission, bootstrap)
        })();
        match execution {
            Ok(execution) => {
                invocations
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(id.clone());
                self.background.push(execution);
                Ok(task::TaskReceipt {
                    id: task_id,
                    status: task::TaskStatus::Running,
                })
            }
            Err(error) => {
                self.pending.remove(&id);
                Err(error)
            }
        }
    }

    pub(super) fn ensure_program_caller(
        &self,
        caller: &str,
        authority: &ExecutionAuthority,
    ) -> Result<(), ThreadError> {
        if self.interrupt.is_closing() {
            return Err(ThreadError::Closed);
        }
        if !authority.may_call_nested() || !authority.remains_authorized(&self.tools) {
            return Err(ThreadError::ToolPermissionRevoked);
        }
        if !self.state.tasks.get(caller).is_some_and(|task| {
            task.kind == task::TaskKind::Program && task.status == task::TaskStatus::Running
        }) || self
            .executions
            .token(caller)
            .is_none_or(|token| token.is_cancelled())
        {
            return Err(ThreadError::TaskAccessExpired);
        }
        Ok(())
    }

    pub(super) fn authorize_process(
        &self,
        caller: &str,
        authority: &ExecutionAuthority,
        tool_id: &str,
    ) -> Result<(), ThreadError> {
        self.ensure_program_caller(caller, authority)?;
        let tool = self
            .nested_plans
            .get(caller)
            .and_then(|scope| scope.plan.nested_get(tool_id));
        if !tool.is_some_and(|tool| {
            matches!(tool.execution(), BindingExecution::Process(_))
                && tool.remains_authorized(&self.tools)
        }) {
            return Err(ThreadError::ToolPermissionRevoked);
        }
        Ok(())
    }

    /// A nested query may read through its live parent Program's frozen catalog. It cannot use
    /// this path to spawn, wait on, acknowledge or cancel Process tasks.
    pub(super) fn authorize_process_read(
        &self,
        caller: &str,
        authority: &ExecutionAuthority,
        tool_id: &str,
    ) -> Result<(), ThreadError> {
        let parent = self.state.tasks.get(caller).and_then(|task| {
            if let task::LifetimeOwner::Program(parent) = &task.lifetime_owner {
                Some(parent)
            } else {
                None
            }
        });
        let Some(parent) = parent else {
            return self.authorize_process(caller, authority, tool_id);
        };
        if self
            .executions
            .token(caller)
            .is_none_or(|token| token.is_cancelled())
        {
            return Err(ThreadError::TaskAccessExpired);
        }
        if !authority.remains_authorized(&self.tools) {
            return Err(ThreadError::ToolPermissionRevoked);
        }
        let scope = self
            .nested_plans
            .get(parent)
            .ok_or(ThreadError::TaskAccessExpired)?;
        self.authorize_process(parent, &scope.authority, tool_id)
    }
}
