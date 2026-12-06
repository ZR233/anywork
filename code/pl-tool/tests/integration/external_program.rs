use any_agent::{
    context::OpaquePayload,
    control::{discover_tools, task_control},
    thread::{AgentHost, ThreadError, external::ExternalProgram, task::TaskStatus},
    tool::{
        ToolOutput,
        opaque::{CallContext, Registration, ToolError, ToolExposure},
    },
};
use pl_agent_tool::{Tool, ToolDefinition, ToolHandle};
use serde_json::json;
use std::{sync::Arc, time::Duration};
use tokio::{sync::Notify, time::Instant};
use tokio_util::sync::CancellationToken;

struct Gate {
    definition: ToolDefinition,
    entered: Arc<Notify>,
    release: Arc<Notify>,
}

impl Tool for Gate {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        _: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        self.entered.notify_one();
        tokio::select! {
            _ = context.cancellation.cancelled() => Err(ToolError::new(ThreadError::Cancelled)),
            _ = self.release.notified() => Ok(ToolOutput::json(json!({"value":"原始结果"}))),
        }
    }
}

fn request(source: &str, key: &str) -> ExternalProgram {
    ExternalProgram {
        input: OpaquePayload::new("text/plain", 1, source).unwrap(),
        client_request_id: Some(key.to_owned()),
        prompt_id: Some("fixture-prompt".into()),
    }
}

fn deadline(ms: u64) -> Instant {
    Instant::now() + Duration::from_millis(ms)
}

#[tokio::test]
async fn external_program_tick_is_replayed_until_ack_even_after_completion() -> anyhow::Result<()> {
    let owner = AgentHost::start_external("external-test".to_owned())?;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let definition = ToolDefinition::json(
        "gate",
        "Wait for the fixture to release this tool call",
        json!({"type":"object","properties":{},"additionalProperties":false}),
    )?;
    let gate = Registration::prepare("gate".into(), definition.clone(), false)?
        .attach(ToolHandle::new(Gate {
            definition,
            entered: entered.clone(),
            release: release.clone(),
        }))
        .with_exposure(ToolExposure::Program { parallel: false });
    owner
        .register_tools(vec![
            gate,
            pl_tool::lua::LuaTool::new().registration()?,
            discover_tools::register()?,
        ])
        .await?;
    let source = "--! wake_ms=25\nreturn tools.gate({})";
    let observer = CancellationToken::new();
    let (one, repeat) = tokio::join!(
        owner.submit_external(request(source, "same"), observer.clone()),
        owner.submit_external(request(source, "same"), CancellationToken::new()),
    );
    let one = one?;
    assert_eq!(one, repeat?);
    assert_eq!(one.status, TaskStatus::Running);
    assert!(matches!(
        owner
            .submit_external(request("return 1", "same"), CancellationToken::new())
            .await,
        Err(ThreadError::InvalidExternalRequestId)
    ));
    tokio::time::timeout(Duration::from_secs(5), entered.notified()).await?;
    observer.cancel();

    // A tick offered before the nested tool starts is a valid immutable event.
    // Confirm those earlier ticks and keep the first gate tick unacknowledged.
    let mut confirmed = None;
    let tick_deadline = deadline(5000);
    let tick = loop {
        let tick = owner
            .observe_next_event(confirmed.clone(), tick_deadline, CancellationToken::new())
            .await?;
        let event = tick
            .events
            .first()
            .expect("running gate should produce a tick");
        assert_eq!(event["type"], "task_tick");
        assert_eq!(event["id"], one.id);
        if event["activeTools"]
            .as_array()
            .expect("tick has an active tools array")
            .iter()
            .any(|tool| tool["name"] == "gate")
        {
            break tick;
        }
        confirmed = Some(tick.cursor);
    };

    let stopped = CancellationToken::new();
    stopped.cancel();
    assert!(matches!(
        owner
            .observe_next_event(Some(tick.cursor.clone()), deadline(2000), stopped)
            .await,
        Err(ThreadError::Cancelled)
    ));

    release.notify_one();
    owner.wait_task(&one.id, CancellationToken::new()).await?;
    let replay = owner
        .observe_next_event(confirmed, deadline(5000), CancellationToken::new())
        .await?;
    assert_eq!(tick.cursor, replay.cursor);
    assert_eq!(tick.events, replay.events);
    let completion = owner
        .observe_next_event(
            Some(tick.cursor.clone()),
            deadline(5000),
            CancellationToken::new(),
        )
        .await?;
    assert_eq!(completion.events[0]["type"], "task_completed");
    assert_eq!(completion.events[0]["status"], "succeeded");
    assert_eq!(completion.events[0]["id"], one.id);

    let second = AgentHost::start_external("external-second".into())?;
    assert!(matches!(
        second
            .observe_next_event(
                Some(completion.cursor.clone()),
                deadline(50),
                CancellationToken::new()
            )
            .await,
        Err(ThreadError::InvalidEventCursor)
    ));
    second.close().await?;

    let empty = owner
        .observe_next_event(
            Some(completion.cursor.clone()),
            deadline(5),
            CancellationToken::new(),
        )
        .await?;
    assert!(empty.timed_out && empty.events.is_empty());
    assert_eq!(empty.cursor, completion.cursor);
    assert!(matches!(
        owner
            .observe_next_event(Some(tick.cursor), deadline(50), CancellationToken::new())
            .await,
        Err(ThreadError::StaleEventCursor { .. })
    ));
    let page = task_control::execute_external(
        &owner,
        task_control::TaskInput::Read {
            id: one.id,
            cursor: None,
            limit: None,
        },
        None,
        CancellationToken::new(),
    )
    .await?;
    assert!(
        page.data().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("原始结果")
    );
    let state = owner.snapshot();
    assert!(state.turns.is_empty());
    assert!(state.attempts.is_empty());
    assert!(state.context.records.is_empty());
    owner.close().await?;
    Ok(())
}
