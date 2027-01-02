//! One projection of resident work. SDK completion identifies the physical
//! request; the continuation owner decides whether it ended the logical work.

use pl_acp::session::{LocalStop, PromptActivity, Snapshot, schema::StopReason};
use tokio::sync::watch;

use super::AcpResources;
use super::continuation::{ParkActivity, ParkState, ParkStop, ParkStopGuard};
use crate::studio::runtime::acp_business::projection;
use crate::studio::runtime::acp_business::workflow_plan::InteractionActivity;
use crate::{AcpDirectoryActivity, AcpSessionActivity};

pub(super) struct DirectoryActivity {
    pub(super) activity: Option<AcpDirectoryActivity>,
    pub(super) has_work: bool,
    pub(super) requests: Vec<String>,
}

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
        self.project_activity(snapshot, &self.interaction_activity())
    }

    pub(super) fn directory_activity_at(&self, snapshot: &Snapshot) -> DirectoryActivity {
        let interaction = self.interaction_activity();
        let activity = self.project_activity(snapshot, &interaction);
        desktop_projection(snapshot, activity, &interaction)
    }

    fn interaction_activity(&self) -> InteractionActivity {
        self.workflow_plan
            .get()
            .map(|owner| owner.interaction_activity())
            .unwrap_or_default()
    }

    fn project_activity(
        &self,
        snapshot: &Snapshot,
        interaction: &InteractionActivity,
    ) -> AcpSessionActivity {
        project(
            snapshot,
            self.continuation.activity(),
            (interaction.pending.is_some(), interaction.waking),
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

fn desktop_projection(
    snapshot: &Snapshot,
    activity: AcpSessionActivity,
    interaction: &InteractionActivity,
) -> DirectoryActivity {
    use AcpSessionActivity as Activity;

    let mut requests = Vec::new();
    if !matches!(activity, Activity::Idle) {
        requests.extend(
            snapshot
                .pending_permission_ids
                .iter()
                .map(|id| format!("permission:{}:{}", id.instance, id.sequence)),
        );
        if let Some(pending) = &interaction.pending {
            requests.push(format!("interaction:{}", pending.id));
        }
    }
    let has_work = match &activity {
        Activity::Running { .. }
        | Activity::Parked { .. }
        | Activity::Stopping { .. }
        | Activity::Waking => true,
        Activity::WaitingInteraction { parked_run, .. } => {
            // A human gate blocks its own prompt, not an independent park,
            // another running prompt, or an already-answered wake when idle.
            parked_run.is_some()
                || (snapshot.active_run.is_none() && interaction.waking)
                || (snapshot.prompt_activity == Some(PromptActivity::Running)
                    && snapshot.active_run.is_some_and(|run| {
                        interaction
                            .pending
                            .as_ref()
                            .is_some_and(|pending| pending.origin != Some(run))
                    }))
        }
        Activity::Idle
        | Activity::Completed { .. }
        | Activity::Cancelled
        | Activity::Failed { .. } => false,
    };
    DirectoryActivity {
        activity: activity.directory_activity(),
        has_work,
        requests,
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
