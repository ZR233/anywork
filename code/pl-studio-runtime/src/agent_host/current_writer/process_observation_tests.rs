use super::{CurrentSource, CurrentWriter};
use crate::agent_host::current_file::current_file;
use crate::{session::ClosePurpose, test_fixture_binding_host as binding_host};
use any_agent::{
    context::OpaquePayload,
    control::{ProgramTiming, register_run_code},
    model::DynModelSession,
    thread::{AgentHost, ProcessWait, ThreadError},
    tool::{
        ToolOutput,
        opaque::{CallContext, ProcessAdmission, ProcessBootstrap, Registration, ToolError},
    },
};
use anyhow::Result;
use pl_agent_tool::{Tool, ToolDefinition, ToolHandle};
use serde_json::json;

use std::{sync::Arc, time::Duration};
use tokio::sync::Notify;

#[derive(Default)]
struct ObservationGate {
    terminal_ready: Notify,
    consume: Notify,
    consumed: Notify,
    finish: Notify,
}

struct Probe {
    definition: ToolDefinition,
    program: Option<Arc<ObservationGate>>,
}

impl Tool for Probe {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        _input: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        let Some(gate) = &self.program else {
            return Ok(ToolOutput::text("physical result".into()));
        };
        let tasks = context.tasks.expect("Program authority");
        let receipt = tasks
            .spawn_nested("observe_probe".into(), OpaquePayload::text("{}"))
            .await
            .map_err(ToolError::new)?;
        let ProcessWait::Terminal(result) = tasks
            .wait_terminal(&receipt.id, None, None)
            .await
            .map_err(ToolError::new)?
        else {
            unreachable!("wait has no deadline");
        };
        gate.terminal_ready.notify_one();
        gate.consume.notified().await;
        result.observed().await.map_err(ToolError::new)?;
        gate.consumed.notify_one();
        tokio::select! {
            () = context.cancellation.cancelled() => Err(ToolError::new(ThreadError::Cancelled)),
            () = gate.finish.notified() => Ok(ToolOutput::text("observed".into())),
        }
    }
}

fn registration(name: &str, gate: Option<Arc<ObservationGate>>) -> Result<Registration> {
    let definition = ToolDefinition::json(
        name,
        "Observe a committed process result",
        json!({"type":"object"}),
    )?;
    let prepared = Registration::prepare(name.into(), definition.clone(), false)?;
    Ok(prepared.attach(ToolHandle::new(Probe {
        definition,
        program: gate,
    })))
}

#[tokio::test]
async fn failed_current_does_not_block_dispatch_observation_or_deletion() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(12), async {
        let thread_id = "current-process-observation";
        let directory = tempfile::tempdir()?;
        let file = current_file(directory.path().to_path_buf(), thread_id.into())
            .with_commit_hook_for_test(Arc::new(|committed, _| {
                if committed { return Err(std::io::Error::other("lost commit acknowledgement")); }
                Ok(())
            }));
        let writer = CurrentWriter::with_saved_hook(file.clone(), || {}, |_| {});
        let thread = AgentHost::start_current(
            thread_id.into(),
            Some(DynModelSession::new(binding_host::Calls {
                calls: [("run_code".into(), "{}".into())].into(),
                requests: Default::default(),
            })),
        )?;
        let epoch = thread.runtime_epoch();
        writer
            .activate(None, epoch, CurrentSource::from_thread(thread.clone()))
            .await?;
        let gate = Arc::new(ObservationGate::default());
        let program = register_run_code(registration("run_code", Some(gate.clone()))?, |_| {
            Ok(ProgramTiming {
                wake: Default::default(),
                timeout: None,
            })
        })?;
        let process =
            registration("observe_probe", None)?.with_process_spawn(ProcessAdmission::new(
                |_| Ok("workspace".into()),
                |_, domain| Ok(ProcessBootstrap::new(domain.into(), ())),
            ));
        thread
            .register_tools(vec![
                program,
                process,
                any_agent::control::api::register()?,
                any_agent::control::task_control::register()?,
                any_agent::control::return_control_now::register()?,
                any_agent::control::wait::register()?,
            ])
            .await?;
        let runner = thread.clone();
        let mut run =
            tokio::spawn(async move { runner.run_turn(binding_host::turn("observation")).await });

        assert!(writer.flush(epoch).await.is_err());
        tokio::select! {
            () = gate.terminal_ready.notified() => {}
            result = &mut run => anyhow::bail!("Program ended before the Process terminal: {result:?}"),
        }
        gate.consume.notify_one();
        gate.consumed.notified().await;
        assert!(writer.snapshot().receipt.is_none());
        thread.close_for_deletion().await?;
        writer.close(epoch, ClosePurpose::Delete).await?;
        let _ = run.await?;
        assert!(writer.is_joined());
        assert!(!writer.snapshot().observer_registered);
        Ok(())
    }).await?
}
