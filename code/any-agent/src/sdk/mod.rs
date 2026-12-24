//! Host-facing agent operations.
//!
//! The Owner uses one unbounded command FIFO. Enqueue is not acceptance: public operations await
//! their own receipts, which may describe acceptance or completion depending on the operation.
//! Hosts must bound concurrent producers before spawning tasks or copying payloads. Cloning a
//! handle does not impose a process memory limit. Reuse existing source-specific task slots, and
//! never retain a permit across a nested wait that needs the same permit to finish.
//!
//! For independent, reorderable submissions, use a nonzero host limit without spawning a task
//! for every input:
//!
//! ```no_run
//! use any_agent::thread::{AgentHost, ThreadError};
//! use any_agent::thread::input::{InputRecord, ThreadInput};
//! use futures::{stream, StreamExt, TryStreamExt};
//!
//! # async fn accept_independent(host: &AgentHost, inputs: Vec<ThreadInput>, host_limit: usize)
//! #     -> Result<Vec<InputRecord>, ThreadError> {
//! assert!(host_limit > 0);
//! let receipts = stream::iter(inputs)
//!     .map(|input| host.submit_input(input, None))
//!     .buffer_unordered(host_limit)
//!     .try_collect::<Vec<_>>()
//!     .await?;
//! # Ok(receipts)
//! # }
//! ```
//!
//! Submit ordered inputs serially per thread. For an unlimited input stream, acceptance alone is
//! not backpressure on accepted-but-unconsumed data: wait for consumption or completion at the
//! producer before replenishing it. Keep interactive steer independently available; do not lock
//! all submissions until a turn completes. Different IDs are reliable facts, never dropped or
//! merged to control memory. Apply the same concurrency limit before using `tokio::spawn`.

mod build_operation;
mod builder;
mod compaction;
mod model_target;
mod run;
mod state;

use tokio_util::sync::CancellationToken;

use crate::{
    context::{ContextContent, OpaquePayload},
    thread::{
        AgentHost, ContinuationOperation, ResumeRequest, RuntimeFact, ThreadError,
        current::CurrentError,
        inbox::ThreadMessage,
        input::{InputPurpose, InputRecord, ThreadInput},
        interactions::{InteractionRecord, InteractionResolution},
        permissions::{PermissionDecision, PermissionRecord, PermissionResolution},
    },
};

pub use build_operation::AgentBuildOperation;
pub use builder::{AgentBuildError, AgentBuilder, InstructionBlock, UnregisteredToolCleanup};
pub use compaction::{CompactionOptions, CompactionStrategy};
pub use model_target::ModelTarget;
pub use run::{Prompt, RunLimits, Turn, TurnStream, TurnStreamError, TurnStreamItem};
pub use state::AgentState;

/// Controls whether a message requests execution in addition to being added to the inbox.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WakePolicy {
    #[default]
    StoreOnly,
    WakeIfIdle,
}

/// Original admission identity of an inbox message, stable across duplicate deliveries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageReceipt {
    pub message_id: String,
    pub accepted_sequence: u64,
}

/// A shared handle to one agent's execution owner.
///
/// Clones address the same owner. Closing through any clone closes the agent for all clones.
#[derive(Debug, Clone)]
pub struct Agent {
    host: AgentHost,
    limits: RunLimits,
}

impl Agent {
    pub fn builder(target: impl Into<ModelTarget>) -> AgentBuilder {
        AgentBuilder::new(target)
    }

    /// Starts an empty owner with a private `pl-bus`. A host can install a model later using a runtime bundle.
    pub fn start_without_model(id: String) -> Result<Self, CurrentError> {
        AgentHost::start_current(id, None).map(|host| Self {
            host,
            limits: RunLimits::default(),
        })
    }

    /// Starts an empty owner attached to a caller-owned shared `pl-bus` (`owns_bus = false`).
    /// The owner retires only its own keys on close and never closes the shared bus.
    pub fn start_without_model_with_bus(
        id: String,
        bus: pl_bus::Bus,
    ) -> Result<Self, CurrentError> {
        AgentHost::start_current_with_bus(id, None, bus).map(|host| Self {
            host,
            limits: RunLimits::default(),
        })
    }

    /// Restores a paused owner with a private `pl-bus` without opening a model session or starting saved work.
    pub fn restore_without_model(state: AgentState) -> Result<Self, CurrentError> {
        AgentHost::restore_current(state.into_current(), None).map(|host| Self {
            host,
            limits: RunLimits::default(),
        })
    }

    /// Restores a paused owner attached to a caller-owned shared `pl-bus` (`owns_bus = false`)
    /// without opening a model session or starting saved work.
    /// The owner retires only its own keys on close and never closes the shared bus.
    pub fn restore_without_model_with_bus(
        state: AgentState,
        bus: pl_bus::Bus,
    ) -> Result<Self, CurrentError> {
        AgentHost::restore_current_with_bus(state.into_current(), None, bus).map(|host| Self {
            host,
            limits: RunLimits::default(),
        })
    }

    /// Restores a paused agent using the supplied frozen model target.
    pub async fn restore(
        state: AgentState,
        target: impl Into<ModelTarget>,
    ) -> Result<Self, AgentBuildError> {
        Self::builder(target).restore(state).await
    }

    pub fn host(&self) -> &AgentHost {
        &self.host
    }

    pub async fn export_state(&self) -> Result<AgentState, CurrentError> {
        self.host.export_state().await
    }

    /// Observes a new independent Turn. Work is submitted when the prompt is polled.
    pub fn prompt(&self, text: impl Into<String>) -> Prompt<'_> {
        Prompt::new(self, text.into())
    }

    /// Admits input for immediate execution or, during a Turn, for steering.
    ///
    /// The receipt means the Owner accepted the input, not that it was persisted or read by the
    /// model. Delivery commits at model admission; the answer commits only after final validation.
    /// An automatic step may rebuild its candidate once. During sampling, each ordinary request
    /// can be interrupted even after output starts. The next step in the same Turn waits for
    /// settlement and retains the interrupted assistant text. Providers may ignore cancellation.
    pub async fn submit(&self, text: impl Into<String>) -> Result<InputRecord, ThreadError> {
        self.submit_text(text.into(), InputPurpose::Message).await
    }

    pub async fn steer(&self, text: impl Into<String>) -> Result<InputRecord, ThreadError> {
        self.submit(text).await
    }

    /// Admits input for a separate Turn when the current Turn settles.
    pub async fn queue(&self, text: impl Into<String>) -> Result<InputRecord, ThreadError> {
        self.submit_text(text.into(), InputPurpose::Queued).await
    }

    /// Admits input and requests the owner to interrupt the active Turn before starting it.
    pub async fn interrupt_and_prompt(
        &self,
        text: impl Into<String>,
    ) -> Result<InputRecord, ThreadError> {
        self.submit_text(text.into(), InputPurpose::Interrupt).await
    }

    async fn submit_text(
        &self,
        text: String,
        purpose: InputPurpose,
    ) -> Result<InputRecord, ThreadError> {
        let payload = OpaquePayload::new("text/plain", 1, text.clone())
            .expect("constant text payload format and version");
        self.host
            .submit_input(
                ThreadInput {
                    id: uuid::Uuid::new_v4().to_string(),
                    purpose,
                    payload,
                    context: vec![ContextContent::Text { text: text.into() }],
                },
                Some(self.limits.driver_options()),
            )
            .await
    }

    pub async fn deliver_message(
        &self,
        message: ThreadMessage,
        wake: WakePolicy,
    ) -> Result<MessageReceipt, ThreadError> {
        self.host
            .deliver_with_limits(message, wake, self.limits)
            .await
    }

    /// Schedules a model-visible fact keyed by its source for the next eligible model step.
    pub async fn runtime_fact(
        &self,
        source_id: impl Into<String>,
        text: impl Into<String>,
    ) -> Result<(), ThreadError> {
        self.host
            .queue_runtime_facts(vec![runtime_fact(source_id, text)])
            .await
    }

    pub async fn resolve_permission(
        &self,
        request: &PermissionRecord,
        decision: PermissionDecision,
    ) -> Result<PermissionRecord, ThreadError> {
        self.host
            .resolve_execution_permission(PermissionResolution {
                id: request.id.clone(),
                expected_revision: request.revision,
                decision,
                payload: None,
            })
            .await
    }

    pub async fn resolve_interaction(
        &self,
        resolution: InteractionResolution,
    ) -> Result<InteractionRecord, ThreadError> {
        self.host.resolve_interaction(resolution).await
    }

    pub async fn pause(&self) -> Result<(), ThreadError> {
        self.host.pause_execution().await
    }

    /// Authorizes saved work using the current continuation token and a caller-stable operation ID.
    pub async fn resume(
        &self,
        request: ResumeRequest,
    ) -> Result<ContinuationOperation, ThreadError> {
        self.host
            .resume_execution(request, self.limits.driver_options())
            .await
    }

    pub async fn interrupt(&self, turn_id: &str) -> Result<bool, ThreadError> {
        self.host.interrupt_turn(Some(turn_id.to_owned())).await
    }

    pub async fn close(&self) -> Result<(), ThreadError> {
        self.host.close().await
    }
}

impl AgentHost {
    /// Delivers a message under its stable identity, with optional idle execution.
    pub async fn deliver_message(
        &self,
        message: ThreadMessage,
        wake: WakePolicy,
    ) -> Result<MessageReceipt, ThreadError> {
        self.deliver_with_limits(message, wake, RunLimits::default())
            .await
    }

    async fn deliver_with_limits(
        &self,
        message: ThreadMessage,
        wake: WakePolicy,
        limits: RunLimits,
    ) -> Result<MessageReceipt, ThreadError> {
        let message_id = message.id.clone();
        let accepted_sequence = match wake {
            WakePolicy::StoreOnly => self.send_message(message).await,
            WakePolicy::WakeIfIdle => {
                self.send_message_and_resume(message, limits.driver_options())
                    .await
            }
        }?;
        Ok(MessageReceipt {
            message_id,
            accepted_sequence,
        })
    }

    /// Captures current logical state without acknowledging any independent history handoff.
    pub async fn export_state(&self) -> Result<AgentState, CurrentError> {
        self.capture_current(CancellationToken::new())
            .await
            .map(AgentState::from)
    }
}

fn runtime_fact(source_id: impl Into<String>, text: impl Into<String>) -> RuntimeFact {
    RuntimeFact {
        source_id: source_id.into(),
        content: vec![ContextContent::Text {
            text: text.into().into(),
        }],
    }
}
