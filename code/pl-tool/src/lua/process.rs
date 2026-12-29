//! Lua shapes for the authorized process backend.
use super::Host;
use crate::{
    command::{
        CommandProcessManager, ExecutorCommandBackend, ProcessEncoding,
        ProcessError as BackendError, ProcessReadOptions,
    },
    exec::{ThreadProcessControl, ThreadProcessWait, saved_command_resources},
    execution_domain::ThreadExecutionDomains,
};
use any_agent::{context::ContextContent, thread::ToolOutcome};
use pl_tool_command::list_commands::ListCommandsArgs;
use pl_tool_lua::{ProcessCall, ProcessError, ProcessOutput, ReadEncoding};
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub(super) struct ProcessBackend {
    manager: Arc<CommandProcessManager<ExecutorCommandBackend>>,
    domains: Arc<ThreadExecutionDomains>,
    resources: any_agent::context::ResourceAccess,
}

impl ProcessBackend {
    pub(super) fn new(
        manager: Arc<CommandProcessManager<ExecutorCommandBackend>>,
        domains: Arc<ThreadExecutionDomains>,
        resources: any_agent::context::ResourceAccess,
    ) -> Self {
        Self {
            manager,
            domains,
            resources,
        }
    }

    pub(super) async fn execute<'a>(
        &self,
        host: &'a Host,
        call: ProcessCall,
    ) -> Result<ProcessOutput<'a>, ProcessError> {
        let processes = ThreadProcessControl::new(
            self.manager.clone(),
            self.domains.clone(),
            host.tasks.clone(),
        )
        .with_resources(self.resources.clone());
        let wait_lifetime = call.wait_lifetime();
        let value = match call {
            ProcessCall::Ps {
                pid,
                domain,
                active_only,
            } => {
                let args = ListCommandsArgs {
                    pid,
                    domain,
                    active_only,
                };
                let result = processes.ps(&args).await.map_err(backend_error)?;
                if args.pid.is_some() {
                    let info = result.into_iter().next().ok_or_else(|| {
                        ProcessError::new("not_found", "process information is unavailable")
                    })?;
                    encode(info)?
                } else {
                    encode(result)?
                }
            }
            ProcessCall::Wait {
                pid,
                domain,
                timeout,
            } => {
                match processes
                    .wait_with_lifetime(
                        &pid,
                        domain.as_deref(),
                        timeout,
                        wait_lifetime.unwrap_or_default(),
                    )
                    .await
                    .map_err(backend_error)?
                {
                    ThreadProcessWait::Terminal {
                        result,
                        observation,
                    } => {
                        let value = encode(result)?;
                        let delivery = observation.delivery();
                        let output = &delivery.output;
                        // Compare the whole committed value, never text that happens
                        // to look like JSON or only a selection of process fields.
                        let forwards_result = matches!(delivery.outcome, ToolOutcome::Succeeded)
                            && output.data() == Some(&value)
                            && output
                                .content()
                                .iter()
                                .all(|part| matches!(part, ContextContent::Text { .. }));
                        let captures =
                            saved_command_resources(output.details()).map_err(|error| {
                                ProcessError::new("not_available", error.to_string())
                            })?;
                        let captures = captures
                            .into_iter()
                            .map(|reference| ContextContent::Resource { reference })
                            .collect::<Vec<_>>();
                        let content = output.content().to_vec();
                        let result = ProcessOutput::new(value);
                        let result = if forwards_result {
                            result.with_forwarded_process(pid)
                        } else {
                            result
                        };
                        return Ok(result.with_frame_observation(
                            observation.wait_lifetime(),
                            move |_, _| async move {
                                observation.observed().await.map_err(thread_error)?;
                                host.retain_resources(
                                    content.iter().chain(&captures),
                                    forwards_result,
                                );
                                Ok(())
                            },
                        ));
                    }
                    ThreadProcessWait::Timeout(result) => encode(result)?,
                }
            }
            ProcessCall::Kill { pid, domain } => {
                let cancellation = processes
                    .kill(&pid, domain.as_deref())
                    .await
                    .map_err(backend_error)?;
                json!({"id": pid, "cancellation": cancellation})
            }
            ProcessCall::Read {
                pid,
                domain,
                fd,
                cursor,
                limit,
                encoding,
            } => {
                let encoding = match encoding {
                    ReadEncoding::Utf8 => ProcessEncoding::Utf8,
                    ReadEncoding::Base64 => ProcessEncoding::Base64,
                };
                let options = ProcessReadOptions {
                    domain,
                    cursor: Some(cursor),
                    limit: Some(limit),
                    encoding: Some(encoding),
                };
                encode(
                    processes
                        .read(&pid, fd, options)
                        .await
                        .map_err(backend_error)?,
                )?
            }
            ProcessCall::Write { pid, domain, data } => encode(
                processes
                    .write(&pid, 0, &data, domain.as_deref(), host.cancellation.clone())
                    .await
                    .map_err(backend_error)?,
            )?,
            ProcessCall::Close { pid, domain } => encode(
                processes
                    .close(&pid, 0, domain.as_deref(), host.cancellation.clone())
                    .await
                    .map_err(backend_error)?,
            )?,
        };
        Ok(ProcessOutput::new(value))
    }
}

fn encode(value: impl Serialize) -> Result<Value, ProcessError> {
    serde_json::to_value(value)
        .map_err(|error| ProcessError::new("execution_failed", error.to_string()))
}

fn thread_error(error: any_agent::thread::ThreadError) -> ProcessError {
    ProcessError {
        diagnostic: error.tool_diagnostic(),
    }
}

fn backend_error(error: BackendError) -> ProcessError {
    let Value::String(code) = encode(error.code).expect("process error code serializes") else {
        unreachable!("process error code is a string");
    };
    ProcessError::new(code, error.message)
}
