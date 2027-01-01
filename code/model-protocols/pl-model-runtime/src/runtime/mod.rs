//! Model execution, physical session lifetime and Core adaptation.
pub use pl_model_types::{context::ContextContent, model::ModelError};

mod client;
mod clock;
mod compaction;
mod context;
mod host_call;
mod hosted;
pub use hosted::HostedTool;
mod attachments;
mod billing;
mod invocation;
mod invocation_context;
pub(crate) use pl_model_openai_wire::openai;
use pl_model_wire::provider_error;
mod responses_websocket;
mod run_budget;
mod session;
pub use run_budget::{RunBudget, RunBudgetExceeded};
mod summary;
pub(crate) mod transport;
pub use summary::{TextSummary, TextSummaryRequest};
pub(crate) mod transport_policy;
pub(crate) mod wire_capture;

pub use billing::{
    CommittedModelBillingInput, ModelAttemptBillingInput, ModelRecoveryDecision,
    ModelRecoveryStopReason, ModelSubAttemptReceipt, model_attempt_billing,
    model_committed_sub_attempt_billing, model_recovery_decision, model_saved_sub_attempt_receipt,
    model_sub_attempt_id, model_sub_attempt_receipt,
};
pub use client::{
    ModelInvocationGuard, ModelRequestAdmission, ModelRequestObserver, ModelRuntime,
    NativeCompactionCheckpoint, RemoteCompaction,
};
pub use clock::InferenceClock;
pub use invocation_context::ModelInvocationContext;
pub(crate) use invocation_context::StreamObserver;
pub use session::ModelSession;

pub use tokio_util::sync::CancellationToken;

pub use host_call::{ModelTurnClient, ModelTurnOptions, ModelTurnRequest};

mod cache_key;
pub(crate) mod current;
pub use cache_key::{PromptCacheScope, binding_cache_namespace};
pub use pl_model_types::model::CacheScopeId;

mod prompt_diagnostics;
pub use prompt_diagnostics::{
    PromptCacheInput, PromptPrefixChangedReason, ThreadPromptMetadata, ThreadPromptSnapshot,
    prompt_diagnostics,
};

mod thread_model;
pub use thread_model::migration;
pub(crate) use thread_model::progress as model_part_identity;
pub use thread_model::{
    LocationAttachment, ModelCallBinding, ModelFailureReceipt, ModelMemberReceipt,
    ModelMemberState, ModelRequestReceipt, ModelResponseReceipt, ThreadCompaction,
    ThreadCompactionDecision, ThreadCompactionOptions, ThreadCompactionStrategy, ThreadModel,
    ToolAttachment, attachment_content, decode_attachment, decode_location,
    location_attachment_content, migrate_legacy_compaction, model_failure_receipt,
    model_member_receipt, model_request_receipt, model_response_receipt,
};

pub use billing::{
    LegacyModelReceipt, LegacySubAttemptReceiptV1, SETTLEMENT_VERSION, decode_legacy_model_receipt,
    decode_legacy_sub_attempt_receipt,
};

impl ModelRuntime {
    /// Subscription-only admission must still check the bound registration.
    fn is_official_responses(&self) -> bool {
        self.model.spec.binding.api() == crate::protocol::WireApi::Responses
            && self.endpoint.is_openai_resource()
    }
}
