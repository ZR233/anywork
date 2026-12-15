//! Protocol-independent dynamic tools and immutable execution plans.
use super::ToolOutput;
use crate::{
    context::OpaquePayload,
    model::{ModelToolDeclaration, ToolPresentationContract},
    thread::ThreadError,
};
use pl_agent_tool::{ToolDefinition, ToolDiagnostic, typed::ArgumentError};
use std::{collections::BTreeMap, sync::Arc};
use tokio_util::sync::CancellationToken;
mod process_admission;
pub use process_admission::{
    ProcessAdmission, ProcessAdmissionContext, ProcessAdmissionError, ProcessBootstrap,
};
mod retirement;
use retirement::{ExecutorLease, Executors};

/// Scope assigned by Thread; tools cannot choose their context role or call identity.
#[derive(Debug, Clone)]
pub struct CallContext {
    /// Invocation-only capabilities returned by the registered host policy.
    pub grant: super::execution_policy::ExecutionGrant,
    /// Immutable context actually admitted for the model request that produced this call.
    pub context: crate::context::ContextSnapshot,
    /// 工具开始执行时已提交的 Thread effect 序号；附加存储时 core 在调用工具前等待它持久化。
    pub history_fence: u64,
    /// Model-owned material frozen with the request that produced this call.
    pub model_projection: Option<OpaquePayload>,
    pub tasks: Option<crate::thread::TaskAccess>,
    pub thread_id: String,
    pub turn_id: String,
    pub call_id: String,
    pub cancellation: CancellationToken,
    pub extensions: Arc<BTreeMap<String, crate::thread::extensions::ExtensionRecord>>,
    /// Current authorized discovery candidates, provided only to a tool with discovery authority.
    pub catalog: Arc<[ToolCatalogEntry]>,
    pub extension_sequence: u64,
}

/// Read-only discovery material from the registry. Execution still requires a current grant.
#[derive(Debug, Clone)]
pub struct ToolCatalogEntry {
    pub(crate) instance_id: uuid::Uuid,
    pub(crate) document: ProgramCatalogEntry,
}

impl std::ops::Deref for ToolCatalogEntry {
    type Target = ProgramCatalogEntry;

    fn deref(&self) -> &Self::Target {
        &self.document
    }
}

/// Frozen Program declaration without instance identity or execution authority.
#[derive(Debug, Clone, PartialEq)]
pub struct ProgramCatalogEntry {
    pub declaration: Arc<ModelToolDeclaration>,
    pub exposure: ToolExposure,
    pub execution: ExecutionMode,
    pub documentation: ToolDocumentation,
    pub group: Arc<str>,
    pub(crate) required_review_report: bool,
}

/// Controls where the model learns a Program tool's interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolDocumentation {
    Resident,
    #[default]
    OnDemand,
}

impl ProgramCatalogEntry {
    pub(crate) fn excluded_by(&self, ids: &[String]) -> bool {
        can_exclude(self.exposure, self.required_review_report)
            && ids.contains(&self.declaration.tool_id)
    }
}

fn can_exclude(exposure: ToolExposure, required_review_report: bool) -> bool {
    !exposure.top_level() && !required_review_report
}

impl CallContext {
    /// Identity that core will assign if this call commits one interaction request.
    /// Computing it does not create an interaction or grant any control permission.
    pub fn interaction_id(&self) -> String {
        tool_interaction_id(&self.call_id)
    }

    /// Publishes the confirmed target of this running call as soon as routing is complete.
    pub async fn report_execution_metadata(
        &self,
        execution: crate::model::ToolExecutionMetadata,
    ) -> Result<(), ThreadError> {
        self.tasks
            .as_ref()
            .ok_or(ThreadError::TaskAccessDenied)?
            .report_execution_metadata(execution)
            .await
    }
}

/// Identity core assigns to an interaction produced by this tool call.
///
/// Computing an identity does not create a record or grant permission to resolve it.
pub fn tool_interaction_id(call_id: &str) -> String {
    format!("tool-interaction:{call_id}")
}

/// Returns the originating tool call identity for a core-minted tool interaction.
///
/// This only decodes the identity; callers must still verify the matching canonical record.
pub fn interaction_tool_call_id(interaction_id: &str) -> Option<&str> {
    interaction_id
        .strip_prefix("tool-interaction:")
        .filter(|call_id| !call_id.is_empty())
}

/// The single erased tool handle consumed by an Anywork Thread.
/// Parsing and model-visible declaration projection belong to the producer.
pub type RuntimeTool = pl_agent_tool::ToolHandle<OpaquePayload, CallContext, ToolOutput, ToolError>;

/// Whether a tool failure carries a program-checkable business outcome.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolFailureKind {
    #[default]
    Invocation,
    Operation,
}

/// Tool-specific failure retained with its original source.
#[derive(Debug, thiserror::Error, serde::Serialize, serde::Deserialize)]
#[error("{source}")]
pub struct ToolError {
    #[serde(default)]
    kind: ToolFailureKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    diagnostic: Option<Box<ToolDiagnostic>>,
    // The canonical output is serialized once by ToolDelivery; this copy is an execution lease.
    #[serde(skip)]
    observed_output: Option<Box<ToolOutput>>,
    #[source]
    #[serde(with = "crate::error_record::required")]
    pub source: Box<dyn std::error::Error + Send + Sync>,
}

impl ToolError {
    /// Stable error code used by the Native control envelopes.
    pub fn control_error_code(&self) -> &str {
        self.diagnostic
            .as_ref()
            .map_or("execution_failed", |diagnostic| diagnostic.code.as_str())
    }

    /// The same diagnostic is projected for every caller and retained with the receipt.
    pub fn diagnostic(&self) -> ToolDiagnostic {
        self.diagnostic
            .as_deref()
            .cloned()
            .unwrap_or_else(|| ToolDiagnostic::new("execution_failed", self.to_string()))
    }

    /// Preserves the producer's typed error at the dynamic tool boundary.
    pub fn new(source: impl std::error::Error + Send + Sync + 'static) -> Self {
        Self::from_boxed(Box::new(source))
    }

    /// Imports an erased domain error, preserving an existing ToolError and its observations.
    pub fn from_boxed(source: Box<dyn std::error::Error + Send + Sync>) -> Self {
        let source = match source.downcast::<Self>() {
            Ok(error) => return *error,
            Err(source) => source,
        };
        Self {
            kind: ToolFailureKind::Invocation,
            diagnostic: Some(Box::new(classify_failure(source.as_ref()))),
            observed_output: None,
            source,
        }
    }

    /// Records domain-owned public metadata while retaining the original error internally.
    pub fn with_diagnostic(mut self, diagnostic: ToolDiagnostic) -> Self {
        self.diagnostic = Some(Box::new(diagnostic));
        self
    }

    /// Retains a failed business outcome and its program data.
    pub fn operation(
        source: impl std::error::Error + Send + Sync + 'static,
        output: ToolOutput,
    ) -> Self {
        let mut error = Self::new(source).with_output(output);
        error.kind = ToolFailureKind::Operation;
        error
    }

    pub fn kind(&self) -> ToolFailureKind {
        self.kind
    }

    /// Attaches observed facts without granting any successful control or state transition.
    pub fn with_output(mut self, output: ToolOutput) -> Self {
        self.observed_output = Some(Box::new(output));
        self
    }

    /// Observed partial output, retained even when execution failed. It grants no control.
    pub fn observed_output(&self) -> Option<&ToolOutput> {
        self.observed_output.as_deref()
    }
}

fn classify_failure(source: &(dyn std::error::Error + 'static)) -> ToolDiagnostic {
    let message = source.to_string();
    let mut cause = Some(source);
    while let Some(error) = cause {
        if let Some(diagnostic) = error.downcast_ref::<ToolDiagnostic>() {
            return diagnostic.clone();
        }
        if let Some(error) = error.downcast_ref::<ToolError>() {
            return ToolDiagnostic {
                message,
                ..error.diagnostic()
            };
        }
        if let Some(error) = error.downcast_ref::<ThreadError>() {
            return ToolDiagnostic {
                message,
                ..error.tool_diagnostic()
            };
        }
        if let Some(error) = error.downcast_ref::<ArgumentError>() {
            let mut diagnostic = ToolDiagnostic::new("invalid_argument", message);
            diagnostic.path = match error {
                ArgumentError::Decode { path, .. } => Some(path.clone()),
                ArgumentError::Validation { path, .. } => path.clone(),
                _ => None,
            };
            diagnostic.suggestion = Some(
                match error {
                    ArgumentError::UnsupportedPayload { .. } => {
                        "Send the input using the reported format and version."
                    }
                    _ => {
                        "Check the tool's declared input schema and correct the rejected arguments."
                    }
                }
                .into(),
            );
            return diagnostic;
        }
        if let Some(error) = error.downcast_ref::<crate::control::ControlInputError>() {
            let code = match error {
                crate::control::ControlInputError::InvalidArgument => "invalid_argument",
                crate::control::ControlInputError::StaleCursor => "stale_cursor",
            };
            return ToolDiagnostic::new(code, message);
        }
        cause = error.source();
    }
    ToolDiagnostic::new("execution_failed", message)
}

/// Validated registration materials that do not own a tool instance.
#[derive(Debug)]
pub struct PreparedRegistration {
    id: String,
    definition: ToolDefinition,
    allow_programmatic: bool,
}

impl PreparedRegistration {
    /// Transfers one already erased instance into the Thread registration.
    #[must_use]
    pub fn attach(self, tool: RuntimeTool) -> Registration {
        Registration {
            binding: FrozenTool {
                instance_id: uuid::Uuid::new_v4(),
                execution_policy: None,
                authorization: None,
                declaration: Arc::new(ModelToolDeclaration {
                    tool_id: self.id,
                    definition: self.definition,
                    allow_programmatic: self.allow_programmatic,
                    presentation_contract: Some(ToolPresentationContract::generic()),
                }),
                executor: ExecutorLease::new(tool),
                capabilities: ToolCapabilities::default(),
                exposure: ToolExposure::default(),
                documentation: ToolDocumentation::default(),
                group: "builtin".into(),
                execution: BindingExecution::Awaited,
                review_report: None,
            },
        }
    }
}

/// A declaration and fresh executor transferred into exactly one Thread registry.
/// Physical services may be shared explicitly inside the tool through service leases.
#[derive(Debug)]
pub struct Registration {
    binding: FrozenTool,
}

/// A transfer lease keeps rejected batches available even when the mailbox drops a message.
#[derive(Debug, Clone)]
pub(crate) struct RegistrationBatch(Arc<std::sync::Mutex<Option<Vec<Registration>>>>);
impl RegistrationBatch {
    pub(crate) fn new(tools: Vec<Registration>) -> Self {
        Self(Arc::new(std::sync::Mutex::new(Some(tools))))
    }
    pub(crate) fn take(&self) -> Option<Vec<Registration>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }
}

/// Failed cleanup of tools rejected before installation; retains the exact instances for retry.
#[derive(Debug, thiserror::Error)]
#[error("Thread rejected tool registration; candidate cleanup failed: {source}")]
pub struct RejectedTools {
    rejection: Option<Box<crate::thread::ThreadError>>,
    #[source]
    source: Arc<ToolError>,
    resources: Box<ToolManager>,
}
impl RejectedTools {
    /// Original registration refusal, preserved independently of the cleanup failure.
    pub fn rejection(&self) -> Option<&crate::thread::ThreadError> {
        self.rejection.as_deref()
    }

    pub(crate) fn with_rejection(mut self, rejection: crate::thread::ThreadError) -> Self {
        self.rejection = Some(Box::new(rejection));
        self
    }

    /// Retries only the unfinished closes on the original rejected batch.
    /// # Errors
    /// Preserves the next failed close and retains all unfinished owners.
    pub async fn retry_close(&mut self) -> Result<(), Arc<ToolError>> {
        self.resources.close().await.map_err(|error| {
            self.source = Arc::new(error);
            self.source.clone()
        })
    }
}

/// Cleans up original resources for a caller that has relinquished its result.
/// The task retains ownership until close succeeds or its runtime shuts down.
pub(crate) async fn retry_abandoned_close<T: Send, E: std::fmt::Display + Send>(
    resource: &str,
    owner: &mut T,
    mut close: impl for<'a> FnMut(&'a mut T) -> futures::future::BoxFuture<'a, Result<(), E>> + Send,
) {
    let mut delay = std::time::Duration::from_millis(100);
    while let Err(error) = close(owner).await {
        tracing::error!(%resource, %error, ?delay, "abandoned resource close failed, retrying");
        tokio::time::sleep(delay).await;
        delay = (delay * 2).min(std::time::Duration::from_secs(30));
    }
}

pub(crate) async fn close_rejected(tools: Vec<Registration>) -> Result<(), RejectedTools> {
    let mut resources = ToolManager::default();
    resources.retain_candidates(&tools);
    drop(tools);
    resources.close().await.map_err(|source| RejectedTools {
        rejection: None,
        source: Arc::new(source),
        resources: Box::new(resources),
    })
}

pub(crate) struct TaskPermissions {
    pub(crate) authorization: Option<ToolAuthorization>,
    pub(crate) cancel: bool,
}

/// Opaque, non-secret identity of a host authorization policy. It is never part of model declarations.
#[derive(Debug, Clone)]
pub struct ToolAuthorization(
    Arc<AuthorizationIdentity>,
    Arc<std::sync::atomic::AtomicBool>,
);

#[derive(Debug)]
enum AuthorizationIdentity {
    Named(Arc<str>),
    Unique,
    Scoped {
        parent: ToolAuthorization,
        revision: u64,
    },
    Guarded {
        parent: ToolAuthorization,
        guard: ToolAuthorization,
    },
}

impl PartialEq for ToolAuthorization {
    fn eq(&self, other: &Self) -> bool {
        if Arc::ptr_eq(&self.0, &other.0) {
            return true;
        }
        match (self.0.as_ref(), other.0.as_ref()) {
            (AuthorizationIdentity::Named(left), AuthorizationIdentity::Named(right)) => {
                left == right
            }
            (
                AuthorizationIdentity::Scoped {
                    parent: left,
                    revision: left_revision,
                },
                AuthorizationIdentity::Scoped {
                    parent: right,
                    revision: right_revision,
                },
            ) => left == right && left_revision == right_revision,
            (
                AuthorizationIdentity::Guarded {
                    parent: left,
                    guard: left_guard,
                },
                AuthorizationIdentity::Guarded {
                    parent: right,
                    guard: right_guard,
                },
            ) => left == right && left_guard == right_guard,
            (AuthorizationIdentity::Unique, _)
            | (AuthorizationIdentity::Named(_), _)
            | (AuthorizationIdentity::Scoped { .. }, _)
            | (AuthorizationIdentity::Guarded { .. }, _) => false,
        }
    }
}
impl Eq for ToolAuthorization {}

impl ToolAuthorization {
    fn from_identity(identity: AuthorizationIdentity) -> Self {
        Self(
            Arc::new(identity),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        )
    }

    /// The host must change this identity when an earlier policy must no longer authorize new execution.
    pub fn new(identity: impl Into<Arc<str>>) -> Self {
        Self::from_identity(AuthorizationIdentity::Named(identity.into()))
    }
    /// Creates a process-local authority whose clones retain the same identity without counters or addresses.
    pub fn unique() -> Self {
        Self::from_identity(AuthorizationIdentity::Unique)
    }
    /// Binds a revision to this authority; equal revisions from other authorities remain distinct.
    pub fn scoped(&self, revision: u64) -> Self {
        Self::from_identity(AuthorizationIdentity::Scoped {
            parent: self.clone(),
            revision,
        })
    }

    /// Constrains this identity to another host authority's validity without changing either.
    pub fn guarded_by(&self, guard: &Self) -> Self {
        Self::from_identity(AuthorizationIdentity::Guarded {
            parent: self.clone(),
            guard: guard.clone(),
        })
    }

    /// Permanently revokes this instance and authorities derived from it. Identity equality
    /// remains stable; callers must also check [`Self::is_active`] at admission boundaries.
    /// This does not cancel external work already accepted under the authority.
    pub fn revoke(&self) {
        self.1.store(true, std::sync::atomic::Ordering::Release);
    }

    /// Whether this authority and all authorities constraining it remain valid.
    pub fn is_active(&self) -> bool {
        if self.1.load(std::sync::atomic::Ordering::Acquire) {
            return false;
        }
        match self.0.as_ref() {
            AuthorizationIdentity::Named(_) | AuthorizationIdentity::Unique => true,
            AuthorizationIdentity::Scoped { parent, .. } => parent.is_active(),
            AuthorizationIdentity::Guarded { parent, guard } => {
                parent.is_active() && guard.is_active()
            }
        }
    }

    /// Whether both values are clones of the same authority, including its revocation state.
    /// Equal named or scoped identities created independently are not interchangeable guards.
    pub fn same_instance(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Framework permissions carried by a tool, independent of routing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ToolCapabilities {
    update_extensions: bool,
    request_interaction: bool,
    cancel_tasks: bool,
    call_nested: bool,
    end_turn: bool,
    wake_timer: bool,
}

impl ToolCapabilities {
    fn retains(self, frozen: Self) -> bool {
        (!frozen.update_extensions || self.update_extensions)
            && (!frozen.request_interaction || self.request_interaction)
            && (!frozen.cancel_tasks || self.cancel_tasks)
            && (!frozen.call_nested || self.call_nested)
            && (!frozen.end_turn || self.end_turn)
            && (!frozen.wake_timer || self.wake_timer)
    }
}

/// Model controls are reserved for the Native runtime. Program tools are available to Lua.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolExposure {
    Control,
    Program { parallel: bool },
}

impl Default for ToolExposure {
    fn default() -> Self {
        Self::Program { parallel: false }
    }
}

impl ToolExposure {
    fn top_level(self) -> bool {
        self == Self::Control
    }

    fn nested_parallel(self) -> Option<bool> {
        match self {
            Self::Control => None,
            Self::Program { parallel } => Some(parallel),
        }
    }
}

/// Invocation behavior fixed by the host registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ExecutionMode {
    Inline,
    Awaited,
    Spawned,
}

#[derive(Debug, Clone)]
pub(crate) enum BindingExecution {
    Inline,
    Awaited,
    Program(fn(&OpaquePayload) -> Result<crate::control::ProgramTiming, ToolError>),
    Process(ProcessAdmission),
}

impl BindingExecution {
    fn mode(&self) -> ExecutionMode {
        match self {
            Self::Inline => ExecutionMode::Inline,
            Self::Awaited => ExecutionMode::Awaited,
            Self::Program(_) | Self::Process(_) => ExecutionMode::Spawned,
        }
    }
}

/// Internal execution lease: only the owning Thread can freeze or clone it.
#[derive(Debug, Clone)]
pub(crate) struct FrozenTool {
    // Allocated on registration, shared by every frozen Step for that instance.
    instance_id: uuid::Uuid,
    execution_policy: Option<super::execution_policy::ExecutionPolicyHandle>,
    authorization: Option<ToolAuthorization>,
    declaration: Arc<ModelToolDeclaration>,
    executor: ExecutorLease,
    capabilities: ToolCapabilities,
    exposure: ToolExposure,
    documentation: ToolDocumentation,
    group: Arc<str>,
    execution: BindingExecution,
    review_report: Option<fn(&ToolOutput) -> bool>,
}
/// Non-owning execution authority; retaining a call capability cannot retain its executor.
#[derive(Debug, Clone)]
pub(crate) struct ExecutionAuthority {
    tool_id: String,
    authorization: Option<ToolAuthorization>,
    execution_policy: Option<super::execution_policy::PolicyIdentity>,
    capabilities: ToolCapabilities,
    exposure: ToolExposure,
    execution: ExecutionMode,
}
impl ExecutionAuthority {
    pub(crate) fn may_request_interaction(&self) -> bool {
        self.capabilities.request_interaction
    }
    pub(crate) fn may_call_nested(&self) -> bool {
        self.capabilities.call_nested
    }
    pub(crate) fn remains_authorized(&self, manager: &ToolManager) -> bool {
        self.matches_registration(manager.tools.get(&self.tool_id))
    }

    fn matches_registration(&self, current: Option<&FrozenTool>) -> bool {
        current.is_some_and(|current| {
            authorization_active(self.authorization.as_ref())
                && authorization_active(current.authorization.as_ref())
                && self.authorization == current.authorization
                && match (&self.execution_policy, &current.execution_policy) {
                    (None, None) => true,
                    (Some(identity), Some(policy)) => identity.matches(policy),
                    (None, Some(_)) | (Some(_), None) => false,
                }
                && current.capabilities.retains(self.capabilities)
                && current.exposure == self.exposure
                && current.execution.mode() == self.execution
        })
    }
}

impl Registration {
    /// Sets the parallel capability for a Program registration.
    pub fn with_exposure(mut self, exposure: ToolExposure) -> Self {
        self.binding.exposure = exposure;
        self
    }

    pub fn exposure(&self) -> ToolExposure {
        self.binding.exposure
    }

    /// Descriptive group in the frozen directory. Does not change identity or authorization.
    #[must_use]
    pub fn with_group(mut self, group: impl Into<Arc<str>>) -> Self {
        self.binding.group = group.into();
        self
    }

    /// Selects model documentation visibility for a Program tool.
    #[must_use]
    pub fn with_documentation(mut self, documentation: ToolDocumentation) -> Self {
        self.binding.documentation = documentation;
        self
    }

    pub fn documentation(&self) -> ToolDocumentation {
        match self.binding.exposure {
            ToolExposure::Control => ToolDocumentation::OnDemand,
            _ => self.binding.documentation,
        }
    }

    pub fn execution_mode(&self) -> ExecutionMode {
        self.binding.execution.mode()
    }

    /// Registers the synchronous admission for a detached Process author.
    pub fn with_process_spawn(mut self, admission: ProcessAdmission) -> Self {
        self.binding.execution = BindingExecution::Process(admission);
        self
    }

    pub(crate) fn into_inline_control(mut self) -> Self {
        self.binding.exposure = ToolExposure::Control;
        self.binding.execution = BindingExecution::Inline;
        self
    }

    pub(crate) fn into_program_control(
        mut self,
        validate: fn(&OpaquePayload) -> Result<crate::control::ProgramTiming, ToolError>,
    ) -> Result<Self, RegistryError> {
        if self.tool_id() != "run_code" || self.declaration().definition.name() != "run_code" {
            return Err(RegistryError::InvalidControl(self.tool_id().to_owned()));
        }
        self.binding.exposure = ToolExposure::Control;
        self.binding.execution = BindingExecution::Program(validate);
        self.binding.capabilities.call_nested = true;
        Ok(self)
    }

    pub fn declaration(&self) -> &ModelToolDeclaration {
        &self.binding.declaration
    }
    /// Whether this registration's capabilities and scheduling allow a nested entry point.
    pub fn permits_nesting(&self) -> bool {
        self.binding.permits_nesting()
    }
    /// Stable routing identity for host-owned policy and catalog assembly.
    pub fn tool_id(&self) -> &str {
        &self.binding.declaration.tool_id
    }

    /// Requires host authorization before this executor runs; declaration bytes remain unchanged.
    pub fn with_execution_policy(
        mut self,
        policy: super::execution_policy::ExecutionPolicyHandle,
    ) -> Self {
        self.binding.execution_policy = Some(policy);
        self
    }

    /// Associates host policy identity with execution, independently from declaration bytes and reconnects.
    pub fn with_authorization(mut self, authorization: ToolAuthorization) -> Self {
        self.binding.authorization = Some(authorization);
        self
    }

    /// Restricts existing execution authority to the lifetime of a host binding.
    pub fn guard_authorization(mut self, guard: &ToolAuthorization) -> Self {
        self.binding.authorization = Some(match self.binding.authorization {
            Some(authority) => authority.guarded_by(guard),
            None => guard.clone(),
        });
        self
    }

    /// Grants cancellation of Program tasks to the framework task control.
    pub(crate) fn with_task_cancellation(mut self) -> Self {
        self.binding.capabilities.cancel_tasks = true;
        self
    }

    /// Grants explicit Turn ending to the framework `return_control_now` control.
    pub(crate) fn with_turn_ending(mut self) -> Self {
        self.binding.capabilities.end_turn = true;
        self
    }

    /// Grants ephemeral timer scheduling to the framework `wait` control.
    pub(crate) fn with_wake_timer(mut self) -> Self {
        self.binding.capabilities.wake_timer = true;
        self
    }

    /// Requires a valid report from this Program-only author before the review Turn ends.
    /// The host validator reads the producer's committed result format.
    pub fn with_required_review_report(mut self, validate: fn(&ToolOutput) -> bool) -> Self {
        self.binding.review_report = Some(validate);
        self
    }

    /// Grants authority to suspend this invocation for a host interaction.
    pub fn with_interactions(mut self) -> Self {
        self.binding.capabilities.request_interaction = true;
        self
    }

    /// Grants extension compare-and-swap through the serialized Owner.
    pub fn with_extension_updates(mut self) -> Self {
        self.binding.capabilities.update_extensions = true;
        self
    }

    /// Prepares a model declaration before transferring any tool resources.
    ///
    /// # Errors
    /// Rejects empty stable tool identities.
    pub fn prepare(
        id: String,
        definition: ToolDefinition,
        allow_programmatic: bool,
    ) -> Result<PreparedRegistration, RegistryError> {
        if id.is_empty() {
            return Err(RegistryError::EmptyIdentity);
        }
        Ok(PreparedRegistration {
            id,
            definition,
            allow_programmatic,
        })
    }

    /// Freezes the current presentation contract independently of execution authority.
    #[must_use]
    pub fn with_presentation_contract(mut self, contract: ToolPresentationContract) -> Self {
        Arc::make_mut(&mut self.binding.declaration).presentation_contract = Some(contract);
        self
    }
}

impl FrozenTool {
    fn program_document(&self) -> ProgramCatalogEntry {
        ProgramCatalogEntry {
            declaration: self.declaration.clone(),
            exposure: self.exposure,
            execution: self.execution.mode(),
            documentation: self.documentation,
            group: self.group.clone(),
            required_review_report: self.review_report.is_some(),
        }
    }

    fn permits_nesting(&self) -> bool {
        matches!(
            self.execution,
            BindingExecution::Awaited | BindingExecution::Process(_)
        )
    }

    fn nested_parallel(&self) -> Option<bool> {
        self.exposure
            .nested_parallel()
            .filter(|_| self.permits_nesting())
    }
    pub(crate) fn declaration(&self) -> &ModelToolDeclaration {
        &self.declaration
    }
    pub(crate) fn may_call_nested(&self) -> bool {
        self.capabilities.call_nested
    }
    pub(crate) fn may_discover(&self) -> bool {
        self.exposure == ToolExposure::Control
            && self.declaration.tool_id == crate::control::api::NAME
    }
    fn authorization_active(&self) -> bool {
        authorization_active(self.authorization.as_ref())
    }

    pub(crate) fn remains_authorized(&self, manager: &ToolManager) -> bool {
        self.authority().remains_authorized(manager)
    }

    pub(crate) fn authority(&self) -> ExecutionAuthority {
        ExecutionAuthority {
            tool_id: self.declaration.tool_id.clone(),
            authorization: self.authorization.clone(),
            execution_policy: self
                .execution_policy
                .as_ref()
                .map(super::execution_policy::ExecutionPolicyHandle::identity),
            capabilities: self.capabilities,
            exposure: self.exposure,
            execution: self.execution.mode(),
        }
    }

    pub(crate) fn task_permissions(&self) -> TaskPermissions {
        TaskPermissions {
            authorization: self.authorization.clone(),
            cancel: self.capabilities.cancel_tasks,
        }
    }
    pub(crate) fn execution(&self) -> &BindingExecution {
        &self.execution
    }

    pub(crate) fn execution_mode(&self) -> ExecutionMode {
        self.execution.mode()
    }

    pub(crate) fn accepts_review_report(&self, output: &ToolOutput) -> bool {
        self.review_report.is_some_and(|validate| {
            crate::error_record::catch_sync_boundary("review report validation", || {
                validate(output)
            })
            .unwrap_or(false)
        })
    }

    pub(crate) fn validate_control(&self, output: &ToolOutput) -> Result<(), ToolError> {
        if matches!(output.control(), super::ToolControl::SkipRemaining(_))
            || (output.control() == super::ToolControl::EndTurn && !self.capabilities.end_turn)
            || (output.has_wake_timer() && !self.capabilities.wake_timer)
            || (!output.extension_mutations().is_empty() && !self.capabilities.update_extensions)
            || !output.revealed_tools().is_empty()
            || (output.control() == super::ToolControl::AwaitInteraction
                && !self.capabilities.request_interaction)
            || ((output.control() == super::ToolControl::AwaitInteraction)
                != output.interaction().is_some())
        {
            Err(ToolError::new(ControlDenied))
        } else {
            Ok(())
        }
    }

    pub(crate) async fn execute(
        &self,
        input: OpaquePayload,
        mut context: CallContext,
        cold: Option<crate::thread::cold::StorageHandle>,
        cold_error: Option<Arc<crate::thread::cold::ColdStoreError>>,
        discovery: Option<DiscoveryPlan>,
        bootstrap: Option<ProcessBootstrap>,
    ) -> Result<ToolOutput, ToolError> {
        crate::error_record::catch_boundary("tool execution", async {
            if context.cancellation.is_cancelled() {
                return Err(ToolError::new(crate::thread::ThreadError::Cancelled));
            }
            if !self.authorization_active() {
                return Err(ToolError::new(
                    crate::thread::ThreadError::ToolPermissionRevoked,
                ));
            }
            context.grant = match &self.execution_policy {
                Some(policy) => policy.authorize(&input, &context).await?,
                None => Default::default(),
            };
            if let Some(access) = &context.tasks {
                if bootstrap.is_some() {
                    access
                        .wait_process_durable(context.history_fence)
                        .await
                        .map_err(ToolError::new)?;
                }
                context.catalog = access
                    .validate_execution_with_discovery(discovery)
                    .await
                    .map_err(ToolError::new)?;
            }
            if context.cancellation.is_cancelled() {
                return Err(ToolError::new(crate::thread::ThreadError::Cancelled));
            }
            // The task-start effect was admitted by the owner before this future was created.
            // Every executor, including a dynamically registered one, crosses the same fixed
            // durability fence before it can perform an external side effect.
            if let Some(error) = cold_error {
                return Err(fence_error(cold.as_ref(), &context.thread_id, error));
            }
            if context.cancellation.is_cancelled() {
                return Err(ToolError::new(crate::thread::ThreadError::Cancelled));
            }
            if !self.authorization_active() {
                return Err(ToolError::new(
                    crate::thread::ThreadError::ToolPermissionRevoked,
                ));
            }
            let _reservation = match bootstrap {
                Some(bootstrap) => Some(
                    context
                        .tasks
                        .as_mut()
                        .ok_or_else(|| ToolError::new(ThreadError::InvalidIdentity))?
                        .offer_process_bootstrap(bootstrap),
                ),
                None => None,
            };
            self.executor.execute(input, context).await
        })
        .await
        .map_err(ToolError::new)?
    }
}

fn authorization_active(authorization: Option<&ToolAuthorization>) -> bool {
    authorization.is_none_or(ToolAuthorization::is_active)
}

fn fence_error(
    store: Option<&crate::thread::cold::StorageHandle>,
    thread_id: &str,
    error: Arc<crate::thread::cold::ColdStoreError>,
) -> ToolError {
    use crate::thread::cold::{OutputStorageFault, StorageFaultKind};

    let kind = store.and_then(|store| store.pressure(thread_id).fault);
    if kind == Some(StorageFaultKind::QueueFull) {
        // Queue pressure is transient and already tracked by the owner. Do not turn it into a
        // local hard fault that demands an explicit resume after the queue drains.
        ToolError::new(crate::thread::ThreadError::Storage(error))
    } else {
        ToolError::new(OutputStorageFault::new(
            kind.unwrap_or(StorageFaultKind::WriteFailed),
            error,
        ))
    }
}

#[derive(Debug, thiserror::Error)]
#[error("tool returned framework control without registered authority")]
struct ControlDenied;

#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    #[error("tool identity is empty")]
    EmptyIdentity,
    #[error("unknown tool identity: {0}")]
    UnknownIdentity(String),
    #[error("duplicate tool identity in registration batch: {0}")]
    DuplicateIdentity(String),
    #[error("invalid Native control registration: {0}")]
    InvalidControl(String),
    #[error("tool does not permit nested exposure: {0}")]
    NestedExposureDenied(String),
}

/// Validated replacement for a Thread's executable declarations.
#[derive(Debug)]
pub(crate) struct PreparedTools(BTreeMap<String, FrozenTool>);

impl PreparedTools {
    pub(crate) fn new(registrations: &[Registration]) -> Result<Self, crate::thread::ThreadError> {
        let mut tools = BTreeMap::new();
        for registration in registrations {
            if !registration.binding.authorization_active() {
                return Err(crate::thread::ThreadError::ToolPermissionRevoked);
            }
            let id = registration.binding.declaration.tool_id.clone();
            let tool = &registration.binding;
            let valid = (tool.review_report.is_none()
                || id == crate::control::submit_report::TOOL_SUBMIT_REPORT)
                && match tool.exposure {
                    ToolExposure::Control => {
                        id == tool.declaration.definition.name()
                            && match tool.execution {
                                BindingExecution::Inline => {
                                    matches!(
                                        id.as_str(),
                                        "task" | crate::control::api::NAME | "wait" | crate::control::return_control_now::TOOL_RETURN_CONTROL_NOW
                                    )
                                }
                                BindingExecution::Program(_) => id == "run_code",
                                _ => false,
                            }
                    }
                    ToolExposure::Program { .. } => {
                        !matches!(
                            id.as_str(),
                            "run_code"
                                | "task"
                                | crate::control::api::NAME
                                | "wait"
                                | crate::control::return_control_now::TOOL_RETURN_CONTROL_NOW
                        ) && tool.permits_nesting()
                    }
                };
            if !valid {
                return Err(RegistryError::InvalidControl(id).into());
            }
            if tools
                .insert(id.clone(), registration.binding.clone())
                .is_some()
            {
                return Err(RegistryError::DuplicateIdentity(id).into());
            }
        }
        Ok(Self(tools))
    }

    pub(crate) fn authorizes(&self, authority: &ExecutionAuthority) -> bool {
        authority.matches_registration(self.0.get(&authority.tool_id))
    }

    pub(crate) fn is_authorized(&self) -> bool {
        self.0.values().all(FrozenTool::authorization_active)
    }

    pub(crate) fn retire(self, manager: &mut ToolManager) {
        for (id, tool) in self.0 {
            manager.executors.retain(&id, &tool.executor);
        }
    }
}

/// Thread-local registry; no global scope or inherited mutable tool instances.
#[derive(Debug, Default)]
pub(crate) struct ToolManager {
    tools: BTreeMap<String, FrozenTool>,
    executors: Executors,
}
impl ToolManager {
    pub(crate) fn permits_task_cancellation(
        &self,
        id: &str,
        authorization: Option<&ToolAuthorization>,
    ) -> bool {
        self.tools.get(id).is_some_and(|tool| {
            tool.capabilities.cancel_tasks
                && tool.authorization_active()
                && authorization_active(authorization)
                && tool.authorization.as_ref() == authorization
        })
    }

    /// Takes lifecycle ownership before validating a candidate registry transaction.
    pub(crate) fn retain_candidates(&mut self, registrations: &[Registration]) {
        for registration in registrations {
            self.executors.retain(
                &registration.binding.declaration.tool_id,
                &registration.binding.executor,
            );
        }
    }

    pub(crate) fn replace(
        &mut self,
        registrations: Vec<Registration>,
    ) -> Result<(), crate::thread::ThreadError> {
        self.retain_candidates(&registrations);
        self.install(PreparedTools::new(&registrations)?);
        Ok(())
    }

    pub(crate) fn install(&mut self, PreparedTools(tools): PreparedTools) {
        for (id, tool) in &tools {
            self.executors.retain(id, &tool.executor);
        }
        self.tools = tools;
    }

    pub(crate) fn retire_revoked(&mut self) -> bool {
        let previous = self.tools.len();
        self.tools.retain(|_, tool| tool.authorization_active());
        previous != self.tools.len()
    }

    pub(crate) async fn close(&mut self) -> Result<(), ToolError> {
        self.tools.clear();
        self.executors.close().await
    }

    pub(crate) fn poll_cleanup(&mut self) -> bool {
        self.executors.poll_ready()
    }
    pub(crate) fn retry_cleanup(&mut self) {
        self.executors.retry_failed();
    }
    pub(crate) fn has_cleanup(&self) -> bool {
        self.executors.has_pending()
    }
    pub(crate) async fn next_cleanup(&mut self) {
        self.executors.next().await;
    }
    pub(crate) fn cleanup_state(&self) -> crate::thread::ToolCleanupState {
        self.executors
            .state(self.tools.values().map(|tool| &tool.executor))
    }

    pub(crate) fn requires_review_report(&self) -> bool {
        self.tools
            .get(crate::control::submit_report::TOOL_SUBMIT_REPORT)
            .is_some_and(|tool| tool.review_report.is_some() && tool.authorization_active())
    }

    pub(crate) fn freeze(&self) -> ToolPlan {
        let mut plan = ToolPlan {
            tools: self
                .tools
                .iter()
                .filter(|(_, tool)| tool.authorization_active())
                .map(|(id, tool)| (id.clone(), tool.clone()))
                .collect(),
            declarations: Default::default(),
            excluded_tool_ids: Default::default(),
            discovery: None,
        };
        if plan.top_level().any(FrozenTool::may_discover) {
            plan.discovery = Some(DiscoveryPlan(Arc::new(
                plan.documented_tools()
                    .map(|tool| {
                        (
                            tool.declaration.tool_id.clone(),
                            FrozenDiscoveryEntry {
                                entry: ToolCatalogEntry {
                                    instance_id: tool.instance_id,
                                    document: tool.program_document(),
                                },
                                authority: tool.authority(),
                            },
                        )
                    })
                    .collect(),
            )));
        }
        plan
    }
}

/// Read-only request visibility, including deferred tools. Entries carry no executor leases.
#[derive(Debug, Clone)]
pub(crate) struct DiscoveryPlan(Arc<BTreeMap<String, FrozenDiscoveryEntry>>);

#[derive(Debug, Clone)]
struct FrozenDiscoveryEntry {
    entry: ToolCatalogEntry,
    authority: ExecutionAuthority,
}

impl FrozenDiscoveryEntry {
    fn authorized_entry(&self, manager: &ToolManager) -> Option<ToolCatalogEntry> {
        let current = manager.tools.get(&self.entry.declaration.tool_id);
        if !self.authority.matches_registration(current) {
            return None;
        }
        let tool = current?;
        (tool.program_document() == self.entry.document).then(|| ToolCatalogEntry {
            // Keep the authorized frozen guide, but invalidate a page from another
            // registration instance even if its public description is identical.
            instance_id: tool.instance_id,
            ..self.entry.clone()
        })
    }
}

impl DiscoveryPlan {
    pub(crate) fn catalog(&self, manager: &ToolManager) -> Arc<[ToolCatalogEntry]> {
        self.0
            .values()
            .filter_map(|frozen| frozen.authorized_entry(manager))
            .collect::<Vec<_>>()
            .into()
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ToolPlan {
    tools: BTreeMap<String, FrozenTool>,
    // Exclusions only affect nested tools. The top-level declarations are immutable
    // for the life of a frozen plan and shared by preparation, admission and history.
    declarations: std::sync::OnceLock<Arc<[ModelToolDeclaration]>>,
    excluded_tool_ids: std::collections::BTreeSet<String>,
    discovery: Option<DiscoveryPlan>,
}
impl ToolPlan {
    fn documented_tools(&self) -> impl Iterator<Item = &FrozenTool> {
        let can_run_program = self.top_level().any(FrozenTool::may_call_nested);
        self.nested()
            .filter(move |_| can_run_program)
            .map(|(tool, _)| tool)
    }

    pub(crate) fn program_catalog(&self) -> Arc<[ProgramCatalogEntry]> {
        self.documented_tools()
            .map(FrozenTool::program_document)
            .collect()
    }

    pub(crate) fn model_tool_ids(&self) -> Vec<String> {
        let can_run_program = self.top_level().any(FrozenTool::may_call_nested);
        self.tools
            .iter()
            .filter(|(_, tool)| {
                tool.exposure.top_level() || (can_run_program && tool.nested_parallel().is_some())
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub(crate) fn exclude_tools<'a>(&mut self, ids: impl IntoIterator<Item = &'a String>) {
        for id in ids {
            if self
                .tools
                .get(id)
                .is_some_and(|tool| !can_exclude(tool.exposure, tool.review_report.is_some()))
            {
                continue;
            }
            self.tools.remove(id);
            if let Some(discovery) = &mut self.discovery {
                Arc::make_mut(&mut discovery.0).remove(id);
            }
            self.excluded_tool_ids.insert(id.clone());
        }
    }

    pub(crate) fn discovery(&self) -> Option<DiscoveryPlan> {
        self.discovery.clone()
    }

    fn top_level(&self) -> impl Iterator<Item = &FrozenTool> {
        self.tools.values().filter(|tool| tool.exposure.top_level())
    }

    pub(crate) fn call_mode(&self) -> crate::model::ToolCallMode {
        crate::model::ToolCallMode::Parallel
    }

    pub(crate) fn solo_tool_ids(&self) -> Arc<[String]> {
        Arc::from([])
    }

    pub(crate) fn is_authorized_by(&self, candidate: &PreparedTools) -> bool {
        self.tools
            .values()
            .all(|tool| candidate.authorizes(&tool.authority()))
    }

    pub(crate) fn retry_compatible(&self, current: &Self) -> bool {
        let mut filtered;
        let current = if self.excluded_tool_ids.is_empty() {
            current
        } else {
            filtered = current.clone();
            filtered.exclude_tools(&self.excluded_tool_ids);
            &filtered
        };
        self.tools.len() == current.tools.len()
            && self.tools.iter().all(|(id, previous)| {
                current.tools.get(id).is_some_and(|next| {
                    previous.declaration == next.declaration
                        && previous.capabilities == next.capabilities
                        && previous.exposure == next.exposure
                        && (previous.exposure == ToolExposure::Control
                            || (previous.documentation == next.documentation
                                && previous.group == next.group))
                        && previous.authority().matches_registration(Some(next))
                })
            })
    }

    pub(crate) fn declarations(&self) -> Arc<[ModelToolDeclaration]> {
        self.declarations
            .get_or_init(|| {
                self.top_level()
                    .map(|tool| tool.declaration().clone())
                    .collect()
            })
            .clone()
    }
    pub(crate) fn get(&self, id: &str) -> Option<&FrozenTool> {
        self.tools.get(id).filter(|tool| tool.exposure.top_level())
    }
    pub(crate) fn nested(&self) -> impl Iterator<Item = (&FrozenTool, bool)> {
        self.tools
            .values()
            .filter_map(|tool| tool.nested_parallel().map(|parallel| (tool, parallel)))
    }
    pub(crate) fn nested_get(&self, id: &str) -> Option<&FrozenTool> {
        self.tools
            .get(id)
            .filter(|tool| tool.nested_parallel().is_some())
    }
}
