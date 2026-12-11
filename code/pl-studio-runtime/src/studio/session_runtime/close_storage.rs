//! A cold owner's exact storage binding and one retained AttachCold operation.

use super::{ClosePurpose, EntryPurpose, SessionRuntime, ThreadAssemblyError};
use crate::session::NativeHostExt;
use crate::studio::ThreadStorageBinding;
use any_agent::thread::{AgentHost, ThreadError, ThreadLifecycle, current::ThreadCurrent};
use futures::{
    FutureExt,
    future::{BoxFuture, Shared},
};
use pl_studio_statistics::{AgentExecutionKey, AgentKey};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// One retained attachment request. Until its first poll it cannot send a command to Core.
/// After that the mailbox and writer determine what was actually accepted.
#[derive(Clone)]
pub(crate) struct AttachmentCompletion {
    completion: Shared<BoxFuture<'static, Result<(), Arc<ThreadError>>>>,
    submitted: Arc<AtomicBool>,
}

impl AttachmentCompletion {
    /// Whether the actual attach was started. Only a submitted request can have installed the
    /// Core's History sink or registered a Current writer that its owner must settle.
    fn is_submitted(&self) -> bool {
        self.submitted.load(Ordering::SeqCst)
    }

    /// Waits the request's real result. The Preserve owner may start it here; a Delete owner
    /// checks `is_submitted` first, because starting a Preserve attachment is not its role.
    pub(super) async fn join(&self) -> Result<(), Arc<ThreadError>> {
        self.completion.clone().await
    }

    #[cfg(test)]
    pub(super) fn peek(&self) -> Option<Result<(), Arc<ThreadError>>> {
        self.completion.peek().cloned()
    }
}

/// The Entry owns the binding until its real core/observation/writer joins and compare-remove.
/// In particular, attachment success does not discard the writer incarnation.
#[derive(Clone)]
pub(crate) enum CloseStorage {
    /// Ordinary assembly retains AttachCold and its exact writer before extension setup can fail.
    Execution {
        completion: AttachmentCompletion,
        binding: Option<Arc<ThreadStorageBinding>>,
        preparation_storage: Option<String>,
        observation_installed: bool,
        joined: bool,
        /// 这次物化执行的统计绑定键：绑定 sink 与低层 Live 转发任务由统计服务持有，
        /// 核心关闭后按它结束。
        statistics: Option<AgentExecutionKey>,
    },
    Pending {
        record: Box<crate::Thread>,
        current: Box<ThreadCurrent>,
    },
    Initialized(Arc<ThreadStorageBinding>),
    Attaching {
        binding: Arc<ThreadStorageBinding>,
        completion: AttachmentCompletion,
    },
    Attached(Arc<ThreadStorageBinding>),
}

impl CloseStorage {
    pub(crate) fn execution(
        attachment: Arc<dyn StorageAttachment>,
        thread: AgentHost,
        storage: crate::studio::storage::thread_writer::ThreadStorageSink,
        attach_current: bool,
    ) -> Self {
        let binding = Arc::new(storage.binding());
        let current = attach_current.then(|| binding.conversation.clone());
        Self::Execution {
            completion: retain_attachment(attachment, thread, storage, current),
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
pub(crate) trait StorageAttachment: std::fmt::Debug + Send + Sync {
    fn attach(
        &self,
        thread: any_agent::thread::AgentHost,
        storage: crate::studio::storage::thread_writer::ThreadStorageSink,
        current: Option<Arc<crate::studio::conversation_store::ConversationStore>>,
    ) -> BoxFuture<'static, Result<(), Arc<ThreadError>>>;
}
#[derive(Debug, Default)]
pub(crate) struct NativeStorageAttachment;

#[cfg(test)]
impl NativeStorageAttachment {
    pub(crate) async fn attach_history_for_test(
        thread: AgentHost,
        storage: crate::studio::storage::thread_writer::ThreadStorageSink,
    ) -> Result<(), Arc<ThreadError>> {
        Self.attach(thread, storage, None).await
    }
}

impl StorageAttachment for NativeStorageAttachment {
    fn attach(
        &self,
        thread: any_agent::thread::AgentHost,
        storage: crate::studio::storage::thread_writer::ThreadStorageSink,
        current: Option<Arc<crate::studio::conversation_store::ConversationStore>>,
    ) -> BoxFuture<'static, Result<(), Arc<ThreadError>>> {
        Box::pin(async move {
            thread
                .attach_history(any_agent::thread::history_sink::HistorySinkHandle::new(
                    storage.into_storage(),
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

pub(super) fn retain_attachment(
    attachment: Arc<dyn StorageAttachment>,
    thread: any_agent::thread::AgentHost,
    storage: crate::studio::storage::thread_writer::ThreadStorageSink,
    current: Option<Arc<crate::studio::conversation_store::ConversationStore>>,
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

impl SessionRuntime {
    pub(crate) fn require_activation_checkpoint_ready(
        &self,
        id: &str,
    ) -> Result<(), ThreadAssemblyError> {
        let services = { self.0.state().agent_services.clone() };
        if let Some(services) = services {
            services
                .store
                .thread_persistence()
                .require_current_writer_retired(id)
                .map_err(preparation_storage_error)?;
        }
        Ok(())
    }

    pub(crate) async fn settle_failed_activation(
        &self,
        id: &str,
        workspace: &super::WorkspacePreparationOwner,
    ) -> Result<(), ThreadAssemblyError> {
        use crate::studio::store::thread_preparation::PreparationSave;
        if self.observed_thread(id).is_some() {
            self.close(id).await?;
        }
        self.close_prepared_resources(
            id,
            &crate::session::PreparedResources::Native(workspace.native_resources()),
            crate::thread_assembler::AcpCloseWait::Bounded,
        )
        .await?;
        let services = { self.0.state().agent_services.clone() };
        let Some(services) = services else {
            return Ok(());
        };
        let purpose = self.operation_close_purpose(id, ClosePurpose::Preserve);
        let record = if purpose == ClosePurpose::Delete {
            services.store.thread_preparation_for_deletion(id).await
        } else {
            services.store.thread_preparation(id).await
        }
        .map_err(preparation_storage_error)?;
        let Some(record) = record else {
            return Ok(());
        };
        if record.published {
            return Ok(());
        }
        if purpose == ClosePurpose::Preserve
            && record.save == PreparationSave::Unattached
            && !record.stopped
            && record.identity.parent_id.is_none()
            && let Ok(member) = services.factory.directory_member(id)
            && !member.session.archived
            && member.session.workspace_id == record.identity.workspace_id
        {
            let session = services
                .store
                .paths()
                .session_paths(&record.identity.workspace_id, id)
                .map_err(preparation_storage_error)?;
            let first_input = session.root().join("first-input.json");
            match tokio::fs::symlink_metadata(first_input).await {
                Ok(metadata) if metadata.is_file() && !metadata.is_symlink() => {
                    // The formal root still owns this preparation for an explicit retry.
                    // Runtime producers have joined above, and no checkpoint was attached.
                    return Ok(());
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(preparation_storage_error(error.into())),
            }
        }
        if purpose == ClosePurpose::Delete || record.save == PreparationSave::Unattached {
            // The stopped factory (including an unwound factory) and its scope have now joined.
            // No unconfirmed core/storage producer remains before the durable stop ACK.
            self.confirm_preparation_close_for_purpose(id, false, purpose)
                .await?;
        } else if !record.stopped {
            return Err(ThreadAssemblyError::Identity(
                "failed activation still owns an unconfirmed checkpoint".into(),
            ));
        }
        let record = services
            .store
            .thread_preparation(id)
            .await
            .map_err(preparation_storage_error)?
            .ok_or_else(|| ThreadAssemblyError::Identity(id.into()))?;
        match purpose {
            ClosePurpose::Preserve => {
                let usage = workspace.take();
                if let Err(error) = services
                    .factory
                    .retire_failed_preparation(&record, usage.as_ref())
                    .await
                {
                    if let Some(usage) = &usage {
                        workspace.retain(usage);
                    }
                    return Err(error);
                }
            }
            ClosePurpose::Delete => services.factory.retire_deleted_preparation(&record).await?,
        }
        drop(workspace.take());
        Ok(())
    }

    /// Cold archive repair is storage-only and retains the normal close binding/ACK owner.
    pub(crate) async fn ensure_archive_storage_owner(
        &self,
        record: &crate::Thread,
    ) -> Result<(), ThreadAssemblyError> {
        let _operation = self.agent_operation(&record.id).await;
        if self.observed_thread(&record.id).is_some() {
            return Ok(());
        }
        let services =
            { self.0.state().agent_services.clone() }.ok_or(ThreadAssemblyError::Closed)?;
        if services
            .store
            .thread_preparation(&record.id)
            .await
            .map_err(preparation_storage_error)?
            .is_some_and(|owner| !owner.published)
        {
            return Err(ThreadAssemblyError::Identity(
                "private preparation requires its original storage receipt, not a cold owner"
                    .into(),
            ));
        }
        // A cold descendant may still use a supported old history format even when the root
        // was already opened. Prepare its storage through the shared recovery boundary before
        // decoding a complete current document; no model, tools or execution identity are restored.
        let current = crate::studio::thread_factory::recovery::load_current_for_recovery(
            &services.store,
            record,
        )
        .await
        .map_err(preparation_storage_error)?
        .ok_or_else(|| {
            ThreadAssemblyError::Identity(format!(
                "archive current is unconfirmed for {}",
                record.id
            ))
        })?;
        services.install_storage_owner(self, record, current, EntryPurpose::CloseStorage)?;
        Ok(())
    }

    pub(crate) async fn attach_execution_storage(
        &self,
        id: &str,
    ) -> Result<(), ThreadAssemblyError> {
        let services = { self.0.state().agent_services.clone() };
        let preparation = match &services {
            Some(services) => services
                .store
                .thread_preparation(id)
                .await
                .map_err(preparation_storage_error)?,
            None => None,
        };
        let (thread, binding, identity, completion) = {
            let state = self.0.state();
            let entry = state
                .session
                .members
                .entries
                .get(id)
                .ok_or_else(|| ThreadAssemblyError::Identity(id.into()))?;
            let native = entry.native()?;
            let Some(CloseStorage::Execution {
                binding: Some(binding),
                completion,
                ..
            }) = native.host().close_storage.as_ref()
            else {
                return Err(ThreadAssemblyError::Identity(id.into()));
            };
            (
                native.thread.clone(),
                binding.clone(),
                entry.identity.clone(),
                completion.clone(),
            )
        };
        // 统计绑定先于模型安装：绑定 sink 交付原生回执入口，Live 订阅在执行开始前建立。
        // 它也先于持久的保存义务：这里的失败不留下任何无人拥有的 Required 检查点。
        let statistics = Self::bind_execution_statistics(
            services.as_ref(),
            &identity,
            &thread,
            &binding.storage,
        )?;
        let preparation_storage = if let Some(services) = &services
            && preparation.as_ref().is_some_and(|record| !record.published)
        {
            let incarnation = crate::studio::new_id("preparation-storage");
            let through = thread.snapshot().commit_sequence;
            if let Err(error) = services
                .store
                .require_preparation_save(id, &incarnation, through)
                .await
            {
                if let Some(statistics) = &statistics {
                    services.statistics.end_native_execution(statistics).await;
                }
                return Err(preparation_storage_error(error));
            }
            Some(incarnation)
        } else {
            None
        };
        {
            // The entry already owns the original operation and History worker. Publish the
            // private token into that slot before polling the operation.
            let mut state = self.0.state();
            let native = state
                .session
                .members
                .entries
                .get_mut(id)
                .ok_or_else(|| ThreadAssemblyError::Identity(id.into()))?
                .native_mut()?;
            let Some(CloseStorage::Execution {
                binding: Some(original),
                preparation_storage: token,
                statistics: execution,
                ..
            }) = native.host_mut().close_storage.as_mut()
            else {
                return Err(ThreadAssemblyError::Identity(id.into()));
            };
            if !Arc::ptr_eq(original, &binding) {
                return Err(ThreadAssemblyError::Identity(id.into()));
            }
            *token = preparation_storage;
            *execution = statistics;
        }
        completion
            .join()
            .await
            .map_err(|source| ThreadAssemblyError::Resource {
                operation: "attach ordinary execution storage",
                source: Box::new(source),
            })
    }

    /// 为这次物化执行绑定统计：成员身份取装配前解析的目录身份，不用 thread 字节冒充成员；
    /// 原生回执入口与 Live 订阅都在任何模型调用之前就位。没有统计服务（非 Studio 装配）
    /// 时明确告警并保持无统计，不退回无身份的账本写入。
    fn bind_execution_statistics(
        services: Option<&Arc<super::owner::StudioSessionOwner>>,
        identity: &crate::AgentThreadIdentity,
        thread: &any_agent::thread::AgentHost,
        storage: &crate::studio::storage::thread_writer::ThreadStorageSink,
    ) -> Result<Option<AgentExecutionKey>, ThreadAssemblyError> {
        let Some(services) = services else {
            tracing::warn!(
                thread = %identity.thread_id,
                "Native execution assembled without statistics services; its API calls are not recorded",
            );
            return Ok(None);
        };
        let execution = AgentExecutionKey {
            agent: AgentKey {
                session_id: identity.session_id.clone(),
                agent_id: identity.agent_id.clone(),
            },
            thread_id: identity.thread_id.clone(),
            instance_id: crate::studio::new_id("statistics-execution"),
        };
        let native = services
            .statistics
            .bind_native_execution(execution.clone(), thread, storage.export_run_id())
            .map_err(|source| ThreadAssemblyError::Resource {
                operation: "bind Native statistics sink",
                source: Box::new(source),
            })?;
        thread.install_api_call_sink(Arc::new(native));
        Ok(Some(execution))
    }

    /// 核心关闭后结束这次执行的统计绑定：服务先同步撤销租约（停止 Live 转发、关闭准入、
    /// 结束前台状态并移除登记），再等待转发任务退出。执行键在此取出是安全的：撤销在首次
    /// poll 内完成、不跨等待，关闭流程即使在该等待期间被取消，租约也已经结束；重试时键为
    /// 空的 no-op 不会漏掉任何收尾。没有绑定（非 Studio 装配或已结束）时什么也不做；统计
    /// 任务的问题只记录，不改变已经确认的核心关闭结果。
    pub(crate) async fn finish_execution_statistics(&self, id: &str) {
        let (statistics, service) = {
            let mut state = self.0.state();
            let statistics = state
                .session
                .members
                .entries
                .get_mut(id)
                .and_then(|entry| entry.native_mut().ok())
                .and_then(|native| match native.host_mut().close_storage.as_mut() {
                    Some(CloseStorage::Execution { statistics, .. }) => statistics.take(),
                    _ => None,
                });
            (
                statistics,
                state
                    .agent_services
                    .as_ref()
                    .map(|services| services.statistics.clone()),
            )
        };
        if let (Some(statistics), Some(service)) = (statistics, service) {
            service.end_native_execution(&statistics).await;
        }
    }

    pub(crate) async fn confirm_preparation_close_for_purpose(
        &self,
        id: &str,
        retired: bool,
        purpose: ClosePurpose,
    ) -> Result<(), ThreadAssemblyError> {
        let services = { self.0.state().agent_services.clone() };
        if let Some(services) = services {
            let record = if purpose == ClosePurpose::Delete {
                services.store.thread_preparation_for_deletion(id).await
            } else {
                services.store.thread_preparation(id).await
            }
            .map_err(preparation_storage_error)?;
            if !record.as_ref().is_some_and(|record| !record.published) {
                return Ok(());
            }
            if purpose == ClosePurpose::Delete {
                services
                    .store
                    .confirm_preparation_stop_for_deletion(id)
                    .await
            } else {
                services.store.confirm_preparation_stop(id).await
            }
            .map_err(preparation_storage_error)?;
            if retired {
                use crate::studio::store::thread_preparation::PreparationDisposition;
                let pending_host = purpose == ClosePurpose::Preserve
                    && record.as_ref().is_some_and(|record| {
                        matches!(
                            record.disposition,
                            PreparationDisposition::Pending | PreparationDisposition::Remove
                        )
                    })
                    && services
                        .store
                        .host_execution_allocation(id)
                        .await
                        .map_err(preparation_storage_error)?
                        .is_some_and(|allocation| !allocation.removed);
                let pending_workspace = purpose == ClosePurpose::Preserve
                    && record.as_ref().is_some_and(|record|
                        record.disposition == PreparationDisposition::Remove
                            && matches!(record.binding, crate::studio::store::thread_preparation::PreparationBinding::Bound { .. })
                            && !record.workspace_cleanup.is_some_and(|progress| progress.cleaned));
                if pending_host || pending_workspace {
                    // Runtime close is complete; the retained preparation must still settle
                    // its two allocations before its independent retirement can be ACKed.
                    return Ok(());
                }
                services
                    .store
                    .confirm_preparation_retirement(id)
                    .await
                    .map_err(preparation_storage_error)?;
            }
        }
        Ok(())
    }

    /// The caller holds this identity's operation permit. Register the one shared operation
    /// before polling it: cancellation only drops a waiter, not AttachCold or its real result.
    pub(crate) async fn attach_close_storage(&self, id: &str) -> Result<(), ThreadAssemblyError> {
        self.attach_close_storage_for_purpose(id, ClosePurpose::Preserve)
            .await
    }

    pub(crate) async fn attach_close_storage_for_purpose(
        &self,
        id: &str,
        purpose: ClosePurpose,
    ) -> Result<(), ThreadAssemblyError> {
        loop {
            let owned = self
                .0
                .state()
                .session
                .members
                .entries
                .get(id)
                .and_then(|entry| {
                    let native = entry.native().ok()?;
                    Some({
                        (
                            native.incarnation.clone(),
                            native.thread.clone(),
                            native.host().close_storage.clone(),
                        )
                    })
                });
            let (incarnation, thread, storage) =
                owned.ok_or_else(|| ThreadAssemblyError::Identity(id.to_owned()))?;
            if purpose == ClosePurpose::Delete
                && matches!(
                    storage,
                    Some(CloseStorage::Pending { .. } | CloseStorage::Initialized(_))
                )
            {
                return Ok(());
            }
            match storage {
                Some(CloseStorage::Execution {
                    completion,
                    preparation_storage,
                    ..
                }) => {
                    if !completion.is_submitted() {
                        // Nobody may start a request its registrant never handed to the Core:
                        // deletion must not begin a Preserve attachment, and retirement must not
                        // make up one. The join retracts its obligation from the actual facts.
                        return Ok(());
                    }
                    let source = match completion.join().await {
                        Ok(()) => return Ok(()),
                        Err(source) => source,
                    };
                    if purpose == ClosePurpose::Delete {
                        // Core can reject either History attachment or, after History accepted,
                        // installation of the Current writer's process-observation port.
                        // Keep the original binding for the actual close/join in both cases.
                        if matches!(source.as_ref(), ThreadError::Closed)
                            || matches!(
                                source.as_ref(),
                                ThreadError::Storage(error)
                                    if matches!(
                                        error.source.downcast_ref::<ThreadError>(),
                                        Some(ThreadError::Closed)
                                    )
                            )
                        {
                            return Ok(());
                        }
                        return Err(ThreadAssemblyError::Resource {
                            operation: "confirm ordinary storage attachment",
                            source: Box::new(source),
                        });
                    }
                    // Preserve keeps its baseline: every attachment failure fails the close, except
                    // for this slot's own private, unpublished obligation, which the join below
                    // settles from the registered writer's facts (retract, confirm or keep it).
                    if !self
                        .owns_private_storage_obligation(id, preparation_storage.as_deref())
                        .await?
                    {
                        return Err(ThreadAssemblyError::Resource {
                            operation: "confirm ordinary storage attachment",
                            source: Box::new(source),
                        });
                    }
                    return Ok(());
                }
                None => {
                    if self
                        .0
                        .state()
                        .session
                        .members
                        .entries
                        .get(id)
                        .is_some_and(|entry| {
                            entry
                                .native()
                                .is_ok_and(|native| native.purpose == EntryPurpose::Execution)
                        })
                    {
                        return Ok(());
                    }
                    return Err(ThreadAssemblyError::Identity(id.to_owned()));
                }
                Some(CloseStorage::Pending { record, current }) => {
                    let services = self
                        .0
                        .state()
                        .agent_services
                        .clone()
                        .ok_or(ThreadAssemblyError::Closed)?;
                    let binding = Arc::new(
                        services
                            .factory
                            .child_close_storage(&record, &current)
                            .await?,
                    );
                    {
                        let mut state = self.0.state();
                        let entry = state
                            .session
                            .members
                            .entries
                            .get_mut(id)
                            .filter(|entry| {
                                entry.native().is_ok_and(|native| {
                                    Arc::ptr_eq(&native.incarnation, &incarnation)
                                })
                            })
                            .ok_or_else(|| ThreadAssemblyError::Identity(id.to_owned()))?;
                        entry.native_mut()?.host_mut().close_storage =
                            Some(CloseStorage::Initialized(binding));
                    }
                }
                Some(CloseStorage::Initialized(binding)) => {
                    // Current admission does not wait for History. Install its exact writer before
                    // publishing observation, since AttachCold may then wait for a save barrier.
                    binding
                        .conversation
                        .attach_current(thread.clone())
                        .await
                        .map_err(|source| ThreadAssemblyError::Resource {
                            operation: "attach close-only Current writer",
                            source: source.into_boxed_dyn_error(),
                        })?;
                    {
                        let mut state = self.0.state();
                        let entry = state
                            .session
                            .members
                            .entries
                            .get(id)
                            .filter(|entry| {
                                entry.native().is_ok_and(|native| {
                                    Arc::ptr_eq(&native.incarnation, &incarnation)
                                })
                            })
                            .ok_or_else(|| ThreadAssemblyError::Identity(id.to_owned()))?;
                        if !matches!(entry.native()?.host().close_storage.as_ref(), Some(CloseStorage::Initialized(current))
                        if Arc::ptr_eq(current, &binding))
                        {
                            continue;
                        }
                        let attachment = state.storage_attachment.clone();
                        let completion = retain_attachment(
                            attachment,
                            thread.clone(),
                            binding.storage.clone(),
                            None,
                        );
                        let entry = state
                            .session
                            .members
                            .entries
                            .get_mut(id)
                            .ok_or_else(|| ThreadAssemblyError::Identity(id.to_owned()))?;
                        entry.native_mut()?.host_mut().close_storage =
                            Some(CloseStorage::Attaching {
                                binding,
                                completion,
                            });
                    }
                    self.publish_observation(id, &thread);
                }
                Some(CloseStorage::Attaching {
                    binding,
                    completion,
                }) => {
                    if purpose == ClosePurpose::Delete && !completion.is_submitted() {
                        // Deletion never starts the Preserve owner's close-only request.
                        return Ok(());
                    }
                    if let Err(source) = completion.join().await {
                        if purpose == ClosePurpose::Delete
                            && matches!(source.as_ref(), ThreadError::Closed)
                        {
                            // Retain the completed rejection, without claiming storage attached.
                            // The deletion join below still owns and releases this exact binding.
                            return Ok(());
                        }
                        return Err(ThreadAssemblyError::Resource {
                            operation: "attach close-only Thread storage",
                            source: Box::new(source),
                        });
                    }
                    let mut state = self.0.state();
                    let entry = state
                        .session
                        .members
                        .entries
                        .get_mut(id)
                        .filter(|entry| {
                            entry
                                .native()
                                .is_ok_and(|native| Arc::ptr_eq(&native.incarnation, &incarnation))
                        })
                        .ok_or_else(|| ThreadAssemblyError::Identity(id.to_owned()))?;
                    entry.native_mut()?.host_mut().close_storage =
                        Some(CloseStorage::Attached(binding));
                    return Ok(());
                }
                Some(CloseStorage::Attached(_)) => return Ok(()),
            }
        }
    }

    /// Whether `id` still holds a private, unpublished storage obligation that this slot's
    /// `token` owns, so that `join_close_storage` settles it from the actual writer facts. An
    /// obligation this token already retracted counts: the join re-reads that settlement.
    async fn owns_private_storage_obligation(
        &self,
        id: &str,
        token: Option<&str>,
    ) -> Result<bool, ThreadAssemblyError> {
        let Some(token) = token else {
            return Ok(false);
        };
        let Some(services) = self.0.state().agent_services.clone() else {
            return Ok(false);
        };
        Ok(services
            .store
            .thread_preparation(id)
            .await
            .map_err(preparation_storage_error)?
            .is_some_and(|record| {
                !record.published
                    && record
                        .storage
                        .as_ref()
                        .is_none_or(|storage| storage.incarnation == token)
            }))
    }

    /// Current writer 准入后观察者可借用原绑定恢复投影；History 的附加由原操作确认。
    /// 观察者不能等待 Core 附加命令，否则该命令的保存屏障可能反过来等待观察者。
    pub(crate) fn projection_storage_binding(
        &self,
        id: &str,
    ) -> Result<Option<Arc<ThreadStorageBinding>>, ThreadAssemblyError> {
        let state = self.0.state();
        let entry = state
            .session
            .members
            .entries
            .get(id)
            .ok_or_else(|| ThreadAssemblyError::Identity(id.to_owned()))?;
        match entry.native()?.host().close_storage.as_ref() {
            Some(CloseStorage::Execution { binding, .. }) => Ok(binding.clone()),
            Some(CloseStorage::Attaching { binding, .. } | CloseStorage::Attached(binding)) => {
                Ok(Some(binding.clone()))
            }
            None if entry.native()?.purpose == EntryPurpose::Execution => Ok(None),
            _ => Err(ThreadAssemblyError::Preparing(id.to_owned())),
        }
    }

    /// Only ordinary execution entries legitimately have no close-only binding. A missing or
    /// unfinished binding on either storage-only purpose cannot count as successful cleanup.
    pub(crate) fn close_storage_binding(
        &self,
        id: &str,
    ) -> Result<Option<Arc<ThreadStorageBinding>>, ThreadAssemblyError> {
        let state = self.0.state();
        let entry = state
            .session
            .members
            .entries
            .get(id)
            .ok_or_else(|| ThreadAssemblyError::Identity(id.to_owned()))?;
        match entry.native()?.host().close_storage.as_ref() {
            Some(CloseStorage::Execution { binding, .. }) => Ok(binding.clone()),
            Some(CloseStorage::Attached(binding)) => Ok(Some(binding.clone())),
            None if entry.native()?.purpose == EntryPurpose::Execution => Ok(None),
            _ => Err(ThreadAssemblyError::Preparing(id.to_owned())),
        }
    }

    pub(crate) fn retained_close_storage_binding(
        &self,
        id: &str,
    ) -> Option<Arc<ThreadStorageBinding>> {
        let state = self.0.state();
        match state
            .session
            .members
            .entries
            .get(id)?
            .native()
            .ok()?
            .host()
            .close_storage
            .as_ref()?
        {
            CloseStorage::Execution { binding, .. } => binding.clone(),
            CloseStorage::Initialized(binding)
            | CloseStorage::Attached(binding)
            | CloseStorage::Attaching { binding, .. } => Some(binding.clone()),
            CloseStorage::Pending { .. } => None,
        }
    }

    pub(crate) async fn close_storage_core(
        &self,
        id: &str,
    ) -> Result<Arc<ThreadStorageBinding>, ThreadAssemblyError> {
        self.attach_close_storage(id).await?;
        let binding = self
            .close_storage_binding(id)?
            .ok_or_else(|| ThreadAssemblyError::Identity(id.to_owned()))?;
        let thread = self
            .observed_thread(id)
            .ok_or_else(|| ThreadAssemblyError::Identity(id.to_owned()))?;
        wait_with_confirmed_current(Some(&binding), &thread, async {
            // Closed can precede a failed close flush while the core is still servicing retries.
            match thread.close().await {
                Err(ThreadError::Closed)
                    if thread.snapshot().lifecycle == ThreadLifecycle::Closed =>
                {
                    thread.flush().await
                }
                result => result,
            }
        })
        .await??;
        Ok(binding)
    }

    pub(crate) async fn join_close_storage(&self, id: &str) -> Result<(), ThreadAssemblyError> {
        self.join_close_storage_for_purpose(id, ClosePurpose::Preserve)
            .await
    }

    pub(crate) async fn join_close_storage_for_purpose(
        &self,
        id: &str,
        purpose: ClosePurpose,
    ) -> Result<(), ThreadAssemblyError> {
        if purpose == ClosePurpose::Delete {
            // Await the retained operation even when its result was a seal rejection. This
            // checks real failures before the binding can enter the physical writer join.
            self.attach_close_storage_for_purpose(id, purpose).await?;
            if let Some(binding) = self.retained_close_storage_binding(id) {
                let thread = self
                    .observed_thread(id)
                    .ok_or_else(|| ThreadAssemblyError::Identity(id.to_owned()))?;
                binding
                    .conversation
                    .close_current(&thread, ClosePurpose::Delete)
                    .await
                    .map_err(preparation_storage_error)?;
                binding
                    .channel
                    .stop_and_join_for_deletion()
                    .await
                    .map_err(preparation_storage_error)?;
            }
            if let Some(CloseStorage::Execution { joined, .. }) = self
                .0
                .state()
                .session
                .members
                .entries
                .get_mut(id)
                .and_then(|entry| entry.native_mut().ok()?.host_mut().close_storage.as_mut())
            {
                *joined = true;
            }
            return Ok(());
        }
        let original = {
            let state = self.0.state();
            match state
                .session
                .members
                .entries
                .get(id)
                .and_then(|entry| entry.native().ok()?.host().close_storage.as_ref())
            {
                Some(CloseStorage::Execution {
                    preparation_storage: Some(token),
                    completion,
                    ..
                }) => state
                    .agent_services
                    .clone()
                    .map(|services| (services, token.clone(), completion.clone())),
                _ => None,
            }
        };
        // The slot keeps its token across a cancelled join, so the durable record alone says
        // what this request already settled. It is read once, before anything below is written.
        let original = match original {
            Some((services, token, completion)) => {
                let record = services
                    .store
                    .thread_preparation(id)
                    .await
                    .map_err(preparation_storage_error)?;
                match record {
                    Some(record) if !record.published => {
                        Some((services, token, completion, record))
                    }
                    _ => None,
                }
            }
            None => None,
        };
        let binding = self.close_storage_binding(id)?;
        let mut checkpoint = None;
        if let Some((services, token, completion, record)) = &original {
            // Only a request that was handed to the Core has a real result. An unsubmitted one
            // is left alone: retirement must not make up the attachment its owner never started.
            if completion.is_submitted() {
                // The actual attach installs the Core's History sink before the Current
                // registration and may register a writer before that writer refuses the epoch,
                // so the result alone proves neither admission nor the absence of a settlement.
                let _ = completion.join().await;
            }
            let thread = self
                .observed_thread(id)
                .ok_or(ThreadAssemblyError::Closed)?;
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
                services
                    .store
                    .target_preparation_save(id, token, through)
                    .await
                    .map_err(preparation_storage_error)?;
            }
            checkpoint = Some(PrivateCheckpoint {
                services: services.clone(),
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
            let thread = self
                .observed_thread(id)
                .ok_or_else(|| ThreadAssemblyError::Identity(id.to_owned()))?;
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
            binding.channel.stop_and_join().await.map_err(|source| {
                ThreadAssemblyError::Resource {
                    operation: "join close-only Thread storage",
                    source: source.into_boxed_dyn_error(),
                }
            })?;
        }
        if let Some(checkpoint) = &checkpoint {
            let services = &checkpoint.services;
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
                        services
                            .store
                            .revoke_preparation_save(id, token)
                            .await
                            .map_err(preparation_storage_error)?;
                    } else if checkpoint
                        .writer
                        .as_ref()
                        .is_some_and(|writer| writer.closed_receipt(checkpoint.epoch).is_some())
                    {
                        services
                            .store
                            .confirm_preparation_save(id, token, checkpoint.through)
                            .await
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
        if let Some(CloseStorage::Execution { joined, .. }) = self
            .0
            .state()
            .session
            .members
            .entries
            .get_mut(id)
            .and_then(|entry| entry.native_mut().ok()?.host_mut().close_storage.as_mut())
        {
            *joined = true;
        }
        Ok(())
    }
}

pub(crate) async fn wait_with_confirmed_current<T>(
    binding: Option<&ThreadStorageBinding>,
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
    services: Arc<super::owner::StudioSessionOwner>,
    token: String,
    /// The closed Core's last commit sequence. It labels the obligation and its receipt; it is
    /// never itself evidence that anything was saved.
    through: u64,
    epoch: any_agent::thread::current::RuntimeEpoch,
    /// The Current writer this Core registered, whether or not it admitted its source.
    writer: Option<Arc<crate::agent_host::current_writer::CurrentWriter>>,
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
                .services
                .store
                .thread_persistence()
                .require_current_writer_retired(id)
                .is_ok()
    }
}

fn preparation_storage_error(source: anyhow::Error) -> ThreadAssemblyError {
    ThreadAssemblyError::Resource {
        operation: "retain private storage responsibility",
        source: source.into_boxed_dyn_error(),
    }
}
