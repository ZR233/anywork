//! Owner-mediated interaction facts; content formats and rendering belong to the host.
use super::*;

/// An external question presented without interpreting its business payload.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InteractionRequest {
    pub id: String,
    pub turn_id: String,
    pub payload: OpaquePayload,
}

/// Exact response facts supplied by the host. Context remains low-authority runtime content.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InteractionResponse {
    pub payload: OpaquePayload,
    pub context: Vec<ContextContent>,
}

/// Interaction transitions are explicit commands, never inferred from payload keys.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "value")]
pub enum InteractionState {
    Pending,
    Resolved(InteractionResponse),
    Cancelled,
}

/// Canonical interaction state with a monotonic owner revision.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InteractionRecord {
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    pub continuation_id: Option<String>,
    pub request: InteractionRequest,
    pub revision: u64,
    pub state: InteractionState,
    pub extension_mutations: Vec<super::extensions::ExtensionMutation>,
}

/// Host-decoded interaction response and state mutations forming one atomic checkpoint.
#[derive(Debug, Clone)]
pub struct InteractionResolution {
    pub continuation: Option<super::input::ThreadInput>,
    pub id: String,
    pub expected_revision: u64,
    pub response: InteractionResponse,
    pub mutations: Vec<super::extensions::ExtensionMutation>,
}

/// Explicit cancellation of one pending interaction at its observed revision.
#[derive(Debug, Clone)]
pub struct InteractionCancellation {
    pub id: String,
    pub expected_revision: u64,
}

/// Resolves one interaction identity to its canonical record, preferring the still-pending map and
/// falling back to the newest committed interaction inside the bounded live effect window.
///
/// A settled interaction is committed history, so the owner keeps no checkpoint-visible ledger for
/// it. The exact committed record still answers an identical repeated resolve/cancel while its
/// commit is inside the bounded window; older identities are answered by the host's durable
/// identity index, never by treating the repeat as a new interaction.
fn interaction_record(
    window: &EffectWindow,
    state: &ThreadSnapshot,
    id: &str,
) -> Option<InteractionRecord> {
    state.interactions.get(id).cloned().or_else(|| {
        recent_effect_fact(window, |effect| {
            effect
                .interactions
                .iter()
                .rev()
                .find(|record| record.request.id == id)
                .cloned()
        })
    })
}

pub(super) enum ParkedInteraction {
    Completed(Box<super::tool_execution::ToolExecutionCompletion>),
    Live {
        parent: Option<String>,
        authority: crate::tool::opaque::ExecutionAuthority,
        cancellation: CancellationToken,
        reply: oneshot::Sender<Result<InteractionResponse, ThreadError>>,
    },
}

impl ParkedInteraction {
    fn parent(&self) -> Option<&String> {
        match self {
            Self::Completed(c) => c.call.parent_call_id.as_ref(),
            Self::Live { parent, .. } => parent.as_ref(),
        }
    }

    fn cancelled(&self, owner: &Owner) -> bool {
        match self {
            Self::Completed(c) => {
                c.cancellation.is_cancelled() || !c.call.executor.remains_authorized(&owner.tools)
            }
            Self::Live {
                authority,
                cancellation,
                reply,
                ..
            } => {
                cancellation.is_cancelled()
                    || reply.is_closed()
                    || !authority.remains_authorized(&owner.tools)
            }
        }
    }
}

impl Owner {
    pub(super) fn park_live_interaction(
        &mut self,
        caller: String,
        authority: crate::tool::opaque::ExecutionAuthority,
        payload: OpaquePayload,
        cancellation: CancellationToken,
        reply: oneshot::Sender<Result<InteractionResponse, ThreadError>>,
    ) {
        let result = (|| {
            let task = self
                .state
                .tasks
                .get(&caller)
                .ok_or(ThreadError::TaskAccessExpired)?;
            if task.status != task::TaskStatus::Running
                || task.cancel_requested
                || cancellation.is_cancelled()
                || self.interrupt.is_closing()
                || self
                    .executions
                    .token(&caller)
                    .is_none_or(|token| token.is_cancelled())
            {
                return Err(ThreadError::TaskAccessExpired);
            }
            if !authority.may_request_interaction() || !authority.remains_authorized(&self.tools) {
                return Err(ThreadError::ToolPermissionRevoked);
            }
            let parent = task.parent_call_id.clone();
            let id = format!("live-interaction:{}:{}", uuid::Uuid::new_v4(), task.call_id);
            self.request_interaction(InteractionRequest {
                id: id.clone(),
                turn_id: task.turn_id.clone(),
                payload,
            })?;
            Ok((id, parent))
        })();
        match result {
            Err(error) => {
                let _ = reply.send(Err(error));
            }
            Ok((id, parent)) => {
                let parked = ParkedInteraction::Live {
                    parent,
                    authority,
                    cancellation: cancellation.clone(),
                    reply,
                };
                self.park_interaction(id, parked, cancellation);
            }
        }
    }

    fn park_interaction(
        &mut self,
        id: String,
        parked: ParkedInteraction,
        cancelled: CancellationToken,
    ) {
        let settled = CancellationToken::new();
        let owner_settled = settled.clone();
        self.interaction_wakes.push(Box::pin(async move {
            tokio::select! { () = owner_settled.cancelled() => {}, () = cancelled.cancelled() => {} }
        }));
        if let Some(parent) = parked.parent()
            && let Some(clock) = self
                .program_clocks
                .get_mut(&super::tool_execution::tool_output_operation(parent))
        {
            clock
                .paused_at
                .get_or_insert_with(tokio::time::Instant::now);
        }
        self.nested_interactions.insert(id, (parked, settled));
    }

    pub(super) fn request_interaction(
        &mut self,
        request: InteractionRequest,
    ) -> Result<InteractionRecord, ThreadError> {
        if self.state.lifecycle != ThreadLifecycle::Open {
            return Err(ThreadError::Closed);
        }
        if request.id.is_empty() || request.turn_id.is_empty() {
            return Err(ThreadError::InvalidIdentity);
        }
        if let Some(record) = interaction_record(&self.effect_window, &self.state, &request.id) {
            return if record.request == request {
                Ok(record)
            } else {
                Err(ThreadError::InvalidIdentity)
            };
        }
        let now = crate::time::unix_seconds();
        let record = InteractionRecord {
            created_at: now,
            updated_at: now,
            continuation_id: None,
            request,
            revision: 1,
            state: InteractionState::Pending,
            extension_mutations: Vec::new(),
        };
        let mut interactions = self.state.interactions.clone();
        interactions.insert(record.request.id.clone(), record.clone());
        self.state.interaction_collection_revision_for(
            &self.published,
            &interactions,
            &self.state.permissions,
        )?;
        self.interaction_generation = self
            .interaction_generation
            .checked_add(1)
            .ok_or(ThreadError::RevisionExhausted)?;
        self.state.interactions = interactions;
        let mut changes = self.state.interaction_changes.to_vec();
        changes.push(record.clone());
        self.state.interaction_changes = changes.into();
        self.publish()?;
        Ok(record)
    }

    pub(super) fn cancel_interaction(
        &mut self,
        cancellation: InteractionCancellation,
    ) -> Result<InteractionRecord, ThreadError> {
        if self.state.lifecycle != ThreadLifecycle::Open {
            return Err(ThreadError::Closed);
        }
        self.settle_interaction_cancellation(cancellation)
    }

    pub(super) fn settle_interaction_cancellation(
        &mut self,
        cancellation: InteractionCancellation,
    ) -> Result<InteractionRecord, ThreadError> {
        let previous = interaction_record(&self.effect_window, &self.state, &cancellation.id)
            .ok_or(ThreadError::InvalidIdentity)?;
        if previous.state == InteractionState::Cancelled
            && cancellation.expected_revision.checked_add(1) == Some(previous.revision)
        {
            return Ok(previous.clone());
        }
        if previous.revision != cancellation.expected_revision
            || previous.state != InteractionState::Pending
        {
            return Err(ThreadError::InvalidIdentity);
        }
        let record = InteractionRecord {
            created_at: previous.created_at,
            updated_at: crate::time::unix_seconds(),
            continuation_id: None,
            request: previous.request.clone(),
            revision: previous
                .revision
                .checked_add(1)
                .ok_or(ThreadError::RevisionExhausted)?,
            state: InteractionState::Cancelled,
            extension_mutations: Vec::new(),
        };
        let mut interactions = self.state.interactions.clone();
        interactions.insert(record.request.id.clone(), record.clone());
        self.state.interaction_collection_revision_for(
            &self.published,
            &interactions,
            &self.state.permissions,
        )?;
        let mut candidate = self.state.clone();
        if self.nested_interactions.contains_key(&cancellation.id) || self.interrupt.is_closing() {
            record_terminal(&mut candidate, &record);
        } else {
            if !self.pending.is_empty() {
                return Err(ThreadError::PendingTools);
            }
            stage_terminal_context(
                &mut candidate,
                &record,
                vec![ContextContent::Text {
                    text: Arc::from("The interaction was cancelled without an answer."),
                }],
            )?;
        }
        self.state = candidate;
        self.publish()?;
        Ok(record)
    }

    pub(super) fn resolve_interaction(
        &mut self,
        mut resolution: InteractionResolution,
    ) -> Result<InteractionRecord, ThreadError> {
        let nested = self.nested_interactions.contains_key(&resolution.id)
            || interaction_record(&self.effect_window, &self.state, &resolution.id).is_some_and(|record| {
                record.continuation_id.is_none() && matches!(record.state, InteractionState::Resolved(ref response) if response == &resolution.response)
            });
        if nested {
            resolution.continuation = None;
        } else if !self.pending.is_empty() {
            return Err(ThreadError::PendingTools);
        }
        let mut candidate = self.state.clone();
        let record = stage_resolution(
            &mut candidate,
            &self.effect_window,
            &self.published,
            resolution,
            nested,
        )?;
        self.state = candidate;
        self.publish()?;
        Ok(record)
    }

    pub(super) fn has_pending_interaction(&self) -> bool {
        self.state
            .interactions
            .values()
            .any(|record| record.state == InteractionState::Pending)
    }

    pub(super) fn has_pending_nested_interaction(&self) -> bool {
        !self.nested_interactions.is_empty()
    }

    pub(super) fn park_nested_interaction(
        &mut self,
        mut completion: super::tool_execution::ToolExecutionCompletion,
    ) -> Option<super::tool_execution::ToolExecutionCompletion> {
        let Ok(output) = &completion.output else {
            return Some(completion);
        };
        let Some(payload) = output.interaction() else {
            return Some(completion);
        };
        let Some(_) = &completion.call.parent_call_id else {
            return Some(completion);
        };
        if completion.cancellation.is_cancelled() {
            return Some(completion);
        }
        let executor = &completion.call.executor;
        let id = crate::tool::opaque::tool_interaction_id(&completion.call.call.call_id);
        let result = (|| {
            use crate::tool::opaque::ToolError;
            executor.validate_control(output)?;
            if !executor.remains_authorized(&self.tools) || self.interrupt.is_closing() {
                return Err(ToolError::new(ThreadError::ToolPermissionRevoked));
            }
            if self.state.interactions.contains_key(&id) {
                return Err(ToolError::new(ThreadError::InvalidIdentity));
            }
            let mut candidate = self.state.clone();
            super::extensions::stage_extensions(
                &mut candidate,
                output.extension_mutations().to_vec(),
            )
            .map_err(ToolError::new)?;
            let now = crate::time::unix_seconds();
            let record = InteractionRecord {
                created_at: now,
                updated_at: now,
                continuation_id: None,
                revision: 1,
                state: InteractionState::Pending,
                request: InteractionRequest {
                    id: id.clone(),
                    turn_id: completion.call.turn_id.clone(),
                    payload: payload.clone(),
                },
                extension_mutations: Vec::new(),
            };
            record_terminal(&mut candidate, &record);
            candidate
                .interaction_collection_revision_for(
                    &self.published,
                    &candidate.interactions,
                    &candidate.permissions,
                )
                .map_err(ToolError::new)?;
            self.interaction_generation = self
                .interaction_generation
                .checked_add(1)
                .ok_or_else(|| ToolError::new(ThreadError::RevisionExhausted))?;
            self.state = candidate;
            self.claim_output(super::tool_execution::tool_output_operation(
                &completion.call.call.call_id,
            ));
            self.publish().map_err(ToolError::new)?;
            Ok(())
        })();
        match result {
            Ok(()) => {
                let cancelled = completion.cancellation.clone();
                self.park_interaction(
                    id,
                    ParkedInteraction::Completed(Box::new(completion)),
                    cancelled,
                );
                None
            }
            Err(error) => {
                completion.output = Err(Arc::new(error));
                Some(completion)
            }
        }
    }

    pub(super) fn settle_nested_interactions(&mut self) -> Result<(), ThreadError> {
        let mut ready = Vec::new();
        for (id, (completion, _)) in &self.nested_interactions {
            let Some(record) = interaction_record(&self.effect_window, &self.state, id) else {
                return Err(ThreadError::InvalidIdentity);
            };
            let forced = self.interrupt.is_closing() || completion.cancelled(self);
            if forced || record.state != InteractionState::Pending {
                ready.push((id.clone(), record.clone(), forced));
            }
        }
        for (id, record, forced) in ready {
            if forced && record.state == InteractionState::Pending {
                self.settle_interaction_cancellation(InteractionCancellation {
                    id: id.clone(),
                    expected_revision: record.revision,
                })?;
            }
            let (parked, settled) = self
                .nested_interactions
                .remove(&id)
                .ok_or(ThreadError::InvalidIdentity)?;
            settled.cancel();
            if let Some(parent_call_id) = parked.parent()
                && !self
                    .nested_interactions
                    .values()
                    .any(|(other, _)| other.parent() == Some(parent_call_id))
                && let Some(clock) =
                    self.program_clocks
                        .get_mut(&super::tool_execution::tool_output_operation(
                            parent_call_id,
                        ))
            {
                clock.resume(tokio::time::Instant::now());
            }
            let mut completion = match parked {
                ParkedInteraction::Completed(c) => *c,
                ParkedInteraction::Live { reply, .. } => {
                    let _ = reply.send(match record.state {
                        InteractionState::Resolved(response) if !forced => Ok(response),
                        _ => Err(ThreadError::Cancelled),
                    });
                    continue;
                }
            };
            completion.output = match record.state {
                InteractionState::Resolved(response) if !forced => {
                    let data =
                        serde_json::from_str(response.payload.content()).unwrap_or_else(|_| {
                            serde_json::Value::String(response.payload.content().to_owned())
                        });
                    let mut output = crate::tool::ToolOutput::from_data(data, response.context);
                    if let Ok(original) = &completion.output
                        && let Some(details) = original.details()
                    {
                        output = output.with_details(details.clone());
                    }
                    Ok(output)
                }
                _ => {
                    completion.cancellation.cancel();
                    Err(Arc::new(crate::tool::opaque::ToolError::new(
                        ThreadError::Cancelled,
                    )))
                }
            };
            self.finish_tool_result(completion);
        }
        Ok(())
    }
}

fn stage_resolution(
    state: &mut ThreadSnapshot,
    window: &EffectWindow,
    published: &ThreadSnapshot,
    resolution: InteractionResolution,
    nested: bool,
) -> Result<InteractionRecord, ThreadError> {
    let InteractionResolution {
        continuation,
        id,
        expected_revision,
        response,
        mutations,
    } = resolution;
    if state.lifecycle != ThreadLifecycle::Open {
        return Err(ThreadError::Closed);
    }
    let continuation_id = continuation.as_ref().map(|input| input.id.clone());
    if continuation_id.as_ref().is_some_and(|input_id| {
        state.interactions.iter().any(|(other_id, record)| {
            other_id != &id && record.continuation_id.as_ref() == Some(input_id)
        })
    }) {
        return Err(ThreadError::InvalidIdentity);
    }
    let previous = interaction_record(window, state, &id).ok_or(ThreadError::InvalidIdentity)?;
    if let InteractionState::Resolved(existing) = &previous.state
        && existing == &response
        && previous.extension_mutations == mutations
        && previous.continuation_id == continuation_id
        && expected_revision.checked_add(1) == Some(previous.revision)
    {
        let record = previous.clone();
        if let Some(input) = continuation {
            super::input::stage_input(state, input)?;
        }
        return Ok(record);
    }
    if previous.revision != expected_revision || previous.state != InteractionState::Pending {
        return Err(ThreadError::InvalidIdentity);
    }
    let revision = previous
        .revision
        .checked_add(1)
        .ok_or(ThreadError::RevisionExhausted)?;
    let record = InteractionRecord {
        created_at: previous.created_at,
        updated_at: crate::time::unix_seconds(),
        continuation_id,
        request: previous.request.clone(),
        revision,
        state: InteractionState::Resolved(response.clone()),
        extension_mutations: mutations.clone(),
    };
    let mut interactions = state.interactions.clone();
    interactions.insert(record.request.id.clone(), record.clone());
    state.interaction_collection_revision_for(published, &interactions, &state.permissions)?;
    super::extensions::stage_extensions(state, mutations)?;
    if let Some(input) = continuation
        && super::input::stage_input(state, input)?.state != super::input::InputState::Pending
    {
        return Err(ThreadError::InvalidIdentity);
    }
    if nested {
        record_terminal(state, &record);
    } else {
        stage_terminal_context(state, &record, response.context)?;
    }
    Ok(record)
}

fn stage_terminal_context(
    state: &mut ThreadSnapshot,
    record: &InteractionRecord,
    content: Vec<ContextContent>,
) -> Result<(), ThreadError> {
    let id = &record.request.id;
    let revision = record.revision;
    let context_revision = state
        .context
        .revision
        .checked_add(1)
        .ok_or(ThreadError::RevisionExhausted)?;
    let mut records = state.context.records.clone();
    records.push(ContextRecord {
        id: format!("interaction:{id}:{revision}"),
        turn_id: Some(record.request.turn_id.clone()),
        source: ContextSource::Runtime {
            source_id: format!("interaction:{id}"),
        },
        content,
        tool_data: Default::default(),
        tool_calls: Vec::new(),
    });
    let context = ContextSnapshot {
        revision: context_revision,
        records,
    };
    context.validate_complete()?;
    state.context = context;
    record_terminal(state, record);
    Ok(())
}

fn record_terminal(state: &mut ThreadSnapshot, record: &InteractionRecord) {
    state
        .interactions
        .insert(record.request.id.clone(), record.clone());
    let mut changes = state.interaction_changes.to_vec();
    changes.push(record.clone());
    state.interaction_changes = changes.into();
}
