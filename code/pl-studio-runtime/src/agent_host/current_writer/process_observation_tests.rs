use super::{CurrentSource, CurrentWriter};
use crate::agent_host::current_file::{CurrentRead, current_file};
use crate::{session::ClosePurpose, test_fixture_binding_host as binding_host};
use any_agent::{
    context::OpaquePayload,
    control::{ProgramTiming, register_run_code},
    model::DynModelSession,
    thread::{AgentHost, ProcessWait, ThreadError, ThreadLifecycle, current::ThreadCurrent},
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

#[cfg(target_os = "linux")]
#[tokio::test]
async fn lua_wait_cancellation_at_current_replacement_preserves_the_original_streams() -> Result<()>
{
    for nested in [false, true] {
        for installed in [false, true] {
            tokio::time::timeout(
                Duration::from_secs(20),
                exercise_lua_wait(nested, installed, true),
            )
            .await
            .with_context(|| format!("nested={nested} installed={installed}"))??;
        }
    }
    tokio::time::timeout(
        Duration::from_secs(20),
        exercise_lua_wait(false, true, false),
    )
    .await
    .context("successful live Lua return")?
}

#[cfg(target_os = "linux")]
async fn exercise_lua_wait(nested: bool, installed: bool, cancel: bool) -> Result<()> {
    use any_agent::context::{ResourceAccess, ResourceReader};
    use pl_tool::{
        binding::{ToolCallPolicy, prepare_registration},
        command::{CommandProcessManager, ExecutorCommandBackend},
        exec::{ThreadExecTool, saved_command_resources},
        execution_domain::{ExecutionDomainLease, ThreadExecutionDomains},
        lua::LuaTool,
        workspace::{AgentWorkspace, ToolWorkspace},
    };
    use tokio_util::sync::CancellationToken;

    let id = "cancel-lua-wait";
    let directory = tempfile::tempdir()?;
    let backend = ExecutorCommandBackend::local(directory.path())?;
    let workspace = ToolWorkspace::new(AgentWorkspace::local(backend.binding().root()));
    let lease = ExecutionDomainLease::new(backend.binding(), "local", None);
    let store = pl_studio_storage::resource_store::FileResourceStore::new(
        directory.path().join("resources"),
    );
    let archive = store.command_archive(Arc::new(lease.files()), directory.path().join("transfer"));
    let shell = backend.environment().shell;
    let domains = Arc::new(ThreadExecutionDomains::single(
        workspace,
        lease.with_commands(Arc::new(backend), shell, Arc::new(archive)),
        "Workspace",
        None,
    ));
    let manager = Arc::new(CommandProcessManager::unbound());
    let resources = ResourceAccess::new(store.clone());
    let lua = LuaTool::new().with_processes(manager.clone(), domains.clone(), resources.clone());
    let definition = domains.exec_definition();
    let prepared = prepare_registration("exec", &definition, ToolCallPolicy::DirectOnly)?;
    let exec = ThreadExecTool::from_process_manager(manager.clone(), domains, definition)
        .registration(prepared);
    let wait = if nested {
        "parallel({function() return parallel({function() return proc.wait(pid) end}) end})[1][1]"
    } else {
        "proc.wait(pid)"
    };
    let code = format!(
        "local pid=tools.exec({{command='printf original-stdout; printf original-stderr >&2', maxOutputBytes=6}}); print('entered wait'); local result={wait}; print('continued'); return result"
    );
    let thread = AgentHost::start_current(
        id.into(),
        Some(DynModelSession::new(binding_host::Calls {
            calls: [("run_code".into(), format!("--! wake_ms=-1\n{code}"))].into(),
            requests: Default::default(),
        })),
    )?;
    thread.set_resources(resources).await?;
    thread
        .register_tools(binding_host::native_tools(lua, [exec]))
        .await?;
    let (at_write, mut arrived) = tokio::sync::mpsc::unbounded_channel();
    let (resume, wait) = std::sync::mpsc::channel();
    let gate = std::sync::Mutex::new(Some(wait));
    let file = current_file(directory.path().into(), id.into()).with_write_for_test(Arc::new(
        move |path, bytes| {
            let candidate: serde_json::Value = serde_json::from_slice(bytes)?;
            let notice = &candidate["checkpoint"]["state"]["pendingProcessNotices"][0];
            let wait = if notice.is_object() && notice["receivedBy"].is_object() == installed {
                gate.lock().unwrap().take()
            } else {
                None
            };
            if let Some(wait) = &wait {
                at_write.send(notice.clone()).unwrap();
                wait.recv_timeout(Duration::from_secs(12))
                    .map_err(std::io::Error::other)?;
            }
            pl_tool::workspace::write_file_atomically(path, bytes)?;
            if let Some(wait) = wait {
                at_write.send(notice.clone()).unwrap();
                wait.recv_timeout(Duration::from_secs(12))
                    .map_err(std::io::Error::other)?;
            }
            Ok(())
        },
    ));
    let writer = CurrentWriter::with_saved_hook(file.clone(), || {}, |_| {});
    let epoch = thread.runtime_epoch();
    writer
        .activate(None, epoch, CurrentSource::from_thread(thread.clone()))
        .await?;
    let history = crate::history::HistoryStore::open(
        directory.path().join("history.sqlite"),
        id,
        crate::history::HistoryLimits::default(),
    )
    .await?;
    let (files, _file_changes) = tokio::sync::mpsc::unbounded_channel();
    let resources = pl_studio_storage::resource_store::FileResourceStore::new(
        directory.path().join("resources"),
    );
    let history_writer = crate::studio::storage::thread_writer::ThreadStorageSink::attach_isolated(
        history.clone(),
        resources.clone(),
        &thread,
        Arc::default(),
        files,
        Arc::default(),
    )
    .await?;
    let reader = history.reader();
    let runner = thread.clone();
    let run = tokio::spawn(async move { runner.run_turn(binding_host::turn(id)).await });
    let original = arrived.recv().await.context("writer reached wait")?;
    let program = original["task"]["originProgramId"]
        .as_str()
        .context("creator")?;
    let pid = original["task"]["id"].as_str().context("pid")?;
    if installed {
        assert_eq!(original["receivedBy"]["program"], program);
        assert!(original["receivedBy"]["wait"].as_u64().unwrap() > 0);
        let saved = pl_studio_storage::thread_writer::tool_task::read(&reader, &resources, pid)
            .await?
            .context("original already on disk at consumption")?;
        assert_eq!(
            saved.delivery.unwrap().call_id,
            original["task"]["callId"].as_str().unwrap()
        );
        assert_recovered_notice(
            file.read(CurrentRead::Strict)
                .await?
                .context("prepared file")?,
            &original,
            true,
        )?;
    }
    if cancel {
        thread.cancel_task(program.into()).await?;
    }
    resume.send(())?;
    assert_eq!(arrived.recv().await.as_ref(), Some(&original));
    assert_recovered_notice(
        file.read(CurrentRead::Strict)
            .await?
            .context("installed file")?,
        &original,
        !installed,
    )?;
    resume.send(())?;
    run.await??;
    writer.close(epoch, ClosePurpose::Preserve).await?;
    history_writer.drain_isolated_for_close(id).await?;
    let program = pl_studio_storage::thread_writer::tool_task::read(&reader, &resources, program)
        .await?
        .context("original Program")?;
    let delivery = program.delivery.context("cancelled Lua delivery")?;
    let data = delivery.output.data().context("cancelled Lua output")?;
    let process = pl_studio_storage::thread_writer::tool_task::read(&reader, &resources, pid)
        .await?
        .context("original Process")?;
    let delivery = process.delivery.context("original Process delivery")?;
    assert_eq!(delivery.output.data().unwrap()["pid"], pid);
    if cancel {
        assert_eq!(data["output"], "entered wait\n", "{data}");
    } else {
        let returned: serde_json::Value = serde_json::from_str(
            data["output"]
                .as_str()
                .and_then(|text| text.strip_prefix("entered wait\ncontinued\n"))
                .context("Lua resumed with the installed return")?,
        )?;
        let mut expected = delivery.output.data().unwrap().clone();
        assert!(expected["signal"].is_null());
        expected.as_object_mut().unwrap().remove("signal");
        assert_eq!(returned, expected);
    }
    let refs = saved_command_resources(delivery.output.details())?;
    assert_eq!(refs.len(), 2);
    for (reference, expected) in refs
        .into_iter()
        .zip([b"original-stdout", b"original-stderr"])
    {
        assert_eq!(
            &*store.read(reference, CancellationToken::new()).await?,
            expected
        );
    }
    reader.close().await;
    history_writer.stop_and_join().await?;
    history.close().await?;
    manager.close().await;
    Ok(())
}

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
async fn process_observation_recovers_the_original_notice_until_preparation_is_confirmed()
-> Result<()> {
    observe_process(ReplacementFault::PrepareConfirmation).await
}

#[tokio::test]
async fn cancelled_waiter_retains_its_process_after_confirmation_retry_and_final_handoff()
-> Result<()> {
    observe_process(ReplacementFault::PrepareConfirmationWithClose).await
}

#[tokio::test]
async fn received_result_stays_consumed_across_replacement_confirmation_retry() -> Result<()> {
    observe_process(ReplacementFault::ConsumptionConfirmation).await
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReplacementFault {
    None,
    Write,
    PrepareConfirmation,
    PrepareConfirmationWithClose,
    ConsumptionConfirmation,
}

fn assert_recovered_notice(
    current: ThreadCurrent,
    original: &serde_json::Value,
    expected: bool,
) -> Result<()> {
    let pid = original["task"]["id"].as_str().context("Process id")?;
    let thread_id = current.thread_id.clone();
    let restored = current.activate_paused(&thread_id)?;
    let reports: Vec<_> = restored
        .state
        .inbox
        .iter()
        .filter(|r| r.message.source_id == pid)
        .collect();
    assert_eq!(reports.len(), usize::from(expected));
    if expected {
        assert_eq!(
            serde_json::to_value(&restored.state.tasks[pid])?,
            original["task"]
        );
        assert_eq!(
            serde_json::to_value(&reports[0].message.context)?,
            original["context"]
        );
    }
    Ok(())
}

async fn observe_process(fault_mode: ReplacementFault) -> Result<()> {
    let cancel_before_confirmation = fault_mode == ReplacementFault::PrepareConfirmationWithClose;
    let prepare_unconfirmed =
        cancel_before_confirmation || fault_mode == ReplacementFault::PrepareConfirmation;
    let consume_unconfirmed = fault_mode == ReplacementFault::ConsumptionConfirmation;
    let mut stage = "set up the Core and Current writer";
    tokio::time::timeout(Duration::from_secs(12), async {
        let thread_id = "current-process-observation";
        let directory = tempfile::tempdir()?;
        let file = current_file(directory.path().to_path_buf(), thread_id.into());
        let write_fault = Arc::new(AtomicBool::new(false));
        let confirmation_fault = Arc::new(AtomicBool::new(false));
        let file = if fault_mode != ReplacementFault::None {
            let fault = write_fault.clone();
            file.with_write_for_test(Arc::new(move |path, bytes| {
                pl_tool::workspace::write_file_atomically(path, bytes)?;
                let current: serde_json::Value = serde_json::from_slice(bytes)?;
                let consumed = current["checkpoint"]["state"]["pendingProcessNotices"][0]["receivedBy"].is_object();
                if consumed == consume_unconfirmed && fault.swap(false, Ordering::SeqCst) {
                    return Err(std::io::Error::other("post-replacement sync failure"));
                }
                Ok(())
            }))
        } else {
            file
        };
        let file = if prepare_unconfirmed || consume_unconfirmed {
            let fault = confirmation_fault.clone();
            file.with_confirmation_sync_fault_for_test(move || {
                if fault.load(Ordering::SeqCst) {
                    return Err(std::io::Error::other("confirmation sync failure"));
                }
                Ok(())
            })
        } else {
            file
        };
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

        stage = "wait for the Process terminal";
        tokio::select! {
            () = gate.terminal_ready.notified() => {}
            result = &mut run => anyhow::bail!("Program ended before the Process terminal: {result:?}"),
        }
        stage = "save the pre-observation Current";
        let before_receipt = writer.flush(epoch).await?;
        let before = file.read(CurrentRead::Strict).await?.context("pre-observation Current")?;
        let before_json = serde_json::to_value(&before)?;
        assert_eq!(
            before_json["checkpoint"]["state"]["pendingProcessNotices"]
                .as_array()
                .map(Vec::len),
            Some(1)
        );

        write_fault.store(fault_mode != ReplacementFault::None, Ordering::SeqCst);
        confirmation_fault.store(
            prepare_unconfirmed || consume_unconfirmed,
            Ordering::SeqCst,
        );
        gate.consume.notify_one();
        stage = "observe the Current replacement result";
        if prepare_unconfirmed || consume_unconfirmed {
            let error = writer
                .wait_with_confirmed_current(epoch, std::future::pending::<()>())
                .await
                .unwrap_err();
            assert!(error.to_string().contains("confirmation sync failure"));
            if prepare_unconfirmed {
                assert_eq!(writer.snapshot().receipt, Some(before_receipt));
            }
            assert!(writer.snapshot().in_flight);
            assert!(
                !run.is_finished(),
                "the live Program is still awaiting the verdict"
            );
            let live = thread
                .capture_current(tokio_util::sync::CancellationToken::new())
                .await?;
            assert_eq!(
                serde_json::to_value(live)?["checkpoint"]["state"]["pendingProcessNotices"]
                    .as_array()
                    .map(Vec::len),
                Some(1),
                "the Core keeps the original notice pending until the writer confirms"
            );
        } else {
            gate.consumed.notified().await;
        }
        let after = file.read(CurrentRead::Strict).await?.context("post-observation Current")?;
        assert!(after.snapshot_revision > before.snapshot_revision);
        let after_json = serde_json::to_value(&after)?;
        let original = &before_json["checkpoint"]["state"]["pendingProcessNotices"][0];
        assert_recovered_notice(after.clone(), original, prepare_unconfirmed)?;
        if prepare_unconfirmed {
            assert_eq!(after_json["checkpoint"]["state"]["pendingProcessNotices"], before_json["checkpoint"]["state"]["pendingProcessNotices"]);
            assert_eq!(after.state.consumed_messages, before.state.consumed_messages);
        } else {
            let received = &after_json["checkpoint"]["state"]["pendingProcessNotices"][0];
            assert_eq!(received["task"], original["task"]);
            assert_eq!(received["context"], original["context"]);
            assert_eq!(received["receivedBy"]["program"], original["task"]["originProgramId"]);
            assert!(received["receivedBy"]["wait"].as_u64().is_some_and(|id| id > 0));
        }
        assert!(!write_fault.load(Ordering::SeqCst));
        assert!(!run.is_finished(), "the creator must still be running");

        if prepare_unconfirmed || consume_unconfirmed {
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
            assert!(!writer.is_joined());
            assert!(writer.snapshot().observer_registered);
            let installed = file.read(CurrentRead::Strict).await?.context("unconfirmed Current")?;
            assert_eq!(installed.snapshot_revision, after.snapshot_revision);
            assert_eq!(installed.saved_at, after.saved_at);

            if cancel_before_confirmation {
                let close_error = writer.close(epoch, ClosePurpose::Preserve).await.unwrap_err();
                assert!(close_error.to_string().contains("confirmation sync failure"));
                // The writer has sealed admission but hasn't yet requested the final handoff.
                let mut close = Box::pin(thread.close());
                assert!(futures::poll!(close.as_mut()).is_pending());
                let mut snapshots = thread.subscribe();
                while snapshots.next().await.context("Core closed before sealing")?.lifecycle != ThreadLifecycle::Closing {}
            }
            confirmation_fault.store(false, Ordering::SeqCst);
            stage = "retry confirmation of the installed Current";
            tokio::time::timeout(Duration::from_secs(7), async {
                // An immediate retry may still see the last failed confirmation until the writer
                // completes its scheduled retry. The Core transaction remains writer-owned.
                writer
                    .subscribe_for_test()
                    .wait_for(|state| !state.is_replacement_unconfirmed_for_test())
                    .await?;
                Ok::<_, anyhow::Error>(())
            })
            .await??;
            if !cancel_before_confirmation {
                gate.consumed.notified().await;
            }
        } else {
            gate.finish.notify_one();
            stage = "finish the Program";
            (&mut run).await??;
        }
        stage = "join the original Current writer after the Core handoff";
        writer.close(epoch, ClosePurpose::Preserve).await?;
        if prepare_unconfirmed || consume_unconfirmed {
            stage = "join the Program and verify the final Current";
            let _ = run.await?;
            assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closed);
            assert!(writer.is_joined());
            assert!(!writer.snapshot().observer_registered);
            let final_current = file.read(CurrentRead::Strict).await?.context("final Current")?;
            assert_recovered_notice(final_current, original, cancel_before_confirmation)?;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .with_context(|| format!("process observation Current test timed out while trying to {stage}"))?
}
