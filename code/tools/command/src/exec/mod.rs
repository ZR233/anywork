//! Standalone exec declaration, strict input validation and process orchestration.
mod definition;
mod input;
mod output;
pub use crate::process::input::ExecInputError;
pub use definition::{exec_definition, exec_definition_for_domains};
pub use input::{ExecInput, ValidatedExecInput, parse_and_validate_exec_input, valid_domain_id};
pub use output::ExecOutcome;

use crate::process::{CancellationToken, CommandOutputSnapshot, ProcessExecutor};
use pl_agent_tool::{Tool, ToolDefinition};
use std::marker::PhantomData;

/// Capability for this invocation's process owner.
pub struct ExecContext<P> {
    pub process: P,
    pub cancellation: CancellationToken,
}

#[derive(Debug)]
pub struct ExecResult {
    pub snapshot: CommandOutputSnapshot,
    pub requested_body_bytes: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum ExecError<E: std::error::Error + 'static> {
    #[error(transparent)]
    InvalidInput(#[from] ExecInputError),
    #[error(transparent)]
    Process(E),
}

#[derive(Debug)]
pub struct ExecTool<P> {
    definition: ToolDefinition,
    process: PhantomData<fn() -> P>,
}

impl<P> ExecTool<P> {
    /// The host passes its already-prepared declaration; no schema is rebuilt.
    pub fn new(definition: ToolDefinition) -> Self {
        Self {
            definition,
            process: PhantomData,
        }
    }
}

impl<P: ProcessExecutor> Tool for ExecTool<P> {
    type Input = String;
    type Context = ExecContext<P>;
    type Output = ExecResult;
    type Error = ExecError<P::Error>;

    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        raw: String,
        context: ExecContext<P>,
    ) -> Result<ExecResult, Self::Error> {
        let (request, requested_body_bytes) =
            parse_and_validate_exec_input(&raw)?.into_process_request(context.cancellation);
        let snapshot = context
            .process
            .run(request)
            .await
            .map_err(ExecError::Process)?;
        Ok(ExecResult {
            snapshot,
            requested_body_bytes,
        })
    }
}
