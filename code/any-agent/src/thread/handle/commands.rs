//! Priority-split owner commands: Tier 1 user controls vs Tier 2 internal runtime events.
use super::*;

/// Tier 1 (priority) commands initiated directly by user/host control actions.
#[derive(Debug)]
pub(in crate::thread) enum UserCommand {
    SubmitExternal(
        external::ExternalProgram,
        Option<String>,
        CancellationToken,
        oneshot::Sender<Result<(external::Admission, String), ThreadError>>,
    ),
    DiscoverExternal(
        crate::control::api::ApiInput,
        oneshot::Sender<Result<crate::tool::ToolOutput, ThreadError>>,
    ),
    /// Acknowledges the carried cursor, judges the join condition and reports the owner's facts.
    InspectObservation(
        super::super::observe::ObserveRequest,
        super::super::observe::ObservationQuery,
        CancellationToken,
        oneshot::Sender<Result<super::super::observe::Observation, ThreadError>>,
    ),
    /// Publishes one host report and the precise settlements it carries in the same cut.
    PublishExternalReport(
        super::super::inbox::ThreadMessage,
        Vec<super::super::observe::SettledTarget>,
        bool,
        oneshot::Sender<Result<u64, ThreadError>>,
    ),
    /// Binds one opaque wake key to this owner.
    BindWakeKey(String, oneshot::Sender<Result<(), ThreadError>>),
    /// Releases one wake key the host no longer observes.
    ReleaseWakeKey(String, oneshot::Sender<Result<(), ThreadError>>),
    /// Settles one bound wake key with the host's precise fact.
    SettleWakeKey(
        String,
        task::TaskStatus,
        Option<String>,
        oneshot::Sender<Result<(), ThreadError>>,
    ),
    ExternalEventOriginal(
        u64,
        oneshot::Sender<Result<external::EventOriginal, ThreadError>>,
    ),
    StopExternalScope(String, oneshot::Sender<Result<(), ThreadError>>),
    ExternalTaskReader(
        Option<String>,
        oneshot::Sender<Result<(task_access::TaskReader, Option<String>), ThreadError>>,
    ),
    CurrentResume {
        epoch: current::RuntimeEpoch,
        expected_stop_generation: u64,
        input: TurnInput,
        reply: oneshot::Sender<Result<TurnCompletion, current::CurrentError>>,
    },
    ContinueMessage(
        inbox::ThreadMessage,
        input::InputDriverOptions,
        Option<String>,
        oneshot::Sender<Result<u64, ThreadError>>,
    ),
    Resume(
        ResumeRequest,
        input::InputDriverOptions,
        Option<current::RuntimeEpoch>,
        oneshot::Sender<Result<ContinuationOperation, ThreadError>>,
    ),
    InterruptTurn {
        expected: Option<String>,
        reply: oneshot::Sender<Result<bool, ThreadError>>,
    },
    /// Stops exactly the named execution, including one that is still preparing.
    InterruptExecution {
        expected: String,
        reply: oneshot::Sender<Result<bool, ThreadError>>,
    },
    CancelExecution {
        expected: String,
        reply: oneshot::Sender<Result<bool, ThreadError>>,
    },
    CancelRunningTurn {
        expected: String,
        reply: oneshot::Sender<Result<bool, ThreadError>>,
    },
    HoldTurnAdmission(oneshot::Sender<Result<TurnAdmissionHold, ThreadError>>),
    SubmitInput(
        input::ThreadInput,
        Option<input::InputDriverOptions>,
        oneshot::Sender<Result<input::InputRecord, ThreadError>>,
    ),
    DiscardInput(
        String,
        oneshot::Sender<Result<input::InputRecord, ThreadError>>,
    ),
    DrivePending(
        input::InputDriverOptions,
        oneshot::Sender<Result<(), ThreadError>>,
    ),
    PauseExecution(oneshot::Sender<()>),
    /// Pauses queued work, stops any active execution (including Preparing), and settles once idle.
    DrainExecution(oneshot::Sender<Result<(), ThreadError>>),
    ResolveInteraction(
        interactions::InteractionResolution,
        oneshot::Sender<Result<interactions::InteractionRecord, ThreadError>>,
    ),
    CancelInteraction(
        interactions::InteractionCancellation,
        oneshot::Sender<Result<interactions::InteractionRecord, ThreadError>>,
    ),
    ResolvePermission(
        permissions::PermissionResolution,
        oneshot::Sender<Result<permissions::PermissionRecord, ThreadError>>,
    ),
    CancelTask(
        String,
        oneshot::Sender<Result<task::TaskCancellationReceipt, ThreadError>>,
    ),
    Turn(
        TurnInput,
        oneshot::Sender<Result<TurnCompletion, ThreadError>>,
    ),
    /// Makes every already-published fact durable, keeping the target fixed at request time.
    Flush(oneshot::Sender<Result<(), ThreadError>>),
    BeginIdleClose {
        admitted: oneshot::Sender<bool>,
        completion: oneshot::Sender<Result<(), ThreadError>>,
    },
    Close(
        crate::thread::owner::ClosePurpose,
        oneshot::Sender<Result<(), ThreadError>>,
    ),
}

impl UserCommand {
    pub(in crate::thread) fn reject(self) {
        self.reject_with(ThreadError::Closed);
    }

    pub(in crate::thread) fn reject_with(self, error: ThreadError) {
        match self {
            Self::SubmitExternal(_, _, _, reply) => {
                let _ = reply.send(Err(error));
            }
            Self::DiscoverExternal(_, reply) => {
                let _ = reply.send(Err(error));
            }
            Self::InspectObservation(_, _, _, reply) => {
                let _ = reply.send(Err(error));
            }
            Self::PublishExternalReport(_, _, _, reply) => {
                let _ = reply.send(Err(error));
            }
            Self::BindWakeKey(_, reply) => {
                let _ = reply.send(Err(error));
            }
            Self::ReleaseWakeKey(_, reply) => {
                let _ = reply.send(Err(error));
            }
            Self::SettleWakeKey(_, _, _, reply) => {
                let _ = reply.send(Err(error));
            }
            Self::ExternalEventOriginal(_, reply) => {
                let _ = reply.send(Err(error));
            }
            Self::StopExternalScope(_, reply) => {
                let _ = reply.send(Err(error));
            }
            Self::ExternalTaskReader(_, reply) => {
                let _ = reply.send(Err(error));
            }
            Self::CurrentResume { reply, .. } => {
                let _ = reply.send(Err(current::CurrentError::Closed));
            }
            Self::SubmitInput(_, _, reply) | Self::DiscardInput(_, reply) => {
                let _ = reply.send(Err(error));
            }
            Self::ContinueMessage(_, _, _, reply) => {
                let _ = reply.send(Err(error));
            }
            Self::Resume(_, _, _, reply) => {
                let _ = reply.send(Err(error));
            }
            Self::InterruptTurn { reply, .. }
            | Self::InterruptExecution { reply, .. }
            | Self::CancelExecution { reply, .. }
            | Self::CancelRunningTurn { reply, .. } => {
                let _ = reply.send(Err(error));
            }
            Self::HoldTurnAdmission(reply) => {
                let _ = reply.send(Err(error));
            }
            Self::DrivePending(_, reply) | Self::Flush(reply) | Self::Close(_, reply) => {
                let _ = reply.send(Err(error));
            }
            Self::PauseExecution(reply) => {
                let _ = reply.send(());
            }
            Self::DrainExecution(reply) => {
                let _ = reply.send(Err(error));
            }
            Self::BeginIdleClose { admitted, .. } => {
                let _ = admitted.send(false);
            }
            Self::ResolveInteraction(_, reply) | Self::CancelInteraction(_, reply) => {
                let _ = reply.send(Err(error));
            }
            Self::ResolvePermission(_, reply) => {
                let _ = reply.send(Err(error));
            }
            Self::CancelTask(_, reply) => {
                let _ = reply.send(Err(error));
            }
            Self::Turn(_, reply) => {
                let _ = reply.send(Err(error));
            }
        }
    }
}

/// Tier 2 general runtime/tool/context events processed after ready Tier 1 user commands.
#[derive(Debug)]
pub(in crate::thread) enum LoopEvent {
    ReadCurrent {
        captured: Option<current::CapturedStream>,
        reply: oneshot::Sender<Result<current::CurrentRead, current::CurrentError>>,
    },
    ReadResume(
        ResumeRequest,
        oneshot::Sender<Result<ContinuationRead, ThreadError>>,
    ),
    InvokeNested {
        caller: String,
        executor: crate::tool::opaque::ExecutionAuthority,
        tool_id: String,
        arguments: OpaquePayload,
        cancellation: CancellationToken,
        reply: oneshot::Sender<Result<ToolCompletion, ThreadError>>,
    },
    SpawnNested {
        caller: String,
        executor: crate::tool::opaque::ExecutionAuthority,
        tool_id: String,
        arguments: OpaquePayload,
        cancellation: CancellationToken,
        reply: oneshot::Sender<Result<task::TaskReceipt, ThreadError>>,
    },
    AuthorizeProcess {
        caller: String,
        executor: crate::tool::opaque::ExecutionAuthority,
        tool_id: String,
        reply: oneshot::Sender<Result<(), ThreadError>>,
    },
    RegisterProcessWait {
        bounded: bool,
        caller: String,
        executor: crate::tool::opaque::ExecutionAuthority,
        target: String,
        domain: Option<String>,
        dropped: CancellationToken,
        reply: oneshot::Sender<Result<u64, ThreadError>>,
    },
    ObserveProcessTerminal {
        caller: String,
        executor: crate::tool::opaque::ExecutionAuthority,
        observation: u64,
        reply: crate::thread::process_delivery::ObservationReply,
    },
    AttachProcessObservationPersistence {
        persistence: current::ProcessObservationPersistence,
        reply: oneshot::Sender<Result<(), ThreadError>>,
    },
    CommitProcessObservation(crate::thread::process_delivery::ProcessCommit),
    AdmitProcessObservationSave {
        save: current::ProcessObservationSave,
        reply: oneshot::Sender<Result<bool, ThreadError>>,
    },
    FinishProcessObservationSave {
        save: current::ProcessObservationSave,
        result: Result<(), Arc<cold::ColdStoreError>>,
        reply: oneshot::Sender<Result<(), ThreadError>>,
    },
    CancelProcess {
        caller: String,
        executor: crate::tool::opaque::ExecutionAuthority,
        target: String,
        domain: Option<String>,
        reply: oneshot::Sender<Result<task::TaskCancellationReceipt, ThreadError>>,
    },
    InstallRuntimeBundle(
        Box<RuntimeBundle>,
        crate::tool::opaque::RegistrationBatch,
        oneshot::Sender<Result<RuntimeBundleReceipt, ThreadError>>,
    ),
    RuntimeAuthorizationChanged,
    RegisterTools(
        crate::tool::opaque::RegistrationBatch,
        oneshot::Sender<Result<(), ThreadError>>,
    ),
    RetryToolCleanup(oneshot::Sender<Result<(), ThreadError>>),
    RetireTools(
        crate::tool::opaque::RegistrationBatch,
        oneshot::Sender<Result<(), ThreadError>>,
    ),
    QueueRuntimeFacts(Vec<RuntimeFact>, oneshot::Sender<Result<(), ThreadError>>),
    ToolProgress {
        caller: String,
        executor: crate::tool::opaque::ExecutionAuthority,
        update: crate::model::ToolProgressUpdate,
        reply: oneshot::Sender<Result<(), ThreadError>>,
    },
    ToolExecutionMetadata {
        caller: String,
        executor: crate::tool::opaque::ExecutionAuthority,
        execution: crate::model::ToolExecutionMetadata,
        reply: oneshot::Sender<Result<(), ThreadError>>,
    },
    ToolOutputStorageFault {
        caller: String,
        executor: crate::tool::opaque::ExecutionAuthority,
        fault: Arc<cold::OutputStorageFault>,
        reply: oneshot::Sender<Result<(), ThreadError>>,
    },
    LiveInteraction {
        caller: String,
        authority: crate::tool::opaque::ExecutionAuthority,
        payload: OpaquePayload,
        cancellation: CancellationToken,
        reply: oneshot::Sender<Result<interactions::InteractionResponse, ThreadError>>,
    },
    RequestPermission {
        caller: String,
        authority: crate::tool::opaque::ExecutionAuthority,
        payload: OpaquePayload,
        reply: oneshot::Sender<Result<permissions::PermissionRecord, ThreadError>>,
    },
    OpenAuxiliaryModel {
        caller: Option<String>,
        turn_id: Option<String>,
        reply: oneshot::Sender<Result<ModelCallPort, crate::model::ModelMemberError>>,
    },
    RecordTaskObservation {
        caller: String,
        payload: OpaquePayload,
        reply: oneshot::Sender<Result<(), ThreadError>>,
    },
    ValidateExecution {
        caller: String,
        executor: crate::tool::opaque::ExecutionAuthority,
        discovery: Option<crate::tool::opaque::DiscoveryPlan>,
        reply: oneshot::Sender<Result<Arc<[crate::tool::opaque::ToolCatalogEntry]>, ThreadError>>,
    },
    ToolCancelTask {
        caller: String,
        authorization: Option<crate::tool::opaque::ToolAuthorization>,
        target: String,
        reply: oneshot::Sender<Result<task::TaskCancellationReceipt, ThreadError>>,
    },
    RetryHistoryAdmission(oneshot::Sender<Result<(), ThreadError>>),
    ResumeStorage {
        generation: u64,
        reply: oneshot::Sender<Result<(), ThreadError>>,
    },
    RetryOutputStorage(oneshot::Sender<super::cold::OutputRetryReply>),
    Message(
        inbox::ThreadMessage,
        inbox::MessageWake,
        oneshot::Sender<Result<u64, ThreadError>>,
    ),
    MessageWithExtensions {
        message: inbox::ThreadMessage,
        mutations: Vec<extensions::ExtensionMutation>,
        reply: oneshot::Sender<Result<u64, ThreadError>>,
    },
    MutateExtensions(
        Vec<extensions::ExtensionMutation>,
        oneshot::Sender<
            Result<std::collections::BTreeMap<String, extensions::ExtensionRecord>, ThreadError>,
        >,
    ),
    WakeAcceptedMessage {
        id: String,
        sequence: u64,
        wake: inbox::MessageWake,
        reply: oneshot::Sender<Result<bool, ThreadError>>,
    },
    ContextPreparation(
        Option<context_preparation::ContextPreparer>,
        oneshot::Sender<Result<(), ThreadError>>,
    ),
    RequestInteraction(
        interactions::InteractionRequest,
        oneshot::Sender<Result<interactions::InteractionRecord, ThreadError>>,
    ),
    Application(
        extensions::ApplicationUpdate,
        oneshot::Sender<Result<ThreadSnapshot, ThreadError>>,
    ),
    Resources(
        crate::context::ResourceAccess,
        oneshot::Sender<Result<(), ThreadError>>,
    ),
    Retry {
        source: String,
        attempt: String,
        cancellation: CancellationToken,
        reply: oneshot::Sender<Result<ModelStepOutput, ThreadError>>,
    },
    AttachHistory(
        super::super::history_sink::HistorySinkHandle,
        oneshot::Sender<Result<(), ThreadError>>,
    ),
    Capacity(ContextCapacity, oneshot::Sender<Result<(), ThreadError>>),
    PatchRuntimeFacts(
        Vec<RuntimeFact>,
        oneshot::Sender<Result<ContextSnapshot, ThreadError>>,
    ),
    UpdateFacts(
        Vec<RuntimeFact>,
        oneshot::Sender<Result<ContextSnapshot, ThreadError>>,
    ),
    CompactContext(
        u64,
        CancellationToken,
        oneshot::Sender<Result<ContextSnapshot, ThreadError>>,
    ),
    ReplaceContext(
        ReplaceContext,
        oneshot::Sender<Result<ContextSnapshot, ThreadError>>,
    ),
    Step(
        StepInput,
        oneshot::Sender<Result<ModelStepOutput, ThreadError>>,
    ),
}

impl LoopEvent {
    pub(in crate::thread) fn reject(self) {
        fn closed<T>(reply: oneshot::Sender<Result<T, ThreadError>>) {
            let _ = reply.send(Err(ThreadError::Closed));
        }
        match self {
            Self::ReadCurrent { reply, .. } => {
                let _ = reply.send(Err(current::CurrentError::Closed));
            }
            Self::OpenAuxiliaryModel { reply, .. } => {
                let _ = reply.send(Err(crate::model::ModelMemberError::Closed));
            }
            Self::RetryOutputStorage(reply) => {
                let _ = reply.send(super::cold::OutputRetryReply::Finished(Err(
                    ThreadError::Closed,
                )));
            }
            Self::RuntimeAuthorizationChanged => {}
            Self::ReadResume(_, reply) => closed(reply),
            Self::InvokeNested { reply, .. } => closed(reply),
            Self::SpawnNested { reply, .. } => closed(reply),
            Self::RegisterProcessWait { reply, .. } => closed(reply),
            Self::ToolCancelTask { reply, .. } | Self::CancelProcess { reply, .. } => closed(reply),
            Self::AdmitProcessObservationSave { reply, .. } => closed(reply),
            Self::CommitProcessObservation(_) => {}
            Self::ObserveProcessTerminal { reply, .. } => closed(reply),
            Self::AuthorizeProcess { reply, .. }
            | Self::AttachProcessObservationPersistence { reply, .. }
            | Self::FinishProcessObservationSave { reply, .. } => closed(reply),
            Self::InstallRuntimeBundle(_, _, reply) => closed(reply),
            Self::RegisterTools(_, reply)
            | Self::RetryToolCleanup(reply)
            | Self::RetireTools(_, reply)
            | Self::QueueRuntimeFacts(_, reply)
            | Self::ToolProgress { reply, .. }
            | Self::ToolExecutionMetadata { reply, .. }
            | Self::ToolOutputStorageFault { reply, .. }
            | Self::RecordTaskObservation { reply, .. }
            | Self::RetryHistoryAdmission(reply)
            | Self::ResumeStorage { reply, .. } => closed(reply),
            Self::ValidateExecution { reply, .. } => closed(reply),
            Self::LiveInteraction { reply, .. } => closed(reply),
            Self::RequestPermission { reply, .. } => closed(reply),
            Self::Message(_, _, reply) | Self::MessageWithExtensions { reply, .. } => closed(reply),
            Self::MutateExtensions(_, reply) => closed(reply),
            Self::WakeAcceptedMessage { reply, .. } => closed(reply),
            Self::ContextPreparation(_, reply)
            | Self::Resources(_, reply)
            | Self::AttachHistory(_, reply)
            | Self::Capacity(_, reply) => closed(reply),
            Self::RequestInteraction(_, reply) => closed(reply),
            Self::Application(_, reply) => closed(reply),
            Self::Retry { reply, .. } | Self::Step(_, reply) => closed(reply),
            Self::PatchRuntimeFacts(_, reply)
            | Self::UpdateFacts(_, reply)
            | Self::CompactContext(_, _, reply)
            | Self::ReplaceContext(_, reply) => closed(reply),
        }
    }
}
