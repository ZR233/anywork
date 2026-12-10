//! Connects a precise Core observation to the instance-owned ACP wake driver.
use super::{
    program::{acp_run_for_call, observation_error, observed_reason, response},
    program_response::{Park, Reason, Response},
    *,
};
use crate::studio::runtime::acp_business::resources::continuation::{
    ContinuationContext, ContinuationDelivery, ContinuationReadiness, ContinuationReadinessSource,
    ParkRegistration,
};
use crate::{AcpBusinessFailure, AcpBusinessFailureKind};
use any_agent::{
    thread::{
        AgentHost, ThreadError,
        observe::{JoinCondition, ObservationQuery, ObserveRequest, ObserveTarget},
        task::TaskStatus,
    },
    tool::{ToolOutput, opaque::ToolError},
};
use std::{future::Future, pin::Pin};
use tokio::sync::watch;

type ParkFuture<T> = Pin<Box<dyn Future<Output = Result<T, AcpBusinessFailure>> + Send>>;

#[derive(Debug, thiserror::Error)]
enum ParkError {
    #[error("park requires the current active ACP prompt")]
    NoActivePrompt,
    #[error("park could not be registered: {0}")]
    Registration(#[source] anyhow::Error),
}

pub(super) async fn register(
    owner: &AgentHost,
    host: &StudioAgentHost,
    mut query: ObserveRequest,
    observer: CancellationToken,
) -> Result<Response, ToolError> {
    let inspected_deadline = query.deadline;
    let resources = host.acp_host_resources().map_err(ToolError::new)?;
    let origin = acp_run_for_call(host, query.deadline, &observer)
        .await?
        .ok_or_else(|| ToolError::new(ParkError::NoActivePrompt))?;
    let inspected = owner
        .observe_once(query.clone(), ObservationQuery::Batch, observer.clone())
        .await
        .map_err(observation_error)?;
    if let Some(reason) = observed_reason(&inspected) {
        return Ok(response(inspected, reason));
    }

    let condition = match query.condition {
        JoinCondition::Any => "any",
        JoinCondition::All => "all",
    };
    let targets = query
        .targets
        .iter()
        .map(|target| match target {
            ObserveTarget::Task(id) => {
                format!("task:{id}")
            }
            ObserveTarget::WakeKey(key) => format!("run:{key}"),
        })
        .collect();
    // From here on no tool invocation is being observed. The wake driver
    // retains only the immutable condition, not the call's cursor or deadline.
    query.cursor = None;
    query.deadline = None;
    let read = Arc::new(ParkedObservation {
        owner: owner.clone(),
        query,
        cancellation: resources.cancellation.clone(),
    });
    let deadline = inspected_deadline;
    let registration = ParkRegistration {
        park_id: uuid::Uuid::new_v4().to_string(),
        condition: condition.to_owned(),
        targets,
        origin,
        generation: resources.generation.clone(),
        readiness: read.clone(),
        delivery: read,
    };
    let registered = tokio::select! {
        biased;
        () = observer.cancelled() => return Err(observation_error(ThreadError::Cancelled)),
        () = async {
            match deadline {
                Some(end) => tokio::time::sleep_until(end).await,
                None => std::future::pending().await,
            }
        } => return Ok(response(inspected, Reason::ObservationDeadline)),
        result = resources.register_park(registration) => result.map_err(|error| {
            // The core check already accepted the previous ACK. Preserve that
            // confirmed waterline even when concurrent input prevents parking.
            ToolError::new(ParkError::Registration(error)).with_output(ToolOutput::json(json!({
                "cursor": &inspected.batch.cursor,
                "parkRegistered": false,
            })))
        })?,
    };
    let mut reply = response(inspected, Reason::Parked);
    reply.park = Some(Park {
        park_id: registered.park_id,
        prompt_id: format!("acp:{}:{}", origin.instance, origin.sequence),
    });
    Ok(reply)
}

#[derive(Clone)]
struct ParkedObservation {
    owner: AgentHost,
    query: ObserveRequest,
    cancellation: CancellationToken,
}

impl ContinuationReadinessSource for ParkedObservation {
    fn check(&self) -> ParkFuture<ContinuationReadiness> {
        let read = self.clone();
        Box::pin(async move {
            let observation = read
                .owner
                .observe_once(read.query, ObservationQuery::Condition, read.cancellation)
                .await
                .map_err(continuation_error)?;
            Ok(match observed_reason(&observation) {
                None => ContinuationReadiness::Pending,
                Some(Reason::ActionableEvent) => ContinuationReadiness::Actionable,
                Some(_) => ContinuationReadiness::Ready,
            })
        })
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.owner.subscribe_delivery().into_watch()
    }
}

impl ContinuationDelivery for ParkedObservation {
    fn content(&self, context: ContinuationContext) -> ParkFuture<schema::ContentBlock> {
        let read = self.clone();
        Box::pin(async move {
            let observation = read
                .owner
                .observe_once(read.query, ObservationQuery::Batch, read.cancellation)
                .await
                .map_err(continuation_error)?;
            let Some(reason) = observed_reason(&observation) else {
                return Err(wakeup_failure(
                    AcpBusinessFailureKind::Busy,
                    "park condition is no longer ready".into(),
                ));
            };
            // This Batch read builds the content before either wakeup dispatch path
            // can submit it. Core's settled entries require a committed original
            // delivery, unlike a terminal status or an actionable/Replay wake.
            // Record the causal witness, not the ordering of the Core writer's
            // independent diagnostic and the wake driver's admission diagnostic.
            if tracing::enabled!(
                target: "pl_studio_runtime::acp_host_call_evidence",
                tracing::Level::TRACE
            ) && matches!(reason, Reason::ConditionMet)
                && !observation.settled.is_empty()
                && observation.settled.len() == context.targets.len()
                && observation.settled.iter().all(|entry| {
                    matches!(entry.target, ObserveTarget::Task(_))
                        && entry.status == TaskStatus::Succeeded
                })
            {
                tracing::trace!(
                    target: "pl_studio_runtime::acp_host_call_evidence",
                    record_json = %json!({
                        "kind": "acp_wait_fact",
                        "version": 1,
                        "fact": "parkTaskSettlementObserved",
                        "parkId": context.park_id,
                        "generation": context.generation,
                        "origin": {"instance": context.origin.instance, "sequence": context.origin.sequence},
                        "targets": context.targets,
                    }),
                    "acp_wait_fact"
                );
            }
            let mut reply = response(observation, reason);
            reply.park = Some(Park {
                park_id: context.park_id,
                prompt_id: format!(
                    "acp:{}:{}",
                    context.origin.instance, context.origin.sequence
                ),
            });
            let data = serde_json::to_string(&reply).map_err(|error| {
                wakeup_failure(AcpBusinessFailureKind::Preparation, error.to_string())
            })?;
            Ok(schema::ContentBlock::Text(schema::TextContent::new(
                format!(
                    "Host continuation for an explicit park. Process this observation and pass its cursor to the next Host MCP call.\n{data}"
                ),
            )))
        })
    }
}

fn continuation_error(error: ThreadError) -> AcpBusinessFailure {
    let kind = match &error {
        ThreadError::Closed => AcpBusinessFailureKind::Closed,
        ThreadError::Cancelled => AcpBusinessFailureKind::Cancelled,
        _ => AcpBusinessFailureKind::Preparation,
    };
    wakeup_failure(kind, error.to_string())
}

fn wakeup_failure(kind: AcpBusinessFailureKind, message: String) -> AcpBusinessFailure {
    AcpBusinessFailure {
        kind,
        message,
        rpc_code: None,
        rpc_data: None,
        auth_methods: Vec::new(),
    }
}
