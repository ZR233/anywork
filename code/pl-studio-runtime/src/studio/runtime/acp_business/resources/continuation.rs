//! Ephemeral ACP Host continuations.
//!
//! A park is an intention owned by the resident [`AcpResources`].  It is not a
//! second inbox, a report cache, or a persisted continuation.  The wake driver
//! is the only code allowed to move a park past `Claimed`.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use anyhow::{Result, bail, ensure};
use pl_acp::session::{RunId, schema};
use tokio::sync::watch;

use crate::AcpBusinessFailure;

pub(super) type ContinuationFuture<T> =
    Pin<Box<dyn Future<Output = Result<T, AcpBusinessFailure>> + Send>>;

/// The shared Owner's synchronous view of an ACP observation condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // The Host MCP adapter constructs these through the bridge.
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // Kept for the stale-origin adapter result.
pub(crate) enum ParkRevokeReason {
    Stop,
    UserInput,
    Close,
    Stale,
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
}

#[derive(Debug)]
struct Inner {
    park: Option<ParkRecord>,
    version: u64,
}

/// The single in-memory owner for one ACP member's park lifecycle.
pub(crate) struct ContinuationOwner {
    inner: Mutex<Inner>,
    changed: watch::Sender<u64>,
}

impl Default for ContinuationOwner {
    fn default() -> Self {
        let (changed, _) = watch::channel(0);
        Self {
            inner: Mutex::new(Inner {
                park: None,
                version: 0,
            }),
            changed,
        }
    }
}

impl ContinuationOwner {
    pub(crate) fn changes(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub(crate) fn readiness_changes(&self) -> Option<watch::Receiver<u64>> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .park
            .as_ref()
            .map(|park| park.registration.readiness.changes())
    }

    pub(crate) fn register(
        &self,
        registration: ParkRegistration,
        expected_generation: &str,
        expected_instance: u64,
    ) -> Result<ParkRegistrationKind> {
        validate_registration(&registration, expected_generation, expected_instance)?;
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = &inner.park {
            if equivalent(&existing.registration, &registration) {
                return Ok(ParkRegistrationKind::Existing);
            }
            bail!("an ACP park is already registered for this instance");
        }
        inner.park = Some(ParkRecord {
            registration: Arc::new(registration),
            state: ParkState::Registered,
            last_error: None,
        });
        bump(&mut inner, &self.changed);
        Ok(ParkRegistrationKind::Registered)
    }

    pub(crate) fn revoke(&self, _reason: ParkRevokeReason) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(park) = &mut inner.park
            && !matches!(park.state, ParkState::Done | ParkState::Revoked)
        {
            park.state = ParkState::Revoked;
            bump(&mut inner, &self.changed);
        }
    }

    /// Reconciles the exact origin against the current SDK snapshot.  A park
    /// cannot be armed by a newer run or by a stopped/failed origin.
    pub(crate) fn reconcile(&self, snapshot: &pl_acp::session::Snapshot) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(park) = &mut inner.park else {
            return;
        };
        if !matches!(park.state, ParkState::Registered | ParkState::Armed) {
            return;
        }
        let origin = park.registration.origin;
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
            if snapshot.active_run.is_some_and(|run| run != origin) || newer_completion {
                park.state = ParkState::Revoked;
                bump(&mut inner, &self.changed);
            }
            return;
        };
        let next = if completed.local_stop.is_some() || completed.result.is_err() {
            ParkState::Revoked
        } else {
            ParkState::Armed
        };
        if park.state != next {
            park.state = next;
            bump(&mut inner, &self.changed);
        }
    }

    pub(crate) fn candidate(&self) -> Option<Arc<ParkRegistration>> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let registration = {
            let park = inner.park.as_mut()?;
            if park.state != ParkState::Armed {
                return None;
            }
            park.state = ParkState::Claimed;
            park.registration.clone()
        };
        bump(&mut inner, &self.changed);
        Some(registration)
    }

    pub(crate) fn restore_busy(&self, park_id: &str) {
        self.set_state(park_id, ParkState::Armed, None);
    }

    pub(crate) fn finish(&self, park_id: &str, submission: ParkSubmission, error: Option<String>) {
        let state = match submission {
            ParkSubmission::Accepted => ParkState::Done,
            ParkSubmission::Busy => ParkState::Armed,
            ParkSubmission::Unknown => ParkState::Submitted,
            ParkSubmission::Stale => ParkState::Revoked,
        };
        self.set_state(park_id, state, error);
    }

    pub(crate) fn state(&self) -> Option<(String, ParkState)> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .park
            .as_ref()
            .map(|park| (park.registration.park_id.clone(), park.state))
    }

    fn set_state(&self, park_id: &str, state: ParkState, error: Option<String>) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(park) = &mut inner.park else {
            return;
        };
        if park.registration.park_id != park_id {
            return;
        }
        park.state = state;
        park.last_error = error;
        bump(&mut inner, &self.changed);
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
    left.park_id == right.park_id
        && left.condition == right.condition
        && left.targets == right.targets
        && left.origin == right.origin
        && left.generation == right.generation
}

fn bump(inner: &mut Inner, changed: &watch::Sender<u64>) {
    inner.version = inner.version.wrapping_add(1);
    changed.send_replace(inner.version);
}

#[cfg(test)]
mod tests {
    use super::*;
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
            modes: None,
            active_run: None,
            stopping_run: None,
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
    fn parks_arm_only_after_normal_origin_completion_and_submit_once() {
        let owner = ContinuationOwner::default();
        let origin = RunId {
            instance: 7,
            sequence: 3,
        };
        assert_eq!(
            owner
                .register(registration(origin), "generation-1", 7)
                .unwrap(),
            ParkRegistrationKind::Registered
        );
        let mut changes = owner.changes();
        owner.reconcile(&snapshot(origin, true));
        assert!(changes.has_changed().unwrap());
        changes.borrow_and_update();
        owner.reconcile(&snapshot(origin, true));
        assert!(!changes.has_changed().unwrap());
        assert!(owner.candidate().is_some());
        owner.finish("park-1", ParkSubmission::Busy, None);
        assert_eq!(owner.state().unwrap().1, ParkState::Armed);
        assert!(owner.candidate().is_some());
        owner.finish("park-1", ParkSubmission::Unknown, Some("uncertain".into()));
        assert_eq!(owner.state().unwrap().1, ParkState::Submitted);
        assert!(owner.candidate().is_none());
    }

    #[test]
    fn failed_origin_and_new_run_revoke_without_revival() {
        let owner = ContinuationOwner::default();
        let origin = RunId {
            instance: 7,
            sequence: 3,
        };
        owner
            .register(registration(origin), "generation-1", 7)
            .unwrap();
        owner.reconcile(&snapshot(origin, false));
        assert_eq!(owner.state().unwrap().1, ParkState::Revoked);
        assert!(owner.candidate().is_none());

        let owner = ContinuationOwner::default();
        owner
            .register(registration(origin), "generation-1", 7)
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
    fn equivalent_registration_is_idempotent_but_different_condition_is_rejected() {
        let owner = ContinuationOwner::default();
        let origin = RunId {
            instance: 7,
            sequence: 3,
        };
        let first = registration(origin);
        assert_eq!(
            owner.register(first.clone(), "generation-1", 7).unwrap(),
            ParkRegistrationKind::Registered
        );
        assert_eq!(
            owner.register(first, "generation-1", 7).unwrap(),
            ParkRegistrationKind::Existing
        );
        let mut different = registration(origin);
        different.condition = "any".into();
        assert!(owner.register(different, "generation-1", 7).is_err());
    }
}
