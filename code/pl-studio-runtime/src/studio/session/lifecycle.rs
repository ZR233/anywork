//! Studio resource handoff, preservation and publication around Core transactions.
use super::*;
use pl_studio_protocol::prelude::ReleaseState;
use pl_studio_session::shutdown::{MemberCloseReport, WriteConfirmation};

impl SessionRuntime {
    pub(crate) async fn close_prepared_resources(
        &self,
        id: &str,
        resources: &crate::session::PreparedResources,
        wait: crate::session::AcpCloseWait,
    ) -> Result<(), ThreadAssemblyError> {
        let scope = match resources {
            crate::session::PreparedResources::Native(native) => native.clone(),
            crate::session::PreparedResources::Acp(acp) => {
                use pl_studio_session::members::AcpMemberHost as _;
                let purpose =
                    self.operation_close_purpose(id, crate::session::ClosePurpose::Preserve);
                return acp.clone().close_member(purpose, wait).await;
            }
        };
        scope
            .candidates
            .retry(None)
            .await
            .map_err(|source| ThreadAssemblyError::Resource {
                operation: "close preparation candidates",
                source: source.into_boxed_dyn_error(),
            })?;
        let services = self.0.state().host.agent_services.clone();
        if let Some(services) = services {
            services
                .factory
                // Private preparation cleanup does not qualify for shared
                // process separation, even when deletion owns the preparation.
                .close_scope_tools(id, &scope, ClosePurpose::Preserve)
                .await?;
        }
        if scope.has_obligations() {
            return Err(ThreadAssemblyError::Unpublished(id.into()));
        }
        Ok(())
    }

    pub(crate) fn finish_native_binding_installation(
        &self,
        resources: &Arc<crate::session::NativeResources>,
        thread: &AgentHost,
    ) {
        if resources.binding().is_some() {
            resources
                .tool_binding
                .observe_binding(thread.runtime_binding());
            if let Some(services) = self.0.state().host.agent_services.as_ref() {
                services.factory.notify_lsp_binding_changed();
            }
        }
    }
    pub(crate) async fn close_retired_native_tools(
        &self,
        id: &str,
        resources: &Arc<crate::session::NativeResources>,
        purpose: ClosePurpose,
        report: &mut MemberCloseReport,
    ) -> Result<(), ThreadAssemblyError> {
        let had_lsp = resources
            .binding()
            .is_some_and(|binding| binding.lsp_lease.is_some());
        let (services, purpose) = {
            let state = self.0.state();
            let purpose = if state.session.is_unpublished_child(id) {
                ClosePurpose::Preserve
            } else {
                purpose
            };
            (state.host.agent_services.clone(), purpose)
        };
        let result = if let Some(services) = services {
            services
                .factory
                .close_scope_tools(id, resources, purpose)
                .await
        } else {
            Ok(())
        };
        // is_closed() is a denial of new lease operations, not a release
        // receipt. An unconfirmed close must never publish a false success.
        if !resources.candidates.has_obligations()
            && (!had_lsp
                || resources.binding().is_none()
                || matches!(&result, Err(ThreadAssemblyError::McpRelease { .. })))
        {
            report.consumers.lsp = ReleaseState::Released;
        }
        result
    }

    pub(crate) fn copy_native_write_acknowledgements(
        &self,
        thread: &AgentHost,
        resources: &Arc<crate::session::NativeResources>,
        report: &mut MemberCloseReport,
    ) {
        let observations = resources
            .observations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(original) = observations.iter().find(|worker| worker.observes(thread)) {
            let progress = original.progress();
            report.obligations.include(progress.borrow().obligations);
        }
    }

    pub(crate) async fn finish_native_retirement(
        &self,
        id: &str,
        thread: &AgentHost,
        resources: &Arc<crate::session::NativeResources>,
        incarnation: &Arc<()>,
        purpose: ClosePurpose,
        report: &mut MemberCloseReport,
    ) -> Result<(), ThreadAssemblyError> {
        self.0.finish_execution_statistics(id).await;
        // Keep the original worker long enough to read evidence even if the real
        // close owner removes its registration during drain.
        let observation = resources
            .observations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|worker| worker.observes(thread))
            .cloned();
        let current_writer = if let Some(binding) = self.retained_close_storage_binding(id) {
            binding
                .conversation
                .registered_current_writer_for(thread.runtime_epoch())
                .await
        } else {
            None
        };
        let drain = async {
            let delivery = self.drain_observation_for_purpose(id, purpose).await;
            // This join shares the original Current and History writer ownership
            // with reliable delivery, so it may not take over while delivery is live.
            match delivery {
                Ok(()) => (true, self.join_close_storage_for_purpose(id, purpose).await),
                Err(error) => (false, Err(error)),
            }
        };
        let (delivery_stopped, storage_result, tools_result) = if purpose == ClosePurpose::Preserve
        {
            // Core can no longer use the tool binding. Retain any Core-owned
            // captures for a History retry, but do not pin unrelated LSP/MCP users.
            let ((delivery_stopped, storage), tools) = tokio::join!(
                drain,
                self.close_retired_native_tools(id, resources, purpose, report),
            );
            (delivery_stopped, storage, tools)
        } else {
            // A Delete owner first retires the binding and only then deletes observations.
            self.close_retired_native_tools(id, resources, purpose, report)
                .await?;
            let (delivery_stopped, storage) = drain.await;
            (delivery_stopped, storage, Ok(()))
        };
        report.delivery_stopped = delivery_stopped;
        if let Some(observation) = observation {
            report
                .obligations
                .include(observation.progress().borrow().obligations);
            report.delivery_stopped |= observation.delivery_has_exited().await;
        }
        if report.delivery_stopped {
            report.consumers.calls_database = ReleaseState::Released;
        }
        if let Some(writer) = current_writer
            && let Some(receipt) = writer.closed_receipt(thread.runtime_epoch())
            && report
                .obligations
                .through_effect_seq
                .is_some_and(|through| receipt.snapshot_revision >= through)
        {
            report.obligations.current = WriteConfirmation::Confirmed;
        }
        if storage_result.is_ok() && purpose == ClosePurpose::Preserve {
            thread.release_owned_resources().await;
        }
        match (storage_result, tools_result) {
            (Err(storage), Err(tools)) => {
                report.errors.push(tools);
                return Err(storage);
            }
            (Err(error), _) | (_, Err(error)) => return Err(error),
            (Ok(()), Ok(())) => {}
        }
        self.close_published_resources(id, incarnation).await?;
        let retired = !self.0.state().session.is_unpublished_child(id);
        self.confirm_preparation_close_for_purpose(id, retired, purpose)
            .await?;
        if resources.has_obligations() {
            return Err(ThreadAssemblyError::Unpublished(id.into()));
        }
        Ok(())
    }
}
