//! Binds the independent query author to the same authorized backend as proc.ps.
use super::ThreadProcessControl;
use crate::{
    command::{
        CommandProcessInfo, CommandProcessManager, ExecutorCommandBackend, ProcessError,
        ProcessErrorCode,
    },
    execution_domain::ThreadExecutionDomains,
};
use any_agent::thread::TaskAccess;
use pl_tool_command::list_commands::{CommandQuery, ListCommandsArgs, ListCommandsTool};
use std::sync::Arc;

pub struct ThreadCommandQuery {
    processes: Arc<CommandProcessManager<ExecutorCommandBackend>>,
    domains: Arc<ThreadExecutionDomains>,
}

impl ThreadCommandQuery {
    pub fn tool(
        processes: Arc<CommandProcessManager<ExecutorCommandBackend>>,
        domains: Arc<ThreadExecutionDomains>,
    ) -> ListCommandsTool<Self> {
        ListCommandsTool::new(Self { processes, domains })
    }
}

impl CommandQuery for ThreadCommandQuery {
    type Context = Option<TaskAccess>;

    async fn list_commands(
        &self,
        args: ListCommandsArgs,
        context: Self::Context,
    ) -> Result<Vec<CommandProcessInfo>, ProcessError> {
        let tasks = context.ok_or_else(|| {
            ProcessError::new(
                ProcessErrorCode::PermissionDenied,
                "command queries require the calling agent's Task access",
            )
        })?;
        ThreadProcessControl::new(self.processes.clone(), self.domains.clone(), tasks)
            .ps(&args)
            .await
    }
}
