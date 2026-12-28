//! Shared Native workspace, tool-binding and spec-composition steps.
//!
//! Root activation, new-child preparation and restored-child activation call these helpers
//! directly. Each entry keeps its own admission, route, registration and confirmation order
//! so failures retain the same workspace use, preparation guard and cleanup owner.

use super::{
    StudioThreadFactory,
    errors::{resource_error, workspace_error},
    thread_tools::{PreparedThreadTools, ThreadToolAssembly},
};
use crate::session::{StudioThreadSpec, ThreadAssemblyError};
use any_agent::{
    context::{OpaquePayload, ResourceAccess},
    tool::opaque::Registration,
};
use pl_model::config::ResolvedModelRoute;
use pl_studio_storage::resource_store::FileResourceStore;
use pl_tool::workspace::ToolWorkspace;
use std::collections::BTreeMap;

/// Tool-binding inputs shared by the three native roles.
pub(super) struct NativeToolBinding<'a> {
    pub workspace_usage: crate::studio::WorkspaceUsageLease,
    pub thread_id: &'a str,
    pub cancellation: &'a tokio_util::sync::CancellationToken,
    pub config: &'a crate::config::StudioConfig,
    pub route: &'a ResolvedModelRoute,
    pub project: &'a crate::studio::WorkspaceRecord,
    pub root_thread_id: &'a str,
    pub workspace: ToolWorkspace,
    pub store: FileResourceStore,
    pub assignment: Option<&'a crate::AgentWorkspaceAssignmentSnapshot>,
}

/// Spec fields that remain role-owned after the shared finish has bound the model.
pub(super) struct NativeSpecParts {
    pub preparation_guard: Option<crate::session::ThreadPreparationGuard>,
    pub agent_controls: Vec<Registration>,
    pub max_model_steps: any_agent::thread::ModelStepLimit,
    pub id: String,
    pub parent_id: Option<String>,
    pub route: ResolvedModelRoute,
    pub model: Option<any_agent::thread::RuntimeModel>,
    pub current: Option<any_agent::thread::current::ThreadCurrent>,
    pub initial_context: Vec<any_agent::context::ContextRecord>,
    pub initial_extensions: BTreeMap<String, OpaquePayload>,
    pub store: FileResourceStore,
    pub workspace_usage: Option<crate::studio::WorkspaceUsageLease>,
    pub persistence: crate::studio::storage::thread_writer::ThreadStorageSink,
}

/// Whether the role's already-selected route should open a Native model binding.
pub(super) enum NativeModelAvailability {
    Bind,
    LeaveUnbound,
}

impl StudioThreadFactory {
    pub(super) async fn reserve_native_workspace(
        &self,
        thread_id: &str,
        project: &crate::studio::WorkspaceRecord,
        owner: &crate::session::WorkspacePreparationOwner,
    ) -> Result<crate::studio::WorkspaceUsageLease, ThreadAssemblyError> {
        let usage = self
            .reserve_workspace_use(thread_id, project)
            .await
            .map_err(Self::workspace_usage_error)?;
        owner.retain(&usage);
        Ok(usage)
    }

    /// Blocking project-root resolution used by root activation and cold child restore.
    ///
    pub(super) async fn resolve_canonical_project_root(
        project: crate::studio::WorkspaceRecord,
        context: &'static str,
    ) -> Result<std::path::PathBuf, ThreadAssemblyError> {
        tokio::task::spawn_blocking(move || {
            crate::studio::worktree::workspace_preparation::resolved_project_root(&project)
        })
        .await?
        .map_err(|error| workspace_error(context, error))
    }

    pub(super) async fn assign_native_workspace(
        &self,
        usage: &crate::studio::WorkspaceUsageLease,
        project: &crate::studio::WorkspaceRecord,
        root: &std::path::Path,
    ) -> Result<(), ThreadAssemblyError> {
        self.assign_workspace_use(usage, project, root)
            .await
            .map_err(|error| workspace_error("assign Native execution workspace", error))?;
        Ok(())
    }

    pub(super) fn open_session_resources(
        &self,
        workspace_id: &str,
        thread_id: &str,
        context: &'static str,
    ) -> Result<FileResourceStore, ThreadAssemblyError> {
        Ok(self.services.store.product().resources_at(
            self.services
                .store
                .product()
                .session_resources_dir_for(workspace_id, thread_id)
                .map_err(|error| resource_error(context, error))?,
        ))
    }

    pub(super) async fn bind_native_tools(
        &self,
        binding: NativeToolBinding<'_>,
    ) -> Result<PreparedThreadTools, ThreadAssemblyError> {
        let NativeToolBinding {
            workspace_usage,
            thread_id,
            cancellation,
            config,
            route,
            project,
            root_thread_id,
            workspace,
            store,
            assignment,
        } = binding;
        self.prepare_thread_tools(
            ThreadToolAssembly {
                workspace_usage,
                thread_id,
                cancellation,
                config,
                route,
                project,
                root_thread_id,
                workspace,
                store,
            },
            assignment,
        )
        .await
    }

    pub(super) fn encode_frozen_project(
        project: &crate::studio::WorkspaceRecord,
        encode_context: &'static str,
        freeze_context: &'static str,
    ) -> Result<OpaquePayload, ThreadAssemblyError> {
        OpaquePayload::new(
            "pl.studio.project",
            1,
            serde_json::to_string(project)
                .map_err(|error| resource_error(encode_context, error))?,
        )
        .map_err(|error| resource_error(freeze_context, error))
    }

    pub(super) async fn open_native_persistence(
        &self,
        thread: crate::Thread,
        context: &'static str,
    ) -> Result<crate::studio::storage::thread_writer::ThreadStorageSink, ThreadAssemblyError> {
        let thread_id = thread.id.clone();
        let exporter = self.enrolled_exporter(&thread.root_thread_id);
        let sink = crate::studio::storage::thread_writer::ThreadStorageSink::new(
            self.services.store.clone(),
            thread,
        )
        .await
        .map_err(|error| resource_error(context, error))?;
        if let Some(binding) = self.binding_snapshot(&thread_id)
            && let Some(ssh_alias) = binding.project.ssh_alias
            && let Ok(history) = self.services.store.history(&thread_id).await
        {
            super::ssh_connection_events::spawn_ssh_connection_watcher(
                self.services.ssh_manager.clone(),
                ssh_alias,
                history,
                self.services
                    .store
                    .product()
                    .session_resources(&thread_id)
                    .map_err(|error| resource_error(context, error))?,
                binding.lifetime.cancellation.clone(),
            )
            .await;
        }
        Ok(match exporter {
            Some(exporter) => sink.with_export_run(exporter.run_id()),
            None => sink,
        })
    }

    pub(super) async fn open_native_export_history(
        &self,
        thread_id: &str,
    ) -> Result<crate::history::RunHistoryLease, ThreadAssemblyError> {
        let store = &self.services.store;
        let history = store
            .history(thread_id)
            .await
            .map_err(|error| resource_error("open export history", error))?;
        let resources = store
            .product()
            .session_resources(thread_id)
            .map_err(|error| resource_error("open export resources", error))?;
        Ok(crate::history::RunHistoryLease::new(&history, resources))
    }

    /// Binds an account route the role has already accepted.
    ///
    /// `LeaveUnbound` preserves the placeholder already chosen for an unavailable saved route.
    pub(super) fn bind_native_model(
        &self,
        thread_id: &str,
        route: &ResolvedModelRoute,
        usage_query_revision: Option<u64>,
        availability: NativeModelAvailability,
    ) -> Result<Option<any_agent::thread::RuntimeModel>, ThreadAssemblyError> {
        match availability {
            NativeModelAvailability::LeaveUnbound => Ok(None),
            NativeModelAvailability::Bind => crate::agent_host::configured_model(
                route,
                Some(self.services.thread_modes.clone()),
                Some(self.services.store.location_resolver(thread_id)),
                self.services.instructions.clone(),
                Some(&self.services.config_runtime),
                self.checkpoint_history(thread_id),
                usage_query_revision.map(|query_revision| {
                    crate::agent_host::quota::NativeQuotaObservation {
                        account_usage: self.services.account_usage.clone(),
                        query_revision,
                    }
                }),
            )
            .map(Some)
            .map_err(|error| resource_error("prepare Native model binding", error)),
        }
    }

    pub(super) fn compose_native_spec(parts: NativeSpecParts) -> StudioThreadSpec {
        StudioThreadSpec {
            workspace_usage: parts.workspace_usage,
            preparation_guard: parts.preparation_guard,
            agent_controls: parts.agent_controls,
            execution: any_agent::thread::input::InputDriverOptions {
                max_model_steps: parts.max_model_steps,
            },
            id: parts.id,
            parent_id: parts.parent_id,
            route: parts.route,
            model: parts.model,
            current: parts.current,
            initial_context: parts.initial_context,
            initial_runtime_facts: Vec::new(),
            initial_extensions: parts.initial_extensions,
            tools: Vec::new(),
            resources: ResourceAccess::new(parts.store),
            capacity: Default::default(),
            history_sink: Some(parts.persistence.binding()),
        }
    }

    pub(super) async fn confirm_native_worktree(
        &self,
        lease: &crate::studio::worktree::worktree_lease::WorktreeLease,
        usage: &crate::studio::WorkspaceUsageLease,
        owner: &impl crate::session::WorkspaceBindingAdmission,
        context: &'static str,
    ) -> Result<(), ThreadAssemblyError> {
        self.confirm_worktree_binding(lease, usage, owner)
            .await
            .map_err(|error| resource_error(context, error))
    }

    /// Returns the export coordinator only when this root is already enrolled.
    ///
    /// Callers construct `NewMemberRegistration` after this check so an unenrolled run
    /// does not clone member identity or take the history reader.
    pub(super) fn enrolled_exporter(
        &self,
        root_thread_id: &str,
    ) -> Option<&dyn pl_studio_protocol::run_capture::RunCapture> {
        self.services
            .run_export
            .as_deref()
            .filter(|exporter| exporter.is_enrolled_root(root_thread_id))
    }

    pub(super) async fn publish_enrolled_member(
        exporter: &dyn pl_studio_protocol::run_capture::RunCapture,
        root_thread_id: &str,
        thread_id: &str,
        registration: pl_studio_protocol::run_capture::NewMemberRegistration,
        catalog: Option<&pl_tool::skill::FrozenSkillCatalog>,
    ) {
        exporter.register_member(registration).await;
        if let Some(catalog) = catalog {
            exporter
                .record_skills_discovered(root_thread_id, thread_id, catalog)
                .await;
        }
    }
}
