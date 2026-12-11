//! Generation-owned Native installation and private storage acknowledgements.
use crate::{
    ThreadAssemblyError,
    close_storage::{CloseStorage, preparation_storage_error},
    generation::GenerationRegistry,
    session_data_error::adapt_preparation_error,
};
use pl_studio_statistics::{AgentExecutionKey, AgentKey, service::StatisticsService};
use pl_studio_storage::{
    ClosePurpose,
    studio_store::StudioStorage,
    thread_preparation::{PreparationBinding, PreparationDisposition},
};
use std::sync::Arc;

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
