//! One projection of resident work. SDK completion identifies the physical
//! request; the continuation owner decides whether it ended the logical work.

use pl_acp::session::{LocalStop, PromptActivity, Snapshot, schema::StopReason};
use tokio::sync::watch;

use super::AcpResources;
use super::continuation::{ParkActivity, ParkState, ParkStop, ParkStopGuard};
use crate::AcpSessionActivity;
use crate::studio::runtime::acp_business::projection;

impl AcpResources {
    /// Read the physical SDK state and logical work at the same cut. Missing
    /// sessions must stay unavailable, not become an idle, writable member.
    pub(crate) fn collaboration_snapshot(&self) -> anyhow::Result<(Snapshot, AcpSessionActivity)> {
        Ok(self
            .session()?
            .snapshot_with(|snapshot| self.activity_at(snapshot)))
    }

    /// A parked prompt can outlive its physical completion. Only its exact
    /// origin qualifies; a live interaction prompt takes precedence.
    pub(crate) fn interrupt_target(
        activity: &AcpSessionActivity,
    ) -> Option<pl_acp::session::RunId> {
        use AcpSessionActivity as Activity;
        let run = match activity {
            Activity::Running { run } | Activity::Parked { run } => *run,
            Activity::WaitingInteraction {
                prompt_run,
                parked_run,
            } => (*prompt_run).or(*parked_run)?,
            Activity::Idle
            | Activity::Waking
            | Activity::Stopping { .. }
            | Activity::Completed { .. }
            | Activity::Cancelled
            | Activity::Failed { .. } => return None,
        };
        Some(pl_acp::session::RunId {
            instance: run.instance,
            sequence: run.sequence,
        })
    }

    pub(in crate::studio::runtime::acp_business) fn read_activity(&self) -> AcpSessionActivity {
        self.session().map_or_else(
            |_| AcpSessionActivity::Idle,
            |session| {
                session
                    .snapshot_with(|snapshot| self.activity_at(snapshot))
                    .1
            },
        )
    }

    pub(in crate::studio::runtime::acp_business) fn activity_at(
        &self,
        snapshot: &Snapshot,
    ) -> AcpSessionActivity {
        let interaction = self
            .workflow_plan
            .get()
            .map(|owner| owner.interaction_activity());
        project(
            snapshot,
            self.continuation.activity(),
            interaction.unwrap_or_default(),
            self.cancellation.is_cancelled(),
        )
    }

    pub(in crate::studio::runtime::acp_business) fn subscribe_activity(
        &self,
    ) -> watch::Receiver<()> {
        self.activity_updates.subscribe()
    }

    pub(super) fn begin_park_stop(&self, run: pl_acp::session::RunId) -> Option<ParkStopGuard<'_>> {
        let session = self.session().ok()?;
        session
            .snapshot_with(|snapshot| {
                let activity = self.activity_at(snapshot);
                (snapshot.active_run.is_none() && Self::interrupt_target(&activity) == Some(run))
                    .then(|| self.continuation.begin_stop(run))
                    .flatten()
            })
            .1
    }
}

pub(super) fn project(
    snapshot: &Snapshot,
    park: Option<ParkActivity>,
    interaction: (bool, bool),
    closing: bool,
) -> AcpSessionActivity {
    use AcpSessionActivity as Activity;
    if !snapshot.ready || snapshot.closing || closing {
        return Activity::Idle;
    }
    if let Some(stopping) = snapshot.stopping_run.or_else(|| {
        snapshot
            .active_run
            .filter(|_| snapshot.prompt_activity == Some(PromptActivity::Cancelling))
    }) {
        return Activity::Stopping {
            run: projection::run(stopping),
        };
    }
    let completed = snapshot.last_completed.as_ref();
    let park = park.filter(|park| {
        completed.is_some_and(|done| {
            done.run == park.completion_run
                && done.local_stop.is_none()
                && done
                    .result
                    .as_ref()
                    .is_ok_and(|response| response.stop_reason == StopReason::EndTurn)
        })
    });
    if snapshot.active_run.is_none()
        && let Some(park) = &park
        && matches!(&park.local_stop, Some(ParkStop::Stopping))
    {
        return Activity::Stopping {
            run: projection::run(park.origin),
        };
    }
    let waiting = park.as_ref().filter(|park| {
        matches!(
            park.state,
            ParkState::Registered | ParkState::Armed | ParkState::Claimed
        )
    });
    if interaction.0 || snapshot.prompt_activity == Some(PromptActivity::WaitingInteraction) {
        return Activity::WaitingInteraction {
            prompt_run: snapshot.active_run.map(projection::run),
            parked_run: waiting.map(|park| projection::run(park.origin)),
        };
    }
    if let Some(run) = snapshot.active_run {
        return Activity::Running {
            run: projection::run(run),
        };
    }
    // Registered is enough here: an exact successful origin must not flash
    // Completed while the independent wake driver is about to arm the park.
    if let Some(park) = waiting {
        return Activity::Parked {
            run: projection::run(park.origin),
        };
    }
    if interaction.1 {
        return Activity::Waking;
    }
    if let Some(park) = park {
        if let Some(stop) = park.local_stop {
            return match stop {
                ParkStop::Stopping => Activity::Stopping {
                    run: projection::run(park.origin),
                },
                ParkStop::Cancelled => Activity::Cancelled,
                ParkStop::Failed(message) => Activity::Failed { message },
            };
        }
        if let Some(message) = park.error {
            return Activity::Failed { message };
        }
    }
    let Some(completed) = completed else {
        return Activity::Idle;
    };
    let response = match &completed.result {
        Ok(response) => response,
        Err(error) => {
            return Activity::Failed {
                message: projection::failure(error.clone().into()).message,
            };
        }
    };
    match completed.local_stop {
        Some(LocalStop::User) => Activity::Cancelled,
        Some(LocalStop::Replacement | LocalStop::Closing) => Activity::Idle,
        None if response.stop_reason == StopReason::Cancelled => Activity::Cancelled,
        None => Activity::Completed {
            stop_reason: projection::stop_reason_label(response.stop_reason),
        },
    }
}
