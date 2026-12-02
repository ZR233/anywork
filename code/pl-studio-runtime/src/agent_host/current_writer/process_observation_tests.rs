use super::{CurrentFile, CurrentSource, CurrentWriter, RETRY_DELAY};
use crate::{test_fixture_binding_host as binding_host, thread_assembler::ClosePurpose};
use any_agent::{
    context::OpaquePayload,
    control::{ProgramTiming, register_run_code},
    model::DynModelSession,
    thread::{AgentHost, ProcessWait, ThreadError, ThreadLifecycle},
    tool::{
        ToolOutput,
        opaque::{CallContext, ProcessAdmission, ProcessBootstrap, Registration, ToolError},
    },
};
use anyhow::{Context, Result};
use pl_agent_tool::{Tool, ToolDefinition, ToolHandle};
use serde_json::json;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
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
async fn process_observation_is_saved_before_returning_to_the_live_program() -> Result<()> {
    observe_process(ReplacementFault::None).await
}

#[tokio::test]
async fn process_observation_confirms_the_exact_file_after_a_replacement_error() -> Result<()> {
    observe_process(ReplacementFault::Write).await
}

#[tokio::test]
async fn process_observation_retains_unconfirmed_replacement_across_close_retry() -> Result<()> {
    observe_process(ReplacementFault::WriteAndConfirm).await
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReplacementFault {
    None,
    Write,
    WriteAndConfirm,
}

async fn observe_process(fault_mode: ReplacementFault) -> Result<()> {
    let mut stage = "set up the Core and Current writer";
    tokio::time::timeout(Duration::from_secs(12), async {
        let thread_id = "current-process-observation";
        let directory = tempfile::tempdir()?;
        let file = CurrentFile::new(directory.path().to_path_buf(), thread_id.into());
        let write_fault = Arc::new(AtomicBool::new(false));
        let confirmation_fault = Arc::new(AtomicBool::new(false));
        let file = if fault_mode != ReplacementFault::None {
            let fault = write_fault.clone();
            file.with_write(Arc::new(move |path, bytes| {
                pl_tool::workspace::write_file_atomically(path, bytes)?;
                let current: serde_json::Value = serde_json::from_slice(bytes)?;
                if current["state"]["pendingProcessNotices"].is_null()
                    && fault.swap(false, Ordering::SeqCst)
                {
                    return Err(std::io::Error::other("post-replacement sync failure"));
                }
                Ok(())
            }))
        } else {
            file
        };
        let file = if fault_mode == ReplacementFault::WriteAndConfirm {
            let fault = confirmation_fault.clone();
            file.with_confirmation_sync_fault(move || {
                if fault.load(Ordering::SeqCst) {
                    return Err(std::io::Error::other("confirmation sync failure"));
                }
                Ok(())
            })
        } else {
            file
        };
        let writer = CurrentWriter::new(file.clone(), || {});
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
                wake_interval: None,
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
                any_agent::control::discover_tools::register()?,
                any_agent::control::task_control::register()?,
            ])
            .await?;
        let runner = thread.clone();
        let mut run =
            tokio::spawn(async move { runner.run_turn(binding_host::turn("observation")).await });

        stage = "wait for the Process terminal";
        tokio::select! {
            () = gate.terminal_ready.notified() => {}
            result = &mut run => anyhow::bail!("Program ended before the Process terminal: {result:?}"),
        }
        stage = "save the pre-observation Current";
        let before_receipt = writer.flush(epoch).await?;
        let before = file.load().await?.context("pre-observation Current")?;
        let before_json = serde_json::to_value(&before)?;
        assert_eq!(
            before_json["state"]["pendingProcessNotices"]
                .as_array()
                .map(Vec::len),
            Some(1)
        );

        write_fault.store(fault_mode != ReplacementFault::None, Ordering::SeqCst);
        confirmation_fault.store(
            fault_mode == ReplacementFault::WriteAndConfirm,
            Ordering::SeqCst,
        );
        gate.consume.notify_one();
        stage = "observe the Current replacement result";
        if fault_mode == ReplacementFault::WriteAndConfirm {
            let error = writer
                .wait_with_confirmed_current(epoch, std::future::pending::<()>())
                .await
                .unwrap_err();
            assert!(error.to_string().contains("confirmation sync failure"));
            assert_eq!(writer.snapshot().receipt, Some(before_receipt));
            assert!(writer.snapshot().in_flight);
            assert!(
                !run.is_finished(),
                "the live Program is still awaiting the verdict"
            );
            let live = thread
                .capture_current(tokio_util::sync::CancellationToken::new())
                .await?;
            assert_eq!(
                serde_json::to_value(live)?["state"]["pendingProcessNotices"]
                    .as_array()
                    .map(Vec::len),
                Some(1),
                "the Core keeps the original notice pending until the writer confirms"
            );
        } else {
            gate.consumed.notified().await;
        }
        let after = file.load().await?.context("post-observation Current")?;
        assert!(after.snapshot_revision > before.snapshot_revision);
        let after_json = serde_json::to_value(&after)?;
        assert!(
            after_json["state"]["pendingProcessNotices"]
                .as_array()
                .is_none_or(Vec::is_empty)
        );
        assert!(!write_fault.load(Ordering::SeqCst));
        assert!(!run.is_finished(), "the creator must still be running");

        if fault_mode == ReplacementFault::WriteAndConfirm {
            stage = "return the confirmation error to the flush and close waiters";
            let flush_error = writer.flush(epoch).await.unwrap_err();
            assert!(
                flush_error
                    .to_string()
                    .contains("confirmation sync failure")
            );
            let core_flush_error = writer
                .wait_with_confirmed_current(epoch, thread.flush())
                .await
                .unwrap_err();
            assert!(
                core_flush_error
                    .to_string()
                    .contains("confirmation sync failure")
            );
            let core_error = writer
                .wait_with_confirmed_current(epoch, thread.close())
                .await
                .unwrap_err();
            assert!(core_error.to_string().contains("confirmation sync failure"));
            let close_error = writer
                .close(epoch, ClosePurpose::Preserve)
                .await
                .unwrap_err();
            assert!(
                close_error
                    .to_string()
                    .contains("confirmation sync failure")
            );
            assert!(!writer.is_joined());
            assert!(writer.snapshot().observer_registered);
            let installed = file.load().await?.context("unconfirmed Current")?;
            assert_eq!(installed.snapshot_revision, after.snapshot_revision);
            assert_eq!(installed.saved_at, after.saved_at);

            confirmation_fault.store(false, Ordering::SeqCst);
            stage = "retry confirmation of the installed Current";
            tokio::time::timeout(RETRY_DELAY + Duration::from_secs(2), async {
                // An immediate retry may still see the last failed confirmation until the writer
                // completes its scheduled retry. The Core transaction remains writer-owned.
                writer
                    .shared
                    .changed
                    .subscribe()
                    .wait_for(|state| !state.replacement_unconfirmed)
                    .await?;
                Ok::<_, anyhow::Error>(())
            })
            .await??;
        } else {
            gate.finish.notify_one();
            stage = "finish the Program";
            (&mut run).await??;
        }
        stage = "join the original Current writer after the Core handoff";
        writer.close(epoch, ClosePurpose::Preserve).await?;
        if fault_mode == ReplacementFault::WriteAndConfirm {
            stage = "join the Program and verify the final Current";
            let _ = run.await?;
            assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closed);
            assert!(writer.is_joined());
            assert!(!writer.snapshot().observer_registered);
            let final_current = file.load().await?.context("final Current")?;
            assert!(
                serde_json::to_value(final_current)?["state"]["pendingProcessNotices"]
                    .as_array()
                    .is_none_or(Vec::is_empty)
            );
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .with_context(|| format!("process observation Current test timed out while trying to {stage}"))?
}
