//! 工具启动前的可靠输出和精确元数据准入。
use super::{
    Owner, ThreadError, ThreadLifecycle,
    cold::{ColdStoreError, StorageAdmissionBackpressure, StorageHandle},
    owner::PendingCall,
    task::TaskRecord,
    tool_execution::tool_output_operation,
};
use crate::model::OutputBudget;
use std::sync::Arc;
use tokio::sync::watch;

pub(super) struct AdmissionRefusal {
    error: ColdStoreError,
    provisional: Vec<OutputBudget>,
}

pub(super) enum ToolStartError {
    Capacity(AdmissionRefusal),
    Execution(ThreadError),
}

impl From<ThreadError> for ToolStartError {
    fn from(error: ThreadError) -> Self {
        Self::Execution(error)
    }
}

impl From<AdmissionRefusal> for ToolStartError {
    fn from(refusal: AdmissionRefusal) -> Self {
        Self::Capacity(refusal)
    }
}

impl ToolStartError {
    pub(super) fn into_thread_error(self) -> ThreadError {
        match self {
            Self::Capacity(refusal) => {
                refusal.release();
                ThreadError::StoragePressure
            }
            Self::Execution(error) => error,
        }
    }
}

impl From<ColdStoreError> for AdmissionRefusal {
    fn from(error: ColdStoreError) -> Self {
        Self {
            error,
            provisional: Vec::new(),
        }
    }
}

impl AdmissionRefusal {
    pub(super) fn release(self) -> ColdStoreError {
        for budget in self.provisional {
            budget.release();
        }
        self.error
    }
}

fn short_grant(operation: &str, required: u64, budget: OutputBudget) -> AdmissionRefusal {
    AdmissionRefusal {
        error: ColdStoreError {
            source: Box::new(StorageAdmissionBackpressure(format!(
                "{operation} requires {required} bytes, but storage granted {}",
                budget.limit()
            ))),
        },
        provisional: vec![budget],
    }
}

pub(super) fn reserve_exact(
    store: Option<StorageHandle>,
    thread: &str,
    operation: &str,
    bytes: u64,
) -> Result<OutputBudget, AdmissionRefusal> {
    let budget = OutputBudget::reserve(store, thread, operation, bytes, None)?;
    if budget.limit() < bytes {
        return Err(short_grant(operation, bytes, budget));
    }
    match budget.charge(bytes) {
        Ok(()) => Ok(budget),
        Err(error) => Err(AdmissionRefusal {
            error,
            provisional: vec![budget],
        }),
    }
}

pub(super) struct AdmissionWatch {
    local: Option<watch::Receiver<()>>,
    capacity: Option<watch::Receiver<u64>>,
}

impl AdmissionWatch {
    pub(super) fn before_attempt(io: &super::owner::OwnerIo) -> Self {
        let mut watch = Self {
            local: io.pressure_updates.clone(),
            capacity: io.capacity_updates.clone(),
        };
        if let Some(local) = &mut watch.local {
            local.mark_unchanged();
        }
        if let Some(capacity) = &mut watch.capacity {
            capacity.mark_unchanged();
        }
        watch
    }

    pub(super) fn waiting(&self) -> bool {
        matches!(
            self.local.as_ref().map(watch::Receiver::has_changed),
            Some(Ok(false))
        ) && !self
            .capacity
            .as_ref()
            .is_some_and(|rx| rx.has_changed().unwrap_or(false))
    }

    pub(super) fn after_refusal(mut self, owner: &Owner, refusal: AdmissionRefusal) -> Self {
        if let (Some(updates), Some(store)) = (self.local.as_mut(), owner.cold.as_ref())
            && !refusal.provisional.is_empty()
        {
            let rolled_back = refusal
                .provisional
                .iter()
                .map(OutputBudget::limit)
                .sum::<u64>();
            let before = store.pressure(&owner.id);
            let already_notified = updates.has_changed().unwrap_or(false)
                || self
                    .capacity
                    .as_ref()
                    .is_some_and(|rx| rx.has_changed().unwrap_or(false));
            refusal.release();
            if !already_notified {
                // 回滚本身也可能发通知。先消化该通知，再读存储进度，以免吞掉
                // 与回滚同时发生的落盘或其他调用释放的真实额度。
                updates.mark_unchanged();
                if let Some(capacity) = &mut self.capacity {
                    capacity.mark_unchanged();
                }
                let after = store.pressure(&owner.id);
                if after.thread_bytes < before.thread_bytes.saturating_sub(rolled_back)
                    || after.store_bytes < before.store_bytes.saturating_sub(rolled_back)
                    || after.durable_sequence != before.durable_sequence
                    || after.fault_generation != before.fault_generation
                    || after.recovered_generation != before.recovered_generation
                    || after.fault != before.fault
                    || after.error.is_some() != before.error.is_some()
                {
                    updates.mark_changed();
                }
            }
        } else {
            refusal.release();
        }
        self
    }
}

impl Owner {
    pub(super) fn stage_top_level_call(
        &mut self,
        plan: &crate::tool::opaque::ToolPlan,
        call: crate::model::ModelToolCall,
        turn_id: String,
        context: crate::context::ContextSnapshot,
        model_projection: Option<crate::context::OpaquePayload>,
    ) -> Result<(), ThreadError> {
        let executor = plan.get(&call.tool_id).ok_or(ThreadError::MissingCall)?;
        self.pending.insert(
            call.call_id.clone(),
            PendingCall {
                context,
                model_projection,
                turn_id,
                call,
                executor: executor.clone(),
                parent_call_id: None,
                nested_plan: executor.may_call_nested().then(|| Arc::new(plan.clone())),
                discovery_plan: executor
                    .may_discover_tools()
                    .then(|| plan.discovery())
                    .flatten(),
            },
        );
        Ok(())
    }

    pub(super) fn reserve_tool_output(&mut self, id: &str) -> Result<(), ToolStartError> {
        if self.state.lifecycle != ThreadLifecycle::Open {
            return Err(ThreadError::Closed.into());
        }
        let call = self.pending.get(id).ok_or(ThreadError::MissingCall)?;
        // 内容、上下文和冻结的工具定义沿用原有共享所有权。这里计入新增任务及其标识。
        let bytes = 1024_u64
            .saturating_add((size_of::<PendingCall>() + size_of::<TaskRecord>()) as u64)
            .saturating_add(
                (call.call.call_id.len() * 4
                    + call.call.tool_id.len() * 3
                    + call.turn_id.len()
                    + call.parent_call_id.as_ref().map_or(0, String::len)) as u64,
            );
        // 先保留精确的任务元数据，避免可接受部分授予的输出申请耗尽共同预算。
        let metadata = reserve_exact(
            self.cold.clone(),
            &self.id,
            &format!("task-metadata:{id}"),
            bytes,
        )?;
        let operation = tool_output_operation(id);
        let output = match self.reserve_operation_budget(&operation) {
            Ok(output) if output.limit() > 0 => output,
            result => {
                let mut refusal = match result {
                    Ok(output) => short_grant(&operation, 1, output),
                    Err(error) => error.into(),
                };
                refusal.provisional.push(metadata);
                return Err(refusal.into());
            }
        };
        self.task_metadata.insert(id.to_owned(), metadata);
        self.operation_budgets.insert(operation, Arc::new(output));
        Ok(())
    }

    pub(super) fn release_tool_admission(&mut self, id: &str) {
        if let Some(metadata) = self.task_metadata.remove(id) {
            metadata.release();
        }
        self.finish_operation_output(&tool_output_operation(id));
    }
}
