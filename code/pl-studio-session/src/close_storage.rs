//! Exact Native storage attachment and Current/History close settlement.
use crate::{
    ThreadAssemblyError,
    conversation_store::{ConversationStore, ProjectionBinding},
};
use any_agent::thread::{AgentHost, ThreadError, ThreadLifecycle, current::ThreadCurrent};
use futures::{
    FutureExt,
    future::{BoxFuture, Shared},
};
use pl_studio_statistics::AgentExecutionKey;
use pl_studio_storage::{
    ClosePurpose, studio_store::StudioStorage, thread_preparation::ThreadPreparationRecord,
    thread_writer::ThreadStorageSink,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// One retained attachment request. Until its first poll it cannot send a command to Core.
/// After that the mailbox and writer determine what was actually accepted.
#[derive(Clone)]
pub struct AttachmentCompletion {
    completion: Shared<BoxFuture<'static, Result<(), Arc<ThreadError>>>>,
    submitted: Arc<AtomicBool>,
}

impl AttachmentCompletion {
    /// Whether the actual attach was started. Only a submitted request can have installed the
    /// Core's History sink or registered a Current writer that its owner must settle.
    pub fn is_submitted(&self) -> bool {
        self.submitted.load(Ordering::SeqCst)
    }

    /// Waits the request's real result. The Preserve owner may start it here; a Delete owner
    /// checks `is_submitted` first, because starting a Preserve attachment is not its role.
    pub async fn join(&self) -> Result<(), Arc<ThreadError>> {
        self.completion.clone().await
    }

    #[cfg(feature = "test-support")]
    pub fn peek(&self) -> Option<Result<(), Arc<ThreadError>>> {
        self.completion.peek().cloned()
    }
}

/// The Entry owns the binding until its real core/observation/writer joins and compare-remove.
/// In particular, attachment success does not discard the writer incarnation.
#[derive(Clone)]
pub enum CloseStorage {
    /// Ordinary assembly retains AttachCold and its exact writer before extension setup can fail.
    Execution {
        completion: AttachmentCompletion,
        binding: Option<Arc<ProjectionBinding>>,
        preparation_storage: Option<String>,
        observation_installed: bool,
        joined: bool,
        /// 这次物化执行的统计绑定键：绑定 sink 与低层 Live 转发任务由统计服务持有，
        /// 核心关闭后按它结束。
        statistics: Option<AgentExecutionKey>,
    },
    Pending {
        record: Box<pl_studio_protocol::Thread>,
        current: Box<ThreadCurrent>,
    },
    Initialized(Arc<ProjectionBinding>),
    Attaching {
        binding: Arc<ProjectionBinding>,
        completion: AttachmentCompletion,
    },
    Attached(Arc<ProjectionBinding>),
}

impl CloseStorage {
    pub fn execution(
        attachment: Arc<dyn StorageAttachment>,
        thread: AgentHost,
        binding: Arc<ProjectionBinding>,
        attach_current: bool,
    ) -> Self {
        let current = attach_current.then(|| binding.conversation.clone());
        Self::Execution {
            completion: retain_attachment(attachment, thread, binding.storage.clone(), current),
            binding: Some(binding),
            preparation_storage: None,
            observation_installed: false,
            joined: false,
            statistics: None,
        }
    }
}

impl std::fmt::Debug for CloseStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Execution { .. } => "CloseStorage::Execution",
            Self::Pending { .. } => "CloseStorage::Pending",
            Self::Initialized(_) => "CloseStorage::Initialized",
            Self::Attaching { .. } => "CloseStorage::Attaching",
            Self::Attached(_) => "CloseStorage::Attached",
        })
    }
}

/// Owns the physical history/current attachment acknowledgement for one exact Core instance.
/// Implementations must not retain a Registry or call back while the session transaction is held.
pub trait StorageAttachment: std::fmt::Debug + Send + Sync {
    fn attach(
        &self,
        thread: any_agent::thread::AgentHost,
        storage: ThreadStorageSink,
        current: Option<Arc<ConversationStore>>,
    ) -> BoxFuture<'static, Result<(), Arc<ThreadError>>>;
}
#[derive(Debug, Default)]
pub struct NativeStorageAttachment;

#[cfg(feature = "test-support")]
impl NativeStorageAttachment {
    pub async fn attach_history_for_test(
        thread: AgentHost,
        storage: ThreadStorageSink,
    ) -> Result<(), Arc<ThreadError>> {
        Self.attach(thread, storage, None).await
    }
}

impl StorageAttachment for NativeStorageAttachment {
    fn attach(
        &self,
        thread: any_agent::thread::AgentHost,
        storage: ThreadStorageSink,
        current: Option<Arc<ConversationStore>>,
    ) -> BoxFuture<'static, Result<(), Arc<ThreadError>>> {
        Box::pin(async move {
            thread
                .attach_history(any_agent::thread::history_sink::HistorySinkHandle::new(
                    storage,
                ))
                .await
                .map_err(Arc::new)?;
            if let Some(current) = current {
                current.attach_current(thread).await.map_err(|source| {
                    Arc::new(ThreadError::Storage(Arc::new(
                        any_agent::thread::cold::ColdStoreError {
                            source: if matches!(
                                source.downcast_ref::<ThreadError>(),
                                Some(ThreadError::Closed)
                            ) {
                                Box::new(ThreadError::Closed)
                            } else {
                                source.into_boxed_dyn_error()
                            },
                        },
                    )))
                })?;
            }
            Ok(())
        })
    }
}

pub fn retain_attachment(
    attachment: Arc<dyn StorageAttachment>,
    thread: any_agent::thread::AgentHost,
    storage: ThreadStorageSink,
    current: Option<Arc<ConversationStore>>,
) -> AttachmentCompletion {
    // Invocation is deferred until poll, outside the registration transaction. This future owns
    // the exact writer/core pair and its result survives cancellation of every external waiter.
    let submitted = Arc::new(AtomicBool::new(false));
    let submission = submitted.clone();
    let completion = async move {
        submission.store(true, Ordering::SeqCst);
        attachment.attach(thread, storage, current).await
    }
    .boxed()
    .shared();
    AttachmentCompletion {
        completion,
        submitted,
    }
}

/// A private, unpublished obligation owned by the original attachment token.
pub struct PrivateStorageJoin {
    storage: StudioStorage,
    token: String,
    completion: AttachmentCompletion,
    record: ThreadPreparationRecord,
}

impl PrivateStorageJoin {
    pub async fn load(
        storage: StudioStorage,
        id: &str,
        token: String,
        completion: AttachmentCompletion,
    ) -> Result<Option<Self>, ThreadAssemblyError> {
        let record = storage
            .thread_preparation(id)
            .await
            .map_err(crate::session_data_error::adapt_preparation_error)
            .map_err(preparation_storage_error)?;
        Ok(record
            .filter(|record| !record.published)
            .map(|record| Self {
                storage,
                token,
                completion,
                record,
            }))
    }
}

/// Runs the Preserve join against the same Current and History owners admitted by assembly.
pub async fn join_preserved_storage(
    id: &str,
    binding: Option<Arc<ProjectionBinding>>,
    original: Option<PrivateStorageJoin>,
    observed_thread: impl Fn() -> Option<AgentHost>,
) -> Result<(), ThreadAssemblyError> {
    let mut checkpoint = None;
    if let Some(PrivateStorageJoin {
        storage,
        token,
        completion,
        record,
    }) = &original
    {
        // Only a request that was handed to the Core has a real result. An unsubmitted one
        // is left alone: retirement must not make up the attachment its owner never started.
        if completion.is_submitted() {
            // The actual attach installs the Core's History sink before the Current
            // registration and may register a writer before that writer refuses the epoch,
            // so the result alone proves neither admission nor the absence of a settlement.
            let _ = completion.join().await;
        }
        let thread = observed_thread().ok_or(ThreadAssemblyError::Closed)?;
        if thread.snapshot().lifecycle != ThreadLifecycle::Closed {
            return Err(ThreadAssemblyError::Preparing(id.into()));
        }
        let through = thread.snapshot().commit_sequence;
        let epoch = thread.runtime_epoch();
        let settled = match record.storage.as_ref() {
            // Only the holder of this token can retract the obligation, and this slot is
            // its only holder: a cancelled waiter may have missed that commit. Re-read it;
            // neither target nor acknowledge nor retract it a second time.
            None => Settlement::Retracted,
            Some(storage) if storage.incarnation != *token => {
                return Err(ThreadAssemblyError::Identity(format!(
                    "original storage obligation of {id} belongs to another request"
                )));
            }
            // This request's own real receipt already confirmed the closed Core. Re-reading
            // it is safe; no second acknowledgement may be written.
            Some(storage) if storage.closed_receipt.is_some_and(|saved| saved >= through) => {
                Settlement::Confirmed
            }
            Some(_) => Settlement::Pending,
        };
        // The obligation belongs to the Current writer this Core registered. Registration
        // precedes the writer's own admission and stays with this owner until the close
        // below: no registration proves that nothing ever owed the checkpoint, and a
        // registration that never admitted a source can owe no save either. Neither is
        // evidence of a save; only the writer's own final receipt is, checked below.
        let writer = match &binding {
            Some(binding) => {
                binding
                    .conversation
                    .registered_current_writer_for(epoch)
                    .await
            }
            None => None,
        };
        let never_admitted = writer
            .as_ref()
            .is_some_and(|writer| writer.snapshot().runtime_epoch.is_none());
        if settled == Settlement::Pending && writer.is_some() && !never_admitted {
            storage
                .target_preparation_save(id, token, through)
                .await
                .map_err(crate::session_data_error::adapt_preparation_error)
                .map_err(preparation_storage_error)?;
        }
        checkpoint = Some(PrivateCheckpoint {
            storage: storage.clone(),
            token: token.clone(),
            through,
            epoch,
            writer,
            never_admitted,
            released_without_receipt: false,
            settled,
        });
    }
    if let Some(binding) = binding {
        let thread =
            observed_thread().ok_or_else(|| ThreadAssemblyError::Identity(id.to_owned()))?;
        let closed = binding
            .conversation
            .close_current(&thread, ClosePurpose::Preserve)
            .await;
        let released = match checkpoint.as_mut() {
            Some(checkpoint) if checkpoint.never_admitted => {
                let released = checkpoint.never_admitted_writer_released(id);
                checkpoint.released_without_receipt = released;
                released
            }
            _ => false,
        };
        match closed {
            // A registered writer that never admitted a source refuses the final handoff.
            // That refusal is absorbed only after its worker really joined and the
            // coordinator released the registration; nothing then remains to settle or save.
            Err(_) if released => {}
            // An admitted writer that could not finish its final save keeps the obligation,
            // as does any never-admitted writer that has not actually been released.
            Err(error) => return Err(preparation_storage_error(error)),
            Ok(()) => {}
        }
        // Closing the producer can admit its final History facts after Current has saved.
        // Drain this History owner's actual handoff; a Current receipt or Core revision is
        // neither evidence that these facts are durable nor a reason to stop its worker.
        binding
            .channel
            .await_handoff_durable(id, binding.channel.handoff_ticket())
            .await
            .map_err(preparation_storage_error)?;
        binding
            .channel
            .stop_and_join()
            .await
            .map_err(|source| ThreadAssemblyError::Resource {
                operation: "join close-only Thread storage",
                source: source.into_boxed_dyn_error(),
            })?;
    }
    if let Some(checkpoint) = &checkpoint {
        let storage = &checkpoint.storage;
        let token = &checkpoint.token;
        match checkpoint.settled {
            // This request settled the record before a cancelled join. The settlement
            // above only re-read it; nothing is written a second time.
            Settlement::Retracted | Settlement::Confirmed => {}
            Settlement::Pending => {
                if checkpoint.writer.is_none() || checkpoint.released_without_receipt {
                    // Nothing owed the checkpoint: no producer was registered for this Core,
                    // or the registered writer never admitted a source, was joined and
                    // released, and closed without a receipt. The same request retracts its
                    // obligation; no closed receipt is written.
                    storage
                        .revoke_preparation_save(id, token)
                        .await
                        .map_err(crate::session_data_error::adapt_preparation_error)
                        .map_err(preparation_storage_error)?;
                } else if checkpoint
                    .writer
                    .as_ref()
                    .is_some_and(|writer| writer.closed_receipt(checkpoint.epoch).is_some())
                {
                    storage
                        .confirm_preparation_save(id, token, checkpoint.through)
                        .await
                        .map_err(crate::session_data_error::adapt_preparation_error)
                        .map_err(preparation_storage_error)?;
                } else {
                    // A stopped writer is not a save ACK. Only its own final receipt for
                    // this epoch confirms the closed Core's save; without it the obligation
                    // stays Required.
                    return Err(ThreadAssemblyError::Resource {
                        operation: "confirm original Current save receipt",
                        source: anyhow::Error::msg(
                            "closed Current writer published no final receipt for its epoch",
                        )
                        .into_boxed_dyn_error(),
                    });
                }
            }
        }
    }
    Ok(())
}

/// Joins the exact retained owners without starting a Preserve attachment.
pub async fn join_deleted_storage(
    binding: &ProjectionBinding,
    thread: &AgentHost,
) -> Result<(), ThreadAssemblyError> {
    binding
        .conversation
        .close_current(thread, ClosePurpose::Delete)
        .await
        .map_err(preparation_storage_error)?;
    binding
        .channel
        .stop_and_join_for_deletion()
        .await
        .map_err(preparation_storage_error)
}

pub fn require_activation_checkpoint_ready(
    storage: &StudioStorage,
    id: &str,
) -> Result<(), ThreadAssemblyError> {
    storage
        .thread_persistence()
        .require_current_writer_retired(id)
        .map_err(preparation_storage_error)
}

pub async fn wait_with_confirmed_current<T>(
    binding: Option<&ProjectionBinding>,
    thread: &AgentHost,
    operation: impl Future<Output = T>,
) -> Result<T, ThreadAssemblyError> {
    match binding {
        Some(binding) => binding
            .conversation
            .wait_with_confirmed_current(thread, operation)
            .await
            .map_err(|source| ThreadAssemblyError::Resource {
                operation: "confirm Current replacement",
                source: Box::new(source),
            }),
        None => Ok(operation.await),
    }
}

/// What the durable record already holds for this request when its join begins.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Settlement {
    /// The obligation is still unconfirmed.
    Pending,
    /// This request retracted it; a cancelled waiter may have missed that commit.
    Retracted,
    /// This request's own receipt confirmed it; no second acknowledgement may be written.
    Confirmed,
}

/// The private checkpoint one closed Core still owes, with the writer it registered.
struct PrivateCheckpoint {
    storage: StudioStorage,
    token: String,
    /// The closed Core's last commit sequence. It labels the obligation and its receipt; it is
    /// never itself evidence that anything was saved.
    through: u64,
    epoch: any_agent::thread::current::RuntimeEpoch,
    /// The Current writer this Core registered, whether or not it admitted its source.
    writer: Option<Arc<pl_studio_storage::current_writer::CurrentWriter>>,
    /// The registered writer never admitted a source, so it can owe no save.
    never_admitted: bool,
    /// That writer really joined and lost its coordinator registration in the close.
    released_without_receipt: bool,
    settled: Settlement,
}

impl PrivateCheckpoint {
    /// Whether the registered writer that never admitted a source has really stopped and lost
    /// its coordinator registration, so that nothing remains to settle or save.
    fn never_admitted_writer_released(&self, id: &str) -> bool {
        self.never_admitted
            && self
                .writer
                .as_ref()
                .is_some_and(|writer| writer.joined_without_source())
            && self
                .storage
                .thread_persistence()
                .require_current_writer_retired(id)
                .is_ok()
    }
}

pub fn preparation_storage_error(source: anyhow::Error) -> ThreadAssemblyError {
    ThreadAssemblyError::Resource {
        operation: "retain private storage responsibility",
        source: source.into_boxed_dyn_error(),
    }
}
