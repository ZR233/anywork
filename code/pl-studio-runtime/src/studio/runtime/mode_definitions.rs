//! Runtime facade for file-backed Thread Mode authoring.

use crate::CommandEffectPoint;
use crate::mode::{
    ThreadModeDefinitionCommandReply, ThreadModeDefinitionSnapshot, ThreadModeDocument,
    ThreadModeId, ThreadModeValidationResult, WorkflowPreviewRequest, WorkflowPreviewSnapshot,
};
use anyhow::Result;

use super::StudioRuntime;

#[derive(Clone, Copy)]
pub struct StudioModesHandle<'a> {
    runtime: &'a StudioRuntime,
}

impl StudioRuntime {
    pub fn modes(&self) -> StudioModesHandle<'_> {
        StudioModesHandle { runtime: self }
    }
}

impl StudioModesHandle<'_> {
    pub fn observe_catalog(
        self,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> super::LatestObservation<crate::mode::ThreadModeCatalogSnapshot> {
        crate::config::observation::observe_thread_mode_catalog(
            &self.runtime.config_runtime,
            self.runtime.owner_epoch(),
            cancellation,
            self.runtime.lifecycle.observations.readers_cancellation(),
        )
    }

    pub fn read_definition(self, mode_id: &ThreadModeId) -> Result<ThreadModeDefinitionSnapshot> {
        self.runtime
            .config_runtime
            .read_thread_mode_definition(mode_id)
    }

    pub fn save_definition(
        self,
        operation_id: &str,
        expected_revision: u64,
        document: ThreadModeDocument,
    ) -> Result<ThreadModeDefinitionCommandReply> {
        StudioRuntime::validate_operation_id(operation_id)?;
        let outcome = self
            .runtime
            .config_runtime
            .save_thread_mode_definition(expected_revision, document)?;
        self.finish_command(operation_id, outcome)
    }

    pub fn delete_definition(
        self,
        operation_id: &str,
        expected_revision: u64,
        mode_id: &ThreadModeId,
    ) -> Result<ThreadModeDefinitionCommandReply> {
        StudioRuntime::validate_operation_id(operation_id)?;
        let outcome = self
            .runtime
            .config_runtime
            .delete_thread_mode_definition(expected_revision, mode_id)?;
        self.finish_command(operation_id, outcome)
    }

    pub fn reload_definitions(
        self,
        operation_id: &str,
        expected_revision: u64,
    ) -> Result<ThreadModeDefinitionCommandReply> {
        StudioRuntime::validate_operation_id(operation_id)?;
        let outcome = self
            .runtime
            .config_runtime
            .reload_thread_mode_definitions(expected_revision)?;
        self.finish_command(operation_id, outcome)
    }

    pub fn validate_definition(self, json: &str) -> ThreadModeValidationResult {
        crate::mode::validate_mode_json(json)
    }

    pub fn definition_schema(self) -> String {
        crate::mode::mode_document_schema()
    }

    pub fn preview_workflow(
        self,
        request: WorkflowPreviewRequest,
    ) -> Result<WorkflowPreviewSnapshot> {
        Ok(crate::mode::preview_workflow(request)?)
    }

    fn finish_command(
        self,
        operation_id: &str,
        outcome: crate::config::ModeDefinitionCommandOutcome,
    ) -> Result<ThreadModeDefinitionCommandReply> {
        Ok(ThreadModeDefinitionCommandReply {
            receipt: self.runtime.command_receipt(
                operation_id.to_string(),
                outcome.changed,
                vec![
                    self.runtime
                        .resource_stamp("thread-mode-catalog", outcome.catalog.revision),
                ],
                CommandEffectPoint::NextTurn,
                true,
            ),
            definition: outcome.definition,
            catalog: outcome.catalog,
        })
    }
}
