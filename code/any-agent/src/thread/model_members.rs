//! Admission on the original serial owner, while its prepared call is still running.
use super::*;
use crate::model::{
    AdmittedPart, MemberFact, MemberRegistry, ModelFailureKind, ModelMemberAdmission,
    ModelMemberError, ModelUsage, ObservedPartIdentity, StartedKey, same_started_identity,
};

/// The member facts carried by one ordinary owner publication.
#[derive(Default)]
pub(super) struct MemberEffects {
    pub(super) completed: Arc<[crate::model::ModelCompletedMember]>,
    pub(super) started: Arc<[crate::model::ModelStartedMember]>,
    pub(super) content_available: Vec<crate::model::ModelContentAvailableMember>,
    pub(super) connections: Arc<[crate::model::ModelConnectionEvent]>,
    pub(super) auxiliary_settlements: Arc<[crate::model::ApiCallEvent]>,
}

/// Shared by ordinary calls and compaction. An internal refusal can cancel the
/// transport, but the original partial receipt and accounting still belong to this call.
pub(super) struct MemberFailure {
    kind: Option<ModelFailureKind>,
    source: Option<Arc<ThreadError>>,
}

impl MemberFailure {
    pub(super) fn annotate(&self, mut error: ModelError) -> ModelError {
        if let Some(kind) = self.kind {
            error.kind = kind;
        } else if error.kind == ModelFailureKind::Cancelled {
            error.kind = ModelFailureKind::InvalidResponse;
        }
        error.context_recovery = None;
        error
    }

    pub(super) fn rejected(&self, usage: ModelUsage) -> ModelError {
        ModelError {
            kind: self.kind.unwrap_or(ModelFailureKind::InvalidResponse),
            usage: Box::new(usage),
            source: self.source.clone().map(|error| Box::new(error) as _),
            context_recovery: None,
            details: None,
        }
    }
}

pub(super) struct MemberCall {
    pub(super) receiver: tokio::sync::mpsc::Receiver<ModelMemberAdmission>,
    pub(super) turn_id: String,
    pub(super) attempt_id: String,
    pub(super) cancellation: CancellationToken,
    pub(super) sampling_cancel: CancellationToken,
    pub(super) steer_requested_at: Option<tokio::time::Instant>,
    seen: MemberRegistry,
    error: Option<Arc<ThreadError>>,
    pub(super) generation: u32,
}

impl MemberCall {
    pub(super) fn has_error(&self) -> bool {
        self.error.is_some()
    }

    pub(super) fn retains_members(&self) -> bool {
        !self
            .seen
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    }

    pub(super) fn retains_content_members(&self) -> bool {
        let seen = self
            .seen
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Connection recovery facts retain resources but do not expose model content.
        !seen.started.is_empty() || !seen.completed.is_empty()
    }

    pub(super) fn new(
        receiver: tokio::sync::mpsc::Receiver<ModelMemberAdmission>,
        input: &StepInput,
        seen: MemberRegistry,
    ) -> Self {
        // Turn cancellation propagates through member refusal to request-only sampling.
        // Steering must never cancel the member or Turn tokens.
        let cancellation = input.cancellation.child_token();
        let sampling_cancel = cancellation.child_token();
        Self {
            receiver,
            turn_id: input.turn_id.clone(),
            attempt_id: input.attempt_id.clone(),
            cancellation,
            sampling_cancel,
            steer_requested_at: None,
            seen,
            error: None,
            generation: 0,
        }
    }
}

impl Drop for MemberCall {
    fn drop(&mut self) {
        self.receiver.close();
        // A sender clone is not a lifetime owner for call-local validation state or its charge.
        self.seen
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }
}

impl Owner {
    pub(super) fn admit_model_member(&mut self, admission: ModelMemberAdmission) {
        let ModelMemberAdmission {
            member,
            reply,
            mut charge,
        } = admission;
        let Some(call) = self.model_members.as_mut() else {
            let _ = reply.send(Err(ModelMemberError::Closed));
            return;
        };
        let generation = self
            .model_progress
            .as_ref()
            .map_or(call.generation, |(_, rx)| {
                rx.borrow().observation().generation
            });
        call.generation = generation;
        let mut seen = call
            .seen
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (invalid, conflict, duplicate) = match &member {
            MemberFact::Completed(member) => {
                let old = seen
                    .completed
                    .get(&(member.generation, member.member_id.clone()));
                (
                    member.turn_id != call.turn_id
                        || member.attempt_id != call.attempt_id
                        || member.generation != generation
                        || member.member_id.is_empty(),
                    old.is_some_and(|(old, _)| old != &member.payload),
                    old.is_some(),
                )
            }
            MemberFact::Started(member) => {
                let old = seen
                    .started
                    .get(&(member.generation, StartedKey::of(&member.identity)));
                (
                    member.turn_id != call.turn_id
                        || member.attempt_id != call.attempt_id
                        || member.generation != generation
                        || matches!(&member.identity, ObservedPartIdentity::Provider(p) if p.item_id.is_empty()),
                    old.is_some_and(|old| !same_started_identity(&old.identity, &member.identity)),
                    old.is_some(),
                )
            }
            MemberFact::ContentAvailable(member) => {
                let old = seen
                    .started
                    .get(&(member.generation, StartedKey::of(&member.identity)));
                (
                    member.turn_id != call.turn_id
                        || member.attempt_id != call.attempt_id
                        || member.generation != generation
                        || old.is_none()
                        || matches!(&member.identity, ObservedPartIdentity::Provider(p) if p.item_id.is_empty()),
                    old.is_some_and(|old| !same_started_identity(&old.identity, &member.identity)),
                    old.is_some_and(|old| old.content_available),
                )
            }
            MemberFact::Connection(event) => {
                let old = seen.connections.get(&(
                    event.generation,
                    event.incident_id,
                    event.kind as u8,
                    event.retry,
                ));
                (
                    event.turn_id != call.turn_id
                        || event.attempt_id != call.attempt_id
                        || event.generation != generation
                        || event.transport.is_empty(),
                    old.is_some_and(|(old, _)| old != event),
                    old.is_some(),
                )
            }
        };
        if invalid || conflict || call.error.is_some() {
            let error = call
                .error
                .get_or_insert_with(|| Arc::new(ThreadError::InvalidOutput))
                .clone();
            // A faulty producer must unwind on the same cancellation path, not run a detached
            // publisher. The already accepted entries are untouched.
            call.cancellation.cancel();
            let _ = reply.send(Err(ModelMemberError::Rejected(error)));
            return;
        }
        if duplicate {
            let beginning = match &member {
                MemberFact::Started(member) => Some((member.generation, &member.identity)),
                MemberFact::ContentAvailable(member) => Some((member.generation, &member.identity)),
                MemberFact::Completed(_) | MemberFact::Connection(_) => None,
            };
            if let Some((generation, identity)) = beginning
                && let ObservedPartIdentity::Provider(new) = identity
                && let Some(old) = seen
                    .started
                    .get_mut(&(generation, StartedKey::of(identity)))
                && let ObservedPartIdentity::Provider(old) = &mut old.identity
            {
                old.output_index = old.output_index.or(new.output_index);
                old.item_kind = new.item_kind;
            }
            let _ = reply.send(Ok(()));
            return;
        }
        // Fund the *whole* encoded effect before publishing, separately from the opaque allocation
        // that the registry still owns. Its claim can transfer this effect funding, not those
        // resident opaque bytes or the accumulator/progress and dedup metadata on the reservation.
        let mut members = MemberEffects::default();
        match &member {
            MemberFact::Completed(member) => members.completed = Arc::from([member.clone()]),
            MemberFact::Started(member) => members.started = Arc::from([member.clone()]),
            MemberFact::ContentAvailable(member) => members.content_available.push(member.clone()),
            MemberFact::Connection(event) => members.connections = Arc::from([event.clone()]),
        };
        let sequence = self.state.commit_sequence.saturating_add(1);
        let effect = ThreadEffectBatch::between(
            &self.id,
            &self.published,
            &self.state,
            sequence,
            members,
            Arc::from([]),
        )
        .expect("a member always produces an effect");
        let funded = crate::thread::journal::encoded_json_bytes(&effect)
            .map_err(|error| cold::ColdStoreError {
                source: Box::new(error),
            })
            .and_then(|encoded| match charge.as_mut() {
                Some(charge) if self.cold.is_some() => charge.fund_effect(encoded),
                _ => Ok(()),
            });
        if let Err(error) = funded {
            let error = Arc::new(ThreadError::Storage(Arc::new(error)));
            call.error = Some(error.clone());
            call.cancellation.cancel();
            let _ = reply.send(Err(ModelMemberError::Rejected(error)));
            return;
        }
        match &member {
            MemberFact::Completed(member) => {
                seen.completed.insert(
                    (member.generation, member.member_id.clone()),
                    (member.payload.clone(), charge),
                );
            }
            MemberFact::Started(member) => {
                seen.started.insert(
                    (member.generation, StartedKey::of(&member.identity)),
                    AdmittedPart {
                        identity: member.identity.clone(),
                        _start_charge: charge,
                        content_available: false,
                        _content_charge: None,
                    },
                );
            }
            MemberFact::ContentAvailable(member) => {
                let part = seen
                    .started
                    .get_mut(&(member.generation, StartedKey::of(&member.identity)))
                    .expect("validated start");
                part.content_available = true;
                part._content_charge = charge;
                if let (ObservedPartIdentity::Provider(old), ObservedPartIdentity::Provider(new)) =
                    (&mut part.identity, &member.identity)
                {
                    old.output_index = old.output_index.or(new.output_index);
                    old.item_kind = new.item_kind;
                }
            }
            MemberFact::Connection(event) => {
                seen.connections.insert(
                    (
                        event.generation,
                        event.incident_id,
                        event.kind as u8,
                        event.retry,
                    ),
                    (event.clone(), charge),
                );
            }
        }
        drop(seen);
        let operation = call.attempt_id.clone();
        match member {
            MemberFact::Completed(member) => self.pending_model_members.push(member),
            MemberFact::Started(member) => self.pending_model_member_starts.push(member),
            MemberFact::ContentAvailable(member) => {
                self.pending_model_member_content_available.push(member)
            }
            MemberFact::Connection(event) => self.pending_model_connection_events.push(event),
        }
        self.claim_output(operation);
        if let Err(error) = self.publish() {
            let error = Arc::new(error);
            if let Some(call) = self.model_members.as_mut() {
                call.error = Some(error.clone());
                call.cancellation.cancel();
            }
            let _ = reply.send(Err(ModelMemberError::Rejected(error)));
            return;
        }
        let _ = reply.send(Ok(()));
    }

    pub(super) fn finish_model_members(&mut self, operation: &str) -> Option<MemberFailure> {
        if let Some(call) = self.model_members.as_mut() {
            call.receiver.close();
        }
        // No EOF wait: sender clones are not lifetime owners. reserve() and send() have no await
        // between them, so closing excludes all future sends while preserving every queued fact.
        while let Some(admission) = self
            .model_members
            .as_mut()
            .and_then(|call| call.receiver.try_recv().ok())
        {
            self.admit_model_member(admission);
        }
        let source = self
            .model_members
            .as_ref()
            .and_then(|call| call.error.clone());
        let kind = self
            .operation_budgets
            .get(operation)
            .and_then(|budget| budget.local_failure());
        (source.is_some() || kind.is_some()).then_some(MemberFailure { kind, source })
    }
}
