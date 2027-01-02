//! Durable business interactions owned by the original ACP session.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Weak};

use anyhow::{Context, Result, ensure};
use pl_acp::session::{Error as SessionError, RunId};
use pl_tool_plan::{
    Plan, PlanActor, PlanRecord, PlanState, PlanTransitionArgs, PlanTransitionOutcome,
};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::{
    AcpPlanToolContext, AcpWorkflowPlanOwner, AcpWorkflowStateInner, PlanPublication,
    PreparedRecord, apply_plan_transition, write_plan,
};
use crate::protocol::{AcpHostInteractionAnswer, AcpPendingInteraction};
use crate::studio::runtime::state_cell::StateCell;
use crate::{
    InteractionCommand, InteractionRequest, InteractionScope, ResolveUserInput, UserInputAnswer,
};

const MAX_INTERACTIONS: usize = 32;

// Keep the Plan fields at the top level so legacy files remain readable. The same atomic
// replace commits a Plan revision and its interaction, including the user's decision.
#[derive(Default, Serialize, Deserialize)]
pub(super) struct PersistedAcpPlan {
    #[serde(flatten)]
    pub plan: PlanRecord,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interactions: Vec<InteractionRecord>,
}

impl PersistedAcpPlan {
    pub async fn load(path: &Path, thread_id: &str, is_root: bool) -> Result<Self> {
        let bytes = match tokio::fs::read(path).await {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("read ACP plan state `{}`", path.display()));
            }
        };
        let state: Self = serde_json::from_slice(&bytes)
            .with_context(|| format!("decode ACP plan state `{}`", path.display()))?;
        Plan::from_record(state.plan.clone())
            .map_err(|error| anyhow::anyhow!("invalid persisted ACP plan: {error}"))?;
        ensure!(
            state.interactions.len() <= MAX_INTERACTIONS,
            "too many persisted ACP interactions"
        );
        let mut ids = HashSet::new();
        for (index, record) in state.interactions.iter().enumerate() {
            ensure!(
                is_root && record.thread_id == thread_id && ids.insert(record.id()),
                "invalid persisted ACP interaction owner or identity"
            );
            if record.is_pending() {
                ensure!(
                    index + 1 == state.interactions.len() && record.matches_plan(&state.plan),
                    "invalid persisted ACP pending interaction or Plan revision"
                );
            }
        }
        Ok(state)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct InteractionRecord {
    pub(super) view: AcpPendingInteraction,
    thread_id: String,
    tool_id: String,
    argument_hash: String,
    // A live run cannot survive a cold reopen. Its persisted receipt remains
    // discoverable by ID, even after this in-memory deduplication scope ends.
    #[serde(skip)]
    origin_run: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_version: Option<PlanVersion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resolution: Option<Resolution>,
    /// Session tools only replay decisions made by this resident owner.
    #[serde(skip)]
    terminal_in_residence: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    wake_pending: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PlanVersion {
    revision: u64,
    document_hash: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(
    tag = "decision",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Resolution {
    Answered {
        answers: BTreeMap<String, UserInputAnswer>,
    },
    Approved {
        plan_revision: u64,
    },
    RevisionRequested {
        feedback: String,
        plan_revision: u64,
    },
    Cancelled {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plan_revision: Option<u64>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::studio::runtime) enum InteractionStatus {
    Pending,
    Resolved,
    Cancelled,
    NotFound,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::studio::runtime) struct InteractionReply {
    #[serde(skip_serializing_if = "Option::is_none")]
    interaction_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    kind: Option<&'static str>,
    status: InteractionStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    submitted_plan_revision: Option<u64>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    resolution: Option<Resolution>,
    #[serde(skip)]
    first_acceptance: bool,
}

/// Metadata for finding the original receipt without pulling answers into a listing or cache.
pub(in crate::studio::runtime) struct InteractionReceiptSummary {
    pub interaction_id: String,
    pub tool_id: String,
    pub status: InteractionStatus,
}

impl InteractionReply {
    fn missing(id: Option<String>) -> Self {
        Self {
            interaction_id: id,
            kind: None,
            status: InteractionStatus::NotFound,
            submitted_plan_revision: None,
            resolution: None,
            first_acceptance: false,
        }
    }

    pub(in crate::studio::runtime) fn into_parts(
        self,
    ) -> serde_json::Result<(serde_json::Value, Option<String>)> {
        let accepted = self
            .interaction_id
            .clone()
            .filter(|_| self.first_acceptance);
        Ok((serde_json::to_value(self)?, accepted))
    }

    pub(in crate::studio::runtime) fn status(&self) -> InteractionStatus {
        self.status
    }
}

pub(in crate::studio::runtime) enum PlanToolReply {
    Transition(Box<PlanTransitionOutcome>),
    Interaction(InteractionReply),
}

impl PlanToolReply {
    pub(in crate::studio::runtime) fn interaction_status(&self) -> Option<InteractionStatus> {
        match self {
            Self::Transition(_) => None,
            Self::Interaction(reply) => Some(reply.status()),
        }
    }

    pub(in crate::studio::runtime) fn into_parts(
        self,
    ) -> serde_json::Result<(serde_json::Value, Option<String>)> {
        match self {
            Self::Transition(result) => Ok((serde_json::to_value(result)?, None)),
            Self::Interaction(reply) => reply.into_parts(),
        }
    }
}

impl InteractionRecord {
    fn new(
        view: AcpPendingInteraction,
        thread_id: String,
        tool_id: String,
        argument_hash: String,
    ) -> Self {
        Self {
            view,
            thread_id,
            tool_id,
            argument_hash,
            origin_run: None,
            plan_version: None,
            resolution: None,
            terminal_in_residence: false,
            wake_pending: false,
        }
    }

    fn id(&self) -> &str {
        match &self.view {
            AcpPendingInteraction::Question { id, .. }
            | AcpPendingInteraction::PlanConfirmation { id } => id,
        }
    }

    pub fn is_pending(&self) -> bool {
        matches!(self.status(), InteractionStatus::Pending)
    }

    fn status(&self) -> InteractionStatus {
        match self.resolution {
            None => InteractionStatus::Pending,
            Some(Resolution::Cancelled { .. }) => InteractionStatus::Cancelled,
            Some(_) => InteractionStatus::Resolved,
        }
    }

    fn matches_plan(&self, plan: &PlanRecord) -> bool {
        match &self.view {
            AcpPendingInteraction::Question { .. } => self.plan_version.is_none(),
            AcpPendingInteraction::PlanConfirmation { .. } => {
                self.plan_version.as_ref().is_some_and(|version| {
                    plan.state == PlanState::AwaitingConfirmation
                        && plan.revision == version.revision
                        && plan
                            .document
                            .as_ref()
                            .is_some_and(|document| document.hash == version.document_hash)
                })
            }
        }
    }

    fn needs_wake(&self, plan: &PlanRecord) -> bool {
        let decision_revision = match &self.resolution {
            Some(
                Resolution::Approved { plan_revision }
                | Resolution::RevisionRequested { plan_revision, .. },
            ) => Some(*plan_revision),
            Some(Resolution::Cancelled { plan_revision }) => *plan_revision,
            _ => None,
        };
        self.wake_pending && decision_revision.is_none_or(|revision| revision == plan.revision)
    }

    fn reply(&self, first_acceptance: bool) -> InteractionReply {
        let resolution = self.resolution.clone();
        let kind = match self.view {
            AcpPendingInteraction::Question { .. } => "question",
            AcpPendingInteraction::PlanConfirmation { .. } => "planConfirmation",
        };
        InteractionReply {
            interaction_id: Some(self.id().into()),
            kind: Some(kind),
            status: self.status(),
            submitted_plan_revision: self.plan_version.as_ref().map(|version| version.revision),
            resolution,
            first_acceptance,
        }
    }

    fn matches_request(&self, thread: &str, tool: &str, argument_hash: &str) -> bool {
        self.thread_id == thread && self.tool_id == tool && self.argument_hash == argument_hash
    }

    fn summary(&self) -> InteractionReceiptSummary {
        InteractionReceiptSummary {
            interaction_id: self.id().into(),
            tool_id: self.tool_id.clone(),
            status: self.status(),
        }
    }

    pub fn withdraw(&mut self, plan_revision: u64) {
        self.resolution = Some(Resolution::Cancelled {
            plan_revision: Some(plan_revision),
        });
        self.terminal_in_residence = true;
    }

    fn matches_answer(&self, answer: &AcpHostInteractionAnswer) -> bool {
        match (&self.resolution, answer) {
            (Some(Resolution::Cancelled { .. }), AcpHostInteractionAnswer::Cancel)
            | (Some(Resolution::Approved { .. }), AcpHostInteractionAnswer::ApprovePlan) => true,
            (
                Some(Resolution::RevisionRequested { feedback, .. }),
                AcpHostInteractionAnswer::RevisePlan { feedback: retried },
            ) => feedback == retried.trim(),
            (
                Some(Resolution::Answered { answers }),
                AcpHostInteractionAnswer::Question { answers: retried },
            ) => {
                retried.len() == answers.len()
                    && answers
                        .iter()
                        .all(|(id, answer)| retried.get(id) == Some(answer))
            }
            _ => false,
        }
    }

    fn record_answers(
        &mut self,
        questions: &[crate::UserQuestion],
        answers: HashMap<String, UserInputAnswer>,
    ) -> Result<Resolution> {
        ensure!(!answers.is_empty(), "Answers are empty");
        ensure!(
            answers
                .keys()
                .all(|id| questions.iter().any(|question| question.id == *id)),
            "Answers contain an unknown question"
        );
        // Use the same typed user-input transition as the Native owner.
        let request = InteractionRequest::user_input(
            self.id(),
            InteractionScope {
                thread_id: self.thread_id.clone(),
                turn_id: self.id().into(),
                tool_id: Some(self.tool_id.clone()),
                item_id: None,
                agent_path: None,
                purpose: Default::default(),
            },
            questions.to_vec(),
            0,
        );
        let now = crate::studio::unix_seconds();
        request.decide(InteractionCommand::ResolveUserInput(ResolveUserInput {
            interaction_id: self.id().into(),
            expected_revision: request.revision,
            operation_id: self.id().into(),
            resolved_at: now,
            answers: answers.clone(),
        }))?;
        Ok(Resolution::Answered {
            answers: answers.into_iter().collect(),
        })
    }
}

pub(super) struct WakeClaim {
    id: String,
    sending: bool,
    known_unsent: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::studio::runtime::acp_business) struct InteractionActivity {
    pub(in crate::studio::runtime::acp_business) pending: Option<PendingInteractionActivity>,
    pub(in crate::studio::runtime::acp_business) waking: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::studio::runtime::acp_business) struct PendingInteractionActivity {
    pub(in crate::studio::runtime::acp_business) id: Arc<str>,
    pub(in crate::studio::runtime::acp_business) origin: Option<RunId>,
}

impl AcpWorkflowPlanOwner {
    #[cfg(all(test, target_os = "linux"))]
    pub(in crate::studio::runtime) async fn ask_user(
        &self,
        id: String,
        questions: Vec<crate::UserQuestion>,
        tool_id: String,
        argument_hash: String,
        caller: &CancellationToken,
    ) -> Result<InteractionReply> {
        let origin = self.capture_interaction_run().await?;
        self.ask_user_for_run(id, questions, tool_id, argument_hash, caller, &origin)
            .await
    }

    pub(in crate::studio::runtime) async fn ask_user_for_run(
        &self,
        id: String,
        questions: Vec<crate::UserQuestion>,
        tool_id: String,
        argument_hash: String,
        caller: &CancellationToken,
        origin: &AcpInteractionRun,
    ) -> Result<InteractionReply> {
        ensure!(
            self.is_root,
            "Only the ACP root session can request user input"
        );
        let origin = self.qualify_tool_run(origin)?;
        ensure!(
            !questions
                .iter()
                .any(|question| question.id == crate::AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID),
            "The Plan confirmation question ID is reserved"
        );
        let mut record = InteractionRecord::new(
            AcpPendingInteraction::Question { id, questions },
            self.thread_id.clone(),
            tool_id,
            argument_hash,
        );
        record.origin_run = origin.run_id();
        let modes = self.thread_modes.snapshot();
        let caller = caller.clone();
        self.commit_record(move |guard| {
            if let Some(reply) = origin.check(guard, &record, &caller)? {
                return Ok(PreparedRecord::Ready(reply));
            }
            let reply = record.reply(true);
            let interactions = append(guard, record)?;
            write_plan(
                guard.workflow.as_ref(),
                guard.plan.clone(),
                interactions,
                &modes,
                PlanPublication::Snapshot,
                reply,
            )
        })
        .await
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(in crate::studio::runtime) async fn transition_from_tool(
        &self,
        args: PlanTransitionArgs,
        context: AcpPlanToolContext,
        caller: &CancellationToken,
        allow_confirmation: bool,
        tool_id: String,
        argument_hash: String,
    ) -> Result<PlanToolReply> {
        let origin = self.capture_interaction_run().await?;
        let confirmation = if allow_confirmation {
            AcpPlanConfirmation::Enabled(&origin)
        } else {
            AcpPlanConfirmation::Disabled(&origin)
        };
        self.transition_from_tool_for_run(
            args,
            context,
            caller,
            confirmation,
            tool_id,
            argument_hash,
        )
        .await
    }

    pub(in crate::studio::runtime) async fn transition_from_tool_for_run(
        &self,
        args: PlanTransitionArgs,
        context: AcpPlanToolContext,
        caller: &CancellationToken,
        confirmation: AcpPlanConfirmation<'_>,
        tool_id: String,
        argument_hash: String,
    ) -> Result<PlanToolReply> {
        ensure!(
            !matches!(
                args.target_state,
                PlanState::Approved | PlanState::RevisionRequested
            ),
            "Plan approval and revision require a user decision"
        );
        ensure!(!args.force, "ACP Plan transitions do not support force");
        let (origin, confirm) = match confirmation {
            AcpPlanConfirmation::Disabled(origin) => (origin, false),
            AcpPlanConfirmation::Enabled(origin) => {
                (origin, args.target_state == PlanState::AwaitingConfirmation)
            }
        };
        let origin = self.qualify_tool_run(origin)?;
        let caller = caller.clone();
        if !confirm {
            let outcome = self
                .transition_agent_plan_for_run(args, context, origin, caller)
                .await?;
            return Ok(PlanToolReply::Transition(Box::new(outcome)));
        }
        ensure!(
            self.is_root,
            "Only the ACP root session can request Plan confirmation"
        );
        let mut record = InteractionRecord::new(
            AcpPendingInteraction::PlanConfirmation {
                id: context.call_id.clone(),
            },
            self.thread_id.clone(),
            tool_id,
            argument_hash,
        );
        record.origin_run = origin.run_id();
        let modes = self.thread_modes.snapshot();
        self.commit_record(move |guard| {
            if let Some(reply) = origin.check(guard, &record, &caller)? {
                return Ok(PreparedRecord::Ready(PlanToolReply::Interaction(reply)));
            }
            let (plan, outcome) = apply_plan_transition(
                &guard.plan,
                args,
                context.call_id,
                PlanActor::Agent,
                context.now_ms,
            )?;
            if !outcome.accepted || outcome.replayed {
                return Ok(PreparedRecord::Ready(PlanToolReply::Transition(Box::new(
                    outcome,
                ))));
            }
            record.plan_version = Some(PlanVersion {
                revision: plan.revision,
                document_hash: plan
                    .document
                    .as_ref()
                    .context("Submitted ACP Plan has no document")?
                    .hash
                    .clone(),
            });
            let reply = PlanToolReply::Interaction(record.reply(true));
            let interactions = append(guard, record)?;
            write_plan(
                guard.workflow.as_ref(),
                plan,
                interactions,
                &modes,
                PlanPublication::Snapshot,
                reply,
            )
        })
        .await
    }

    /// Capture the original SDK run and input lifetime before handing work to the registry.
    pub(in crate::studio::runtime) async fn capture_interaction_run(
        &self,
    ) -> Result<AcpInteractionRun> {
        let session = self.session.get().context("ACP session is unavailable")?;
        let run = session.snapshot().await?.active_run;
        let lifetime = session
            .active_prompt_input()
            .map(|input| input.cancellation().clone());
        // Run IDs never repeat. Matching snapshots prove the lifetime came from this run.
        // If the boundary moved, keep the original run ID for replay and discard the input.
        let lifetime = if run == session.snapshot().await?.active_run {
            lifetime
        } else {
            Err(SessionError::Stale)
        };
        Ok(AcpInteractionRun {
            owner: Arc::downgrade(&self.inner),
            run,
            lifetime,
        })
    }

    fn qualify_tool_run(&self, origin: &AcpInteractionRun) -> Result<AcpInteractionRun> {
        ensure!(
            origin.owner.ptr_eq(&Arc::downgrade(&self.inner)),
            "ACP interaction admission belongs to a different session owner"
        );
        Ok(origin.clone())
    }

    /// Read the decision without settling a reminder. Neither MCP nor IPC
    /// acknowledges that an external agent received this particular result.
    pub(in crate::studio::runtime) fn interaction_status(
        &self,
        id: Option<String>,
        resumed: Option<(String, String)>,
        cancellation: &CancellationToken,
    ) -> Result<InteractionReply> {
        self.read_interaction_receipt(id.as_deref(), resumed, cancellation)
            .map(|reply| reply.unwrap_or_else(|| InteractionReply::missing(id)))
    }

    /// Lists original receipts newest first. Answers are read individually through this owner.
    pub(in crate::studio::runtime) async fn list_interaction_receipts(
        &self,
    ) -> Result<Vec<InteractionReceiptSummary>> {
        self.repair_persistence().await?;
        let guard = self.inner.lock();
        ensure!(
            !self.persistence_closed.is_cancelled(),
            "ACP session state owner is closed"
        );
        guard.ensure_confirmed()?;
        Ok(guard
            .interactions
            .iter()
            .rev()
            .map(InteractionRecord::summary)
            .collect())
    }

    /// Reads the same accepted decision as the author tool from the session's registry.
    /// The registry also records whether a missing ID previously existed.
    pub(in crate::studio::runtime) async fn query_interaction_receipt(
        &self,
        id: &str,
        cancellation: &CancellationToken,
    ) -> Result<Option<InteractionReply>> {
        self.repair_persistence().await?;
        self.read_interaction_receipt(Some(id), None, cancellation)
    }

    fn read_interaction_receipt(
        &self,
        id: Option<&str>,
        resumed: Option<(String, String)>,
        cancellation: &CancellationToken,
    ) -> Result<Option<InteractionReply>> {
        ensure!(
            !cancellation.is_cancelled(),
            "ACP interaction query cancelled"
        );
        let guard = self.inner.lock();
        ensure!(
            !self.persistence_closed.is_cancelled(),
            "ACP session state owner is closed"
        );
        guard.ensure_confirmed()?;
        let record = match id {
            Some(id) => guard.interactions.iter().find(|record| record.id() == id),
            None => guard.interactions.last(),
        };
        if let Some((tool, hash)) = resumed {
            ensure!(
                id.is_some()
                    && record.is_some_and(|record| {
                        record.matches_request(&self.thread_id, &tool, &hash)
                    }),
                "ACP request state does not match this session, tool and arguments"
            );
        }
        Ok(record.map(|record| record.reply(false)))
    }

    /// Project a saved question from this session's owner for Studio's ACP tool details.
    /// The SDK calls this under its receive lock. If the owner is updating, the
    /// caller omits the receipt body instead of waiting or reusing bytes from the peer.
    pub(in crate::studio::runtime::acp_business) fn observed_question_receipt(
        &self,
        id: &str,
    ) -> Option<serde_json::Value> {
        #[cfg(all(test, target_os = "linux"))]
        let _contention = self
            .busy_question_observation
            .get()
            .filter(|question| question.as_str() == id)
            .map(|_| self.inner.lock());
        let state = self.inner.try_lock()?;
        state.ensure_confirmed().ok()?;
        let record = state.interactions.iter().find(|record| record.id() == id)?;
        if !matches!(record.view, AcpPendingInteraction::Question { .. }) {
            return None;
        }
        serde_json::to_value(record.reply(false)).ok()
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(in crate::studio::runtime::acp_business) fn contend_question_observation(&self, id: &str) {
        self.busy_question_observation
            .set(id.to_owned())
            .expect("question observation contention already configured");
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(in crate::studio::runtime::acp_business) fn with_interaction_observation_lock(
        &self,
        test: impl FnOnce(),
    ) {
        let _held = self.inner.lock();
        test();
    }

    /// Check the same terminal record committed by `answer_interaction`; `None`
    /// means it is still pending and must go through the serialized write path.
    pub(in crate::studio::runtime::acp_business) fn replay_interaction(
        &self,
        id: &str,
        answer: Option<&AcpHostInteractionAnswer>,
    ) -> Result<Option<crate::InteractionStatus>> {
        let guard = self.inner.lock();
        let record = guard
            .interactions
            .iter()
            .find(|record| {
                record.id() == id && (record.is_pending() || record.terminal_in_residence)
            })
            .context("interaction is not pending")?;
        match record.status() {
            InteractionStatus::Pending => Ok(None),
            InteractionStatus::Resolved
                if answer.is_some_and(|answer| record.matches_answer(answer)) =>
            {
                Ok(Some(crate::InteractionStatus::Resolved))
            }
            InteractionStatus::Cancelled => {
                anyhow::bail!("interaction conflict: already cancelled")
            }
            _ => anyhow::bail!("interaction conflict: already resolved with a different decision"),
        }
    }

    pub(in crate::studio::runtime::acp_business) async fn answer_interaction(
        &self,
        id: &str,
        answer: AcpHostInteractionAnswer,
    ) -> Result<()> {
        let id = id.to_owned();
        let modes = self.thread_modes.snapshot();
        self.commit_record(move |guard| {
            let mut interactions = guard.interactions.clone();
            let record = interactions
                .iter_mut()
                .find(|record| record.id() == id)
                .context("interaction is not pending")?;
            if !record.is_pending() {
                ensure!(
                    record.matches_answer(&answer),
                    "interaction conflict: already resolved with a different decision or cancelled"
                );
                return Ok(PreparedRecord::Ready(()));
            }
            ensure!(
                record.matches_plan(&guard.plan),
                "ACP interaction no longer matches this Plan revision"
            );
            let mut plan = guard.plan.clone();
            record.resolution = Some(match (&record.view.clone(), answer) {
                (
                    AcpPendingInteraction::Question { questions, .. },
                    AcpHostInteractionAnswer::Question { answers },
                ) => record.record_answers(questions, answers)?,
                (AcpPendingInteraction::Question { .. }, AcpHostInteractionAnswer::Cancel) => {
                    Resolution::Cancelled {
                        plan_revision: None,
                    }
                }
                (AcpPendingInteraction::PlanConfirmation { .. }, answer) => {
                    let feedback = match &answer {
                        AcpHostInteractionAnswer::RevisePlan { feedback } => {
                            Some(feedback.trim().to_owned())
                        }
                        _ => None,
                    };
                    let target_state = match answer {
                        AcpHostInteractionAnswer::ApprovePlan => PlanState::Approved,
                        AcpHostInteractionAnswer::RevisePlan { .. } => PlanState::RevisionRequested,
                        AcpHostInteractionAnswer::Cancel => PlanState::Drafting,
                        AcpHostInteractionAnswer::Question { .. } => {
                            anyhow::bail!("Answer does not match the ACP interaction")
                        }
                    };
                    let args = PlanTransitionArgs {
                        target_state,
                        content: None,
                        feedback: feedback.clone(),
                        reason: (target_state == PlanState::Drafting)
                            .then(|| "The user cancelled Plan confirmation".into()),
                        force: false,
                        expected_revision: record
                            .plan_version
                            .as_ref()
                            .map(|version| version.revision),
                        idempotency_key: None,
                    };
                    let outcome;
                    (plan, outcome) = apply_plan_transition(
                        &guard.plan,
                        args,
                        format!("{id}/user-decision"),
                        PlanActor::User,
                        crate::studio::unix_seconds() * 1000,
                    )?;
                    ensure!(
                        outcome.accepted && !outcome.replayed,
                        "Could not record the user's Plan decision: {}",
                        outcome
                            .error
                            .as_ref()
                            .map_or("already applied", |error| error.message.as_str())
                    );
                    match answer {
                        AcpHostInteractionAnswer::ApprovePlan => Resolution::Approved {
                            plan_revision: outcome.snapshot.revision,
                        },
                        AcpHostInteractionAnswer::RevisePlan { .. } => {
                            Resolution::RevisionRequested {
                                feedback: feedback.context("Missing Plan feedback")?,
                                plan_revision: outcome.snapshot.revision,
                            }
                        }
                        _ => Resolution::Cancelled {
                            plan_revision: Some(outcome.snapshot.revision),
                        },
                    }
                }
                _ => anyhow::bail!("Answer does not match the ACP interaction"),
            });
            record.terminal_in_residence = true;
            record.wake_pending = true;
            write_plan(
                guard.workflow.as_ref(),
                plan,
                interactions,
                &modes,
                PlanPublication::Snapshot,
                (),
            )
        })
        .await
    }

    /// Subscribe before reading a receipt or repairing and looking for a claim.
    /// Activity changes and unconfirmed writes both notify; a claim still requires a human decision.
    pub(in crate::studio::runtime::acp_business) fn subscribe_interaction_wake(
        &self,
    ) -> watch::Receiver<InteractionActivity> {
        self.interaction_wakes.subscribe()
    }

    pub(in crate::studio::runtime::acp_business) fn interaction_wake_due(&self) -> bool {
        let guard = self.inner.lock();
        guard.wake_claim.is_none()
            && guard.unconfirmed_write.is_none()
            && guard
                .interactions
                .iter()
                .any(|record| record.needs_wake(&guard.plan))
    }

    pub(in crate::studio::runtime::acp_business) fn interaction_activity(
        &self,
    ) -> InteractionActivity {
        self.interaction_wakes.borrow().clone()
    }

    pub(in crate::studio::runtime) fn claim_interaction_wake(&self) -> Option<String> {
        let mut guard = self.inner.lock();
        if guard.wake_claim.is_some() || guard.unconfirmed_write.is_some() {
            return None;
        }
        let id = guard
            .interactions
            .iter()
            .find(|record| record.needs_wake(&guard.plan))?
            .id()
            .to_owned();
        guard.wake_claim = Some(WakeClaim {
            id: id.clone(),
            sending: false,
            known_unsent: false,
        });
        Some(id)
    }

    /// Durably reserve the one send attempt before handing it to ACP.
    pub(in crate::studio::runtime) async fn begin_interaction_wake(
        &self,
        id: &str,
    ) -> Result<bool> {
        let modes = self.thread_modes.snapshot();
        let id = id.to_owned();
        self.commit_record(move |guard| {
            let Some(index) = guard
                .interactions
                .iter()
                .position(|record| record.id() == id && record.needs_wake(&guard.plan))
            else {
                return Ok(PreparedRecord::Ready(false));
            };
            let Some(claim) = guard
                .wake_claim
                .as_mut()
                .filter(|claim| claim.id == id && !claim.sending && !claim.known_unsent)
            else {
                return Ok(PreparedRecord::Ready(false));
            };
            claim.sending = true;
            let mut interactions = guard.interactions.clone();
            interactions[index].wake_pending = false;
            write_plan(
                guard.workflow.as_ref(),
                guard.plan.clone(),
                interactions,
                &modes,
                PlanPublication::Quiet,
                true,
            )
        })
        .await
    }

    /// Reopen the attempt only when the sender knows ACP rejected it locally.
    pub(in crate::studio::runtime) async fn finish_interaction_wake(
        &self,
        id: &str,
        sent: bool,
    ) -> Result<()> {
        if !sent {
            let needs_rearm = {
                let mut guard = self.inner.lock();
                if let Some(claim) = guard
                    .wake_claim
                    .as_mut()
                    .filter(|claim| claim.id == id && claim.sending)
                {
                    claim.known_unsent = true;
                    true
                } else {
                    false
                }
            };
            if needs_rearm {
                let modes = self.thread_modes.snapshot();
                self.commit_record(move |guard| prepare_wake_rearm(guard, &modes))
                    .await?;
            }
        }
        let mut guard = self.inner.lock();
        if guard
            .wake_claim
            .as_ref()
            .is_some_and(|claim| claim.id == id)
        {
            guard.wake_claim = None;
            self.interaction_wakes
                .send_replace(guard.interaction_activity());
        }
        Ok(())
    }
}

impl AcpWorkflowStateInner {
    pub(super) fn interaction_activity(&self) -> InteractionActivity {
        let pending = self
            .active_interaction()
            .map(|record| PendingInteractionActivity {
                id: Arc::from(record.id()),
                origin: record.origin_run,
            });
        let waking = self.wake_claim.is_some()
            || self
                .interactions
                .iter()
                .any(|record| record.needs_wake(&self.plan));
        InteractionActivity { pending, waking }
    }
}

pub(super) fn prepare_wake_rearm(
    guard: &AcpWorkflowStateInner,
    modes: &crate::mode::ThreadModeRegistrySnapshot,
) -> Result<PreparedRecord<()>> {
    let Some(claim) = guard.wake_claim.as_ref().filter(|claim| claim.known_unsent) else {
        return Ok(PreparedRecord::Ready(()));
    };
    let mut interactions = guard.interactions.clone();
    let Some(record) = interactions
        .iter_mut()
        .find(|record| record.id() == claim.id && !record.wake_pending)
    else {
        return Ok(PreparedRecord::Ready(()));
    };
    record.wake_pending = true;
    write_plan(
        guard.workflow.as_ref(),
        guard.plan.clone(),
        interactions,
        modes,
        PlanPublication::Quiet,
        (),
    )
}

/// Host admission to one SDK prompt, retained across the registry's scheduling boundary.
#[derive(Clone)]
pub(in crate::studio::runtime) struct AcpInteractionRun {
    owner: Weak<StateCell<AcpWorkflowStateInner>>,
    run: Option<RunId>,
    lifetime: Result<CancellationToken, SessionError>,
}

pub(in crate::studio::runtime) enum AcpPlanConfirmation<'a> {
    Disabled(&'a AcpInteractionRun),
    Enabled(&'a AcpInteractionRun),
}

impl AcpInteractionRun {
    pub(in crate::studio::runtime) fn run_id(&self) -> Option<RunId> {
        self.run
    }

    /// The SDK cancels the captured lifetime when the original prompt ends or loses admission.
    pub(super) fn ensure_live(&self) -> Result<()> {
        let lifetime = self.lifetime.as_ref().map_err(Clone::clone)?;
        ensure!(
            self.run.is_some() && !lifetime.is_cancelled(),
            "The original ACP prompt can no longer change the Plan or request user input"
        );
        Ok(())
    }

    fn check(
        &self,
        guard: &AcpWorkflowStateInner,
        request: &InteractionRecord,
        caller: &CancellationToken,
    ) -> Result<Option<InteractionReply>> {
        ensure!(!caller.is_cancelled(), "ACP interaction call cancelled");
        let matches = |record: &InteractionRecord| {
            record.matches_request(&request.thread_id, &request.tool_id, &request.argument_hash)
        };
        if let Some(original) = guard
            .interactions
            .iter()
            .find(|record| record.id() == request.id())
        {
            ensure!(
                matches(original),
                "ACP interaction identity reused with a different request"
            );
            return Ok(Some(original.reply(false)));
        }
        if let Some(run) = self.run
            && let Some(original) = guard
                .interactions
                .iter()
                .rev()
                .find(|record| record.origin_run == Some(run) && matches(record))
        {
            return Ok(Some(original.reply(false)));
        }
        self.ensure_live()?;
        if let Some(pending) = guard.active_interaction() {
            ensure!(
                matches(pending),
                "Another ACP interaction is already pending; read anywork_interaction_status"
            );
            return Ok(Some(pending.reply(false)));
        }
        if let Some(workflow) = &guard.workflow
            && workflow.mode_id == crate::mode::ThreadModeId::auto()
        {
            ensure!(
                workflow
                    .state
                    .current_run
                    .as_ref()
                    .is_some_and(|run| run.current_state_id == "planning"),
                "Advance the ACP workflow to planning before requesting user input or Plan confirmation"
            );
        }
        Ok(None)
    }
}

fn append(
    guard: &AcpWorkflowStateInner,
    record: InteractionRecord,
) -> Result<Vec<InteractionRecord>> {
    let mut interactions = guard.interactions.clone();
    if interactions.len() >= MAX_INTERACTIONS {
        let obsolete = interactions
            .iter()
            .position(|previous| {
                previous.origin_run != record.origin_run
                    && !previous.needs_wake(&guard.plan)
                    && guard
                        .wake_claim
                        .as_ref()
                        .is_none_or(|claim| claim.id != previous.id())
            })
            .context("Finish the ACP turn before submitting more interactions")?;
        interactions.remove(obsolete);
    }
    interactions.push(record);
    Ok(interactions)
}

#[cfg(test)]
mod tests;
