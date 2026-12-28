//! Saved agent identities, explicit cold activation and read-only history/Profile queries.

pub(crate) mod query;
use super::*;
use crate::studio::thread_factory::is_workspace_preparation_failure;
#[cfg(test)]
use crate::{AgentSessionBodySlice, AgentSessionPage};
#[cfg(test)]
use any_agent::tool::ToolOutput;
#[cfg(test)]
use any_agent::tool::opaque::{CallContext, ToolError};
use anyhow::{Context, Result};
#[cfg(test)]
use pl_agent_tool::Tool;
use pl_studio_session::history_query::{
    ReportStatus, SessionEvaluation, SessionInput, SessionQueryResult, report_from_frozen_context,
    unavailable_report, validate_evaluation_input, validate_report_input,
};
use query::directory_snapshot;
use serde::Serialize;
#[cfg(test)]
use tokio_util::sync::CancellationToken;

/// Publishes (or refreshes) the Recovery diagnosis of a member whose workspace could not be used.
///
/// The runtime owns the single Recovery registry; the assembler only reports the failure, so an
/// internal scheduling activation fails exactly like an explicit activation would.
pub(crate) type WorkspaceRecoveryPublisher = std::sync::Arc<
    dyn for<'a> Fn(&'a crate::Thread, &'a anyhow::Error) -> futures::future::BoxFuture<'a, ()>
        + Send
        + Sync,
>;

#[derive(Clone)]
pub(crate) struct StudioSessionOwner {
    pub(crate) product: pl_studio_session::generation_storage::GenerationProduct,
    pub(crate) factory: crate::studio::StudioThreadFactory,
    pub(crate) config: crate::config::ConfigRuntime,
    pub(crate) account_usage: crate::studio::runtime::AccountUsageRuntime,
    pub(crate) store: crate::studio::StudioStore,
    pub(crate) events: crate::studio::StudioDirectoryState,
    /// 唯一的统计服务：Native 成员执行装配在此绑定写端与 Live 转发。
    pub(crate) statistics: crate::studio::runtime::StatisticsService,
    pub(crate) recovery: crate::studio::StudioRecoveryRegistry,
    pub(crate) workspace_recovery: Option<WorkspaceRecoveryPublisher>,
    pub(crate) acp_business: Option<crate::studio::runtime::acp_business::AcpBusinessOwner>,
}
impl std::fmt::Debug for StudioSessionOwner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StudioSessionOwner")
    }
}
#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Profiles<'a> {
    delegation_mode: crate::DelegationMode,
    profiles: Vec<crate::AgentProfile>,
    diagnostics: &'a [crate::config::AgentProfileDiagnostic],
}

pub(crate) use pl_studio_session::collaboration::ServiceError;

fn project_profiles_for_delegation(
    profiles: &[crate::AgentProfile],
    delegation_mode: crate::DelegationMode,
) -> Vec<crate::AgentProfile> {
    let mut projected = profiles.to_vec();
    for profile in &mut projected {
        if let crate::AgentBinding::Native(native) = &mut profile.binding {
            // Directory and profile-index projections omit full child instruction bodies.
            native.system_instructions = None;
            if delegation_mode == crate::DelegationMode::Automatic {
                // A role's unused fixed route must not masquerade as the automatic choice.
                native.route = None;
            }
        }
    }
    projected
}

impl super::agents::StudioAgentHost {
    pub(crate) fn query_services(
        &self,
        context: &pl_tool::collaboration::control::AgentCallContext,
        model: bool,
    ) -> Result<Arc<StudioSessionOwner>, pl_tool::collaboration::control::ControlError> {
        use pl_tool::collaboration::control::ControlError;
        self.caller(context)?;
        if self.identity.parent_agent_id.is_some() {
            return Err(ControlError::service(std::io::Error::other(
                "delegation tools are root-only",
            )));
        }
        if model && self.delegation().mode != crate::DelegationMode::Automatic {
            return Err(ControlError::service(std::io::Error::other(
                "model queries require automatic delegation",
            )));
        }
        if model && (!self.spawn_enabled()? || self.catalog.profiles.is_empty()) {
            return Err(ControlError::service(std::io::Error::other(
                "model queries require executable child profiles",
            )));
        }
        self.owner()?
            .0
            .state()
            .host
            .agent_services
            .clone()
            .ok_or(ControlError::Closed)
    }

    pub(crate) async fn list_agent_profiles(
        &self,
        context: pl_tool::collaboration::control::AgentCallContext,
    ) -> Result<serde_json::Value, pl_tool::collaboration::control::ControlError> {
        self.query_services(&context, false)?;
        let delegation_mode = self.delegation().mode;
        let profiles = project_profiles_for_delegation(&self.catalog.profiles, delegation_mode);
        serde_json::to_value(Profiles {
            delegation_mode,
            profiles,
            diagnostics: &self.catalog.diagnostics,
        })
        .map_err(pl_tool::collaboration::control::ControlError::service)
    }

    pub(crate) async fn list_delegation_models(
        &self,
        context: pl_tool::collaboration::control::AgentCallContext,
        request: crate::ListDelegationModelsRequest,
    ) -> Result<crate::DelegationModelList, pl_tool::collaboration::control::ControlError> {
        use pl_tool::collaboration::control::ControlError;
        let models = self
            .query_services(&context, true)?
            .delegation_models(&self.catalog, &self.automatic_acp)
            .map_err(|error| ControlError::service(ServiceError(error)))?;
        tokio::select! { biased;
            () = context.cancellation.cancelled() => Err(ControlError::Closed),
            result = models.list_delegation_models(request) =>
                result.map_err(|error| ControlError::service(ServiceError(error))),
        }
    }

    pub(crate) async fn get_delegation_models(
        &self,
        context: pl_tool::collaboration::control::AgentCallContext,
        request: crate::GetDelegationModelsRequest,
    ) -> Result<crate::DelegationModelDetails, pl_tool::collaboration::control::ControlError> {
        use pl_tool::collaboration::control::ControlError;
        let models = self
            .query_services(&context, true)?
            .delegation_models(&self.catalog, &self.automatic_acp)
            .map_err(|error| ControlError::service(ServiceError(error)))?;
        tokio::select! { biased;
            () = context.cancellation.cancelled() => Err(ControlError::Closed),
            result = models.get_delegation_models(request) =>
                result.map_err(|error| ControlError::service(ServiceError(error))),
        }
    }

    pub(crate) async fn read_agent_session(
        &self,
        context: pl_tool::collaboration::control::AgentCallContext,
        input: SessionInput,
    ) -> Result<SessionQueryResult> {
        self.caller(&context)?;
        let owner = self.owner()?;
        let services = owner
            .0
            .state()
            .host
            .agent_services
            .clone()
            .context("agent product queries were not configured")?;
        let resolved_thread = match input.target.as_deref() {
            None => self.identity.thread_id.to_string(),
            Some(target) => {
                anyhow::ensure!(
                    !target.trim().is_empty(),
                    "read_agent_session target must not be empty"
                );
                let target_id = crate::AgentId::new(target)?;
                services
                    .events
                    .member_identity(&self.identity.session_id, &target_id)
                    .context("agent session target is outside the caller's session")?
                    .thread_id
                    .to_string()
            }
        };
        let (target, target_binding, _) = services
            .events
            .agent_execution_identity(&resolved_thread)
            .context("agent directory identity is missing")?;
        let path = services
            .product
            .authorize(self.identity.thread_id.as_str(), &resolved_thread)?;
        if input.evaluation_only {
            validate_evaluation_input(&input)?;
            let caller = self.identity.thread_id.as_str();
            anyhow::ensure!(
                matches!(target_binding, crate::AgentBinding::Native(_))
                    && services.product.direct_child(caller, &resolved_thread)?,
                "evaluationOnly target must be the caller's direct Native child"
            );
            let read = async {
                services
                    .recovery
                    .ensure_thread_read_access(&services.product.record(&resolved_thread)?)?;
                services
                    .store
                    .product()
                    .evaluations()
                    .saved_child_evaluation(caller, &resolved_thread)
                    .await
            };
            let evaluation = tokio::select! {
                biased;
                _ = context.cancellation.cancelled() => anyhow::bail!("evaluation query cancelled"),
                result = read => result?,
            };
            return Ok(SessionQueryResult::Evaluation(SessionEvaluation {
                agent_id: target.agent_id,
                evaluation,
            }));
        }
        if matches!(target_binding, crate::AgentBinding::Acp(_)) {
            let (reference, offset, max_bytes) = validate_report_input(&input)?;
            let completed = tokio::select! {
                biased;
                _ = context.cancellation.cancelled() => anyhow::bail!("report query cancelled"),
                result = super::acp::read_resident_report(&owner, &target, &reference) => result?,
            };
            let Some(completed) = completed else {
                return Ok(SessionQueryResult::Report(unavailable_report(
                    &reference, offset,
                )));
            };
            let heading = if completed.result.is_err() {
                "ACP terminal error"
            } else {
                "ACP terminal report"
            };
            let mut report = report_from_frozen_context(
                &reference,
                heading,
                &completed.summary,
                offset,
                max_bytes,
            )?;
            if completed.truncated {
                report.status = ReportStatus::Incomplete;
                report.truncated = true;
            }
            return Ok(SessionQueryResult::Report(report));
        }
        services
            .session_query(input, resolved_thread, path, &context.cancellation)
            .await
    }
}

impl StudioSessionOwner {
    fn delegation_models(
        &self,
        profiles: &crate::config::AgentProfileCatalog,
        automatic_acp: &std::collections::BTreeMap<String, u64>,
    ) -> Result<super::delegation_models::DelegationModels> {
        use super::delegation_models::{DelegationModels, SelectionScope};
        Ok(DelegationModels {
            config: self.config.clone(),
            account_usage: Some(self.account_usage.clone()),
            store: self.store.clone(),
            statistics: self.statistics.clone(),
            selection: Some(SelectionScope::new(
                &self.config,
                profiles,
                automatic_acp,
                self.acp_business
                    .as_ref()
                    .map(|business| business.account_runtime().clone()),
            )?),
        })
    }

    pub(crate) async fn saved_agents(
        &self,
        caller: &str,
        loaded: &std::collections::BTreeSet<String>,
    ) -> Result<Vec<serde_json::Value>> {
        let caller_identity = self.product.identity(caller)?;
        let mut rows = Vec::new();
        // 冷成员查询只消费已保存的目录摘要，不逐个激活成员或读取 Current。
        // 摘要只有 durable status，因此这里只投影 lifecycle，不虚构 Turn/Task 运行态计数。
        for (member, closed) in self.product.directory_rows_for_root(caller)? {
            if loaded.contains(&member.agent_id) {
                continue;
            }
            if member.session_id != caller_identity.session_id.as_str() {
                continue;
            }
            let mut row = match member.backend {
                crate::AgentBackend::Native { config, status } => {
                    let mut row = super::agents::agent_row(
                        &member.agent_id,
                        member.parent_agent_id.as_deref(),
                        &directory_snapshot(status),
                    )?;
                    if let Some(route) = config.route {
                        row["frozenModel"] = serde_json::to_value(route)?;
                    }
                    row
                }
                crate::AgentBackend::Acp { .. } => {
                    let mut row = serde_json::json!({
                        "id":member.agent_id,
                        "backend":"acp", "lifecycle":{"kind":if closed {"closed"} else {"cold"}},
                    });
                    if let Some(parent_id) = member.parent_agent_id {
                        row["parentId"] = serde_json::json!(parent_id);
                    }
                    row
                }
            };
            row["delegationMode"] = serde_json::to_value(member.delegation_mode)?;
            row["delegationPreference"] = serde_json::to_value(member.delegation_preference)?;
            rows.push(row);
        }
        Ok(rows)
    }

    pub(crate) async fn activate_child(
        &self,
        owner: &SessionRuntime,
        caller: &str,
        target: &str,
    ) -> Result<()> {
        // Typed directory/backend admission precedes Native ancestry, workspace, checkpoint and
        // Recovery work. The same resolved activation is consumed by the assembler below.
        let activation = self.factory.activation(target)?;
        self.product.authorize(caller, target)?;
        let record = self.product.record(target)?;
        self.recovery.ensure_thread_read_access(&record)?;
        anyhow::ensure!(
            self.product.direct_child(caller, target)? && !record.archived,
            "only an active direct child can be resumed"
        );
        if let Some(thread) = owner.thread(target) {
            self.factory
                .verify_and_report_execution_workspace(&record, Some(&thread.snapshot()))
                .await?;
            self.recovery.ensure_thread_execution_access(&record)?;
            owner.ensure_agent_admission_open(target)?;
            return Ok(());
        }
        if let Err(error) = owner.activate(activation, self.factory.clone()).await {
            let failure = anyhow::Error::from(error);
            if is_workspace_preparation_failure(&failure)
                && let Some(publish) = &self.workspace_recovery
            {
                publish(&record, &failure).await;
            }
            return Err(failure);
        }
        self.recovery.ensure_thread_execution_access(&record)?;
        owner.ensure_agent_admission_open(target)?;
        Ok(())
    }
}
pub(in crate::studio) fn generation_product(
    store: &crate::studio::StudioStore,
    events: &crate::studio::StudioDirectoryState,
    statistics: &crate::studio::runtime::StatisticsService,
    factory: &crate::studio::StudioThreadFactory,
) -> pl_studio_session::generation_storage::GenerationProduct {
    let factory = factory.clone();
    pl_studio_session::generation_storage::GenerationProduct::new(
        store.product().clone(),
        (**events).clone(),
        statistics.clone(),
        move |id| factory.publish_native_tool_admission(id),
    )
}

impl SessionRuntime {
    #[cfg(test)]
    pub(crate) fn set_agent_services(
        &self,
        config: crate::config::ConfigRuntime,
        store: crate::studio::StudioStore,
        events: crate::studio::StudioDirectoryState,
        factory: crate::studio::StudioThreadFactory,
        statistics: crate::studio::runtime::StatisticsService,
        recovery: crate::studio::StudioRecoveryRegistry,
    ) -> Result<(), ThreadAssemblyError> {
        let product = generation_product(&store, &events, &statistics, &factory);
        let factory_account_usage = factory.account_usage().clone();
        self.0.install_product_for_test(
            crate::session::RuntimeAssembly {
                agent_services: Some(Arc::new(StudioSessionOwner {
                    product: product.clone(),
                    factory,
                    config,
                    account_usage: factory_account_usage,
                    store,
                    events,
                    statistics,
                    recovery,
                    workspace_recovery: None,
                    acp_business: None,
                })),
            },
            product,
        )
    }

    pub(crate) fn agent_profiles_snapshot(
        &self,
    ) -> Result<crate::config::AgentProfilesSnapshot, ThreadAssemblyError> {
        let services = self.0.state().host.agent_services.clone().ok_or_else(|| {
            ThreadAssemblyError::Resource {
                operation: "read Agent Profile catalog",
                source: Box::new(std::io::Error::other(
                    "Agent Profile service is not configured",
                )),
            }
        })?;
        Ok(services.config.agent_profiles_snapshot()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::ThreadActivation;
    use crate::studio::StudioStore;
    use crate::test_support::storage::{
        ThreadStorageSink, close_factory, spawn_live_projection_for_thread,
    };
    use any_agent::{
        context::{ContextContent, OpaquePayload},
        model::{
            DynModelSession, Model, ModelError, ModelFactory, ModelRequest, ModelSession,
            ModelStepOutput, PreparedModelCall,
        },
        thread::TurnInput,
    };
    use base64::Engine as _;
    use sea_orm::{Database, SqliteTransactionMode, TransactionOptions, TransactionTrait};
    use std::{
        sync::{Arc, Mutex},
        time::Duration,
    };

    fn context(caller: &str, cancellation: CancellationToken) -> CallContext {
        CallContext {
            thread_id: caller.into(),
            turn_id: "query".into(),
            call_id: "read-saved".into(),
            grant: Default::default(),
            context: Default::default(),
            history_fence: 0,
            model_projection: None,
            tasks: None,
            cancellation,
            extensions: Arc::new(Default::default()),
            catalog: Arc::from([]),
            extension_sequence: 0,
        }
    }

    fn session_tool_for(
        owner: &SessionRuntime,
        id: &str,
    ) -> Result<
        impl Tool<Input = OpaquePayload, Context = CallContext, Output = ToolOutput, Error = ToolError>,
    > {
        let (identity, resources) = {
            let state = owner.0.state();
            let entry = state
                .session
                .members
                .get(id)
                .with_context(|| format!("{id} is not assembled"))?;
            (
                entry.identity().clone(),
                entry.native()?.attachment.resources.clone(),
            )
        };
        let host = owner.native_agent_host(
            &identity,
            &resources,
            &owner.agent_profiles_snapshot()?,
            Default::default(),
        )?;
        super::host_agent_tools::test_session_tool(Arc::new(host))
    }

    fn input(value: serde_json::Value) -> OpaquePayload {
        OpaquePayload::new("application/json", 1, value.to_string()).unwrap()
    }

    async fn call_raw<T>(
        tool: &T,
        caller: &str,
        value: serde_json::Value,
        cancellation: CancellationToken,
    ) -> std::result::Result<ToolOutput, ToolError>
    where
        T: Tool<
                Input = OpaquePayload,
                Context = CallContext,
                Output = ToolOutput,
                Error = ToolError,
            >,
    {
        tokio::time::timeout(
            Duration::from_secs(5),
            tool.execute(input(value), context(caller, cancellation)),
        )
        .await
        .expect("read_agent_session test call timed out")
    }

    async fn query_page<T>(
        tool: &T,
        caller: &str,
        value: serde_json::Value,
    ) -> Result<AgentSessionPage>
    where
        T: Tool<
                Input = OpaquePayload,
                Context = CallContext,
                Output = ToolOutput,
                Error = ToolError,
            >,
    {
        let result = call_raw(tool, caller, value, CancellationToken::new()).await?;
        Ok(serde_json::from_value(
            result.data().context("query data")?.clone(),
        )?)
    }

    async fn query_slice<T>(
        tool: &T,
        caller: &str,
        value: serde_json::Value,
    ) -> Result<AgentSessionBodySlice>
    where
        T: Tool<
                Input = OpaquePayload,
                Context = CallContext,
                Output = ToolOutput,
                Error = ToolError,
            >,
    {
        let result = call_raw(tool, caller, value, CancellationToken::new()).await?;
        Ok(serde_json::from_value(
            result.data().context("query data")?.clone(),
        )?)
    }

    fn record(id: &str, parent: Option<&str>, path: &std::path::Path) -> crate::Thread {
        let mut record = crate::Thread::placeholder(id);
        record.workspace_id = "query-project".into();
        record.root_thread_id = "root".into();
        record.parent_thread_id = parent.map(str::to_owned);
        record.workspace_path = path.to_string_lossy().into_owned();
        record
    }

    async fn persist_test_thread(store: &StudioStore, thread: &crate::Thread) -> Result<()> {
        crate::test_support::storage::register_test_thread(store, thread).await
    }

    struct SavedThenBlocked(Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>>);
    struct Session {
        first: bool,
        entered: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>>,
    }
    impl Model for SavedThenBlocked {
        async fn open_session(&self) -> Result<DynModelSession, ModelError> {
            Ok(DynModelSession::new(Session {
                first: true,
                entered: self.0.clone(),
            }))
        }
    }
    impl ModelSession for Session {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            let first = std::mem::replace(&mut self.first, false);
            let entered = self.entered.clone();
            let (capture, _publisher) = any_agent::model::ModelDraft::channel(
                &request.attempt_id,
                OpaquePayload::text("saved answer"),
            );
            Ok(PreparedModelCall::new_with_current(async move {
                let accepted = OpaquePayload::text("saved answer");
                if !first {
                    if let Some(entered) = entered.lock().unwrap().take() {
                        let _ = entered.send(());
                    }
                    request.cancellation.cancelled().await;
                }
                any_agent::model::ModelCallExit {
                    result: Ok(ModelStepOutput {
                        turn_action: Default::default(),
                        attempt_id: request.attempt_id,
                        base_context_revision: request.context.revision,
                        content: vec![ContextContent::Text {
                            text: Arc::from("saved answer"),
                        }],
                        tool_calls: vec![],
                        private_context: None,
                        usage: Default::default(),
                    }),
                    current: Some(accepted),
                }
            })
            .with_draft(capture))
        }
        async fn close(&mut self) -> Result<(), ModelError> {
            Ok(())
        }
    }

    fn turn(id: &str, cancellation: CancellationToken) -> TurnInput {
        TurnInput {
            turn_id: id.into(),
            attempt_prefix: format!("attempt-{id}"),
            content: vec![ContextContent::Text {
                text: Arc::from("question"),
            }],
            max_model_steps: any_agent::thread::ModelStepLimit::Limited(1.try_into().unwrap()),
            cancellation,
        }
    }

    async fn wait_history_projection(store: &StudioStore, id: &str) -> Result<()> {
        let channel = store.product().thread_persistence().history_channel(id);
        let mut status = channel.subscribe();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                {
                    let current = status.borrow_and_update();
                    if let Some(error) = &current.error {
                        anyhow::bail!("history projection failed: {error}");
                    }
                    if current.queued_records == 0 {
                        return Ok::<_, anyhow::Error>(());
                    }
                }
                status
                    .changed()
                    .await
                    .context("history projection status closed")?;
            }
        })
        .await
        .context("history projection did not settle")??;
        Ok(())
    }

    #[tokio::test]
    async fn read_agent_session_returns_saved_page_while_model_and_writer_are_blocked() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let store = StudioStore::open(dir.path().join("data/studio.sqlite")).await?;
        let record = record("root", None, dir.path());
        persist_test_thread(&store, &record).await?;
        let fixture = close_factory(&store)?;
        let owner = SessionRuntime::open(crate::SessionId::new("root")?);
        fixture.install(&owner).await?;
        let sink = ThreadStorageSink::new(store.clone(), record).await?;
        let projection = spawn_live_projection_for_thread(store.clone(), "root");
        let mut spec = super::super::agents::archive_tests::spec("root".into(), None, dir.path());
        spec.tools = vec![
            pl_tool::lua::LuaTool::new().registration()?,
            crate::agent_host::tools::discovery()?,
            pl_tool::task_control::register()?,
            pl_tool::return_control_now::register()?,
            pl_tool::wait::register()?,
        ];
        spec.initial_extensions.insert(
            crate::studio::delegation::EXTENSION.into(),
            crate::studio::delegation::encode(Default::default())?,
        );
        spec.history_sink = Some(sink.binding());
        let mut activation = ThreadActivation::native_test("root", None);
        activation.agent.session_id = owner.id().clone();
        owner.install_explicit_activation(activation);
        let root = owner.assemble(spec).await?;
        wait_history_projection(&store, "root").await?;
        let (entered_tx, entered) = tokio::sync::oneshot::channel();
        root.replace_model(ModelFactory::new(SavedThenBlocked(Arc::new(Mutex::new(
            Some(entered_tx),
        )))))
        .await?;
        root.run_turn(turn("saved", CancellationToken::new()))
            .await?;
        root.flush().await?;
        wait_history_projection(&store, "root").await?;
        let tool = session_tool_for(&owner, "root")?;
        let before = query_page(&tool, "root", serde_json::json!({})).await?;
        assert!(
            !before.items.is_empty(),
            "self-query omitting target must return saved boundary items"
        );
        assert!(
            before
                .items
                .iter()
                .all(|item| item.role == crate::history::HistoryTimelineRole::Boundary),
            "default view must exclude work and hidden items"
        );
        let path = store
            .product()
            .registered_session_paths("root")?
            .history_database();
        let options = crate::studio::paths::sqlite_file_options(
            &path,
            crate::studio::paths::SqliteFileMode::ReadWrite,
            |options| options,
        )
        .await?;
        let blocker = Database::connect(options).await?;
        let cancellation = CancellationToken::new();
        let running = root.run_turn(turn("blocked", cancellation.clone()));
        let read = async {
            entered.await?;
            let locked = blocker
                .begin_with_options(TransactionOptions {
                    sqlite_transaction_mode: Some(SqliteTransactionMode::Immediate),
                    ..Default::default()
                })
                .await?;
            let reader = store.open_history_reader("root").await?;
            let saved = reader
                .events_window(
                    crate::history::HistoryEventsQuery::Originals {
                        scope: crate::ChatScope {
                            query_class: crate::ChatClassFilter::All {},
                            parent_id: None,
                        },
                    },
                    None,
                    None,
                    false,
                    crate::history::HistoryDemand {
                        max_rows: 20,
                        max_bytes: 64 * 1024,
                    },
                )
                .await?;
            tokio::time::timeout(
                Duration::from_secs(5),
                root.queue_runtime_facts(vec![any_agent::thread::RuntimeFact {
                    source_id: "query-pending-save".into(),
                    content: vec![ContextContent::Text {
                        text: Arc::from("blocked behind the writer transaction"),
                    }],
                }]),
            )
            .await
            .context("running owner must admit the pending runtime fact")??;
            let page = query_page(
                &tool,
                "root",
                serde_json::json!({"includeWork":true, "includeHidden":true}),
            )
            .await?;
            assert!(page.history_through_seq >= saved.0);
            assert!(page.items.len() >= saved.1.len());
            assert!(page.history_through_seq >= before.history_through_seq);
            let first = query_page(
                &tool,
                "root",
                serde_json::json!({"includeWork":true, "includeHidden":true, "limit":1}),
            )
            .await?;
            assert_eq!(first.items, page.items[..1]);
            assert!(
                first.has_more,
                "the real execution supplies multiple entries"
            );
            let next = query_page(
                &tool,
                "root",
                serde_json::json!({
                    "includeWork":true, "includeHidden":true, "limit":1,
                    "cursor":first.next_cursor.context("continuation")?,
                }),
            )
            .await?;
            assert_eq!(next.history_through_seq, first.history_through_seq);
            assert_eq!(next.items, page.items[1..2]);
            assert!(
                query_page(&tool, "root", serde_json::json!({"limit":0}))
                    .await
                    .is_err()
            );
            assert_eq!(
                owner.0.state().session.members.len(),
                1,
                "reading must not activate another execution"
            );
            locked.rollback().await?;
            cancellation.cancel();
            Ok::<_, anyhow::Error>(())
        };
        let (execution, read) = tokio::time::timeout(Duration::from_secs(15), async {
            tokio::join!(running, read)
        })
        .await?;
        read?;
        assert!(
            matches!(execution, Err(any_agent::thread::ThreadError::Cancelled)),
            "the deliberately cancelled model must finish through the typed cancellation path"
        );
        // This fixture owns its projection task instead of installing the product observer's
        // drain hook. Stop the producer, then drain every admitted fact before joining its writer.
        root.close().await?;
        wait_history_projection(&store, "root").await?;
        let closed = owner.close_session().await;
        assert!(closed.is_empty(), "{closed:?}");
        projection.await?;
        blocker.close().await?;
        fixture.shutdown().await?;
        store.product().close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn read_agent_session_preserves_cold_empty_errors_permissions_and_cursor_binding()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db_path = dir.path().join("data/studio.sqlite");
        let seed = StudioStore::prepare_database(&db_path).await?;
        pl_studio_statistics::ledger::calls::CallsStore::prepare_with_bus(
            &seed.product().paths().calls_database(),
            pl_bus::Bus::new(),
        )
        .await?
        .close()
        .await?;
        // Build the actual schema-27 evaluation table in an isolated product database;
        // reopening below runs the current, named migration before the host tool reads it.
        {
            use sea_orm::ConnectionTrait;
            seed.database()
                .execute_unprepared(
                    "DROP TABLE agent_evaluations; DROP TABLE agent_evaluation_watermarks;
                 DROP TABLE agent_evaluation_retention; DROP TABLE seaql_migrations;",
                )
                .await?;
            seed.database()
                .execute_unprepared(include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../pl-studio-storage/src/studio_store/agent_evaluations.sql"
                )))
                .await?;
            seed.database().execute_unprepared(
                "INSERT INTO agent_evaluations
                 (agent_id,parent_agent_id,account_id,model_id,profile_id,mode,preference,turn_id,revision,task_category,outcome,comment,created_at,updated_at)
                 VALUES ('cold','root','reused-account','old-model','executor','profile','balanced','old-turn',7,'coding','notRated','Original migrated comment.',1,2),
                   ('grandchild','cold','reused-account','old-model','executor','profile','balanced','old-turn',3,'coding','notRated','Private rating.',1,2);
                 PRAGMA user_version=27;",
            ).await?;
        }
        seed.product().close().await?;
        let store = StudioStore::open(&db_path).await?;
        for (id, parent) in [
            ("root", None),
            ("cold", Some("root")),
            ("sibling", Some("root")),
            ("grandchild", Some("cold")),
        ] {
            persist_test_thread(&store, &record(id, parent, dir.path())).await?;
        }
        let fixture = close_factory(&store)?;
        let owner = SessionRuntime::open(crate::SessionId::new("root")?);
        fixture.install(&owner).await?;
        // A cold reader consumes an existing independent History owner. Creating this empty
        // History object does not activate a Current owner or synthesize any session facts.
        store.history("cold").await?.close().await?;
        store.history("sibling").await?.close().await?;
        let mut spec = super::super::agents::archive_tests::spec("root".into(), None, dir.path());
        spec.initial_extensions.insert(
            crate::studio::delegation::EXTENSION.into(),
            crate::studio::delegation::encode(Default::default())?,
        );
        let mut activation = ThreadActivation::native_test("root", None);
        activation.agent.session_id = owner.id().clone();
        owner.install_explicit_activation(activation);
        owner.assemble(spec).await?;
        let tool = session_tool_for(&owner, "root")?;
        let evaluation = |target: &str| serde_json::json!({"target":target, "evaluationOnly":true});
        let saved = call_raw(&tool, "root", evaluation("cold"), CancellationToken::new()).await?;
        let saved = saved.data().context("exact saved evaluation")?;
        assert_eq!(saved["agentId"], "cold");
        assert_eq!(saved["evaluation"]["revision"], 7);
        assert_eq!(saved["evaluation"]["comment"], "Original migrated comment.");
        assert_eq!(saved["evaluation"]["turnId"], "old-turn");
        assert_eq!(saved["evaluation"]["model"]["accountId"], "reused-account");
        assert!(owner.thread("cold").is_none());
        let empty = call_raw(
            &tool,
            "root",
            evaluation("sibling"),
            CancellationToken::new(),
        )
        .await?;
        assert!(empty.data().context("empty evaluation")?["evaluation"].is_null());
        let unauthorized = call_raw(
            &tool,
            "root",
            evaluation("grandchild"),
            CancellationToken::new(),
        )
        .await
        .expect_err(
            "ordinary descendant read access must not disclose another parent's evaluation",
        );
        assert!(
            anyhow::Error::new(unauthorized)
                .chain()
                .any(|reason| reason.to_string().contains("direct Native child"))
        );
        assert!(owner.thread("grandchild").is_none());
        assert!(
            call_raw(
                &tool,
                "root",
                serde_json::json!({"evaluationOnly":true}),
                CancellationToken::new()
            )
            .await
            .is_err()
        );
        let page = query_page(&tool, "root", serde_json::json!({"target":"cold"})).await?;
        assert_eq!(
            (page.history_through_seq, page.items.len(), page.has_more),
            (0, 0, false)
        );
        let path = store
            .product()
            .registered_session_paths("cold")?
            .history_database();
        assert!(
            store
                .state_for("query-project", "cold")?
                .load_current()
                .await?
                .is_none(),
            "an empty History cannot synthesize Current execution facts"
        );
        assert!(owner.thread("cold").is_none());
        let services = owner.0.state().host.agent_services.clone().unwrap();
        assert!(services.product.authorize("cold", "sibling").is_err());
        assert!(services.product.authorize("cold", "root").is_err());
        // Exercise the tool against the frozen v5 wire cursor, without opening
        // Session's private cursor implementation for this fixture.
        let cursor = serde_json::json!({
            "databaseId": null, "version": 5, "target": "cold", "through": 0,
            "order": "descending", "includeWork": false, "includeHidden": false,
            "turnId": null, "callId": null, "afterSeq": null, "beforeSeq": null, "anchor": 1
        });
        let cursor =
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(&cursor)?);
        for value in [
            serde_json::json!({"target":"sibling", "cursor":cursor}),
            serde_json::json!({"target":"cold", "cursor":cursor, "order":"ascending"}),
            serde_json::json!({"target":"cold", "cursor":cursor, "includeWork":true}),
            serde_json::json!({"target":"cold", "cursor":cursor, "includeHidden":true}),
            serde_json::json!({"target":"cold", "cursor":cursor, "turnId":"t-1"}),
            serde_json::json!({"target":"cold", "cursor":cursor, "callId":"c-1"}),
            serde_json::json!({"target":"cold", "cursor":cursor, "afterSeq":1}),
            serde_json::json!({"target":"cold", "cursor":cursor, "beforeSeq":5}),
            serde_json::json!({"target":"cold", "limit":0}),
            serde_json::json!({"target":"missing"}),
            serde_json::json!({"target":""}),
        ] {
            assert!(query_page(&tool, "root", value).await.is_err());
        }
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        let error = call_raw(
            &tool,
            "root",
            serde_json::json!({"target":"sibling"}),
            cancellation,
        )
        .await
        .expect_err("cancelled original request");
        assert!(matches!(
            error
                .source
                .downcast_ref::<any_agent::thread::ThreadError>(),
            Some(any_agent::thread::ThreadError::Cancelled)
        ));
        let page = query_page(&tool, "root", serde_json::json!({"target":"sibling"})).await?;
        assert!(page.items.is_empty());
        // Real storage damage remains an error at the tool boundary.
        tokio::fs::create_dir_all(path.parent().unwrap()).await?;
        tokio::fs::write(&path, b"invalid SQLite database").await?;
        let error = query_page(&tool, "root", serde_json::json!({"target":"cold"}))
            .await
            .expect_err("real storage errors must survive the tool boundary");
        assert!(
            error.chain().any(|source| matches!(
                source.downcast_ref::<crate::history::HistoryError>(),
                Some(crate::history::HistoryError::Database(_))
            )),
            "{error:#}"
        );
        assert!(owner.thread("cold").is_none());
        assert!(owner.thread("sibling").is_none());
        assert!(owner.close_session().await.is_empty());
        fixture.shutdown().await?;
        store.product().close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn read_agent_session_layers_work_ranges_child_self_read_and_body_slices() -> Result<()> {
        use crate::history::{
            EVENT_SCHEMA, EventPayloadEnvelope, HistoryDelivery, HistoryEntityKind,
            HistoryEntityState, HistoryEvent, HistoryEventKind, HistoryEventMeta,
            HistoryTimelineRole, HistoryToolIdentity,
        };

        let dir = tempfile::tempdir()?;
        let store = StudioStore::open(dir.path().join("data/studio.sqlite")).await?;
        for (id, parent) in [
            ("root", None),
            ("child", Some("root")),
            ("sibling", Some("root")),
        ] {
            persist_test_thread(&store, &record(id, parent, dir.path())).await?;
        }
        let fixture = close_factory(&store)?;
        let owner = SessionRuntime::open(crate::SessionId::new("root")?);
        fixture.install(&owner).await?;
        for (id, parent) in [("root", None), ("child", Some("root"))] {
            let mut spec = super::super::agents::archive_tests::spec(
                id.into(),
                parent.map(str::to_owned),
                dir.path(),
            );
            spec.initial_extensions.insert(
                crate::studio::delegation::EXTENSION.into(),
                crate::studio::delegation::encode(Default::default())?,
            );
            let mut activation = ThreadActivation::native_test(id, parent);
            activation.agent.session_id = owner.id().clone();
            owner.install_explicit_activation(activation);
            owner.assemble(spec).await?;
        }

        // Write layered Schema 29 events into child history (1 leading work, 2 boundaries with 2 work between,
        // 1 boundary with >16 KiB externalized Chinese body, and 1 hidden turn_ended).
        let child_history = store.history("child").await?;
        let child_resources = store.product().session_resources("child")?;

        let make_text_event = |event_id: &str,
                               turn_id: &str,
                               channel: crate::ThreadTextChannel,
                               text_value: serde_json::Value,
                               at: i64|
         -> Result<HistoryEvent> {
            let mut ev = HistoryEvent::new(
                event_id,
                HistoryEventKind::TextCompleted,
                HistoryTimelineRole::Boundary,
                at,
            );
            ev.entity_id = Some(event_id.into());
            ev.turn_id = Some(turn_id.into());
            ev.occurred_at = Some(at);
            let mut fields = serde_json::Map::new();
            fields.insert("text".into(), text_value);
            let env = EventPayloadEnvelope {
                contract: EVENT_SCHEMA.into(),
                item_type: "text".into(),
                meta: HistoryEventMeta {
                    entity_id: event_id.into(),
                    entity_kind: HistoryEntityKind::Text,
                    delivery: HistoryDelivery::Independent,
                    state: HistoryEntityState::KnownTerminal {
                        outcome: crate::ChatTerminalOutcome::Completed,
                    },
                    started_at: Some(at),
                    finished_at: Some(at),
                    text_channel: Some(channel),
                    model_recovery: None,
                    single_visibility: Some(crate::history::HistorySingleVisibility::Content),
                    presentation_contract: None,
                    source_order: None,
                    content_present: Some(true),
                    wait: None,
                    tool: None,
                },
                head: None,
                data: serde_json::json!({}),
                source_order: None,
                turn_id: Some(turn_id.into()),
                captured_at: None,
                receipt_ref: None,
                fields,
            };
            ev.payload_schema = EVENT_SCHEMA.into();
            ev.payload_json = serde_json::to_string(&env)?;
            Ok(ev)
        };

        let make_tool_event = |event_id: &str,
                               turn_id: &str,
                               call_id: &str,
                               kind: HistoryEventKind,
                               result_text: &str,
                               at: i64|
         -> Result<HistoryEvent> {
            let mut ev = HistoryEvent::new(event_id, kind, HistoryTimelineRole::Work, at);
            ev.entity_id = Some(call_id.into());
            ev.turn_id = Some(turn_id.into());
            ev.call_id = Some(call_id.into());
            ev.tool_name = Some("exec_command".into());
            ev.occurred_at = Some(at);
            let mut fields = serde_json::Map::new();
            fields.insert(
                "result".into(),
                serde_json::Value::String(result_text.to_owned()),
            );
            let env = EventPayloadEnvelope {
                contract: EVENT_SCHEMA.into(),
                item_type: "tool".into(),
                meta: HistoryEventMeta {
                    entity_id: call_id.into(),
                    entity_kind: HistoryEntityKind::ToolCall,
                    delivery: HistoryDelivery::Foreground,
                    state: HistoryEntityState::KnownTerminal {
                        outcome: crate::ChatTerminalOutcome::Completed,
                    },
                    started_at: Some(at),
                    finished_at: Some(at),
                    text_channel: None,
                    model_recovery: None,
                    single_visibility: None,
                    presentation_contract: Some("generic@1".into()),
                    source_order: None,
                    content_present: Some(true),
                    wait: None,
                    tool: Some(HistoryToolIdentity {
                        name: "exec_command".into(),
                        call_id: call_id.into(),
                    }),
                },
                head: Some(crate::history::EventDisplayHead {
                    status: "completed".into(),
                    preview: None,
                }),
                data: serde_json::json!({}),
                source_order: None,
                turn_id: Some(turn_id.into()),
                captured_at: None,
                receipt_ref: None,
                fields,
            };
            ev.payload_schema = EVENT_SCHEMA.into();
            ev.payload_json = serde_json::to_string(&env)?;
            Ok(ev)
        };

        let large_chinese = "中文长报告段落：测试多字节边界与外置分块读取。\n".repeat(400);
        assert!(large_chinese.len() > 16 * 1024);
        let large_ref = child_resources
            .store_bytes_if_non_empty(large_chinese.as_bytes(), "text/markdown; charset=utf-8")?
            .context("non-empty large body")?;

        let mut hidden_turn = HistoryEvent::new(
            "evt-hidden-turn",
            HistoryEventKind::TurnEnded,
            HistoryTimelineRole::Hidden,
            600,
        );
        hidden_turn.turn_id = Some("t-1".into());
        hidden_turn.payload_schema = "anywork.business/1".into();
        hidden_turn.payload_json =
            serde_json::json!({"type":"turn_ended","data":{"outcome":"completed"}}).to_string();

        let batch = vec![
            make_tool_event(
                "evt-lead",
                "t-1",
                "call-lead",
                HistoryEventKind::ToolCalled,
                "lead",
                100,
            )?,
            make_text_event(
                "evt-b1",
                "t-1",
                crate::ThreadTextChannel::Commentary,
                serde_json::Value::String("阶段一：开始检查".into()),
                200,
            )?,
            make_tool_event(
                "evt-w1",
                "t-1",
                "call-1",
                HistoryEventKind::ToolCalled,
                "arg1",
                300,
            )?,
            make_tool_event(
                "evt-w2",
                "t-1",
                "call-1",
                HistoryEventKind::ToolCompleted,
                "stdout ok",
                400,
            )?,
            make_text_event(
                "evt-b2",
                "t-1",
                crate::ThreadTextChannel::Final,
                serde_json::to_value(&large_ref)?,
                500,
            )?,
            hidden_turn,
        ];
        child_history.accept_batch(&batch).await?;

        let root_tool = session_tool_for(&owner, "root")?;
        let child_tool = session_tool_for(&owner, "child")?;

        // Child self-read works without target; cannot read parent or sibling.
        let child_self = query_page(&child_tool, "child", serde_json::json!({})).await?;
        assert_eq!(child_self.items.len(), 2);
        assert_eq!(child_self.items[0].event_id, "evt-b2");
        assert!(
            call_raw(
                &child_tool,
                "child",
                serde_json::json!({"target": "root"}),
                CancellationToken::new(),
            )
            .await
            .is_err()
        );
        assert!(
            call_raw(
                &child_tool,
                "child",
                serde_json::json!({"target": "sibling"}),
                CancellationToken::new(),
            )
            .await
            .is_err()
        );

        // Root reads child default page: boundary-only, descending, with workAfter & workBeforeOldest.
        let page = query_page(&root_tool, "root", serde_json::json!({"target": "child"})).await?;
        assert!(!page.include_work && !page.include_hidden);
        assert_eq!(page.items.len(), 2);
        assert_eq!(page.items[0].event_id, "evt-b2");
        assert_eq!(page.items[0].channel, Some(crate::ThreadTextChannel::Final));
        assert_eq!(page.items[0].truncated, Some(true));
        assert_eq!(page.items[0].body_key.as_deref(), Some("text"));
        assert!(
            page.items[0]
                .text
                .as_deref()
                .is_some_and(|t| t.starts_with("中文长报告"))
        );
        assert!(page.items[0].work_after.is_none());

        assert_eq!(page.items[1].event_id, "evt-b1");
        assert_eq!(page.items[1].text.as_deref(), Some("阶段一：开始检查"));
        let work_after = page.items[1]
            .work_after
            .clone()
            .context("missing workAfter")?;
        assert_eq!(work_after.count, 2);
        assert_eq!(work_after.after_seq, Some(page.items[1].seq));
        assert_eq!(work_after.before_seq, Some(page.items[0].seq));
        let leading = page
            .work_before_oldest
            .context("missing workBeforeOldest")?;
        assert_eq!(leading.count, 1);

        // Expand workAfter interval in ascending order.
        let work_page = query_page(
            &root_tool,
            "root",
            serde_json::json!({
                "target": "child",
                "afterSeq": work_after.after_seq,
                "beforeSeq": work_after.before_seq,
                "includeWork": true,
                "order": "ascending"
            }),
        )
        .await?;
        assert_eq!(work_page.items.len(), 2);
        assert_eq!(work_page.items[0].event_id, "evt-w1");
        assert_eq!(work_page.items[1].event_id, "evt-w2");
        assert_eq!(work_page.items[1].bodies[0].key, "result");
        assert_eq!(
            work_page.items[1].bodies[0].preview.as_deref(),
            Some("stdout ok")
        );

        // callId filter auto-includes work events even when includeWork is omitted.
        let by_call = query_page(
            &root_tool,
            "root",
            serde_json::json!({"target": "child", "callId": "call-1"}),
        )
        .await?;
        assert!(by_call.include_work);
        assert_eq!(by_call.items.len(), 2);

        // includeHidden exposes turn_ended.
        let with_hidden = query_page(
            &root_tool,
            "root",
            serde_json::json!({"target": "child", "includeHidden": true}),
        )
        .await?;
        assert!(
            with_hidden
                .items
                .iter()
                .any(|item| item.event_id == "evt-hidden-turn")
        );

        // Read >16 KiB externalized multi-byte UTF-8 body in chunks via eventId.
        let mut offset = 0u64;
        let mut reassembled = String::new();
        loop {
            let slice = query_slice(
                &root_tool,
                "root",
                serde_json::json!({
                    "target": "child",
                    "eventId": "evt-b2",
                    "offset": offset,
                    "maxBytes": 4099
                }),
            )
            .await?;
            assert_eq!(slice.body_key, "text");
            assert_eq!(slice.total_bytes, large_chinese.len() as u64);
            reassembled.push_str(&slice.content);
            if !slice.has_more {
                assert!(slice.next_offset.is_none());
                break;
            }
            offset = slice.next_offset.context("nextOffset")?;
        }
        assert_eq!(reassembled, large_chinese);

        // Also test inline body slicing (evt-b1 <= 16 KiB).
        let inline_slice = query_slice(
            &child_tool,
            "child",
            serde_json::json!({"eventId": "evt-b1", "maxBytes": 10}),
        )
        .await?;
        assert!(inline_slice.has_more);
        let rest_slice = query_slice(
            &child_tool,
            "child",
            serde_json::json!({
                "eventId": "evt-b1",
                "offset": inline_slice.next_offset.unwrap(),
                "maxBytes": 100
            }),
        )
        .await?;
        assert!(!rest_slice.has_more);
        assert_eq!(
            format!("{}{}", inline_slice.content, rest_slice.content),
            "阶段一：开始检查"
        );

        child_history.close().await?;
        assert!(owner.close_session().await.is_empty());
        fixture.shutdown().await?;
        store.product().close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn native_child_registers_only_read_agent_session_without_root_controls() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = StudioStore::open(dir.path().join("data/studio.sqlite")).await?;
        for (id, parent) in [("root", None), ("child", Some("root"))] {
            persist_test_thread(&store, &record(id, parent, dir.path())).await?;
        }
        let fixture = close_factory(&store)?;
        let owner = SessionRuntime::open(crate::SessionId::new("root")?);
        fixture.install(&owner).await?;

        let mut root_spec =
            super::super::agents::archive_tests::spec("root".into(), None, dir.path());
        root_spec.initial_extensions.insert(
            crate::studio::delegation::EXTENSION.into(),
            crate::studio::delegation::encode(Default::default())?,
        );
        let mut root_activation = ThreadActivation::native_test("root", None);
        root_activation.agent.session_id = owner.id().clone();
        owner.install_explicit_activation(root_activation);
        owner.assemble(root_spec).await?;

        let child_spec = super::super::agents::archive_tests::spec(
            "child".into(),
            Some("root".into()),
            dir.path(),
        );
        let mut child_activation = ThreadActivation::native_test("child", Some("root"));
        child_activation.agent.session_id = owner.id().clone();
        owner.install_explicit_activation(child_activation);
        let child_thread = owner.assemble(child_spec).await?;

        let controls = owner.child_session_tools_for_thread("child", &child_thread)?;
        let ids: Vec<&str> = controls.iter().map(|reg| reg.tool_id()).collect();
        assert_eq!(ids, vec!["read_agent_session"]);

        let mut bad_child_spec = super::super::agents::archive_tests::spec(
            "bad-child".into(),
            Some("root".into()),
            dir.path(),
        );
        bad_child_spec.agent_controls = controls;
        let mut bad_activation = ThreadActivation::native_test("bad-child", Some("root"));
        bad_activation.agent.session_id = owner.id().clone();
        owner.install_explicit_activation(bad_activation);
        let err = owner.assemble(bad_child_spec).await.unwrap_err();
        assert!(matches!(err, ThreadAssemblyError::ChildDepth));

        assert!(owner.close_session().await.is_empty());
        fixture.shutdown().await?;
        store.product().close().await?;
        Ok(())
    }

    #[test]
    fn list_agent_profiles_projection_omits_system_instructions_and_unused_automatic_routes() {
        let route = crate::NewThreadModelRoute {
            account_id: "deepseek".into(),
            model_id: "deepseek-flash".into(),
            effort: Some("low".into()),
        };
        let profile = crate::AgentProfile {
            definition: pl_studio_protocol::AgentDefinitionSnapshot {
                definition_id: "explorer".into(),
                display_name: "探索者".into(),
                description: "只读探索代码、文档和现场事实。".into(),
                when_to_use: "需要快速定位边界、依赖、实现入口或验证事实时。".into(),
                source: "studio-builtin".into(),
                revision: "sha256:rev".into(),
                content_hash: "sha256:hash".into(),
            },
            system: true,
            enabled: true,
            workspace_mode: crate::AgentWorkspaceMode::Unrestricted,
            binding: crate::AgentBinding::Native(crate::NativeAgentConfig {
                route: Some(route.clone()),
                system_instructions: Some("Long child system instructions body".into()),
            }),
        };

        let auto_projected = project_profiles_for_delegation(
            std::slice::from_ref(&profile),
            crate::DelegationMode::Automatic,
        );
        let auto_json = serde_json::to_value(&auto_projected[0]).unwrap();
        assert!(auto_json["binding"].get("systemInstructions").is_none());
        assert!(auto_json["binding"].get("route").is_none());
        assert_eq!(auto_json["definition"]["definitionId"], "explorer");

        let fixed_projected =
            project_profiles_for_delegation(&[profile], crate::DelegationMode::Profile);
        let fixed_json = serde_json::to_value(&fixed_projected[0]).unwrap();
        assert!(fixed_json["binding"].get("systemInstructions").is_none());
        assert_eq!(
            fixed_json["binding"]["route"],
            serde_json::to_value(&route).unwrap()
        );
    }
}
