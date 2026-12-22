//! Serial Thread ownership over protocol-independent model context and committed private material.

use std::sync::Arc;
#[cfg(test)]
use tokio::sync::mpsc;
use tokio::sync::{oneshot, watch};
mod accounting;
pub use accounting::model_committed_sub_attempt_billing;
mod admission;
pub use admission::TurnAdmissionHold;
mod api_stats;
pub use api_stats::{ApiAttemptOutcome, ApiFirstOutput, ApiStatsObservation, ApiTelemetrySink};
pub(crate) mod background;
mod cancellation;
pub mod cold;
mod command_queue;
pub mod context_preparation;
mod continuation;
pub use continuation::{
    ContinuationDisposition, ContinuationNotExecuted, ContinuationOperation, ContinuationRead,
    ResumeRequest,
};
pub mod current;
pub mod events;
mod execution;
pub mod extensions;
pub mod external;
mod facts;
pub mod history_sink;
pub mod inbox;
pub mod input;
pub mod interactions;
pub mod journal;
mod loop_events;
pub use loop_events::{
    LOOP_EVENT_RING_CAPACITY, LiveUpdate, LoopEventBatch, LoopEventSubscription,
    MAX_LOOP_EVENT_BATCH_BYTES,
};
mod observation;
pub use observation::{AgentCommittedEvent, AgentSnapshot, CommittedEvents, EventReadError};
mod observation_bus;
pub use observation_bus::{
    API_LIVE_CHANGED, ApiLiveCut, ApiLivePhase, ApiLiveSample, THREAD_LIVE_EVENTS,
    ThreadExecutionKey,
};
pub mod observe;
pub use observe::{
    DeliverySubscription, JoinCondition, Observation, ObservationQuery, ObservationReason,
    ObserveRequest, ObserveTarget, SettledTarget, TargetState,
};
mod owned_resource;
mod owner;
pub use owned_resource::ThreadResource;
pub mod permissions;
mod process_delivery;
mod runtime_bundle;
pub use runtime_bundle::{
    RuntimeApplication, RuntimeBinding, RuntimeBindingReader, RuntimeBundle, RuntimeBundleBase,
    RuntimeBundleReceipt, RuntimeBundleState, RuntimeModel, RuntimeTools,
};
mod subscription;
pub mod task;
pub(crate) mod task_access;
pub use task_access::{NestedToolDeclaration, ProcessObservation, ProcessWait, TaskAccess};
mod nested;
mod turn;
pub(crate) mod usage;
pub use events::CoreLiveEvent;
pub use journal::{ContextCompactionEvent, ContextCompactionOutcome, ThreadEffectBatch};
use owner::{Owner, PendingCall};
pub use subscription::ThreadSubscription;
use tokio_util::sync::CancellationToken;

use crate::context::{
    ContextContent, ContextRecord, ContextSnapshot, ContextSource, OpaquePayload,
};
use crate::model::{
    DynModelSession, ModelError, ModelRequest, ModelStepOutput, ModelToolDeclaration,
};

mod handle;
pub use handle::AgentHost;
use handle::{LoopEvent, OwnerCommand, UserCommand};
mod model_calls;
mod model_members;
mod model_step;
mod reconfiguration;
mod replacement;
mod tool_admission;
mod tool_execution;
mod types;
mod wake;
pub use model_calls::{ApiCallEventSink, ModelCallPort};
pub use types::*;
pub use wake::{WakeLease, WakeTicket};

#[cfg(test)]
mod native_tests;
