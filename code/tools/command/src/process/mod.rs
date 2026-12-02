//! Process-domain capabilities and immutable observations.
//!
//! The host owns admission, deadlines, process ownership and confirmed capture prefixes. These
//! interfaces neither create an owner nor equate cancellation with physical exit.
pub mod input;
mod observation;
pub mod output;
mod proc;
pub mod state;
pub use proc::*;

pub use observation::*;
pub use pl_output::TruncatedOutput;
pub use state::*;
pub use tokio_util::sync::CancellationToken;

use std::{error::Error, future::Future, path::PathBuf, time::Duration};

pub const MAX_MODEL_BODY_BYTES: usize = 64 * 1024;

/// A single process operation, before host admission establishes its deadline.
#[derive(Debug)]
pub struct ProcessRequest {
    pub command: String,
    /// False selects null-device stdin; true retains a writable pipe for proc.write.
    pub interactive: bool,
    pub cwd: Option<PathBuf>,
    pub domain: Option<String>,
    pub timeout: Option<Duration>,
    pub max_output_bytes: usize,
    pub cancellation: CancellationToken,
}

/// Restricted access to an existing process owner, not a tool-execution callback.
pub trait ProcessExecutor: Send + Sync + 'static {
    type Error: Error + Send + Sync + 'static;

    /// Return only after the original operation has exited and drained, including
    /// when cancellation was requested. Never restart it to recover output.
    fn run(
        &self,
        request: ProcessRequest,
    ) -> impl Future<Output = Result<CommandOutputSnapshot, Self::Error>> + Send;
}
