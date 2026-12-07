//! Transport-independent command discovery author.
use crate::process::{CommandProcessInfo, ProcessError};
use pl_agent_tool::typed::TypedTool;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::future::Future;

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListCommandsArgs {
    /// Match this command handle exactly.
    #[serde(default, deserialize_with = "crate::process::input::present")]
    pub pid: Option<String>,
    /// Restrict results to this execution domain.
    #[serde(default, deserialize_with = "crate::process::input::present")]
    pub domain: Option<String>,
    /// Show only starting or running commands. Defaults to including recent terminal commands.
    #[serde(default)]
    pub active_only: bool,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ListCommandsOutput {
    /// Visible commands. Each pid is a handle for proc.wait/read/write/close/kill.
    pub commands: Vec<CommandProcessInfo>,
}

/// Hosts supply their authorized, per-invocation view over already admitted commands.
pub trait CommandQuery: Send + Sync + 'static {
    type Context: Send + 'static;

    fn list_commands(
        &self,
        args: ListCommandsArgs,
        context: Self::Context,
    ) -> impl Future<Output = Result<Vec<CommandProcessInfo>, ProcessError>> + Send;
}

pub struct ListCommandsTool<Q>(Q);

impl<Q> ListCommandsTool<Q> {
    pub fn new(query: Q) -> Self {
        Self(query)
    }
}

impl<Q: CommandQuery> TypedTool for ListCommandsTool<Q> {
    const NAME: &'static str = "list_commands";
    const DESCRIPTION: &'static str = pl_agent_tool::checked_tool_description(
        "List commands opened by this agent and recover their process handles.\n\n\
         Results include running and recent terminal commands, subject to current domain access. \
         Pass activeOnly=true for starting or running commands only. Each pid can be passed to \
         proc.wait, proc.read, proc.write, proc.close or proc.kill in run_code. \
         The pid is an opaque handle, not an OS process ID.",
    );
    type Args = ListCommandsArgs;
    type Context = Q::Context;
    type Output = ListCommandsOutput;
    type Error = ProcessError;

    async fn execute(
        &self,
        args: Self::Args,
        context: Self::Context,
    ) -> Result<Self::Output, Self::Error> {
        Ok(ListCommandsOutput {
            commands: self.0.list_commands(args, context).await?,
        })
    }
}
