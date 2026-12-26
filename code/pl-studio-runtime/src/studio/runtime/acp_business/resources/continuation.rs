//! Ephemeral ACP Host continuations.
//!
//! A park is an intention owned by the resident [`AcpResources`].  It is not a
//! second inbox, a report cache, or a persisted continuation.  The wake driver
//! is the only code allowed to move a park past `Claimed`.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use anyhow::{Result, bail, ensure};
use pl_acp::session::{RunId, schema};
use tokio::sync::watch;

use crate::AcpBusinessFailure;
use crate::studio::runtime::state_cell::StateCell;

pub(crate) type ContinuationFuture<T> =
    Pin<Box<dyn Future<Output = Result<T, AcpBusinessFailure>> + Send>>;

/// The shared Owner's synchronous view of an ACP observation condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContinuationReadiness {
    Pending,
    Ready,
    Actionable,
}

/// The core-owned readiness adapter.  `changes` is a notification channel only;
/// the callback remains the source of truth.
pub(crate) trait ContinuationReadinessSource: Send + Sync {
    fn check(&self) -> ContinuationFuture<ContinuationReadiness>;
    fn changes(&self) -> watch::Receiver<u64>;
}

/// The Host MCP adapter supplies bounded continuation content.  It must not
/// submit an ACP prompt itself; submission remains serialized by the wake
/// driver and the original session owner.
pub(crate) trait ContinuationDelivery: Send + Sync {
    fn content(&self, context: ContinuationContext) -> ContinuationFuture<schema::ContentBlock>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContinuationContext {
    pub(crate) park_id: String,
    pub(crate) condition: String,
    pub(crate) targets: Vec<String>,
    pub(crate) origin: RunId,
    pub(crate) generation: String,
}

#[derive(Clone)]
pub(crate) struct ParkRegistration {
    pub(crate) park_id: String,
    pub(crate) condition: String,
    pub(crate) targets: Vec<String>,
    pub(crate) origin: RunId,
    pub(crate) generation: String,
    pub(crate) readiness: Arc<dyn ContinuationReadinessSource>,
    pub(crate) delivery: Arc<dyn ContinuationDelivery>,
}

impl ParkRegistration {
    pub(super) fn trace(&self, fact: &str, continuation: Option<RunId>) {
        tracing::trace!(
            target: "pl_studio_runtime::acp_host_call_evidence",
            record_json = %serde_json::json!({
                "kind": "acp_wait_fact",
                "version": 1,
                "fact": fact,
                "parkId": self.park_id,
                "generation": self.generation,
                "origin": {"instance": self.origin.instance, "sequence": self.origin.sequence},
                "targets": self.targets,
                "continuation": continuation.map(|run| serde_json::json!({
                    "instance": run.instance,
                    "sequence": run.sequence,
                })),
            }),
            "acp_wait_fact"
        );
    }
}

impl std::fmt::Debug for ParkRegistration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParkRegistration")
            .field("park_id", &self.park_id)
            .field("condition", &self.condition)
            .field("targets", &self.targets)
            .field("origin", &self.origin)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ParkState {
    Registered,
    Armed,
    Claimed,
    Submitted,
    Done,
    Revoked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ParkRegistrationKind {
    Registered,
    Existing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParkRegistrationReceipt {
    pub(crate) kind: ParkRegistrationKind,
    /// The owner-selected identity.  The caller's requested parkId is not
    /// authoritative when an equivalent park is already registered.
    pub(crate) park_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ParkSubmission {
    Accepted,
    Busy,
    Unknown,
    Stale,
}

#[derive(Debug, Clone)]
struct ParkRecord {
    registration: Arc<ParkRegistration>,
    state: ParkState,
    last_error: Option<String>,
    local_stop: Option<ParkStop>,
    /// An interaction may wake first, before this park's condition is ready.
    interaction_run: Option<RunId>,
}

#[derive(Debug, Clone)]
pub(super) enum ParkStop {
    Stopping,
    Cancelled,
    Failed(String),
}

#[derive(Clone)]
pub(in crate::studio::runtime) struct ParkActivity {
    pub(super) origin: RunId,
    pub(super) state: ParkState,
    pub(super) error: Option<String>,
    pub(super) local_stop: Option<ParkStop>,
    pub(super) completion_run: RunId,
}

#[derive(Debug)]
struct Inner {
    park: Option<ParkRecord>,
}

/// The single in-memory owner for one ACP member's park lifecycle.
pub(crate) struct ContinuationOwner {
    inner: StateCell<Inner>,
    changed: watch::Sender<Option<ParkActivity>>,
}

impl Default for ContinuationOwner {
    fn default() -> Self {
        Self {
            inner: StateCell::new(Inner { park: None }),
            changed: watch::channel(None).0,
        }
    }
}

impl ContinuationOwner {
    pub(in crate::studio::runtime) fn changes(&self) -> watch::Receiver<Option<ParkActivity>> {
        self.changed.subscribe()
    }

    pub(crate) fn register(
        &self,
        registration: ParkRegistration,
        expected_generation: &str,
        expected_instance: u64,
    ) -> Result<ParkRegistrationReceipt> {
        validate_registration(&registration, expected_generation, expected_instance)?;
        let mut inner = self.inner.lock();
        if let Some(existing) = &inner.park {
            if equivalent(&existing.registration, &registration) {
                return Ok(ParkRegistrationReceipt {
                    kind: ParkRegistrationKind::Existing,
                    park_id: existing.registration.park_id.clone(),
                });
            }
            if existing.registration.origin == registration.origin {
                bail!("an ACP park cannot be re-registered for the same origin");
            }
        }
        // A terminal park is only a receipt for the old origin.  It must not
        // block an explicit park for a newer origin.  Replacing a live record
        // also invalidates any in-flight callback through its identity check.
        if let Some(previous) = &inner.park
            && !matches!(previous.state, ParkState::Done | ParkState::Revoked)
        {
            previous.registration.trace("parkRevoked", None);
        }
        registration.trace("parkRegistered", None);
        inner.park = Some(ParkRecord {
            registration: Arc::new(registration),
            state: ParkState::Registered,
            last_error: None,
            local_stop: None,
            interaction_run: None,
        });
        self.publish_activity(&inner, true);
        let park_id = inner
            .park
            .as_ref()
            .expect("park installed")
            .registration
            .park_id
            .clone();
        Ok(ParkRegistrationReceipt {
            kind: ParkRegistrationKind::Registered,
            park_id,
        })
    }

    pub(crate) fn revoke(&self) {
        let mut inner = self.inner.lock();
        if let Some(park) = &mut inner.park
            && !matches!(park.state, ParkState::Done | ParkState::Revoked)
        {
            park.state = ParkState::Revoked;
            park.registration.trace("parkRevoked", None);
            self.publish_activity(&inner, true);
        }
    }

    /// Stop addresses the originating run, even after its ACP prompt ended.
    /// A stale run must never revoke the new prompt's continuation.
    pub(super) fn revoke_origin(&self, origin: RunId) -> bool {
        self.stop_origin(origin, ParkStop::Cancelled, true)
    }

    fn stop_origin(&self, origin: RunId, stop: ParkStop, allow_interaction_run: bool) -> bool {
        let mut inner = self.inner.lock();
        let Some(park) = &mut inner.park else {
            return false;
        };
        if (park.registration.origin != origin
            && !(allow_interaction_run && park.interaction_run == Some(origin)))
            || !matches!(
                park.state,
                ParkState::Registered | ParkState::Armed | ParkState::Claimed
            )
        {
            return false;
        }
        park.state = ParkState::Revoked;
        park.local_stop = Some(stop);
        park.registration.trace("parkRevoked", None);
        self.publish_activity(&inner, true);
        true
    }

    /// The park is irrevocably sealed before scope cleanup can block. A
    /// dropped waiter cannot leave a permanently stopping observation.
    pub(super) fn begin_stop(&self, origin: RunId) -> Option<ParkStopGuard<'_>> {
        self.stop_origin(origin, ParkStop::Stopping, false)
            .then_some(ParkStopGuard {
                owner: self,
                origin,
            })
    }

    pub(super) fn activity(&self) -> Option<ParkActivity> {
        self.changed.borrow().clone()
    }

    // Publish the same cut used by the writer without making an observer
    // acquire the continuation StateCell under the SDK state lock.
    fn publish_activity(&self, inner: &Inner, notify: bool) {
        let activity = inner.park.as_ref().map(|park| ParkActivity {
            origin: park.registration.origin,
            state: park.state,
            error: park.last_error.clone(),
            local_stop: park.local_stop.clone(),
            completion_run: park.interaction_run.unwrap_or(park.registration.origin),
        });
        self.changed.send_if_modified(|previous| {
            *previous = activity;
            notify
        });
    }

    pub(super) fn interaction_admitted(&self, run: RunId) {
        let mut inner = self.inner.lock();
        if let Some(park) = &mut inner.park
            && matches!(park.state, ParkState::Armed)
        {
            park.interaction_run = Some(run);
            // The SDK admission itself notifies activity observers.
            self.publish_activity(&inner, false);
        }
    }

    pub(super) fn fail_waiting(&self, message: String) {
        let mut inner = self.inner.lock();
        if let Some(park) = &mut inner.park
            && matches!(park.state, ParkState::Armed)
        {
            park.state = ParkState::Revoked;
            park.last_error = Some(message);
            park.registration.trace("parkRevoked", None);
            self.publish_activity(&inner, true);
        }
    }

    /// Reconciles the exact origin against the current SDK snapshot.  A park
    /// cannot be armed by a newer run or by a stopped/failed origin.
    pub(crate) fn reconcile(&self, snapshot: &pl_acp::session::Snapshot) {
        let mut inner = self.inner.lock();
        let Some(park) = &mut inner.park else {
            return;
        };
        if !matches!(park.state, ParkState::Registered | ParkState::Armed) {
            return;
        }
        let origin = park.interaction_run.unwrap_or(park.registration.origin);
        if snapshot.active_run == Some(origin) {
            return;
        }
        let Some(completed) = snapshot
            .last_completed
            .as_ref()
            .filter(|done| done.run == origin)
        else {
            let newer_completion = snapshot.last_completed.as_ref().is_some_and(|done| {
                done.run.instance == origin.instance && done.run.sequence > origin.sequence
            });
            let newer_active = snapshot.active_run.is_some_and(|run| {
                run.instance == origin.instance && run.sequence > origin.sequence
            });
            if newer_active || newer_completion {
                park.state = ParkState::Revoked;
                park.registration.trace("parkRevoked", None);
                self.publish_activity(&inner, true);
            }
            return;
        };
        let next = if completed.local_stop.is_some()
            || !completed
                .result
                .as_ref()
                .is_ok_and(|response| response.stop_reason == schema::StopReason::EndTurn)
        {
            ParkState::Revoked
        } else {
            ParkState::Armed
        };
        if park.state != next {
            park.state = next;
            park.registration.trace(
                if next == ParkState::Armed {
                    "parkArmed"
                } else {
                    "parkRevoked"
                },
                None,
            );
            self.publish_activity(&inner, true);
        }
    }

    pub(crate) fn candidate(&self) -> Option<Arc<ParkRegistration>> {
        let mut inner = self.inner.lock();
        let registration = {
            let park = inner.park.as_mut()?;
            if park.state != ParkState::Armed {
                return None;
            }
            park.state = ParkState::Claimed;
            park.registration.trace("parkClaimed", None);
            park.registration.clone()
        };
        self.publish_activity(&inner, false);
        Some(registration)
    }

    pub(crate) fn restore_busy(&self, registration: &ParkRegistration) {
        self.set_state(registration, ParkState::Armed, None);
    }

    pub(crate) fn finish(
        &self,
        registration: &ParkRegistration,
        submission: ParkSubmission,
        error: Option<String>,
    ) {
        let state = match submission {
            ParkSubmission::Accepted => ParkState::Done,
            ParkSubmission::Busy => ParkState::Armed,
            ParkSubmission::Unknown => ParkState::Submitted,
            ParkSubmission::Stale => ParkState::Revoked,
        };
        self.set_state(registration, state, error);
    }

    #[cfg(test)]
    fn state(&self) -> Option<(String, ParkState)> {
        self.inner
            .lock()
            .park
            .as_ref()
            .map(|park| (park.registration.park_id.clone(), park.state))
    }

    fn set_state(&self, registration: &ParkRegistration, state: ParkState, error: Option<String>) {
        let mut inner = self.inner.lock();
        let Some(park) = &mut inner.park else {
            return;
        };
        if !equivalent(&park.registration, registration) {
            return;
        }
        if park.state != ParkState::Claimed {
            return;
        }
        park.state = state;
        park.last_error = error;
        match state {
            ParkState::Submitted => park.registration.trace("parkAdmissionUnknown", None),
            ParkState::Revoked => park.registration.trace("parkRevoked", None),
            _ => {}
        }
        // Busy is local to the wake driver, which already waits for the next
        // completion/readiness edge. Do not wake it with its own retry.
        self.publish_activity(&inner, state != ParkState::Armed);
    }

    pub(crate) fn is_claimed(&self, registration: &ParkRegistration) -> bool {
        let inner = self.inner.lock();
        inner.park.as_ref().is_some_and(|park| {
            park.state == ParkState::Claimed && equivalent(&park.registration, registration)
        })
    }
}

pub(super) struct ParkStopGuard<'a> {
    owner: &'a ContinuationOwner,
    origin: RunId,
}

impl ParkStopGuard<'_> {
    pub(super) fn finish(self, result: &Result<(), pl_acp::session::Error>) {
        self.settle(match result {
            Ok(()) => ParkStop::Cancelled,
            Err(error) => ParkStop::Failed(error.to_string()),
        });
    }

    fn settle(&self, stop: ParkStop) {
        let mut inner = self.owner.inner.lock();
        if let Some(park) = &mut inner.park
            && park.registration.origin == self.origin
            && matches!(&park.local_stop, Some(ParkStop::Stopping))
        {
            park.local_stop = Some(stop);
            self.owner.publish_activity(&inner, true);
        }
    }
}

impl Drop for ParkStopGuard<'_> {
    fn drop(&mut self) {
        self.settle(ParkStop::Failed("ACP park stop did not settle".into()));
    }
}

fn validate_registration(
    registration: &ParkRegistration,
    expected_generation: &str,
    expected_instance: u64,
) -> Result<()> {
    ensure!(
        registration.generation == expected_generation,
        "ACP park belongs to a different session generation"
    );
    ensure!(
        registration.origin.instance == expected_instance,
        "ACP park belongs to a different ACP instance"
    );
    ensure!(
        !registration.park_id.is_empty() && registration.park_id.len() <= 128,
        "ACP parkId is empty or too long"
    );
    ensure!(
        !registration.condition.is_empty() && registration.condition.len() <= 256,
        "ACP park condition is empty or too long"
    );
    ensure!(
        registration
            .targets
            .iter()
            .all(|target| !target.is_empty() && target.len() <= 256),
        "ACP park target is empty or too long"
    );
    Ok(())
}

fn equivalent(left: &ParkRegistration, right: &ParkRegistration) -> bool {
    left.condition == right.condition
        && left.targets == right.targets
        && left.origin == right.origin
        && left.generation == right.generation
}

#[cfg(test)]
mod tests {
    use super::super::activity::project;
    use super::*;
    use crate::AcpSessionActivity as Activity;
    use pl_acp::session::{Completed, LocalStop, schema};

    fn registration(origin: RunId) -> ParkRegistration {
        struct Ready(watch::Sender<u64>);
        impl ContinuationReadinessSource for Ready {
            fn check(&self) -> ContinuationFuture<ContinuationReadiness> {
                Box::pin(async { Ok(ContinuationReadiness::Ready) })
            }
            fn changes(&self) -> watch::Receiver<u64> {
                self.0.subscribe()
            }
        }
        struct Delivery;
        impl ContinuationDelivery for Delivery {
            fn content(&self, _: ContinuationContext) -> ContinuationFuture<schema::ContentBlock> {
                Box::pin(async {
                    Ok(schema::ContentBlock::Text(schema::TextContent::new(
                        "continue",
                    )))
                })
            }
        }
        let (sender, _) = watch::channel(0);
        ParkRegistration {
            park_id: "park-1".into(),
            condition: "all".into(),
            targets: vec!["run-ref-1".into()],
            origin,
            generation: "generation-1".into(),
            readiness: Arc::new(Ready(sender)),
            delivery: Arc::new(Delivery),
        }
    }

    fn snapshot(origin: RunId, success: bool) -> pl_acp::session::Snapshot {
        pl_acp::session::Snapshot {
            session_id: None,
            capabilities: Default::default(),
            ready: true,
            resumed_without_history: false,
            closing: false,
            config_pending: false,
            config_options: None,
            legacy_available_models: Vec::new(),
            modes: None,
            active_run: None,
            stopping_run: None,
            prompt_activity: None,
            last_completed: Some(Completed {
                run: origin,
                completion_sequence: 1,
                local_stop: (!success).then_some(LocalStop::User),
                result: Ok(schema::PromptResponse::new(schema::StopReason::EndTurn)),
                summary: String::new(),
                truncated: false,
                text_performance: None,
                successful_prompt_window: None,
            }),
            host_instructions: None,
            observation_gap: None,
            server_info: None,
            auth_methods: Vec::new(),
            latest_usage: None,
            latest_cost: None,
            latest_text_performance: None,
            completed_turns: 1,
            updated_at: None,
        }
    }

    #[test]
    fn request_completion_does_not_end_parked_work_or_an_interposed_interaction() {
        use pl_acp::session::PromptActivity;

        let owner = ContinuationOwner::default();
        let origin = RunId {
            instance: 7,
            sequence: 3,
        };
        let interaction = RunId {
            sequence: 4,
            ..origin
        };
        let continuation = RunId {
            sequence: 5,
            ..origin
        };
        owner
            .register(registration(origin), "generation-1", 7)
            .unwrap();
        let activity = |snapshot: &pl_acp::session::Snapshot, pending| {
            project(snapshot, owner.activity(), (pending, false), false)
        };
        let mut origin_active = snapshot(origin, true);
        origin_active.active_run = Some(origin);
        origin_active.last_completed = None;
        assert_eq!(
            activity(&origin_active, false),
            Activity::Running {
                run: super::super::super::projection::run(origin)
            }
        );
        let origin_complete = snapshot(origin, true);
        let origin_run = super::super::super::projection::run(origin);
        let parked = Activity::Parked { run: origin_run };
        assert_eq!(activity(&origin_complete, false), parked);
        assert_eq!(
            activity(&origin_complete, true),
            Activity::WaitingInteraction {
                prompt_run: None,
                parked_run: Some(origin_run)
            },
        );
        owner.reconcile(&origin_complete);
        owner.interaction_admitted(interaction);
        let interaction_complete = snapshot(interaction, true);
        assert_eq!(activity(&interaction_complete, false), parked);
        owner.reconcile(&interaction_complete);
        let claim = owner.candidate().expect("park still owns following work");
        let mut active = interaction_complete.clone();
        active.active_run = Some(continuation);
        let continuation_run = super::super::super::projection::run(continuation);
        assert_eq!(
            activity(&active, false),
            Activity::Running {
                run: continuation_run
            }
        );
        owner.finish(&claim, ParkSubmission::Accepted, None);
        active.prompt_activity = Some(PromptActivity::Cancelling);
        assert_eq!(
            activity(&active, true),
            Activity::Stopping {
                run: continuation_run
            }
        );
        assert_eq!(
            activity(&snapshot(continuation, false), false),
            Activity::Cancelled
        );
    }

    #[test]
    fn park_admission_error_is_not_the_origin_success() {
        let owner = ContinuationOwner::default();
        let origin = RunId {
            instance: 7,
            sequence: 3,
        };
        owner
            .register(registration(origin), "generation-1", 7)
            .unwrap();
        let completed = snapshot(origin, true);
        owner.reconcile(&completed);
        let claim = owner.candidate().unwrap();
        owner.finish(
            &claim,
            ParkSubmission::Unknown,
            Some("RPC disconnected".into()),
        );
        assert_eq!(
            project(&completed, owner.activity(), (false, false), false),
            Activity::Failed {
                message: "RPC disconnected".into()
            },
        );
        assert!(owner.candidate().is_none());
    }

    #[test]
    fn parks_arm_only_after_normal_origin_completion_and_submit_once() {
        let owner = ContinuationOwner::default();
        let origin = RunId {
            instance: 7,
            sequence: 3,
        };
        let registration = registration(origin);
        let receipt = owner
            .register(registration.clone(), "generation-1", 7)
            .unwrap();
        assert_eq!(receipt.kind, ParkRegistrationKind::Registered);
        let mut changes = owner.changes();
        owner.reconcile(&snapshot(origin, true));
        assert!(changes.has_changed().unwrap());
        changes.borrow_and_update();
        owner.reconcile(&snapshot(origin, true));
        assert!(!changes.has_changed().unwrap());
        assert!(owner.candidate().is_some());
        assert!(!changes.has_changed().unwrap());
        owner.finish(&registration, ParkSubmission::Busy, None);
        assert_eq!(owner.state().unwrap().1, ParkState::Armed);
        assert!(!changes.has_changed().unwrap());
        assert!(owner.candidate().is_some());
        owner.finish(
            &registration,
            ParkSubmission::Unknown,
            Some("uncertain".into()),
        );
        assert_eq!(owner.state().unwrap().1, ParkState::Submitted);
        assert!(owner.candidate().is_none());
    }

    #[test]
    fn stop_only_revokes_the_exact_origin_when_the_sdk_is_idle() {
        let owner = ContinuationOwner::default();
        let origin = RunId {
            instance: 7,
            sequence: 3,
        };
        owner
            .register(registration(origin), "generation-1", 7)
            .unwrap();
        owner.reconcile(&snapshot(origin, true));
        assert!(!owner.revoke_origin(RunId {
            sequence: 2,
            ..origin
        }));
        assert_eq!(owner.state().unwrap().1, ParkState::Armed);
        assert!(owner.revoke_origin(origin));
        assert!(owner.candidate().is_none());
    }

    #[test]
    fn failed_origin_and_new_run_revoke_without_revival() {
        let owner = ContinuationOwner::default();
        let origin = RunId {
            instance: 7,
            sequence: 3,
        };
        let registration = registration(origin);
        owner
            .register(registration.clone(), "generation-1", 7)
            .unwrap();
        owner.reconcile(&snapshot(origin, false));
        assert_eq!(owner.state().unwrap().1, ParkState::Revoked);
        assert!(owner.candidate().is_none());

        let owner = ContinuationOwner::default();
        owner
            .register(registration.clone(), "generation-1", 7)
            .unwrap();
        let mut newer = snapshot(origin, true);
        newer.last_completed = None;
        newer.active_run = Some(RunId {
            instance: 7,
            sequence: 4,
        });
        owner.reconcile(&newer);
        assert_eq!(owner.state().unwrap().1, ParkState::Revoked);
    }

    #[test]
    fn only_end_turn_arms_and_revocation_wins_over_late_submission() {
        let origin = RunId {
            instance: 7,
            sequence: 3,
        };
        let registration = registration(origin);
        let owner = ContinuationOwner::default();
        owner
            .register(registration.clone(), "generation-1", 7)
            .unwrap();
        let mut refusal = snapshot(origin, true);
        refusal.last_completed.as_mut().unwrap().result =
            Ok(schema::PromptResponse::new(schema::StopReason::Refusal));
        owner.reconcile(&refusal);
        assert_eq!(owner.state().unwrap().1, ParkState::Revoked);
        assert!(owner.candidate().is_none());

        let owner = ContinuationOwner::default();
        owner
            .register(registration.clone(), "generation-1", 7)
            .unwrap();
        owner.reconcile(&snapshot(origin, true));
        assert!(owner.candidate().is_some());
        owner.revoke();
        owner.finish(&registration, ParkSubmission::Accepted, None);
        assert_eq!(owner.state().unwrap().1, ParkState::Revoked);
    }

    #[test]
    fn equivalent_registration_is_idempotent_but_different_condition_is_rejected() {
        let owner = ContinuationOwner::default();
        let origin = RunId {
            instance: 7,
            sequence: 3,
        };
        let first = registration(origin);
        let receipt = owner.register(first.clone(), "generation-1", 7).unwrap();
        assert_eq!(receipt.kind, ParkRegistrationKind::Registered);
        let mut equivalent_request = first.clone();
        equivalent_request.park_id = "new-request-id".into();
        let receipt = owner
            .register(equivalent_request, "generation-1", 7)
            .unwrap();
        assert_eq!(receipt.kind, ParkRegistrationKind::Existing);
        assert_eq!(receipt.park_id, "park-1");
        let mut different = registration(origin);
        different.condition = "any".into();
        assert!(owner.register(different, "generation-1", 7).is_err());
        owner.finish(&first, ParkSubmission::Unknown, Some("uncertain".into()));
        let new_origin = RunId {
            instance: 7,
            sequence: 4,
        };
        let mut next = registration(new_origin);
        next.park_id = "new-origin-id".into();
        let receipt = owner.register(next, "generation-1", 7).unwrap();
        assert_eq!(receipt.kind, ParkRegistrationKind::Registered);
        assert_eq!(receipt.park_id, "new-origin-id");
    }
}
