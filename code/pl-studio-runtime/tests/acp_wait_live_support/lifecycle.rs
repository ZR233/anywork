//! Physical ACP events and independently published park facts can arrive in
//! either order. Only a reconciled logical task may finish the observation.
use pl_studio_runtime::AcpRunId;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    NormalWork,
    RequirePark,
    CancelPark,
}

pub const CONTINUATION_WINDOW: Duration = Duration::from_secs(180);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Running,
    ReconcilingOrigin,
    Registered,
    WaitingForTarget,
    WaitingForAdmission,
    Resuming,
    Finished,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::ReconcilingOrigin => "reconciling_origin",
            Self::Registered => "park_registered_not_armed",
            Self::WaitingForTarget => "park_target_pending",
            Self::WaitingForAdmission => "park_admission_pending",
            Self::Resuming => "resuming",
            Self::Finished => "finished",
        }
    }
}

#[derive(Default)]
pub struct ParkFacts {
    pub registration_seen: bool,
    pub exact_key: bool,
    pub armed: bool,
    pub settled: bool,
    pub revoked: bool,
    pub claimed: bool,
    pub exact_admission: bool,
}

/// Start/complete frames are counted only once; a different extra run is a
/// contract failure, not another logical task.
pub struct Lifecycle {
    pub intent: Intent,
    pub phase: Phase,
    pub expected: Vec<AcpRunId>,
    pub completed: Vec<AcpRunId>,
    total_deadline: Instant,
    continuation_deadline: Option<Instant>,
}

impl Lifecycle {
    pub fn new(intent: Intent, origin: AcpRunId, total_deadline: Instant) -> Self {
        Self {
            intent,
            phase: Phase::Running,
            expected: vec![origin],
            completed: Vec::new(),
            total_deadline,
            continuation_deadline: None,
        }
    }

    pub fn started(&mut self, run: AcpRunId) -> Result<bool, &'static str> {
        let origin = self.expected[0];
        if self.expected.get(1) == Some(&run) {
            return Ok(false);
        }
        if self.intent == Intent::CancelPark
            || self.expected.len() != 1
            || run.instance != origin.instance
            || run.sequence <= origin.sequence
        {
            return Err("host.unexpected_continuation");
        }
        self.expected.push(run);
        Ok(true)
    }

    pub fn complete(&mut self, run: AcpRunId, end_turn: bool) -> Result<bool, &'static str> {
        if self.completed.contains(&run) {
            return Ok(false);
        }
        let index = self.completed.len();
        if self.expected.get(index) != Some(&run) {
            return Err("host.unexpected_completion");
        }
        if !end_turn {
            return Err(if index == 0 {
                "origin did not end normally"
            } else {
                "continuation did not end normally"
            });
        }
        self.completed.push(run);
        Ok(true)
    }

    /// `no_park` is a post-Completed cut with conclusive evidence; absence in an
    /// earlier trace cut is not proof. A registered park takes priority over it.
    pub fn reconcile(
        &mut self,
        now: Instant,
        park: &ParkFacts,
        no_park: bool,
    ) -> Result<(), &'static str> {
        if self.completed.is_empty() {
            return Ok(());
        }
        self.phase = if !park.registration_seen {
            if self.expected.len() == 1 && self.intent == Intent::NormalWork && no_park {
                Phase::Finished
            } else {
                Phase::ReconcilingOrigin
            }
        } else if park.revoked && self.intent != Intent::CancelPark {
            return Err(if park.armed {
                "park revoked before continuation"
            } else {
                "park registered but was not armed"
            });
        } else if !park.exact_key || !park.armed {
            Phase::Registered
        } else if !park.settled || self.intent == Intent::CancelPark {
            Phase::WaitingForTarget
        } else {
            self.continuation_deadline
                .get_or_insert_with(|| (now + CONTINUATION_WINDOW).min(self.total_deadline));
            if self.expected.len() != 2 || !park.claimed || !park.exact_admission {
                Phase::WaitingForAdmission
            } else if self.completed.len() != 2 {
                Phase::Resuming
            } else {
                Phase::Finished
            }
        };
        Ok(())
    }

    pub fn deadline(&self) -> Instant {
        self.continuation_deadline.unwrap_or(self.total_deadline)
    }

    pub fn continuation_expired(&self, now: Instant) -> bool {
        self.continuation_deadline.is_some_and(|end| now >= end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(sequence: u64) -> AcpRunId {
        AcpRunId {
            instance: 7,
            sequence,
        }
    }

    #[test]
    fn normal_origin_reconciles_late_facts_and_starts_budget_only_after_armed_settlement() {
        let start = Instant::now();
        let total = start + Duration::from_secs(500);
        let mut task = Lifecycle::new(Intent::NormalWork, run(4), total);
        assert_eq!(task.complete(run(4), true), Ok(true));
        assert_eq!(task.complete(run(4), true), Ok(false));
        let mut facts = ParkFacts::default();
        assert_eq!(task.reconcile(start, &facts, false), Ok(()));
        assert_eq!(task.phase, Phase::ReconcilingOrigin);
        facts.registration_seen = true;
        facts.exact_key = true;
        assert_eq!(task.reconcile(start, &facts, true), Ok(()));
        assert_eq!(task.phase, Phase::Registered);
        facts.armed = true;
        let late = start + Duration::from_secs(330);
        assert_eq!(task.reconcile(late, &facts, false), Ok(()));
        assert_eq!(task.phase, Phase::WaitingForTarget);
        assert_eq!(task.deadline(), total);
        assert!(!task.continuation_expired(late));
        facts.settled = true;
        assert_eq!(task.reconcile(late, &facts, false), Ok(()));
        assert_eq!(task.phase, Phase::WaitingForAdmission);
        assert_eq!(task.deadline(), total); // 330 + 180 is truncated, never reset.
        assert_eq!(task.started(run(5)), Ok(true));
        assert_eq!(task.started(run(5)), Ok(false));
        assert_eq!(task.started(run(6)), Err("host.unexpected_continuation"));
        assert_eq!(task.complete(run(5), true), Ok(true)); // may precede the admission trace
        assert_eq!(task.reconcile(late, &facts, false), Ok(()));
        assert_eq!(task.phase, Phase::WaitingForAdmission);
        facts.claimed = true;
        facts.exact_admission = true;
        assert_eq!(task.reconcile(late, &facts, false), Ok(()));
        assert_eq!(task.phase, Phase::Finished);
    }

    #[test]
    fn early_settlement_non_park_and_registered_without_arm() {
        let start = Instant::now();
        let total = start + Duration::from_secs(720);
        let mut task = Lifecycle::new(Intent::NormalWork, run(4), total);
        let mut facts = ParkFacts {
            registration_seen: true,
            exact_key: true,
            settled: true,
            ..ParkFacts::default()
        };
        task.reconcile(start, &facts, false).unwrap();
        assert_eq!(task.phase, Phase::Running);
        assert_eq!(task.deadline(), total);
        task.complete(run(4), true).unwrap();
        task.reconcile(start, &facts, false).unwrap();
        assert_eq!(task.deadline(), total);
        facts.revoked = true;
        assert_eq!(
            task.reconcile(start, &facts, false),
            Err("park registered but was not armed")
        );
        facts.revoked = false;
        facts.armed = true;
        task.reconcile(start, &facts, false).unwrap();
        assert_eq!(task.deadline(), start + CONTINUATION_WINDOW);
        assert_eq!(task.phase, Phase::WaitingForAdmission);
        assert!(task.continuation_expired(start + CONTINUATION_WINDOW));

        let mut auto = Lifecycle::new(Intent::NormalWork, run(4), total);
        assert_eq!(auto.complete(run(4), true), Ok(true));
        assert_eq!(auto.reconcile(start, &ParkFacts::default(), true), Ok(()));
        assert_eq!(auto.phase, Phase::Finished);
        let mut cancel = Lifecycle::new(Intent::CancelPark, run(4), total);
        assert_eq!(cancel.started(run(5)), Err("host.unexpected_continuation"));
        assert_eq!(
            cancel.complete(run(4), false),
            Err("origin did not end normally")
        );
    }
}
