//! Shared task catalog; each consumer supplies its real task owner, never fake Native records.
use super::ThreadAssemblyError;
use any_agent::tool::opaque::{Registration, ToolExposure};
use pl_agent_tool::ToolDefinition;
use pl_tool::{
    binding::{PreparedNativeTool, ToolCallPolicy, prepare_native_tool, prepare_registration},
    task_control::{ListTasksTool, TaskControlKind, TaskStatusView},
};

pub(crate) trait HostTaskSink {
    type Error: From<pl_agent_tool::DefinitionError>;
    fn list(&mut self, prepared: PreparedNativeTool<ListTasksTool>) -> Result<(), Self::Error>;
    fn control(
        &mut self,
        definition: ToolDefinition,
        kind: TaskControlKind,
    ) -> Result<(), Self::Error>;
}

pub(crate) fn list<S: HostTaskSink>(sink: &mut S) -> Result<(), S::Error> {
    sink.list(
        prepare_native_tool::<ListTasksTool>()?
            .with_output_schema(pl_agent_tool::typed::output_schema_for::<Vec<TaskStatusView>>())?,
    )
}

pub(crate) fn controls<S: HostTaskSink>(sink: &mut S) -> Result<(), S::Error> {
    for kind in [
        TaskControlKind::Wait,
        TaskControlKind::Query,
        TaskControlKind::Cancel,
    ] {
        let definition = pl_tool::thread_catalog::ThreadBuiltin::Task(kind).declaration();
        sink.control(definition, kind)?;
    }
    Ok(())
}

pub(crate) struct NativeTaskTools<'a>(pub &'a mut Vec<Registration>);
impl HostTaskSink for NativeTaskTools<'_> {
    type Error = ThreadAssemblyError;
    fn list(&mut self, adapter: PreparedNativeTool<ListTasksTool>) -> Result<(), Self::Error> {
        let prepared = prepare_registration(
            adapter.definition().name(),
            adapter.definition(),
            ToolCallPolicy::DirectOnly,
        )?;
        self.0.push(
            prepared
                .attach(pl_agent_tool::ToolHandle::new(
                    adapter.attach(ListTasksTool),
                ))
                .with_exposure(ToolExposure::NestedOnly { parallel: false })
                .deferred(),
        );
        Ok(())
    }
    fn control(
        &mut self,
        definition: ToolDefinition,
        kind: TaskControlKind,
    ) -> Result<(), Self::Error> {
        let prepared =
            prepare_registration(definition.name(), &definition, ToolCallPolicy::DirectOnly)?;
        let registration = kind.registration(definition, prepared);
        self.0.push(match kind {
            TaskControlKind::Query => {
                registration.with_exposure(ToolExposure::Dual { parallel: false })
            }
            TaskControlKind::Wait | TaskControlKind::Cancel => registration,
        });
        Ok(())
    }
}
