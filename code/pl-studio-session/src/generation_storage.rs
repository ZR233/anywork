//! Generation-owned Native installation and private storage acknowledgements.
mod directory;
mod storage_member;

use crate::{
    ThreadAssemblyError,
    close_storage::{
        CloseStorage, PrivateStorageJoin, join_deleted_storage, join_preserved_storage,
        preparation_storage_error, retain_attachment, wait_with_confirmed_current,
    },
    conversation_store::ProjectionBinding,
    generation::GenerationRegistry,
    members::EntryPurpose,
    session_data_error::adapt_preparation_error,
};
use any_agent::thread::{ThreadError, ThreadLifecycle, current::ThreadCurrent};
use futures::future::BoxFuture;
use pl_studio_statistics::{AgentExecutionKey, AgentKey, service::StatisticsService};
use pl_studio_storage::{
    ClosePurpose,
    studio_store::StudioStorage,
    thread_preparation::{PreparationBinding, PreparationDisposition},
};
use std::sync::Arc;
pub use storage_member::{ReportRecipient, StorageOnlyMember};

/// Exact concrete application dependencies used by a generation. These are handles to
/// the one directory, persistence and statistics owners, not per-generation copies of them.
#[derive(Clone)]
pub struct GenerationProduct {
    pub(crate) storage: StudioStorage,
    pub(crate) directory: crate::directory_state::StudioDirectoryState,
    statistics: StatisticsService,
    publish_native_tools: Arc<dyn Fn(&str) + Send + Sync>,
}

impl std::fmt::Debug for GenerationProduct {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GenerationProduct")
    }
}

impl GenerationProduct {
    pub fn new(
        storage: StudioStorage,
        directory: crate::directory_state::StudioDirectoryState,
        statistics: StatisticsService,
        publish_native_tools: impl Fn(&str) + Send + Sync + 'static,
    ) -> Self {
        Self {
            storage,
            directory,
            statistics,
            publish_native_tools: Arc::new(publish_native_tools),
        }
    }

    pub(crate) fn publish_native_tools(&self, id: &str) {
        (self.publish_native_tools)(id);
    }
}

impl<H> GenerationRegistry<H> {
    pub async fn attach_execution_storage(&self, id: &str) -> Result<(), ThreadAssemblyError> {
        let services = self.state().product.clone();
        let preparation = match &services {
            Some(services) => services
                .storage
                .thread_preparation(id)
                .await
                .map_err(adapt_preparation_error)
                .map_err(preparation_storage_error)?,
            None => None,
        };
        let (thread, binding, identity, completion) = {
            let state = self.state();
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
            }) = native.attachment.close_storage.as_ref()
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
            let incarnation = pl_studio_protocol::new_id("preparation-storage");
            let through = thread.snapshot().commit_sequence;
            if let Err(error) = services
                .storage
                .require_preparation_save(id, &incarnation, through)
                .await
            {
                if let Some(statistics) = &statistics {
                    services.statistics.end_native_execution(statistics).await;
                }
                return Err(preparation_storage_error(adapt_preparation_error(error)));
            }
            Some(incarnation)
        } else {
            None
        };
        {
            // The entry already owns the original operation and History worker. Publish the
            // private token into that slot before polling the operation.
            let mut state = self.state();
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
            }) = native.attachment.close_storage.as_mut()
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
        services: Option<&GenerationProduct>,
        identity: &pl_studio_protocol::AgentThreadIdentity,
        thread: &any_agent::thread::AgentHost,
        storage: &pl_studio_storage::thread_writer::ThreadStorageSink,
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
            instance_id: pl_studio_protocol::new_id("statistics-execution"),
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
    pub async fn finish_execution_statistics(&self, id: &str) {
        let (statistics, service) = {
            let mut state = self.state();
            let statistics = state
                .session
                .members
                .entries
                .get_mut(id)
                .and_then(|entry| entry.native_mut().ok())
                .and_then(|native| match native.attachment.close_storage.as_mut() {
                    Some(CloseStorage::Execution { statistics, .. }) => statistics.take(),
                    _ => None,
                });
            (
                statistics,
                state
                    .product
                    .as_ref()
                    .map(|product| product.statistics.clone()),
            )
        };
        if let (Some(statistics), Some(service)) = (statistics, service) {
            service.end_native_execution(&statistics).await;
        }
    }
}

pub async fn confirm_preparation_closed(
    storage: Option<&StudioStorage>,
    id: &str,
    retired: bool,
    purpose: ClosePurpose,
) -> Result<(), ThreadAssemblyError> {
    if let Some(storage) = storage {
        let record = if purpose == ClosePurpose::Delete {
            storage.thread_preparation_for_deletion(id).await
        } else {
            storage
                .thread_preparation(id)
                .await
                .map_err(adapt_preparation_error)
        }
        .map_err(preparation_storage_error)?;
        if !record.as_ref().is_some_and(|record| !record.published) {
            return Ok(());
        }
        if purpose == ClosePurpose::Delete {
            storage.confirm_preparation_stop_for_deletion(id).await
        } else {
            storage
                .confirm_preparation_stop(id)
                .await
                .map_err(adapt_preparation_error)
        }
        .map_err(preparation_storage_error)?;
        if retired {
            let pending_host = purpose == ClosePurpose::Preserve
                && record.as_ref().is_some_and(|record| {
                    matches!(
                        record.disposition,
                        PreparationDisposition::Pending | PreparationDisposition::Remove
                    )
                })
                && storage
                    .host_execution()
                    .host_execution_allocation(id)
                    .await
                    .map_err(preparation_storage_error)?
                    .is_some_and(|allocation| !allocation.removed);
            let pending_workspace = purpose == ClosePurpose::Preserve
                && record.as_ref().is_some_and(|record| {
                    record.disposition == PreparationDisposition::Remove
                        && matches!(record.binding, PreparationBinding::Bound { .. })
                        && !record
                            .workspace_cleanup
                            .is_some_and(|progress| progress.cleaned)
                });
            if pending_host || pending_workspace {
                // Runtime close is complete; the retained preparation must still settle
                // its two allocations before its independent retirement can be ACKed.
                return Ok(());
            }
            storage
                .confirm_preparation_retirement(id)
                .await
                .map_err(adapt_preparation_error)
                .map_err(preparation_storage_error)?;
        }
    }
    Ok(())
}

impl<H> GenerationRegistry<H> {
    pub fn require_activation_checkpoint_ready(&self, id: &str) -> Result<(), ThreadAssemblyError> {
        let storage = self
            .state()
            .product
            .as_ref()
            .map(|product| product.storage.clone());
        match storage {
            Some(storage) => {
                crate::close_storage::require_activation_checkpoint_ready(&storage, id)
            }
            None => Ok(()),
        }
    }

    pub async fn publish_prepared_root(&self, id: &str) -> Result<(), ThreadAssemblyError> {
        let storage = self
            .state()
            .product
            .as_ref()
            .map(|product| product.storage.clone());
        if let Some(storage) = storage
            && storage
                .thread_preparation(id)
                .await
                .map_err(adapt_preparation_error)
                .map_err(|source| ThreadAssemblyError::Resource {
                    operation: "read root preparation publication",
                    source: source.into_boxed_dyn_error(),
                })?
                .is_some()
        {
            storage
                .publish_preparation(id)
                .await
                .map_err(adapt_preparation_error)
                .map_err(|source| ThreadAssemblyError::Resource {
                    operation: "confirm root preparation publication",
                    source: source.into_boxed_dyn_error(),
                })?;
        }
        Ok(())
    }

    pub async fn confirm_preparation_closure(
        &self,
        id: &str,
        retired: bool,
        purpose: ClosePurpose,
    ) -> Result<(), ThreadAssemblyError> {
        let storage = self
            .state()
            .product
            .as_ref()
            .map(|product| product.storage.clone());
        confirm_preparation_closed(storage.as_ref(), id, retired, purpose).await
    }
}

impl<H> GenerationRegistry<H> {
    pub async fn attach_close_storage_for_purpose(
        &self,
        id: &str,
        purpose: ClosePurpose,
        open_cold: impl for<'a> Fn(
            &'a pl_studio_protocol::Thread,
            &'a ThreadCurrent,
        )
            -> BoxFuture<'a, Result<Arc<ProjectionBinding>, ThreadAssemblyError>>
        + Send
        + Sync,
    ) -> Result<(), ThreadAssemblyError> {
        loop {
            let owned = self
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
                            native.attachment.close_storage.clone(),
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
                    let binding = open_cold(&record, &current).await?;
                    {
                        let mut state = self.state();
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
                        entry.native_mut()?.attachment.close_storage =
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
                        let mut state = self.state();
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
                        if !matches!(entry.native()?.attachment.close_storage.as_ref(), Some(CloseStorage::Initialized(current))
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
                        entry.native_mut()?.attachment.close_storage =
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
                    let mut state = self.state();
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
                    entry.native_mut()?.attachment.close_storage =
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
        let storage = self
            .state()
            .product
            .as_ref()
            .map(|product| product.storage.clone());
        let Some(storage) = storage else {
            return Ok(false);
        };
        Ok(storage
            .thread_preparation(id)
            .await
            .map_err(adapt_preparation_error)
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
    pub fn projection_storage_binding(
        &self,
        id: &str,
    ) -> Result<Option<Arc<ProjectionBinding>>, ThreadAssemblyError> {
        let state = self.state();
        let entry = state
            .session
            .members
            .entries
            .get(id)
            .ok_or_else(|| ThreadAssemblyError::Identity(id.to_owned()))?;
        match entry.native()?.attachment.close_storage.as_ref() {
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
    pub fn close_storage_binding(
        &self,
        id: &str,
    ) -> Result<Option<Arc<ProjectionBinding>>, ThreadAssemblyError> {
        let state = self.state();
        let entry = state
            .session
            .members
            .entries
            .get(id)
            .ok_or_else(|| ThreadAssemblyError::Identity(id.to_owned()))?;
        match entry.native()?.attachment.close_storage.as_ref() {
            Some(CloseStorage::Execution { binding, .. }) => Ok(binding.clone()),
            Some(CloseStorage::Attached(binding)) => Ok(Some(binding.clone())),
            None if entry.native()?.purpose == EntryPurpose::Execution => Ok(None),
            _ => Err(ThreadAssemblyError::Preparing(id.to_owned())),
        }
    }

    pub async fn join_close_only_core(
        &self,
        id: &str,
    ) -> Result<Arc<ProjectionBinding>, ThreadAssemblyError> {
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

    pub async fn join_close_storage_for_purpose(
        &self,
        id: &str,
        purpose: ClosePurpose,
    ) -> Result<(), ThreadAssemblyError> {
        if purpose == ClosePurpose::Delete {
            if let Some(binding) = self.retained_close_storage_binding(id) {
                let thread = self
                    .observed_thread(id)
                    .ok_or_else(|| ThreadAssemblyError::Identity(id.to_owned()))?;
                join_deleted_storage(&binding, &thread).await?;
            }
            if let Some(CloseStorage::Execution { joined, .. }) = self
                .state()
                .session
                .members
                .entries
                .get_mut(id)
                .and_then(|entry| entry.native_mut().ok()?.attachment.close_storage.as_mut())
            {
                *joined = true;
            }
            return Ok(());
        }
        let original = {
            let state = self.state();
            match state
                .session
                .members
                .entries
                .get(id)
                .and_then(|entry| entry.native().ok()?.attachment.close_storage.as_ref())
            {
                Some(CloseStorage::Execution {
                    preparation_storage: Some(token),
                    completion,
                    ..
                }) => state
                    .product
                    .as_ref()
                    .map(|product| (product.storage.clone(), token.clone(), completion.clone())),
                _ => None,
            }
        };
        // The slot keeps its token across a cancelled join, so the durable record alone says
        // what this request already settled. It is read once, before anything below is written.
        let original = match original {
            Some((storage, token, completion)) => {
                PrivateStorageJoin::load(storage, id, token, completion).await?
            }
            None => None,
        };
        let binding = self.close_storage_binding(id)?;
        join_preserved_storage(id, binding, original, || self.observed_thread(id)).await?;
        if let Some(CloseStorage::Execution { joined, .. }) = self
            .state()
            .session
            .members
            .entries
            .get_mut(id)
            .and_then(|entry| entry.native_mut().ok()?.attachment.close_storage.as_mut())
        {
            *joined = true;
        }
        Ok(())
    }
}
