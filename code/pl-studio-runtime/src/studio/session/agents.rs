//! Product-owned relationship checks and descendant shutdown over generic Thread handles.

mod fork;

use super::observation::DeliveryDisposition;
use super::{Registry, SessionRuntime, State, ThreadAssemblyError};
use crate::session::{AcpHostExt, AgentRuntime};
use any_agent::{
    context::{ContextContent, OpaquePayload},
    thread::{ThreadLifecycle, input::InputState, task::TaskStatus},
    tool::opaque::Registration,
};
use pl_tool::collaboration::control::{
    AgentCallContext, AgentCloseOutcome, AgentInterruptResult, AgentSendResult, AgentSpawnResult,
    ControlError, SpawnReceipt,
};
use pl_tool::collaboration::thread::{
    AgentControlHost, AgentMessage, AgentSpawn, AgentSpawnProfile,
};
#[cfg(test)]
use pl_tool::collaboration::thread::{AgentControlKind, ThreadAgentControl};
use std::sync::{Arc, Weak};

#[derive(Debug, Clone)]
pub(crate) struct StudioAgentHost {
    registry: Weak<Registry>,
    pub(crate) identity: crate::AgentThreadIdentity,
    resources: AgentHostResources,
    pub(crate) catalog: crate::config::AgentProfileCatalog,
    selection: crate::DelegationSettings,
}

#[derive(Debug, Clone)]
enum AgentHostResources {
    Native(Weak<crate::session::NativeResources>),
    Acp(Weak<crate::studio::runtime::acp_business::AcpResources>),
}

impl StudioAgentHost {
    fn receipt_wake(
        &self,
        lease: &super::wake_leases::ChildWakeGuard,
    ) -> Option<any_agent::thread::WakeTicket> {
        if self.selection.mode == pl_protocol::DelegationMode::Automatic {
            lease.ticket.clone()
        } else {
            None
        }
    }

    pub(crate) fn delegation(&self) -> crate::DelegationSettings {
        self.selection
    }

    pub(crate) fn spawn_profiles(&self) -> Vec<AgentSpawnProfile> {
        if self.identity.parent_agent_id.is_some() {
            return Vec::new();
        }
        self.catalog
            .profiles
            .iter()
            .map(|profile| AgentSpawnProfile {
                profile_id: profile.definition.definition_id.clone(),
                backend: profile.binding.backend(),
                workspace_mode: profile.workspace_mode,
            })
            .collect()
    }

    pub(crate) fn spawn_enabled(&self) -> Result<bool, ControlError> {
        let owner = self.owner()?;
        let state = owner.0.state();
        Ok(self.identity.parent_agent_id.is_none()
            && state.published_workspace_factory().is_some()
            && !state
                .host
                .agent_services
                .as_ref()
                .is_some_and(|s| s.config.subagents_disabled()))
    }

    pub(crate) fn validate_instance(&self) -> Result<(), ControlError> {
        let owner = self.owner()?;
        let state = owner.0.state();
        state
            .session
            .require_control_caller(&self.identity, |runtime| match (&self.resources, runtime) {
                (AgentHostResources::Native(physical), AgentRuntime::Native(native)) => physical
                    .ptr_eq(&Arc::downgrade(&crate::session::native_preparation_scope(
                        &native.attachment.resources,
                    ))),
                (AgentHostResources::Acp(physical), AgentRuntime::Acp(acp)) => {
                    physical.ptr_eq(&Arc::downgrade(&acp.host_arc()))
                }
                _ => false,
            })
    }

    pub(crate) fn caller(&self, context: &AgentCallContext) -> Result<String, ControlError> {
        self.validate_instance()?;
        if context.caller != self.identity.agent_id || context.cancellation.is_cancelled() {
            return Err(ControlError::Closed);
        }
        Ok(self.identity.thread_id.to_string())
    }

    pub(crate) async fn authorize_workspace_call(
        &self,
        context: &AgentCallContext,
    ) -> Result<(), ControlError> {
        let caller = self.caller(context)?;
        let owner = self.owner()?;
        owner
            .ensure_agent_admission_open(&caller)
            .map_err(ControlError::service)?;
        Self::ensure_archive_execution_admission(&owner, &caller).await?;
        self.validate_instance()
    }

    async fn bind_accepted_run(&self, run_ref: &str) -> Result<(), ControlError> {
        // The Core Owner only trusts bindings made by this authorized dispatch path, not
        // arbitrary strings supplied by MCP clients or mentioned in an incoming report.
        let AgentHostResources::Acp(resources) = &self.resources else {
            return Ok(());
        };
        let resources = resources.upgrade().ok_or(ControlError::Closed)?;
        let owner = resources.program_owner.get().ok_or(ControlError::Closed)?;
        owner
            .bind_wake_key(run_ref.to_owned())
            .await
            .map_err(ControlError::service)?;
        tracing::trace!(
            target: "pl_studio_runtime::acp_host_call_evidence",
            record_json = %serde_json::json!({
                "kind": "acp_wait_fact",
                "version": 1,
                "fact": "childAccepted",
                "callerAgentId": self.identity.agent_id.as_str(),
                "runtimeInstance": resources.instance,
                "runRef": run_ref,
            }),
            "acp_wait_fact"
        );
        Ok(())
    }

    pub(in crate::studio) fn acp_host_resources(
        &self,
    ) -> Result<Arc<crate::studio::runtime::acp_business::AcpResources>, ControlError> {
        self.validate_instance()?;
        let AgentHostResources::Acp(resources) = &self.resources else {
            return Err(ControlError::Closed);
        };
        resources.upgrade().ok_or(ControlError::Closed)
    }

    /// Program submission is short and returns a task identity, not completion.
    /// Fence it with the same permit as child input before close checks the Program owner.
    pub(in crate::studio) async fn admit_acp_program(
        &self,
        context: &AgentCallContext,
    ) -> Result<Option<tokio::sync::OwnedMutexGuard<()>>, ControlError> {
        if self.identity.parent_agent_id.is_none() {
            return Ok(None);
        }
        let caller = self.caller(context)?;
        let owner = self.owner()?;
        let permit = owner.agent_operation(&caller).await;
        self.authorize_workspace_call(context).await?;
        let services = owner
            .0
            .state()
            .host
            .agent_services
            .clone()
            .ok_or(ControlError::Closed)?;
        if services
            .store
            .agent_close(&caller)
            .await
            .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?
            .is_some()
        {
            return Err(ControlError::Closed);
        }
        Ok(Some(permit))
    }

    pub(in crate::studio) async fn acp_host_run(
        &self,
    ) -> Result<Option<pl_acp::session::RunId>, ControlError> {
        let AgentHostResources::Acp(resources) = &self.resources else {
            return Err(ControlError::Closed);
        };
        let resources = resources.upgrade().ok_or(ControlError::Closed)?;
        let session = resources
            .session()
            .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?;
        let run = session
            .snapshot()
            .await
            .map_err(ControlError::service)?
            .active_run;
        self.validate_instance()?;
        Ok(run)
    }

    pub(crate) fn target_identity(
        &self,
        target: &str,
    ) -> Result<crate::AgentThreadIdentity, ControlError> {
        let owner = self.owner()?;
        let state = owner.0.state();
        state.session.control_target_identity(
            state
                .host
                .agent_services
                .as_ref()
                .map(|services| &*services.events),
            &self.identity.session_id,
            target,
        )
    }

    fn target_thread(&self, target: &str) -> Result<String, ControlError> {
        Ok(self.target_identity(target)?.thread_id.to_string())
    }

    fn target_agent(
        &self,
        owner: &SessionRuntime,
        thread: &str,
    ) -> Result<crate::AgentId, ControlError> {
        owner
            .0
            .state()
            .session
            .members
            .entries
            .get(thread)
            .map(|entry| entry.identity.agent_id.clone())
            .ok_or_else(|| ControlError::Missing(thread.into()))
    }

    pub(crate) fn owner(&self) -> Result<SessionRuntime, ControlError> {
        self.registry
            .upgrade()
            .map(SessionRuntime)
            .ok_or(ControlError::Closed)
    }
}

fn control_directory(
    state: &State,
) -> Option<&pl_studio_session::directory_state::StudioDirectoryState> {
    state
        .host
        .agent_services
        .as_ref()
        .map(|services| &*services.events)
}

/// Lists one in-flight tree member that holds capacity but has no published Thread snapshot.
/// The row carries identity plus the explicit preparing lifecycle; no model or run-state facts
/// are invented. Members whose parent is outside the tree are skipped.
fn push_preparing_row(
    state: &State,
    root: &str,
    rows: &mut std::collections::BTreeMap<String, serde_json::Value>,
    id: &str,
    parent: Option<&str>,
) -> Result<(), ControlError> {
    let Some(parent) = parent else {
        return Ok(());
    };
    if state
        .session
        .control_ancestry(control_directory(state), parent)?
        .last()
        .is_some_and(|id| id == root)
    {
        let identity = state
            .session
            .members
            .entries
            .get(id)
            .map(|entry| entry.identity.clone())
            .or_else(|| {
                state
                    .session
                    .activation
                    .pending_activation(id)
                    .map(|activation| activation.agent.clone())
            })
            .or_else(|| {
                state.host.agent_services.as_ref().and_then(|services| {
                    services
                        .events
                        .agent_execution_identity(id)
                        .map(|(identity, _, _)| identity)
                })
            });
        // New Native spawns explicitly allocate their member identity together with this
        // reservation. Cold members instead retain the committed directory identity above.
        let member = identity
            .as_ref()
            .map_or(id, |identity| identity.agent_id.as_str());
        let parent = state
            .session
            .members
            .entries
            .get(parent)
            .ok_or_else(|| ControlError::Missing(parent.into()))?
            .identity
            .agent_id
            .as_str();
        rows.insert(
            id.to_owned(),
            serde_json::json!({"id":member, "parentId":parent, "lifecycle":{"kind":"preparing"}}),
        );
    }
    Ok(())
}

pub(crate) fn agent_row(
    id: &str,
    parent: Option<&str>,
    snapshot: &any_agent::thread::ThreadSnapshot,
) -> anyhow::Result<serde_json::Value> {
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct AgentRow<'a> {
        id: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        parent_id: Option<&'a str>,
        lifecycle: &'a any_agent::thread::ThreadLifecycle,
        #[serde(skip_serializing_if = "Option::is_none")]
        frozen_model: Option<crate::NewThreadModelRoute>,
        #[serde(skip_serializing_if = "Option::is_none")]
        delegation_mode: Option<crate::DelegationMode>,
        #[serde(skip_serializing_if = "Option::is_none")]
        delegation_preference: Option<crate::DelegationPreference>,
        #[serde(skip_serializing_if = "Option::is_none")]
        last_turn: Option<&'a any_agent::thread::TurnRecord>,
        pending_inputs: usize,
        running_tasks: usize,
    }

    let model = crate::studio::model_route::saved_profile(snapshot)?
        .map(|(profile, _)| crate::studio::delegation::profile_model(&profile));
    let delegation = crate::studio::delegation::saved(snapshot)?;
    let row = AgentRow {
        id,
        parent_id: parent,
        lifecycle: &snapshot.lifecycle,
        frozen_model: model,
        delegation_mode: delegation.map(|value| value.mode),
        delegation_preference: delegation.map(|value| value.preference),
        last_turn: snapshot.turns.last(),
        pending_inputs: snapshot
            .inputs
            .iter()
            .filter(|input| input.state == InputState::Pending)
            .count(),
        running_tasks: snapshot
            .tasks
            .values()
            .filter(|task| task.status == TaskStatus::Running)
            .count(),
    };
    Ok(serde_json::to_value(row)?)
}

fn assigned_workspace(
    snapshot: &any_agent::thread::ThreadSnapshot,
) -> Result<Option<crate::AgentWorkspaceAssignmentSnapshot>, ThreadAssemblyError> {
    crate::studio::workspace_receipt::from_snapshot(snapshot).map_err(|source| {
        ThreadAssemblyError::Resource {
            operation: "decode assigned child workspace",
            source: Box::<dyn std::error::Error + Send + Sync>::from(source),
        }
    })
}

#[derive(Debug, thiserror::Error)]
#[error("child {id} preparation failed ({operation}); resource cleanup failed ({cleanup})")]
struct SpawnCleanupError {
    id: String,
    #[source]
    operation: ThreadAssemblyError,
    cleanup: ThreadAssemblyError,
}

async fn cleanup_spawn_failure(
    owner: &SessionRuntime,
    id: &str,
    operation: ThreadAssemblyError,
) -> ControlError {
    let abort_reason = format!("child_spawn_aborted: {operation}");
    owner.release_all_child_wake_leases(id);
    if let Some(services) = { owner.0.state().host.agent_services.clone() } {
        services
            .factory
            .mark_run_export_spawn_aborted(id, &abort_reason);
    }
    match owner.discard_child_resources(id).await {
        Ok(()) => ControlError::service(operation),
        Err(cleanup) => ControlError::service(SpawnCleanupError {
            id: id.into(),
            operation,
            cleanup,
        }),
    }
}

/// Cancellation seals the original reservation but still joins the admitted factory future.
async fn settle_child_preparation<T, E, F>(
    owner: &SessionRuntime,
    context: &AgentCallContext,
    reservation: &super::children::ChildReservation,
    preparation: F,
    map_error: impl FnOnce(E) -> ThreadAssemblyError,
) -> Result<T, ControlError>
where
    F: std::future::Future<Output = Result<T, E>>,
{
    tokio::pin!(preparation);
    let result = tokio::select! {
        result = &mut preparation => result,
        () = context.cancellation.cancelled() => {
            reservation.cancellation.cancel();
            preparation.await
        }
    };
    match result {
        Ok(prepared) => Ok(prepared),
        Err(error) => Err(cleanup_spawn_failure(owner, &reservation.id, map_error(error)).await),
    }
}

async fn configure_acp_child(
    session: &pl_acp::session::Session,
    options: Vec<pl_tool::collaboration::thread::AcpSessionConfig>,
) -> Result<(), ControlError> {
    let mut requested = Vec::new();
    for option in options {
        use pl_tool::collaboration::thread::AcpSessionConfigValue;
        let value = match option.value {
            AcpSessionConfigValue::Select(value) => {
                crate::acp_schema::SessionConfigOptionValue::ValueId {
                    value: value.into(),
                }
            }
            AcpSessionConfigValue::Boolean(value) => {
                crate::acp_schema::SessionConfigOptionValue::Boolean { value }
            }
        };
        // The original SDK checks the current declaration before issuing this RPC.
        session
            .set_config(option.id.clone().into(), value.clone())
            .await
            .map_err(ControlError::service)?;
        let snapshot = session.snapshot().await.map_err(ControlError::service)?;
        if !acp_config_matches(&snapshot, &option.id, &value) {
            return Err(ControlError::service(std::io::Error::other(
                "ACP child configuration readback differs from the request",
            )));
        }
        requested.retain(|(id, _)| id != &option.id);
        requested.push((option.id, value));
    }
    if !requested.is_empty() {
        let snapshot = session.snapshot().await.map_err(ControlError::service)?;
        if requested
            .iter()
            .any(|(id, value)| !acp_config_matches(&snapshot, id, value))
        {
            return Err(ControlError::service(std::io::Error::other(
                "later ACP child options changed an explicit selection; message not submitted",
            )));
        }
    }
    Ok::<_, ControlError>(())
}

/// Releases only setup admission on every return path; the session still owns accepted RPCs.
struct InitialAcpConfiguration<'a>(&'a crate::studio::runtime::acp_business::AcpResources);

impl Drop for InitialAcpConfiguration<'_> {
    fn drop(&mut self) {
        self.0.finish_initial_configuration();
    }
}

fn acp_config_matches(
    snapshot: &pl_acp::session::Snapshot,
    id: &str,
    value: &crate::acp_schema::SessionConfigOptionValue,
) -> bool {
    use crate::acp_schema::{SessionConfigKind, SessionConfigOptionValue};
    snapshot.config_options.as_ref().is_some_and(|options| {
        options.iter().any(|option| {
            option.id.to_string() == id
                && match (&option.kind, value) {
                    (
                        SessionConfigKind::Select(select),
                        SessionConfigOptionValue::ValueId { value },
                    ) => select.current_value == *value,
                    (
                        SessionConfigKind::Boolean(boolean),
                        SessionConfigOptionValue::Boolean { value },
                    ) => boolean.current_value == *value,
                    _ => false,
                }
        })
    })
}

impl StudioAgentHost {
    async fn spawn_acp_owned(
        &self,
        owner: SessionRuntime,
        context: AgentCallContext,
        request: AgentSpawn,
        parent_operation: tokio::sync::OwnedMutexGuard<()>,
    ) -> Result<AgentSpawnResult, ControlError> {
        if request.model_selection.is_some()
            || request.writable_paths.is_some()
            || request.review_target_agent_id.is_some()
            || request.review_feedback.is_some()
        {
            return Err(ControlError::service(std::io::Error::other(
                "ACP target forbids modelSelection, writablePaths and structured review",
            )));
        }
        let caller = self.caller(&context)?;
        let services = owner
            .0
            .state()
            .host
            .agent_services
            .clone()
            .ok_or(ControlError::Closed)?;
        let (profile, definition) = services
            .config
            .resolve_acp_child_profile(&request.profile_id)
            .map_err(ControlError::service)?;
        if profile.workspace_mode == crate::AgentWorkspaceMode::Review {
            return Err(ControlError::service(std::io::Error::other(
                "ACP target supports ordinary tasks only",
            )));
        }
        let business = services.acp_business.clone().ok_or(ControlError::Closed)?;
        let (_, reservation) = owner
            .reserve_child(&context)
            .map_err(ControlError::service)?;
        services
            .factory
            .begin_child_preparation(&caller, &reservation.id)
            .await
            .map_err(ControlError::service)?;
        let workspace_owner = owner
            .0
            .state()
            .session
            .unpublished_child(&reservation.id)
            .expect("a child reservation holds unpublished resources")
            .workspace
            .clone();
        let child_request = super::ChildThreadRequest {
            workspace_owner,
            id: reservation.id.clone(),
            cancellation: reservation.cancellation.clone(),
            caller: caller.clone(),
            call_id: context.call_id.clone(),
            profile_id: request.profile_id.clone(),
            model_selection: None,
            delegation: self.selection,
            task_summary: request.task_summary,
            writable_paths: None,
            review_target_agent_id: None,
            review_feedback: None,
            review_target: None,
            review_workspace: None,
            metadata: OpaquePayload::new(
                "pl.studio.agent-metadata",
                1,
                serde_json::to_string(&request.metadata).map_err(ControlError::service)?,
            )
            .map_err(ControlError::service)?,
        };
        let preparation = business.open_child(&owner, &child_request, &profile, definition);
        let (resources, workspace) = settle_child_preparation(
            &owner,
            &context,
            &reservation,
            preparation,
            |error: anyhow::Error| ThreadAssemblyError::Resource {
                operation: "prepare ACP child",
                source: error.into_boxed_dyn_error(),
            },
        )
        .await?;
        let _configuration_admission = InitialAcpConfiguration(&resources);
        let agent = self.target_agent(&owner, &reservation.id)?;
        let mut receipt = SpawnReceipt {
            agent_id: agent.to_string(),
            profile_id: request.profile_id,
            model: None,
            delegation: self.selection,
            workspace: Some(workspace),
            message_accepted: false,
            message_sequence: None,
            run_ref: None,
        };
        if let Err(error) = services.store.publish_preparation(&reservation.id).await {
            return Ok(AgentSpawnResult {
                receipt_wake: None,
                receipt,
                message_error: Some(ControlError::service(super::owner::ServiceError(error))),
            });
        }
        // The child is now published and owns its configuration RPCs. Parent/child close must
        // not wait for a configuration reply before it can seal and close this session.
        drop(parent_operation);
        let delivery = async {
            if context.cancellation.is_cancelled() {
                return Err(ControlError::Closed);
            }
            let session = resources
                .session()
                .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?;
            // Config RPCs remain owned by the session driver. Close must be able to acquire
            // the member operation lock even when the peer never answers a configuration.
            let configuration = configure_acp_child(session, request.acp_config);
            tokio::select! { biased;
                () = context.cancellation.cancelled() => return Err(ControlError::Closed),
                () = resources.cancellation.cancelled() => return Err(ControlError::Closed),
                result = configuration => result?,
            }
            let _operation = tokio::select! { biased;
                () = context.cancellation.cancelled() => return Err(ControlError::Closed),
                () = resources.cancellation.cancelled() => return Err(ControlError::Closed),
                permit = owner.agent_operation(&reservation.id) => permit,
            };
            owner
                .ensure_agent_admission_open(&reservation.id)
                .map_err(ControlError::service)?;
            self.caller(&context)?;
            if context.cancellation.is_cancelled() || resources.cancellation.is_cancelled() {
                return Err(ControlError::Closed);
            }
            let lease = owner.acquire_child_wake_lease(caller.as_str(), &reservation.id);
            let run = resources
                .submit_collaboration_prompt(
                    vec![crate::acp_schema::ContentBlock::Text(
                        pl_acp::session::schema::TextContent::new(request.message),
                    )],
                    true,
                )
                .await
                .map_err(ControlError::service)?;
            lease.bind_acp_run(super::wake_leases::acp_run_key(run));
            let run_ref = super::run_ref::acp(&resources.generation, run.instance, run.sequence);
            self.bind_accepted_run(&run_ref).await?;
            Ok::<_, ControlError>(run_ref)
        }
        .await;
        receipt.message_accepted = delivery.is_ok();
        receipt.run_ref = delivery.as_ref().ok().cloned();
        Ok(AgentSpawnResult {
            receipt_wake: None,
            receipt,
            message_error: delivery.err(),
        })
    }

    async fn ensure_archive_execution_admission(
        owner: &SessionRuntime,
        id: &str,
    ) -> Result<(), ControlError> {
        let services = { owner.0.state().host.agent_services.clone() };
        if let Some(services) = services {
            services
                .factory
                .ensure_member_execution_allowed(id)
                .await
                .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?;
        }
        Ok(())
    }

    fn native_spawn_receipt(
        &self,
        owner: &SessionRuntime,
        id: &str,
        child: &any_agent::thread::AgentHost,
        profile_id: String,
        delegation: crate::DelegationSettings,
    ) -> Result<SpawnReceipt, ThreadAssemblyError> {
        let workspace = assigned_workspace(&child.snapshot())?;
        let profile = crate::studio::model_route::saved_profile(&child.snapshot())
            .map_err(|source| ThreadAssemblyError::Resource {
                operation: "decode frozen child Profile",
                source: source.into(),
            })?
            .ok_or_else(|| ThreadAssemblyError::Identity("child has no frozen Profile".into()))?
            .0;
        let model = crate::studio::delegation::profile_model(&profile);
        let agent_id = self
            .target_agent(owner, id)
            .map_err(|source| ThreadAssemblyError::Resource {
                operation: "resolve prepared child identity",
                source: Box::new(source),
            })?
            .to_string();
        Ok(SpawnReceipt {
            agent_id,
            profile_id,
            model: Some(model),
            delegation,
            workspace,
            message_accepted: false,
            message_sequence: None,
            run_ref: None,
        })
    }

    pub(super) async fn spawn_owned(
        &self,
        owner: SessionRuntime,
        context: AgentCallContext,
        request: AgentSpawn,
        _parent_operation: tokio::sync::OwnedMutexGuard<()>,
        direct: Option<Arc<super::host_agent_tools::once::DirectReport>>,
    ) -> Result<AgentSpawnResult, ControlError> {
        let caller = self.caller(&context)?;
        if owner
            .0
            .state()
            .host
            .agent_services
            .as_ref()
            .is_some_and(|s| s.config.subagents_disabled())
        {
            return Err(ControlError::service(std::io::Error::other(
                "subagents disabled by host",
            )));
        }
        owner
            .ensure_agent_admission_open(&caller)
            .map_err(ControlError::service)?;
        Self::ensure_archive_execution_admission(&owner, &caller).await?;
        let mut request = request;
        request
            .handoff
            .append_to(&mut request.message)
            .map_err(ControlError::service)?;
        let delegation = self.selection;
        let factory = owner
            .child_factory(&context)
            .map_err(ControlError::service)?;
        let declared = self
            .catalog
            .profiles
            .iter()
            .find(|profile| profile.definition.definition_id == request.profile_id);
        if request.handoff.forks_context()
            && !(matches!(self.resources, AgentHostResources::Native(_))
                && declared.is_some_and(|profile| {
                    matches!(profile.binding, crate::AgentBinding::Native(_))
                        && matches!(
                            profile.workspace_mode,
                            crate::AgentWorkspaceMode::Directory
                                | crate::AgentWorkspaceMode::Unrestricted
                        )
                }))
        {
            return Err(ControlError::service(ThreadAssemblyError::ContextFork(
                "requires a native parent and a native shared-directory child",
            )));
        }
        if matches!(self.resources, AgentHostResources::Acp(_))
            && (request.review_target_agent_id.is_some()
                || request.review_feedback.is_some()
                || declared.is_some_and(|profile| {
                    profile.workspace_mode == crate::AgentWorkspaceMode::Review
                }))
        {
            return Err(ControlError::service(
                ThreadAssemblyError::UnsupportedBackend {
                    backend: crate::AgentBackendKind::Acp,
                },
            ));
        }
        if declared.is_some_and(|profile| matches!(profile.binding, crate::AgentBinding::Acp(_))) {
            return self
                .spawn_acp_owned(owner, context, request, _parent_operation)
                .await;
        }
        if !request.acp_config.is_empty() {
            return Err(ControlError::service(std::io::Error::other(
                "Native targets reject ACP session configuration",
            )));
        }
        let admission = factory
            .admit(
                &request.profile_id,
                delegation,
                request.model_selection.clone(),
            )
            .await
            .map_err(ControlError::service)?;
        // Reject an incompatible explicit route before reserving a member or workspace.
        // The actual child binding and the parent's current route are rechecked at handoff.
        if request.handoff.forks_context()
            && let Some(route) = &request.model_selection
        {
            let parent = owner.thread(&caller).ok_or(ControlError::Closed)?;
            fork::check_route(&parent.snapshot(), Some(route)).map_err(ControlError::service)?;
        }
        // The model names a member; the existing Native review preparation consumes its
        // default Thread binding, just like the Native send and close implementations.
        let review_target_thread = request
            .review_target_agent_id
            .as_deref()
            .map(|target| self.target_thread(target))
            .transpose()?;
        if review_target_thread.as_deref() == Some(caller.as_str()) {
            return Err(ControlError::service(
                ThreadAssemblyError::ReviewTargetInvalid(caller.clone()),
            ));
        }
        let (_, reservation) = owner
            .reserve_child(&context)
            .map_err(ControlError::service)?;
        if let Some(services) = { owner.0.state().host.agent_services.clone() } {
            services
                .factory
                .begin_child_preparation(&caller, &reservation.id)
                .await
                .map_err(ControlError::service)?;
        }
        let _review_operation = match review_target_thread.as_deref() {
            Some(target) => Some(owner.agent_operation(target).await),
            None => None,
        };
        let review_target = match review_target_thread.as_deref() {
            Some(target) => Some(
                owner
                    .freeze_review_target(&caller, target, request.review_feedback)
                    .await
                    .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?,
            ),
            None => None,
        };
        let (review_target, review_workspace, review_check) = match review_target {
            Some((target, workspace, check)) => (Some(target), Some(workspace), Some(check)),
            None => (None, None, None),
        };
        let workspace_owner = {
            owner
                .0
                .state()
                .session
                .unpublished_child(&reservation.id)
                .ok_or_else(|| ControlError::Missing(reservation.id.clone()))?
                .workspace
                .clone()
        };
        let preparation = admission(super::ChildThreadRequest {
            workspace_owner,
            id: reservation.id.clone(),
            cancellation: reservation.cancellation.clone(),
            caller: caller.clone(),
            call_id: context.call_id.clone(),
            profile_id: request.profile_id.clone(),
            model_selection: request.model_selection,
            delegation,
            task_summary: request.task_summary,
            writable_paths: request.writable_paths,
            review_target_agent_id: review_target_thread,
            review_feedback: request.review_feedback,
            review_target,
            review_workspace,
            metadata: OpaquePayload::new(
                "pl.studio.agent-metadata",
                1,
                serde_json::to_string(&request.metadata).map_err(ControlError::service)?,
            )
            .map_err(ControlError::service)?,
        });
        let spec = settle_child_preparation(
            &owner,
            &context,
            &reservation,
            preparation,
            std::convert::identity,
        )
        .await?;
        if reservation.cancellation.is_cancelled() {
            drop(spec);
            return Err(cleanup_spawn_failure(
                &owner,
                &reservation.id,
                any_agent::thread::ThreadError::Cancelled.into(),
            )
            .await);
        }
        if spec.id != reservation.id {
            let invalid = spec.id.clone();
            drop(spec);
            return Err(cleanup_spawn_failure(
                &owner,
                &reservation.id,
                ThreadAssemblyError::Identity(invalid),
            )
            .await);
        }
        let id = spec.id.clone();
        if let Some(check) = &review_check
            && let Err(error) = check.confirm().await
        {
            return Err(cleanup_spawn_failure(
                &owner,
                &id,
                ThreadAssemblyError::Resource {
                    operation: "recheck reviewed workspace before publication",
                    source: Box::new(error),
                },
            )
            .await);
        }
        let options = spec.execution;
        let assembly = owner.assemble_child(spec, &context);
        let child = settle_child_preparation(
            &owner,
            &context,
            &reservation,
            assembly,
            std::convert::identity,
        )
        .await?;
        if reservation.cancellation.is_cancelled() {
            return Err(cleanup_spawn_failure(
                &owner,
                &id,
                any_agent::thread::ThreadError::Cancelled.into(),
            )
            .await);
        }
        if let Some(direct) = direct {
            let resources = owner.native_thread_identity_and_resources(&id, &child);
            match resources {
                Ok((_, resources)) => {
                    if resources.direct_report.set(direct).is_err() {
                        return Err(cleanup_spawn_failure(
                            &owner,
                            &id,
                            ThreadAssemblyError::Identity(
                                "child already has a result recipient".into(),
                            ),
                        )
                        .await);
                    }
                }
                Err(error) => return Err(cleanup_spawn_failure(&owner, &id, error).await),
            }
        }
        let mut receipt =
            match self.native_spawn_receipt(&owner, &id, &child, request.profile_id, delegation) {
                Ok(receipt) => receipt,
                Err(error) => return Err(cleanup_spawn_failure(&owner, &id, error).await),
            };
        if request.handoff.forks_context()
            && let Err(error) =
                fork::prepend(&owner, &caller, &id, &child, &receipt, &mut request.message)
        {
            return Err(cleanup_spawn_failure(&owner, &id, error).await);
        }
        if let Some(check) = &review_check
            && let Err(error) = check.confirm().await
        {
            return Err(cleanup_spawn_failure(
                &owner,
                &id,
                ThreadAssemblyError::Resource {
                    operation: "confirm reviewed workspace before publication",
                    source: Box::new(error),
                },
            )
            .await);
        }
        if reservation.cancellation.is_cancelled() || context.cancellation.is_cancelled() {
            return Err(cleanup_spawn_failure(
                &owner,
                &id,
                any_agent::thread::ThreadError::Cancelled.into(),
            )
            .await);
        }
        let operation = owner.agent_operation(&id).await;
        if context.cancellation.is_cancelled() {
            reservation.cancellation.cancel();
            drop(operation);
            return Err(cleanup_spawn_failure(
                &owner,
                &id,
                any_agent::thread::ThreadError::Cancelled.into(),
            )
            .await);
        }
        if let Err(error) = owner.publish_child_resources(&id) {
            // Retained disposal acquires this same identity's permit. Never join it while
            // holding the publication permit (the caller also owns the root spawn permit).
            drop(operation);
            return Err(cleanup_spawn_failure(&owner, &id, error).await);
        }
        let _operation = operation;
        if let Some(services) = { owner.0.state().host.agent_services.clone() }
            && let Err(error) = services.store.publish_preparation(&id).await
        {
            return Ok(AgentSpawnResult {
                receipt_wake: None,
                receipt,
                message_error: Some(ControlError::service(super::owner::ServiceError(error))),
            });
        }
        let message = any_agent::thread::inbox::ThreadMessage {
            kind: any_agent::context::AgentMessageKind::Task,
            id: format!("initial:{}:{}", caller.len(), context.call_id),
            source_id: format!("agent:{}", caller),
            payload: OpaquePayload::text(request.message.clone()),
            context: vec![ContextContent::Text {
                text: Arc::from(request.message),
            }],
        };
        // The existing owner resolves only its bounded current identities.
        let lease = owner.acquire_child_wake_lease(&caller, &id);
        let receipt_wake = self.receipt_wake(&lease);
        let delivery = match owner.adjudicate_message(&id, &message) {
            DeliveryDisposition::Receipt(sequence) => Ok(sequence),
            DeliveryDisposition::New => match owner.prepare_input_admission(&id, &child).await {
                Ok(()) => child
                    .send_message_and_continue(message, options)
                    .await
                    .map_err(ThreadAssemblyError::from),
                Err(error) => Err(error),
            },
            DeliveryDisposition::Conflict => {
                Err(ThreadAssemblyError::MessageConflict(message.id.clone()))
            }
        };
        let (sequence, message_error) = match delivery {
            Ok(sequence) => {
                // A replay answers with the original receipt, whose sequence is already covered by
                // a settled Turn: binding releases this acquisition instead of leaking it.
                lease.bind_native_message(sequence);
                (Some(sequence), None)
            }
            Err(source) => (None, Some(ControlError::service(source))),
        };
        receipt.message_accepted = sequence.is_some();
        receipt.message_sequence = sequence;
        receipt.run_ref = sequence.map(|sequence| super::run_ref::native(&id, sequence));
        if let Some(run_ref) = &receipt.run_ref {
            self.bind_accepted_run(run_ref).await?;
        }
        Ok(AgentSpawnResult {
            receipt_wake,
            receipt,
            message_error,
        })
    }
}

impl AgentControlHost for StudioAgentHost {
    async fn spawn(
        &self,
        context: AgentCallContext,
        request: AgentSpawn,
    ) -> Result<AgentSpawnResult, ControlError> {
        let owner = self.owner()?;
        let caller = self.caller(&context)?;
        let parent_operation = owner.agent_operation(&caller).await;
        self.validate_instance()?;
        let services = owner.0.state().host.agent_services.clone();
        if services.is_some() {
            let admission = owner.clone();
            let caller = caller.clone();
            let admitted_caller = caller.clone();
            let host = self.clone();
            owner
                .review_dispatcher()
                .run(
                    caller,
                    format!("spawn:{}", context.call_id),
                    move || {
                        admission.ensure_agent_admission_open(&admitted_caller)?;
                        Ok(())
                    },
                    async move {
                        // Keep preparation/cleanup state on the heap before the existing
                        // operation owner moves this worker through JoinSet/Tokio admission.
                        Ok(Box::pin(host.spawn_owned(
                            owner,
                            context,
                            request,
                            parent_operation,
                            None,
                        ))
                        .await)
                    },
                )
                .await
                .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?
        } else {
            Box::pin(self.spawn_owned(owner, context, request, parent_operation, None)).await
        }
    }

    async fn send(
        &self,
        context: AgentCallContext,
        mut message: AgentMessage,
    ) -> Result<AgentSendResult, ControlError> {
        let caller_id = self.caller(&context)?;
        let caller = caller_id.as_str();
        let target_agent = message.target.clone();
        let identity = {
            let owner = self.owner()?;
            let state = owner.0.state();
            state.session.direct_message_target(
                control_directory(&state),
                &self.identity,
                &context.caller,
                &message.target,
            )?
        };
        message.target = identity.thread_id.to_string();
        let owner = self.owner()?;
        if caller == message.target {
            return Err(ControlError::Relationship {
                caller: caller.into(),
                target: target_agent,
            });
        }
        // Preserve caller qualification across cold activation and target admission.
        let _caller_operation = owner.agent_operation(caller).await;
        self.validate_instance()?;
        Self::ensure_archive_execution_admission(&owner, caller).await?;
        Self::ensure_archive_execution_admission(&owner, &message.target).await?;
        let services = owner.0.state().host.agent_services.clone();
        if let Some(services) = &services {
            services
                .product
                .authorize(caller, &message.target)
                .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?;
        }
        if owner.direct_report_child(&message.target).is_some() {
            return Err(ControlError::service(std::io::Error::other(
                "one-shot explorers cannot accept follow-up messages",
            )));
        }
        let acp_target = services.as_ref().is_some_and(|services| {
            services
                .events
                .agent_execution_identity(&message.target)
                .is_some_and(|(_, binding, _)| matches!(binding, crate::AgentBinding::Acp(_)))
        }) || owner
            .0
            .state()
            .session
            .members
            .entries
            .get(&message.target)
            .is_some_and(|entry| matches!(entry.runtime, crate::session::AgentRuntime::Acp(_)));
        if acp_target {
            let _operation = owner.agent_operation(&message.target).await;
            let services = services.as_ref().ok_or(ControlError::Closed)?;
            let business = services.acp_business.as_ref().ok_or(ControlError::Closed)?;
            let resources = business
                .activate_child(&owner, caller, &message.target)
                .await
                .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?;
            self.validate_instance()?;
            owner
                .ensure_agent_admission_open(&message.target)
                .map_err(ControlError::service)?;
            let content = vec![crate::acp_schema::ContentBlock::Text(
                pl_acp::session::schema::TextContent::new(message.message),
            )];
            let lease = owner.acquire_child_wake_lease(caller, &message.target);
            let run = resources
                .submit_collaboration_prompt(content, false)
                .await
                .map_err(ControlError::service)?;
            lease.bind_acp_run(super::wake_leases::acp_run_key(run));
            let run_ref = super::run_ref::acp(&resources.generation, run.instance, run.sequence);
            self.bind_accepted_run(&run_ref).await?;
            return Ok(AgentSendResult {
                receipt_wake: None,
                target: target_agent,
                message_id: message.id,
                sequence: None,
                run_ref,
            });
        }
        if owner.thread(&message.target).is_none() {
            let services = owner.0.state().host.agent_services.clone();
            if let Some(services) = services {
                services
                    .activate_child(&owner, caller, &message.target)
                    .await
                    .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?;
            }
        }
        let _operation = owner.agent_operation(&message.target).await;
        owner
            .ensure_agent_admission_open(&message.target)
            .map_err(ControlError::service)?;
        let (target, options) = {
            let state = owner.0.state();
            if state.session.close.closing {
                return Err(ControlError::Closed);
            }
            state
                .session
                .require_descendant(control_directory(&state), caller, &message.target)?;
            let entry = state
                .session
                .members
                .entries
                .get(&message.target)
                .filter(|entry| {
                    entry.native().is_ok_and(|native| {
                        native.ready
                            && state.session.members.membership_parent(entry) == Some(caller)
                    })
                })
                .ok_or_else(|| ControlError::Relationship {
                    caller: caller.into(),
                    target: message.target.clone(),
                })?;
            (
                entry
                    .native()
                    .map_err(|_| ControlError::Closed)?
                    .thread
                    .clone(),
                entry.native().map_err(|_| ControlError::Closed)?.execution,
            )
        };
        let delivery = any_agent::thread::inbox::ThreadMessage {
            kind: any_agent::context::AgentMessageKind::Report,
            id: message.id.clone(),
            source_id: format!("agent:{caller}"),
            payload: OpaquePayload::text(message.message.clone()),
            context: vec![ContextContent::Text {
                text: Arc::from(message.message),
            }],
        };
        // Admission uses the current owner, never a saved identity index.
        let lease = owner.acquire_child_wake_lease(caller, &message.target);
        let sequence = match owner.adjudicate_message(&message.target, &delivery) {
            DeliveryDisposition::Receipt(sequence) => sequence,
            DeliveryDisposition::New => {
                owner
                    .prepare_input_admission(&message.target, &target)
                    .await
                    .map_err(ControlError::service)?;
                target
                    .send_message_and_continue(delivery, options)
                    .await
                    .map_err(ThreadAssemblyError::from)
                    .map_err(ControlError::service)?
            }
            DeliveryDisposition::Conflict => {
                return Err(ControlError::service(ThreadAssemblyError::MessageConflict(
                    message.id.clone(),
                )));
            }
        };
        let receipt_wake = self.receipt_wake(&lease);
        lease.bind_native_message(sequence);
        let run_ref = super::run_ref::native(&message.target, sequence);
        self.bind_accepted_run(&run_ref).await?;
        Ok(AgentSendResult {
            receipt_wake,
            target: target_agent,
            message_id: message.id,
            sequence: Some(sequence),
            run_ref,
        })
    }

    async fn list(
        &self,
        context: AgentCallContext,
    ) -> Result<Vec<serde_json::Value>, ControlError> {
        let caller_id = self.caller(&context)?;
        let caller = caller_id.as_str();
        let owner = self.owner()?;
        let mut acp_members = Vec::new();
        let mut rows = {
            let state = owner.0.state();
            if state.session.close.closing {
                return Err(ControlError::Closed);
            }
            if !state
                .session
                .members
                .entries
                .get(caller)
                .is_some_and(|entry| entry.is_open())
            {
                return Err(ControlError::Missing(caller.into()));
            }
            let path = state
                .session
                .control_ancestry(control_directory(&state), caller)?;
            let root = path.last().ok_or(ControlError::Ancestry)?;
            // A complete listing also covers in-flight members: reserved spawns and cold
            // activations that already hold tree capacity but are not published yet. They carry
            // no Thread snapshot, so only identity and the explicit preparing fact are projected.
            let mut rows = std::collections::BTreeMap::new();
            for (id, child) in state.session.unpublished_children() {
                push_preparing_row(&state, root, &mut rows, id, Some(child.parent.as_str()))?;
            }
            for (id, preparation) in state.session.activation.preparations() {
                push_preparing_row(
                    &state,
                    root,
                    &mut rows,
                    id,
                    preparation.parent_id.as_deref(),
                )?;
            }
            for (id, entry) in &state.session.members.entries {
                if state
                    .session
                    .control_ancestry(control_directory(&state), id)?
                    .last()
                    != Some(root)
                {
                    continue;
                }
                let native = match &entry.runtime {
                    crate::session::AgentRuntime::Native(native) => native,
                    crate::session::AgentRuntime::Acp(acp) => {
                        acp_members.push((entry.identity.clone(), acp.host_arc()));
                        continue;
                    }
                };
                let snapshot = native.thread.snapshot();
                if !native.ready && snapshot.lifecycle == ThreadLifecycle::Open {
                    if !rows.contains_key(id) {
                        push_preparing_row(
                            &state,
                            root,
                            &mut rows,
                            id,
                            state.session.members.membership_parent(entry),
                        )?;
                    }
                    continue;
                }
                rows.insert(
                    id.clone(),
                    agent_row(
                        entry.identity.agent_id.as_str(),
                        entry
                            .identity
                            .parent_agent_id
                            .as_ref()
                            .map(crate::AgentId::as_str),
                        &snapshot,
                    )
                    .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?,
                );
            }
            rows.into_values().collect::<Vec<_>>()
        };
        for (identity, resources) in acp_members {
            let mut row = serde_json::json!({
                "id": identity.agent_id, "backend": "acp",
                "hostMcp": resources.host_mcp_status().await,
            });
            if let Some(parent_id) = identity.parent_agent_id {
                row["parentId"] = serde_json::json!(parent_id);
            }
            if let Some(error) = resources.delivery_error() {
                row["deliveryError"] = serde_json::json!(error);
            }
            match resources.session() {
                Ok(session) => match session.snapshot().await {
                    Ok(snapshot) => {
                        row["lifecycle"] = serde_json::json!({"kind": if snapshot.closing {"closing"} else {"open"}});
                        if let Some(run) = snapshot.active_run {
                            row["activeRun"] = serde_json::json!({"instance": run.instance, "sequence": run.sequence});
                        }
                        if let Some(completed) = snapshot.last_completed {
                            let result = match completed.result {
                                Ok(response) => serde_json::json!({"ok": response}),
                                Err(error) => serde_json::json!({"error": error}),
                            };
                            row["lastCompleted"] = serde_json::json!({
                                "run":{"instance":completed.run.instance,"sequence":completed.run.sequence},
                                "completionSequence":completed.completion_sequence,
                                "result":result,"summary":completed.summary,"truncated":completed.truncated,
                            });
                        }
                    }
                    Err(error) => row["snapshotError"] = error.to_string().into(),
                },
                Err(error) => row["snapshotError"] = error.to_string().into(),
            }
            rows.push(row);
        }
        let services = owner.0.state().host.agent_services.clone();
        if let Some(services) = services {
            let loaded = rows
                .iter()
                .filter_map(|row| row["id"].as_str().map(str::to_owned))
                .collect();
            rows.extend(
                services
                    .saved_agents(caller, &loaded)
                    .await
                    .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?,
            );
        }
        Ok(rows)
    }

    async fn interrupt(
        &self,
        context: AgentCallContext,
        target: &str,
    ) -> Result<AgentInterruptResult, ControlError> {
        let caller_id = self.caller(&context)?;
        let caller = caller_id.as_str();
        let target_agent = target.to_owned();
        let target_id = self.target_thread(target)?;
        let target = target_id.as_str();
        let owner = self.owner()?;
        let _caller_operation = owner.agent_operation(caller).await;
        self.validate_instance()?;
        owner
            .ensure_agent_admission_open(target)
            .map_err(ControlError::service)?;
        let acp = {
            let state = owner.0.state();
            state
                .session
                .acp_interrupt_target(control_directory(&state), caller, target)?
                .map(|host| host.host_arc())
        };
        if let Some(acp) = acp {
            let session = acp
                .session()
                .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?;
            let run = session
                .snapshot()
                .await
                .map_err(ControlError::service)?
                .active_run
                .ok_or_else(|| ControlError::StaleExecution(target.into()))?;
            acp.interrupt_run(run)
                .await
                .map_err(ControlError::service)?;
            return Ok(AgentInterruptResult {
                target: target_agent,
                execution_id: format!("{}:{}", run.instance, run.sequence),
                interrupted: true,
            });
        }
        // The parent stops exactly the execution it observed, through the same precise stop the user
        // interfaces use. A superseded identity fails instead of cancelling whatever runs now.
        let (thread, execution_id) = {
            let state = owner.0.state();
            state
                .session
                .native_interrupt_target(control_directory(&state), caller, target)?
        };
        let interrupted = thread
            .interrupt_execution(execution_id.clone())
            .await
            .map_err(ControlError::service)?;
        Ok(AgentInterruptResult {
            target: target_agent,
            execution_id,
            interrupted,
        })
    }

    async fn close(
        &self,
        context: AgentCallContext,
        target: &str,
        options: pl_tool::collaboration::thread::AgentCloseOptions,
    ) -> Result<AgentCloseOutcome, ControlError> {
        let caller_id = self.caller(&context)?;
        let caller = caller_id.as_str();
        let target_id = self.target_thread(target)?;
        let target = target_id.as_str();
        let owner = self.owner()?;
        let root_operation = owner.agent_operation(caller).await;
        self.validate_instance()?;
        let services = owner.0.state().host.agent_services.clone();
        if let Some(services) = services {
            let admission = owner.clone();
            let root = caller.to_owned();
            let caller = caller.to_owned();
            let target_id = target.to_owned();
            let outcome = owner
                .review_dispatcher()
                .run(
                    caller.clone(),
                    format!(
                        "close:{}:{target}:{}",
                        target.len(),
                        any_agent::context::content_hash(
                            &serde_json::to_vec(&options).map_err(ControlError::service)?
                        )
                    ),
                    move || {
                        admission.ensure_agent_admission_open(&root)?;
                        anyhow::ensure!(
                            admission
                                .0
                                .state()
                                .session
                                .members
                                .entries
                                .get(&root)
                                .is_some_and(|entry| entry.identity.parent_agent_id.is_none()),
                            "only a root may close child agents"
                        );
                        Ok(())
                    },
                    Box::pin(async move {
                        services
                            .close_child_tree(owner, caller, target_id, options, root_operation)
                            .await
                    }),
                )
                .await
                .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?;
            return Ok(outcome);
        }
        Err(ControlError::service(super::owner::ServiceError(
            anyhow::anyhow!("final child retirement requires the Studio durable resource owner"),
        )))
    }
}

impl SessionRuntime {
    /// Existing targets survive a Profile or dispatch change and may be cold.
    pub(crate) fn child_tool_targets(&self, root: &str) -> (bool, bool) {
        let (mut any, mut native, services) = {
            let state = self.0.state();
            let mut any = false;
            let mut native = false;
            if let Some(root_agent) = state
                .session
                .members
                .entries
                .get(root)
                .map(|entry| &entry.identity.agent_id)
            {
                for entry in state.session.members.entries.values() {
                    if entry.identity.parent_agent_id.as_ref() == Some(root_agent) {
                        any = true;
                        native |= matches!(entry.runtime, crate::session::AgentRuntime::Native(_));
                    }
                }
            }
            (any, native, state.host.agent_services.clone())
        };
        if let Some(services) = services {
            match services.events.members_for_root(root) {
                Ok(members) => {
                    for member in members
                        .iter()
                        .filter(|member| member.parent_thread_id.as_deref() == Some(root))
                    {
                        any = true;
                        native |= member.is_native();
                    }
                }
                Err(error) => tracing::warn!(%error, root, "read saved collaboration targets"),
            }
        }
        (any, native)
    }

    fn worktree(
        &self,
        caller: &crate::AgentThreadIdentity,
        resources: AgentHostResources,
        profiles: &crate::config::AgentProfilesSnapshot,
        selection: crate::DelegationSettings,
    ) -> Result<StudioAgentHost, ThreadAssemblyError> {
        let mut catalog = profiles
            .catalog
            .executable(selection.mode)
            .map_err(|source| ThreadAssemblyError::Resource {
                operation: "read executable Agent Profile catalog",
                source: Box::new(source),
            })?;
        catalog.profiles.retain(|profile| {
            profile.definition.definition_id != crate::config::ROOT_AGENT_ROUTE_KEY
                && !crate::agent::definition::is_root_definition_id(
                    &profile.definition.definition_id,
                )
                && (!matches!(resources, AgentHostResources::Acp(_))
                    || profile.workspace_mode != crate::AgentWorkspaceMode::Review)
        });
        Ok(StudioAgentHost {
            registry: Arc::downgrade(&self.0),
            identity: caller.clone(),
            resources,
            catalog,
            selection,
        })
    }

    pub(crate) fn acp_agent_host(
        &self,
        caller: &crate::AgentThreadIdentity,
        resources: &Arc<crate::studio::runtime::acp_business::AcpResources>,
        profiles: &crate::config::AgentProfilesSnapshot,
        selection: crate::DelegationSettings,
    ) -> Result<StudioAgentHost, ThreadAssemblyError> {
        self.worktree(
            caller,
            AgentHostResources::Acp(Arc::downgrade(resources)),
            profiles,
            selection,
        )
    }

    pub(crate) fn native_agent_host(
        &self,
        caller: &crate::AgentThreadIdentity,
        resources: &Arc<crate::session::NativeResources>,
        profiles: &crate::config::AgentProfilesSnapshot,
        selection: crate::DelegationSettings,
    ) -> Result<StudioAgentHost, ThreadAssemblyError> {
        self.worktree(
            caller,
            AgentHostResources::Native(Arc::downgrade(resources)),
            profiles,
            selection,
        )
    }

    fn native_thread_identity_and_resources(
        &self,
        id: &str,
        thread: &any_agent::thread::AgentHost,
    ) -> Result<
        (
            crate::AgentThreadIdentity,
            Arc<crate::session::NativeResources>,
        ),
        ThreadAssemblyError,
    > {
        let state = self.0.state();
        let entry = state
            .session
            .members
            .entries
            .get(id)
            .filter(|entry| {
                entry
                    .native()
                    .is_ok_and(|native| native.thread.same_instance(thread))
            })
            .ok_or(ThreadAssemblyError::Closed)?;
        Ok((
            entry.identity.clone(),
            crate::session::native_preparation_scope(&entry.native()?.attachment.resources),
        ))
    }

    pub(crate) fn agent_control_tools_for_thread(
        &self,
        id: &str,
        thread: &any_agent::thread::AgentHost,
        profiles: &crate::config::AgentProfilesSnapshot,
        selection: crate::DelegationSettings,
    ) -> Result<Vec<Registration>, ThreadAssemblyError> {
        let (identity, resources) = self.native_thread_identity_and_resources(id, thread)?;
        self.agent_control_tools(&identity, &resources, profiles, selection)
    }

    /// Creates session query tools for an active Native child thread without requiring root
    /// delegation profiles or selection state.
    pub(crate) fn child_session_tools_for_thread(
        &self,
        id: &str,
        thread: &any_agent::thread::AgentHost,
    ) -> Result<Vec<Registration>, ThreadAssemblyError> {
        let (identity, resources) = self.native_thread_identity_and_resources(id, thread)?;
        self.child_session_tools(&identity, &resources)
    }

    /// Registers `read_agent_session` for a Native child through the unified `host_agent_tools`
    /// catalog so root-only delegation controls remain gated by `parent_agent_id.is_none()`.
    pub(crate) fn child_session_tools(
        &self,
        caller: &crate::AgentThreadIdentity,
        resources: &Arc<crate::session::NativeResources>,
    ) -> Result<Vec<Registration>, ThreadAssemblyError> {
        if caller.parent_agent_id.is_none() {
            return Err(ThreadAssemblyError::Identity(caller.thread_id.to_string()));
        }
        let host = Arc::new(StudioAgentHost {
            registry: Arc::downgrade(&self.0),
            identity: caller.clone(),
            resources: AgentHostResources::Native(Arc::downgrade(resources)),
            catalog: Default::default(),
            selection: Default::default(),
        });
        let mut sink = super::host_agent_tools::NativeAgentTools(Vec::new());
        super::host_agent_tools::register(host, false, false, &mut sink).map_err(|source| {
            ThreadAssemblyError::Resource {
                operation: "prepare child session query tools",
                source: source.into_boxed_dyn_error(),
            }
        })?;
        Ok(sink.0)
    }

    /// Creates control frontends and a query view from one published Profile generation.
    /// Tools hold a weak coordinator reference and cannot keep their registry alive.
    ///
    /// # Errors
    /// Returns catalog, schema construction, model declaration encoding or registration errors.
    pub(crate) fn agent_control_tools(
        &self,
        caller: &crate::AgentThreadIdentity,
        resources: &Arc<crate::session::NativeResources>,
        profiles: &crate::config::AgentProfilesSnapshot,
        selection: crate::DelegationSettings,
    ) -> Result<Vec<Registration>, ThreadAssemblyError> {
        let host = Arc::new(self.native_agent_host(caller, resources, profiles, selection)?);
        let (has_children, has_native_child) = self.child_tool_targets(caller.thread_id.as_str());
        let mut sink = super::host_agent_tools::NativeAgentTools(Vec::new());
        super::host_agent_tools::register(host.clone(), has_children, false, &mut sink).map_err(
            |source| ThreadAssemblyError::Resource {
                operation: "prepare shared Agent tools",
                source: source.into_boxed_dyn_error(),
            },
        )?;
        let mut tools = sink.0;
        tools.extend(self.evaluation_registration(host, has_native_child, false)?);
        Ok(tools)
    }
}

#[cfg(test)]
pub(crate) mod archive_tests;
#[cfg(test)]
mod control_tests;
#[cfg(test)]
mod future_sizes;
