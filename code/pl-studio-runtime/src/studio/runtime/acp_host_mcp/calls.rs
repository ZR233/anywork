//! Call routing and execution ownership for one published ACP Host MCP instance.

use std::{
    collections::BTreeMap,
    sync::Mutex,
    time::{Duration, SystemTime},
};

use any_agent::{
    thread::task::TaskStatus,
    tool::task::{ExecutionIdentity, ExecutionLease, ExecutionTasks, TaskCancellationReceipt},
};
use anyhow::{Context, Result, ensure};
use futures::{StreamExt, stream::FuturesUnordered};
use pl_acp::session::RunId;
use pl_agent_tool::{
    ToolDefinition,
    typed::{input_schema_for, output_schema_for},
};
use pl_studio_mcp::{HostCall, HostCallOutcome, HostCallState, HostError, HostResult};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::{
    BindingReply, HostBinding, InvocationResult, ObservedCancellation, control_result,
    prepare_binding,
};
use crate::{
    studio::runtime::{
        acp_business::{AcpWorkflowPlanOwner, InteractionStatus},
        acp_workspace_tools::{
            WorkspaceTools,
            task_contract::{
                self, CancelTaskInput, QueryOutput, QueryTaskInput, TaskStatusView, WaitInput,
                WaitOutput,
            },
        },
        format_export_utc_rfc3339,
    },
    tool_json::JsonToolInput,
};
use pl_tool::collaboration::control::ControlError;

const HANDOFF: Duration = Duration::from_millis(250);

#[derive(Clone, Copy)]
pub(super) enum Disposition {
    Owned,
    Workspace,
    PromptBound { may_interact: bool },
    InteractionStatus,
    Management(Management),
}

#[derive(Clone, Copy)]
pub(super) enum Management {
    List,
    Get,
    Wait,
    Cancel,
}

#[derive(Clone)]
struct Origin {
    tool: String,
    run: Option<RunId>,
    accepted_at: SystemTime,
    source: Source,
}

#[derive(Clone, Copy)]
enum Source {
    Owned { may_interact: bool },
    Workspace,
}

struct Completion {
    result: CompletionResult,
    at: SystemTime,
}

enum CompletionResult {
    Tool(HostResult),
    Interaction { id: String, first_acceptance: bool },
    Cancelled(Option<HostResult>),
    Unavailable,
}

pub(super) struct CallRegistry {
    owned: ExecutionTasks<Completion>,
    origins: Mutex<BTreeMap<String, Origin>>,
    opened_at: SystemTime,
    pub(super) workspace: Option<std::sync::Arc<WorkspaceTools>>,
    pub(super) workflow: Option<std::sync::Arc<AcpWorkflowPlanOwner>>,
    #[cfg(test)]
    pub(super) interaction_wait_ready: tokio::sync::Notify,
    #[cfg(all(test, target_os = "linux"))]
    pub(super) interaction_dispatch_gate: std::sync::OnceLock<(RunId, CancellationToken)>,
}

impl Default for CallRegistry {
    fn default() -> Self {
        Self {
            owned: ExecutionTasks::default(),
            origins: Mutex::new(BTreeMap::new()),
            opened_at: SystemTime::now(),
            workspace: None,
            workflow: None,
            #[cfg(test)]
            interaction_wait_ready: tokio::sync::Notify::new(),
            #[cfg(all(test, target_os = "linux"))]
            interaction_dispatch_gate: std::sync::OnceLock::new(),
        }
    }
}

impl CallRegistry {
    pub(super) fn stop(&self) {
        self.owned.stop_admission();
        self.owned.cancel_all();
    }

    pub(super) async fn join(&self) {
        self.owned.join().await;
    }

    fn origins(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Origin>> {
        self.origins
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn origin(&self, id: &str) -> Option<Origin> {
        self.origins().get(id).cloned()
    }

    /// A nonblocking, Studio-only proof about an already admitted call. Both
    /// unknown and potentially interactive origins must be treated as private.
    pub(super) fn has_ordinary_origin(&self, id: &str) -> bool {
        self.origins.try_lock().is_ok_and(|origins| {
            origins.get(id).is_some_and(|origin| {
                matches!(
                    origin.source,
                    Source::Workspace
                        | Source::Owned {
                            may_interact: false
                        }
                )
            })
        })
    }

    fn register(&self, id: &str, tool: String, run: Option<RunId>, source: Source) {
        let previous = self.origins().insert(
            id.into(),
            Origin {
                tool,
                run,
                accepted_at: SystemTime::now(),
                source,
            },
        );
        assert!(previous.is_none(), "reused Host MCP execution identity");
    }

    pub(super) fn register_workspace(
        &self,
        id: String,
        tool: String,
        run: Option<RunId>,
    ) -> WorkspaceAdmission<'_> {
        self.register(&id, tool, run, Source::Workspace);
        WorkspaceAdmission { registry: self, id }
    }

    pub(super) async fn invoke_owned(
        &self,
        identity: ExecutionIdentity,
        run: Option<RunId>,
        may_interact: bool,
        observer: CancellationToken,
        cancellation: CancellationToken,
        work: impl Future<Output = InvocationResult> + Send + 'static,
    ) -> Result<HostCallOutcome, HostError> {
        if observer.is_cancelled() || cancellation.is_cancelled() {
            return Err(HostError::Closed);
        }
        let id = identity.task_id.clone();
        self.register(
            &id,
            identity.tool_id.clone(),
            run,
            Source::Owned { may_interact },
        );
        let lease = self
            .owned
            .start(identity, cancellation.clone(), async move {
                let result = match work.await {
                    Ok(BindingReply::Tool(result)) => CompletionResult::Tool(result),
                    Ok(BindingReply::Interaction {
                        id,
                        first_acceptance,
                        ..
                    }) => CompletionResult::Interaction {
                        id,
                        first_acceptance,
                    },
                    Ok(BindingReply::Workspace(_)) => CompletionResult::Unavailable,
                    Err(ControlError::Closed) if cancellation.is_cancelled() => {
                        CompletionResult::Cancelled(None)
                    }
                    Err(ControlError::Service(source)) => {
                        match source.downcast::<ObservedCancellation>() {
                            Ok(cancelled) => CompletionResult::Cancelled(Some(cancelled.0)),
                            Err(source) => CompletionResult::Tool(control_result(
                                ControlError::Service(source),
                            )),
                        }
                    }
                    Err(error) => CompletionResult::Tool(control_result(error)),
                };
                Completion {
                    result,
                    at: SystemTime::now(),
                }
            });
        let lease = lease.map_err(|_| {
            self.origins().remove(&id);
            HostError::Closed
        })?;
        let origin = self.origin(&id).expect("admitted execution origin");
        let call = tokio::select! {
            biased;
            _ = observer.cancelled() => return Err(HostError::Closed),
            result = lease.wait() => {
                if let Ok(completion) = result
                    && let CompletionResult::Interaction { id, first_acceptance } = &completion.result
                {
                    let task_id = interaction_task_id(id);
                    self.interaction(&task_id, id, *first_acceptance, &observer)
                        .await?
                        .ok_or(HostError::ResultUnavailable)?
                } else {
                    self.owned_call(&id, &origin, &lease, &observer).await?
                }
            }
            _ = tokio::time::sleep(HANDOFF) => snapshot(
                id, origin.accepted_at, origin.accepted_at, HostCallState::Pending
            ),
        };
        Ok(HostCallOutcome::Accepted(call))
    }

    async fn owned_call(
        &self,
        id: &str,
        origin: &Origin,
        lease: &ExecutionLease<Completion>,
        observer: &CancellationToken,
    ) -> Result<HostCall, HostError> {
        let (at, state) = match lease.result() {
            None => (origin.accepted_at, HostCallState::Pending),
            Some(Err(_)) => (
                origin.accepted_at,
                HostCallState::Failed(HostError::ResultUnavailable),
            ),
            Some(Ok(completion)) => {
                let state = match &completion.result {
                    CompletionResult::Interaction {
                        id: interaction, ..
                    } => {
                        return self
                            .interaction(id, interaction, false, observer)
                            .await?
                            .ok_or(HostError::ResultUnavailable);
                    }
                    CompletionResult::Tool(result) => HostCallState::Complete(result.clone()),
                    CompletionResult::Cancelled(partial_result) => HostCallState::Cancelled {
                        partial_result: partial_result.clone(),
                    },
                    CompletionResult::Unavailable => {
                        HostCallState::Failed(HostError::ResultUnavailable)
                    }
                };
                (completion.at, state)
            }
        };
        Ok(snapshot(id.into(), origin.accepted_at, at, state))
    }

    async fn interaction(
        &self,
        task_id: &str,
        id: &str,
        first_acceptance: bool,
        observer: &CancellationToken,
    ) -> Result<Option<HostCall>, HostError> {
        let Some(owner) = &self.workflow else {
            return Ok(None);
        };
        let Some(reply) = owner
            .query_interaction_receipt(id, observer)
            .await
            .map_err(|_| HostError::ResultUnavailable)?
        else {
            return Ok(None);
        };
        let created_at = self
            .origin(&interaction_task_id(id))
            .map_or(self.opened_at, |origin| origin.accepted_at);
        let status = reply.status();
        let (value, _) = reply
            .into_parts()
            .map_err(|_| HostError::ResultUnavailable)?;
        let mut receipt = HostResult::json(value, false);
        if matches!(status, InteractionStatus::Pending) && first_acceptance {
            receipt.interaction_id = Some(id.into());
        }
        Ok(interaction_call_state(status, receipt)
            .map(|state| snapshot(task_id.into(), created_at, created_at, state)))
    }

    pub(super) fn resume_interaction(
        &self,
        id: String,
        status: InteractionStatus,
        receipt: HostResult,
    ) -> Result<HostCallOutcome, HostError> {
        let task_id = interaction_task_id(&id);
        let created_at = self
            .origin(&task_id)
            .map_or(self.opened_at, |origin| origin.accepted_at);
        let state = interaction_call_state(status, receipt).ok_or(HostError::InvalidRequest)?;
        Ok(HostCallOutcome::Accepted(snapshot(
            task_id, created_at, created_at, state,
        )))
    }

    pub(super) async fn get(
        &self,
        id: &str,
        observer: CancellationToken,
    ) -> Result<HostCall, HostError> {
        if observer.is_cancelled() {
            return Err(HostError::Closed);
        }
        if let Some(origin) = self.origin(id) {
            return match origin.source {
                Source::Workspace => self
                    .workspace
                    .as_ref()
                    .ok_or(HostError::ResultUnavailable)?
                    .get_call(id, observer)
                    .await?
                    .ok_or(HostError::ResultUnavailable),
                Source::Owned { may_interact } => {
                    if may_interact
                        && let Some(interaction) = interaction_id(id)
                        && let Some(call) =
                            self.interaction(id, interaction, false, &observer).await?
                    {
                        return Ok(call);
                    }
                    let (_, lease) = self
                        .owned
                        .get(id)
                        .map_err(|_| HostError::ResultUnavailable)?;
                    self.owned_call(id, &origin, &lease, &observer).await
                }
            };
        }
        let interaction = interaction_id(id).ok_or(HostError::CallUnavailable)?;
        self.interaction(id, interaction, false, &observer)
            .await?
            .ok_or(HostError::CallUnavailable)
    }

    async fn status(&self, id: &str) -> Result<TaskStatusView, HostError> {
        if let Some(origin) = self.origin(id) {
            return match origin.source {
                Source::Workspace => self
                    .workspace
                    .as_ref()
                    .and_then(|owner| owner.task_status(id))
                    .ok_or(HostError::ResultUnavailable),
                Source::Owned { may_interact } => {
                    if may_interact
                        && let Some(interaction) = interaction_id(id)
                        && let Some(status) = self.find_interaction_status(interaction).await?
                    {
                        return Ok(status);
                    }
                    let (task, lease) = self
                        .owned
                        .get(id)
                        .map_err(|_| HostError::ResultUnavailable)?;
                    let status = match lease.result() {
                        None => TaskStatus::Running,
                        Some(Ok(result)) => match &result.result {
                            CompletionResult::Interaction { id, .. } => {
                                self.interaction_status(id, HostError::ResultUnavailable)
                                    .await?
                                    .status
                            }
                            CompletionResult::Tool(result) if !result.is_error => {
                                TaskStatus::Succeeded
                            }
                            CompletionResult::Cancelled(_) => TaskStatus::Cancelled,
                            _ => TaskStatus::Failed,
                        },
                        Some(Err(_)) => TaskStatus::Failed,
                    };
                    Ok(TaskStatusView {
                        task_id: id.into(),
                        tool_id: origin.tool,
                        status,
                        cancel_requested: task.cancel_requested,
                    })
                }
            };
        }
        self.interaction_status(
            interaction_id(id).ok_or(HostError::CallUnavailable)?,
            HostError::CallUnavailable,
        )
        .await
    }

    async fn interaction_status(
        &self,
        id: &str,
        unavailable: HostError,
    ) -> Result<TaskStatusView, HostError> {
        self.find_interaction_status(id).await?.ok_or(unavailable)
    }

    async fn find_interaction_status(&self, id: &str) -> Result<Option<TaskStatusView>, HostError> {
        let Some(owner) = &self.workflow else {
            return Ok(None);
        };
        Ok(owner
            .list_interaction_receipts()
            .await
            .map_err(|_| HostError::ResultUnavailable)?
            .into_iter()
            .find(|entry| entry.interaction_id == id)
            .and_then(|entry| interaction_view(&entry.interaction_id, entry.tool_id, entry.status)))
    }

    pub(super) async fn cancel(&self, id: &str) -> Result<TaskCancellationReceipt, HostError> {
        if let Some(origin) = self.origin(id) {
            match origin.source {
                Source::Workspace => {
                    return self
                        .workspace
                        .as_ref()
                        .and_then(|owner| owner.cancel_task(id))
                        .ok_or(HostError::ResultUnavailable);
                }
                Source::Owned { may_interact } => {
                    if may_interact
                        && let Some(interaction) = interaction_id(id)
                        && let Some(status) = self.find_interaction_status(interaction).await?
                    {
                        return cancel_interaction(status);
                    }
                    let (_, lease) = self
                        .owned
                        .get(id)
                        .map_err(|_| HostError::ResultUnavailable)?;
                    if let Some(Ok(result)) = lease.result()
                        && let CompletionResult::Interaction { id, .. } = &result.result
                    {
                        return cancel_interaction(
                            self.interaction_status(id, HostError::ResultUnavailable)
                                .await?,
                        );
                    }
                    return self
                        .owned
                        .cancel(id)
                        .map_err(|_| HostError::ResultUnavailable);
                }
            }
        }
        cancel_interaction(
            self.interaction_status(
                interaction_id(id).ok_or(HostError::CallUnavailable)?,
                HostError::CallUnavailable,
            )
            .await?,
        )
    }

    async fn list(
        &self,
        filter: ListInput,
        active_run: Option<RunId>,
    ) -> Result<Vec<TaskStatusView>> {
        let origins = self.origins().clone();
        let mut candidates = Vec::new();
        if let Some(owner) = &self.workflow {
            for receipt in owner.list_interaction_receipts().await? {
                let id = interaction_task_id(&receipt.interaction_id);
                let origin = origins.get(&id);
                if filter.matches_run(origin.and_then(|origin| origin.run), active_run)
                    && filter.matches_tool(&receipt.tool_id)
                    && let Some(view) =
                        interaction_view(&receipt.interaction_id, receipt.tool_id, receipt.status)
                {
                    candidates.push(view);
                }
            }
        }
        if let Some(owner) = &self.workspace {
            candidates.extend(owner.list_tasks().into_iter().filter(|task| {
                origins.get(&task.task_id).is_some_and(|origin| {
                    filter.matches_run(origin.run, active_run) && filter.matches_tool(&origin.tool)
                })
            }));
        }
        for (id, origin) in origins {
            if !filter.matches_run(origin.run, active_run) || !filter.matches_tool(&origin.tool) {
                continue;
            }
            if !matches!(origin.source, Source::Owned { .. }) {
                continue;
            }
            let Ok((_, lease)) = self.owned.get(&id) else {
                continue;
            };
            if let Some(Ok(completion)) = lease.result()
                && matches!(&completion.result, CompletionResult::Interaction { .. })
            {
                continue;
            }
            if !candidates.iter().any(|task| task.task_id == id) {
                candidates.push(self.status(&id).await?);
            }
        }
        Ok(candidates)
    }

    async fn query(
        &self,
        input: QueryTaskInput,
        cancellation: CancellationToken,
    ) -> Result<QueryOutput> {
        let id = &input.task_id;
        if self
            .origin(id)
            .is_some_and(|origin| matches!(origin.source, Source::Workspace))
        {
            return self
                .workspace
                .as_ref()
                .context(HostError::ResultUnavailable)?
                .query_task(id, input.result_cursor, cancellation)
                .await?
                .context(HostError::ResultUnavailable);
        }
        let task = self.status(id).await?;
        let result = if let Some(cursor) = input.result_cursor {
            match self.get(id, cancellation).await?.state {
                HostCallState::Complete(result)
                | HostCallState::Cancelled {
                    partial_result: Some(result),
                } => Some(task_contract::result_page(
                    &serde_json::to_vec(&result)?,
                    cursor,
                )?),
                HostCallState::Failed(error) => return Err(error.into()),
                _ => None,
            }
        } else {
            None
        };
        Ok(QueryOutput {
            task,
            transfer_progress: None,
            result,
            archive_error: None,
            output_repairs: Vec::new(),
        })
    }

    async fn wait_one(&self, id: &str, cancellation: CancellationToken) -> Result<()> {
        if let Some(origin) = self.origin(id) {
            match origin.source {
                Source::Workspace => {
                    return Ok(self
                        .workspace
                        .as_ref()
                        .context(HostError::ResultUnavailable)?
                        .wait_task(id, cancellation)
                        .await?);
                }
                Source::Owned { may_interact } => {
                    let (_, lease) = self.owned.get(id)?;
                    if let Ok(result) = lease.wait().await
                        && let CompletionResult::Interaction { id, .. } = &result.result
                    {
                        return self
                            .wait_interaction(id, cancellation, HostError::ResultUnavailable)
                            .await;
                    }
                    if may_interact
                        && let Some(interaction) = interaction_id(id)
                        && self.find_interaction_status(interaction).await?.is_some()
                    {
                        return self
                            .wait_interaction(
                                interaction,
                                cancellation,
                                HostError::ResultUnavailable,
                            )
                            .await;
                    }
                    return Ok(());
                }
            }
        }
        self.wait_interaction(
            interaction_id(id).context(HostError::CallUnavailable)?,
            cancellation,
            HostError::CallUnavailable,
        )
        .await
    }

    async fn wait_interaction(
        &self,
        id: &str,
        cancellation: CancellationToken,
        unavailable: HostError,
    ) -> Result<()> {
        let owner = self.workflow.as_ref().context(unavailable.clone())?;
        let mut changes = owner.subscribe_interaction_wake();
        loop {
            if self
                .interaction_status(id, unavailable.clone())
                .await?
                .status
                != TaskStatus::Running
            {
                return Ok(());
            }
            #[cfg(test)]
            self.interaction_wait_ready.notify_one();
            tokio::select! {
                update = changes.changed() => update?,
                _ = cancellation.cancelled() => return Err(HostError::Closed.into()),
            }
        }
    }

    async fn wait(&self, input: WaitInput, cancellation: CancellationToken) -> Result<WaitOutput> {
        let timeout = input.timeout_ms.unwrap_or(60_000);
        ensure!(
            (1..=300_000).contains(&timeout),
            "wait timeout must be between 1 and 300000 milliseconds"
        );
        let mut tasks = Vec::with_capacity(input.task_ids.len());
        for id in &input.task_ids {
            tasks.push(self.status(id).await?);
        }
        let timed_out = if tasks.iter().any(|task| task.status != TaskStatus::Running) {
            false
        } else {
            let mut waits: FuturesUnordered<_> = input
                .task_ids
                .iter()
                .map(|id| self.wait_one(id, cancellation.clone()))
                .collect();
            let first = async {
                match waits.next().await {
                    Some(result) => result,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = cancellation.cancelled() => return Err(HostError::Closed.into()),
                result = tokio::time::timeout(Duration::from_millis(timeout), first) => match result {
                    Ok(result) => { result?; false },
                    Err(_) => true,
                },
            }
        };
        for task in &mut tasks {
            *task = self.status(&task.task_id).await?;
        }
        let timed_out = timed_out && tasks.iter().all(|task| task.status == TaskStatus::Running);
        Ok(WaitOutput { tasks, timed_out })
    }

    pub(super) async fn manage(
        &self,
        kind: Management,
        payload: any_agent::context::OpaquePayload,
        run: Option<RunId>,
        cancellation: CancellationToken,
    ) -> Result<HostResult> {
        let input = JsonToolInput::new(&payload)?;
        let value = match kind {
            Management::List => serde_json::to_value(self.list(input.decode()?, run).await?)?,
            Management::Get => {
                serde_json::to_value(self.query(input.decode()?, cancellation).await?)?
            }
            Management::Wait => {
                serde_json::to_value(self.wait(input.decode()?, cancellation).await?)?
            }
            Management::Cancel => {
                let input: CancelTaskInput = input.decode()?;
                json!({"taskId": input.task_id, "cancellation": self.cancel(&input.task_id).await?})
            }
        };
        Ok(HostResult::json(value, false))
    }
}

pub(super) struct WorkspaceAdmission<'a> {
    registry: &'a CallRegistry,
    id: String,
}

impl Drop for WorkspaceAdmission<'_> {
    fn drop(&mut self) {
        if self
            .registry
            .workspace
            .as_ref()
            .and_then(|owner| owner.task_status(&self.id))
            .is_none()
        {
            self.registry.origins().remove(&self.id);
        }
    }
}

pub(super) fn snapshot(
    call_id: String,
    created_at: SystemTime,
    updated_at: SystemTime,
    state: HostCallState,
) -> HostCall {
    HostCall {
        call_id,
        created_at: format_export_utc_rfc3339(created_at),
        updated_at: format_export_utc_rfc3339(updated_at),
        ttl_ms: None,
        poll_interval_ms: None,
        state,
    }
}

fn interaction_task_id(id: &str) -> String {
    format!("task:{id}")
}

fn interaction_id(task_id: &str) -> Option<&str> {
    task_id
        .strip_prefix("task:")
        .filter(|id| id.starts_with("acp-call-"))
}

fn interaction_call_state(status: InteractionStatus, receipt: HostResult) -> Option<HostCallState> {
    Some(match status {
        InteractionStatus::Pending => HostCallState::AwaitingInteraction(receipt),
        InteractionStatus::Resolved => HostCallState::Complete(receipt),
        InteractionStatus::Cancelled => HostCallState::Cancelled {
            partial_result: Some(receipt),
        },
        InteractionStatus::NotFound => return None,
    })
}

fn interaction_view(
    id: &str,
    tool_id: String,
    status: InteractionStatus,
) -> Option<TaskStatusView> {
    let status = match status {
        InteractionStatus::Pending => TaskStatus::Running,
        InteractionStatus::Resolved => TaskStatus::Succeeded,
        InteractionStatus::Cancelled => TaskStatus::Cancelled,
        InteractionStatus::NotFound => return None,
    };
    Some(TaskStatusView {
        task_id: interaction_task_id(id),
        tool_id,
        status,
        cancel_requested: false,
    })
}

fn cancel_interaction(task: TaskStatusView) -> Result<TaskCancellationReceipt, HostError> {
    if task.status == TaskStatus::Running {
        // The owning Studio card decides an admitted interaction.
        return Err(HostError::InvalidRequest);
    }
    Ok(TaskCancellationReceipt::AlreadyFinished)
}

#[derive(Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
enum ListScope {
    #[default]
    Session,
    Turn,
}

#[derive(Default, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListInput {
    /// Tool ID returned by the task receipt. The original unprefixed name also works.
    #[serde(default)]
    tool_id: Option<String>,
    /// `turn` limits candidates to the active ACP prompt. Defaults to `session`.
    #[serde(default)]
    scope: ListScope,
}

impl ListInput {
    fn matches_run(&self, origin: Option<RunId>, active: Option<RunId>) -> bool {
        match self.scope {
            ListScope::Session => true,
            ListScope::Turn => active.is_some() && origin == active,
        }
    }

    fn matches_tool(&self, tool: &str) -> bool {
        self.tool_id
            .as_deref()
            .is_none_or(|filter| filter == tool || tool.strip_prefix("anywork_") == Some(filter))
    }
}

impl Management {
    fn definition(self) -> Result<ToolDefinition> {
        let (name, description, input, output) = match self {
            Self::List => (
                "list_tool_tasks",
                "Find original host tool calls in this session. Filter by toolId or use scope=turn for only the active prompt. Use exact task IDs to query candidates before repeating an operation.",
                input_schema_for::<ListInput>(),
                output_schema_for::<Vec<TaskStatusView>>(),
            ),
            Self::Get => (
                "get_tool_task",
                "Read the status and original result of an ACP task without consuming or repeating it. Omit resultCursor for status only. resultCursor=0 starts UTF-8 pages; append result.content in cursor order until nextCursor is null, then decode the joined HostResult JSON. The author value, when present, is at result.data.value; result.content holds content and is_error records failure. archiveError and outputRepairs report retention failures and subsequent repairs. This cursor does not page raw stdout/stderr files.",
                input_schema_for::<QueryTaskInput>(),
                output_schema_for::<QueryOutput>(),
            ),
            Self::Wait => (
                "wait",
                "Wait for any selected ACP task to reach a terminal state, or for the timeout. Use exact task IDs. Empty taskIds waits for the timeout. The selected tasks continue when this observation is cancelled or times out. Read results with anywork_get_tool_task.",
                input_schema_for::<WaitInput>(),
                output_schema_for::<WaitOutput>(),
            ),
            Self::Cancel => (
                "cancel_tool_task",
                "Request cancellation of one task. Use anywork_wait to observe its terminal result.",
                input_schema_for::<CancelTaskInput>(),
                json!({
                    "type": "object",
                    "properties": {
                        "taskId": {"type": "string"},
                        "cancellation": {"enum": ["requested", "alreadyRequested", "alreadyFinished"]}
                    },
                    "required": ["taskId", "cancellation"],
                    "additionalProperties": false
                }),
            ),
        };
        Ok(ToolDefinition::json(name, description, input)?.with_output_schema(output)?)
    }
}

pub(super) fn attach_management(tools: &mut BTreeMap<String, HostBinding>) -> Result<()> {
    for kind in [
        Management::List,
        Management::Wait,
        Management::Get,
        Management::Cancel,
    ] {
        let definition = kind.definition()?;
        let projection =
            prepare_binding(tools, &definition, pl_studio_mcp::JsonInput::Object, true)?;
        let projection = if matches!(kind, Management::Wait) {
            projection.with_pending_output_schema()
        } else {
            projection
        };
        let declaration = projection.declaration().clone();
        let previous = tools.insert(
            declaration.tool_id.clone(),
            HostBinding {
                declaration,
                projection,
                disposition: Disposition::Management(kind),
                invoke: std::sync::Arc::new(|_, _, _, _| {
                    Box::pin(async { unreachable!("management uses the original call router") })
                }),
                close: Box::new(|| Box::pin(async { Ok(()) })),
                closed: tokio::sync::Mutex::new(false),
            },
        );
        assert!(previous.is_none(), "prepared Host MCP identity changed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn studio_observation_requires_an_accessible_ordinary_call_origin() {
        let calls = CallRegistry::default();
        for (id, tool, source, ordinary) in [
            ("task:workspace", "anywork_exec", Source::Workspace, true),
            (
                "task:direct",
                "anywork_read_text_file",
                Source::Owned {
                    may_interact: false,
                },
                true,
            ),
            (
                "task:question",
                "anywork_request_user_input",
                Source::Owned { may_interact: true },
                false,
            ),
        ] {
            calls.register(id, tool.into(), None, source);
            assert_eq!(calls.has_ordinary_origin(id), ordinary);
        }
        assert!(!calls.has_ordinary_origin("task:missing-from-owner"));
        let held = calls.origins();
        assert!(!calls.has_ordinary_origin("task:workspace"));
        drop(held);
        assert!(calls.has_ordinary_origin("task:workspace"));
    }
    use any_agent::{
        context::ContextContent,
        tool::{ToolOutput, opaque::ToolError},
    };
    use pl_agent_tool::ToolResult;

    #[tokio::test]
    async fn direct_failure_and_later_pages_preserve_the_same_partial_output() -> Result<()> {
        let registry = CallRegistry::default();
        let cancellation = CancellationToken::new();
        let identity = ExecutionIdentity::new("original-call".into(), "example".into());
        let id = identity.task_id.clone();
        let text = "原始输出".repeat(3000);
        let output = ToolOutput::new(ToolResult::from_data(
            json!({"partial": true}),
            vec![ContextContent::Text {
                text: text.clone().into(),
            }],
        ))
        .with_details(json!({"finishedSteps": 2}));
        let failed = super::super::direct_tool_result(
            Err(ToolError::new(std::io::Error::other("original diagnostic")).with_output(output)),
            &cancellation,
        )?;
        let outcome = registry
            .invoke_owned(
                identity,
                None,
                false,
                CancellationToken::new(),
                cancellation,
                async { Ok(BindingReply::Tool(failed)) },
            )
            .await?;
        let HostCallOutcome::Accepted(HostCall {
            state: HostCallState::Complete(result),
            ..
        }) = outcome
        else {
            anyhow::bail!("a tool with partial output should complete with a tool error");
        };
        ensure!(result.is_error);
        ensure!(result.result.data() == Some(&json!({"partial": true})));
        ensure!(result.result.details() == Some(&json!({"finishedSteps": 2})));
        let [
            pl_studio_mcp::HostContent::Text(original),
            pl_studio_mcp::HostContent::Text(error),
        ] = result.result.content()
        else {
            anyhow::bail!("expected original partial output and diagnostic");
        };
        ensure!(original == &text && error == "original diagnostic");
        let mut result_text = String::new();
        let mut cursor = Some(0);
        while let Some(offset) = cursor {
            let output = registry
                .query(
                    QueryTaskInput {
                        task_id: id.clone(),
                        result_cursor: Some(offset),
                    },
                    CancellationToken::new(),
                )
                .await?;
            ensure!(output.task.status == TaskStatus::Failed);
            let page = output.result.context("original result page")?;
            result_text.push_str(&page.content);
            cursor = page.next_cursor;
        }
        ensure!(
            serde_json::from_str::<serde_json::Value>(&result_text)?
                == serde_json::to_value(result)?
        );
        registry.stop();
        registry.join().await;
        Ok(())
    }
}
