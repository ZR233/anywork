//! Managed terminal-to-feedback handoff. The projection registers, but never waits on this job.
use super::{
    SessionRuntime,
    agent_review::{
        ReviewDeliverySource, ReviewFeedbackDelivery, ReviewFeedbackSettlement, ReviewForward,
        ReviewForwardReason, review_feedback_message,
    },
    pending_delivery::PendingNativeDelivery,
    review_delivery::{ReviewDeliveryException, ReviewDeliveryFact},
};
use crate::studio::HistoryChannel;
use any_agent::thread::{ThreadSnapshot, TurnRecord};
use anyhow::{Context, Result, ensure};
use pl_tool::finish_turn::{ReviewDisposition, SavedFinishTurn};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

/// One shared prepared-material charge. The callback captures only weak owners, so an admitted
/// batch cannot create an owner -> queue -> batch -> owner cycle.
pub(crate) struct TerminalMaterialRetention(Option<Box<dyn FnOnce() + Send + Sync>>);
impl TerminalMaterialRetention {
    pub(crate) fn new(release: impl FnOnce() + Send + Sync + 'static) -> Self {
        Self(Some(Box::new(release)))
    }
}
impl std::fmt::Debug for TerminalMaterialRetention {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TerminalMaterialRetention")
    }
}
impl Drop for TerminalMaterialRetention {
    fn drop(&mut self) {
        if let Some(release) = self.0.take() {
            release();
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("terminal material byte reservation is unavailable")]
pub(crate) struct TerminalBudgetBlocked;
#[derive(Debug, thiserror::Error)]
#[error("terminal delivery integrity blocked: {0}")]
pub(crate) struct TerminalIntegrityError(pub(crate) &'static str);

#[derive(Clone)]
pub(crate) struct TerminalDelivery {
    pub thread: crate::Thread,
    pub sequence: u64,
    pub authority: Arc<TerminalAuthority>,
    pub original: Arc<any_agent::thread::inbox::ThreadMessage>,
    pub finish: Option<Arc<SavedFinishTurn>>,
    pub source: ReviewDeliverySource,
    pub revocation: Arc<AtomicU64>,
    pub channel: Option<Arc<HistoryChannel>>,
    pub wake: bool,
    /// Child wake leases this exact terminal Turn settles.
    pub settlement: crate::studio::session_runtime::wake_leases::NativeTerminalSettlement,
    pub _material: Option<Arc<TerminalMaterialRetention>>,
}
pub(crate) fn finish_material_bytes(finish: &SavedFinishTurn) -> u64 {
    (std::mem::size_of::<SavedFinishTurn>() as u64)
        .saturating_add(finish.message.len() as u64)
        .saturating_add(
            finish
                .feedback_message
                .as_ref()
                .map_or(0, |text| text.len()) as u64,
        )
        .saturating_add(finish.review.as_ref().map_or(0, |review| {
            review.summary.len() + review.reviewed_version.len()
        }) as u64)
}

/// Frozen authority, not a partial ThreadSnapshot masquerading as a complete core state. The
/// workspace opaque record shares its original payload; the only Profile fact used by dispatch
/// is its validated workspace mode. Context, inbox, inputs and unrelated extensions never enter.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct TerminalAuthority {
    workspace: Option<any_agent::thread::extensions::ExtensionRecord>,
    profile_mode: Option<crate::AgentWorkspaceMode>,
}
impl TerminalAuthority {
    pub(crate) fn capture(snapshot: &ThreadSnapshot) -> Result<Self> {
        let profile_mode = crate::studio::model_route::saved_profile(snapshot)?
            .map(|(profile, _)| profile.workspace_mode);
        Ok(Self {
            workspace: snapshot
                .extensions
                .get(crate::studio::workspace_receipt::EXTENSION)
                .cloned(),
            profile_mode,
        })
    }

    pub(crate) fn retained_bytes(&self) -> u64 {
        (std::mem::size_of::<Self>() as u64).saturating_add(self.workspace.as_ref().map_or(
            0,
            |record| {
                (record.payload.content().len() as u64)
                    .saturating_add(record.payload.format().len() as u64)
            },
        ))
    }

    fn assignment(&self) -> Result<Option<crate::AgentWorkspaceAssignmentSnapshot>> {
        self.workspace
            .as_ref()
            .map(|record| crate::studio::workspace_receipt::from_payload(&record.payload))
            .transpose()
    }
}

pub(crate) struct ReviewDispatch {
    pub reviewer: crate::Thread,
    pub turn: TurnRecord,
    pub terminal_sequence: u64,
    pub authority: Arc<TerminalAuthority>,
    pub finish: Option<SavedFinishTurn>,
    pub source: ReviewDeliverySource,
    pub revocation: Arc<AtomicU64>,
    pub original: any_agent::thread::inbox::ThreadMessage,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct OriginalReport {
    child_id: String,
    commit_sequence: u64,
    turn: TurnRecord,
    turn_id: String,
    input_id: Option<String>,
    review: Option<OriginalReview>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct OriginalReview {
    target: Option<crate::AgentReviewTargetSnapshot>,
    disposition: ReviewDisposition,
    reason: Option<String>,
}

fn original_report(
    message: &any_agent::thread::inbox::ThreadMessage,
) -> Result<Option<OriginalReport>> {
    if message.payload.format() != "pl.studio.turn-report" || message.payload.version() != 3 {
        // Historical reports are original readable bytes, never a source of new authority.
        return Ok(None);
    }
    let original: OriginalReport = serde_json::from_str(message.payload.content())?;
    ensure!(
        crate::studio::agent_close::terminal_report_matches(
            message,
            &original.child_id,
            original.commit_sequence,
        ) && message.source_id == format!("studio.child:{}", original.child_id)
            && original.turn.turn_id == original.turn_id
            && original.turn.input_id == original.input_id,
        TerminalIntegrityError("original review terminal identity mismatch")
    );
    Ok(Some(original))
}

/// Reuse a previously frozen exception before constructing a new retry result. Its observation
/// and outcome are canonical facts: retries may change either, but may not rewrite the message.
pub(crate) async fn persist_or_reuse_review_delivery(
    owner: &SessionRuntime,
    services: &super::owner::StudioSessionOwner,
    source: &crate::Thread,
    candidate: ReviewDeliveryFact,
) -> Result<ReviewDeliveryFact> {
    let extension_id = candidate.extension_id();
    let current = owner.restore_delivery_snapshot(source).await?;
    let carrier = current
        .as_ref()
        .and_then(|snapshot| snapshot.extensions.get(&extension_id))
        .map(|record| ReviewDeliveryFact::decode(&record.payload))
        .transpose()?;
    let historical =
        saved_review_delivery(&services.store, &source.id, &candidate.message.id).await?;
    if let (Some(current), Some(historical)) = (&carrier, &historical) {
        ensure!(
            current.message.digest() == historical.message.digest(),
            "review delivery Current carrier conflicts with saved History fact"
        );
    }
    let saved = carrier.or(historical);
    if let Some(saved) = saved {
        ensure_review_delivery_retry_identity(&candidate, &saved)?;
        return Ok(saved);
    }
    services
        .persist_review_delivery(owner, &source.id, candidate)
        .await
}

fn ensure_review_delivery_retry_identity(
    candidate: &ReviewDeliveryFact,
    saved: &ReviewDeliveryFact,
) -> Result<()> {
    let candidate_exception: ReviewDeliveryException =
        serde_json::from_str(candidate.message.payload.content())?;
    let saved_exception: ReviewDeliveryException =
        serde_json::from_str(saved.message.payload.content())?;
    ensure!(
        candidate.message.id == saved.message.id
            && candidate.terminal_sequence == saved.terminal_sequence
            && candidate_exception.reviewer_id == saved_exception.reviewer_id
            && candidate_exception.turn_id == saved_exception.turn_id
            && candidate_exception.input_id == saved_exception.input_id
            && candidate_exception.terminal_sequence == saved_exception.terminal_sequence
            && candidate_exception.target_agent_id == saved_exception.target_agent_id
            && candidate_exception.feedback_message_id == saved_exception.feedback_message_id
            && candidate.message.payload.version() == saved.message.payload.version()
            && candidate_exception.original_report_id == saved_exception.original_report_id,
        "review delivery retry conflicts with its frozen identity or version"
    );
    Ok(())
}

async fn saved_review_delivery(
    store: &crate::studio::StudioStore,
    source: &str,
    message_id: &str,
) -> Result<Option<ReviewDeliveryFact>> {
    let history = store.history(source).await?;
    let reader = history.reader();
    let event_id = format!("review_delivery:{message_id}");
    let result = reader
        .read_event(event_id.clone(), crate::history::HistoryDemand::default())
        .await;
    reader.close().await;
    let event = match result {
        Ok(event) => event,
        Err(crate::history::HistoryError::NotFound(_)) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    ensure!(
        event.event_id == event_id
            && event.kind == crate::history::HistoryEventKind::ReviewDeliveryRecorded
            && event.message_id.as_deref() == Some(message_id)
            && event.source
                == Some(crate::studio::history_delivery::source(
                    source,
                    "review_delivery",
                )),
        "saved review delivery History identity conflict"
    );
    let envelope: serde_json::Value = serde_json::from_str(&event.payload_json)?;
    ensure!(
        envelope["type"] == "review_delivery",
        "saved review delivery History envelope mismatch"
    );
    let resources =
        crate::resource_store::FileResourceStore::new(store.session_resources_dir(source)?);
    let bytes =
        crate::studio::history_resources::read_material(&resources, &envelope["deliveryRef"], None)
            .await?
            .context("saved review delivery payload is missing")?;
    let payload: any_agent::context::OpaquePayload = serde_json::from_slice(&bytes)?;
    ensure!(
        payload.format() == "pl.studio.review-delivery" && payload.version() == 1,
        "unsupported saved review delivery History payload"
    );
    let fact: ReviewDeliveryFact = serde_json::from_str(payload.content())?;
    let fact = ReviewDeliveryFact::decode(&fact.encode()?)?;
    ensure!(
        fact.message.id == message_id,
        "saved review delivery message ID differs from its History key"
    );
    Ok(Some(fact))
}

#[derive(Clone, Copy)]
struct DeliveryMark {
    committed_sequence: u64,
    fault_generation: u64,
    has_error: bool,
    queued_bytes: u64,
    _process_bytes: u64,
}
impl From<(u64, u64, bool, u64, u64)> for DeliveryMark {
    fn from(
        (committed_sequence, fault_generation, has_error, queued_bytes, process_bytes): (
            u64,
            u64,
            bool,
            u64,
            u64,
        ),
    ) -> Self {
        Self {
            committed_sequence,
            fault_generation,
            has_error,
            queued_bytes,
            _process_bytes: process_bytes,
        }
    }
}

struct TerminalResources {
    source: Option<Arc<HistoryChannel>>,
    parent: Option<Arc<HistoryChannel>>,
    source_mark: Option<DeliveryMark>,
    parent_mark: Option<DeliveryMark>,
    process_bytes: u64,
    source_incarnation: Option<Arc<()>>,
    parent_incarnation: Option<Arc<()>>,
}

impl TerminalResources {
    fn improved(&self, before: &Self, budget: bool) -> bool {
        fn replaced<T>(now: &Option<Arc<T>>, before: &Option<Arc<T>>) -> bool {
            match (now, before) {
                (Some(now), Some(before)) => !Arc::ptr_eq(now, before),
                (Some(_), None) => true,
                (None, Some(_)) => true,
                _ => false,
            }
        }
        fn progressed(
            now: Option<DeliveryMark>,
            before: Option<DeliveryMark>,
            budget: bool,
        ) -> bool {
            match (now, before) {
                (Some(now), Some(before)) if budget => now.queued_bytes < before.queued_bytes,
                (Some(now), Some(before)) => {
                    now.committed_sequence > before.committed_sequence
                        || (before.has_error && !now.has_error)
                        || now.fault_generation > before.fault_generation
                }
                _ => false,
            }
        }
        if budget {
            // A failed speculative reservation releases its own bytes. Comparing with the mark
            // taken *before* the attempt, rather than an fault_generation alone, excludes that self-wakeup.
            self.process_bytes < before.process_bytes
                || progressed(self.source_mark, before.source_mark, true)
                || progressed(self.parent_mark, before.parent_mark, true)
        } else {
            progressed(self.source_mark, before.source_mark, false)
                || progressed(self.parent_mark, before.parent_mark, false)
                || replaced(&self.source, &before.source)
                || replaced(&self.parent, &before.parent)
                || replaced(&self.source_incarnation, &before.source_incarnation)
                || replaced(&self.parent_incarnation, &before.parent_incarnation)
        }
    }
}

impl SessionRuntime {
    /// This is only the ownership acknowledgement. All IO, body copies and their fallible
    /// reservations occur in the retained operation after the real history handoff.
    pub(crate) async fn start_terminal_delivery(
        &self,
        terminal: Arc<TerminalDelivery>,
    ) -> Result<()> {
        if let Some(parent) = terminal.thread.parent_thread_id.as_deref()
            && self.parent_is_acp(parent)
        {
            // Handoff makes the writer responsible, but does not make the original readable.
            // An ACP observer may query reportRef as soon as it receives the report. Fence only
            // this handed-off source sequence, without waiting on the parent's or a future Turn.
            if let Some(resources) = self.resident_acp(parent)?
                && let Some(owner) = resources.program_owner.get()
            {
                if let Some(channel) = &terminal.channel {
                    channel
                        .await_handoff_durable(&terminal.thread.id, terminal.sequence)
                        .await?;
                }
                match super::run_ref::publish_native_report(
                    owner,
                    terminal.original.as_ref().clone(),
                )
                .await?
                {
                    Ok(_) | Err(any_agent::thread::ThreadError::Closed) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            return Ok(());
        }
        let services = self
            .0
            .state()
            .agent_services
            .clone()
            .context("terminal services unavailable")?;
        let operations = self.review_dispatcher();
        let dispatch = operations.clone();
        let owner = self.clone();
        let key = terminal.original.id.clone();
        let caller = terminal.thread.id.clone();
        let registered_key = key.clone();
        operations.start(caller, key, || Ok(()), Box::pin(async move {
            let parent = terminal.thread.parent_thread_id.as_deref().context("terminal child has no parent")?;
            let mut capacity = services.store.thread_persistence().subscribe_delivery_capacity();
            let mut persistence = services.store.thread_persistence().subscribe();
            let mut first_failure = None;
            loop {
                if dispatch.is_deleting(&terminal.thread.id) {
                    return Ok(());
                }
                let before = owner.terminal_resources(&services, &terminal, parent);
                let mut source_changes = before.source.as_ref().map(|channel| channel.subscribe());
                let mut parent_changes = before.parent.as_ref().map(|channel| channel.subscribe());
                let result = tokio::select! {
                    biased;
                    () = dispatch.deletion_requested(&terminal.thread.id) => return Ok(()),
                    result = Box::pin(owner.deliver_terminal_once(&services, &terminal)) => result,
                };
                match result {
                    Ok(()) => return Ok(()),
                    Err(error) => {
                        terminal.revocation.fetch_max(terminal.sequence, Ordering::AcqRel);
                        dispatch.block_terminal(&terminal.thread.id, &registered_key, &error, &mut first_failure);
                        let budget = error.downcast_ref::<TerminalBudgetBlocked>().is_some();
                        let permanent = error.downcast_ref::<TerminalIntegrityError>().is_some()
                            || error.downcast_ref::<serde_json::Error>().is_some();
                        loop {
                            let changed = owner.0.changed.notified();
                            tokio::pin!(changed);
                            changed.as_mut().enable();
                            if dispatch.is_deleting(&terminal.thread.id) {
                                return Ok(());
                            }
                            let current = owner.terminal_resources(&services, &terminal, parent);
                            let explicit_retry = !dispatch.terminal_blocked(&terminal.thread.id, &registered_key);
                            if permanent && explicit_retry {
                                dispatch.block_terminal(&terminal.thread.id, &registered_key, &error, &mut first_failure);
                            }
                            if !permanent && (explicit_retry || current.improved(&before, budget)) {
                                dispatch.resume_terminal(&terminal.thread.id, &registered_key);
                                break;
                            }
                            // Watchers were installed before the attempt. Failed reservation rollback
                            // can wake this select, but cannot satisfy improved() against before.
                            let waiting = async { tokio::select! {
                                () = dispatch.deletion_requested(&terminal.thread.id) => {},
                                _ = capacity.changed() => {},
                                _ = persistence.changed() => {},
                                () = &mut changed => {},
                                _ = async { match source_changes.as_mut() { Some(receiver) => { let _ = receiver.changed().await; }, None => std::future::pending::<()>().await } } => {},
                                _ = async { match parent_changes.as_mut() { Some(receiver) => { let _ = receiver.changed().await; }, None => std::future::pending::<()>().await } } => {},
                            }};
                            waiting.await;
                        }
                    }
                }
            }
        })).await?;
        self.0.changed.notify_waiters();
        Ok(())
    }

    fn terminal_resources(
        &self,
        services: &super::owner::StudioSessionOwner,
        terminal: &TerminalDelivery,
        parent: &str,
    ) -> TerminalResources {
        let source = services
            .store
            .thread_persistence()
            .retained_history_channel(&terminal.thread.id)
            .or_else(|| terminal.channel.clone());
        let parent_channel = services
            .store
            .thread_persistence()
            .retained_history_channel(parent);
        let (source_incarnation, parent_incarnation) = {
            let state = self.0.state();
            (
                state
                    .members
                    .entries
                    .get(&terminal.thread.id)
                    .and_then(|entry| {
                        let native = entry.native().ok()?;
                        Some(native.incarnation.clone())
                    }),
                state.members.entries.get(parent).and_then(|entry| {
                    let native = entry.native().ok()?;
                    Some(native.incarnation.clone())
                }),
            )
        };
        TerminalResources {
            process_bytes: services.store.thread_persistence().delivery_process_bytes(),
            source_mark: source
                .as_ref()
                .map(|channel| channel.delivery_retry_mark().into()),
            parent_mark: parent_channel
                .as_ref()
                .map(|channel| channel.delivery_retry_mark().into()),
            source,
            parent: parent_channel,
            parent_incarnation,
            source_incarnation,
        }
    }

    async fn deliver_terminal_once(
        &self,
        services: &super::owner::StudioSessionOwner,
        terminal: &TerminalDelivery,
    ) -> Result<()> {
        // This fixed source cut must be durable before any phase lookup or recipient admission.
        // A cold record (None) was already read from History; never substitute a later live cut.
        if let Some(channel) = &terminal.channel {
            channel
                .await_handoff_durable(&terminal.thread.id, terminal.sequence)
                .await?;
        }
        // A prior failed exception CAS may also have left a temporary source receiver to join.
        // A durable exception alone never discharges that retained physical cleanup obligation.
        self.finish_report_receiver(&terminal.thread.id).await?;
        let extra = terminal
            .authority
            .retained_bytes()
            .saturating_add(terminal.finish.as_deref().map_or(0, finish_material_bytes));
        let _copy = services.store.thread_persistence().retain_review_delivery(
            &terminal.thread.id,
            (terminal.original.payload.content().len() as u64)
                .saturating_mul(4)
                .saturating_add(extra.saturating_mul(4))
                .saturating_add(8192),
        )?;
        let original = terminal.original.as_ref().clone();
        let parent = terminal
            .thread
            .parent_thread_id
            .as_deref()
            .context("terminal child has no parent")?;
        let report = original_report(&original)?;
        if self
            .native_terminal_is_settled(&terminal.thread.id, &original)
            .await?
        {
            // The source's durable settlement wins even if Current cleanup was interrupted.
            self.recover_review_feedback_settlements(&terminal.thread, services)
                .await?;
            if report
                .as_ref()
                .is_some_and(|report| report.review.is_some())
            {
                services
                    .clear_pending_native_source(
                        self,
                        &terminal.thread.id,
                        PendingNativeDelivery::review_decision(original)?,
                    )
                    .await?;
            }
            return Ok(());
        }
        let is_failure = report.as_ref().is_some_and(|report| {
            !matches!(
                report.turn.state,
                any_agent::thread::TurnState::Finished(any_agent::thread::TurnOutcome::Completed)
            )
        });
        let wake = terminal.wake
            && self.should_wake_parent_for_child(parent, &terminal.thread.id, is_failure);
        if !self
            .native_terminal_parent_accepted(&terminal.thread.id, &original)
            .await?
        {
            self.acknowledge_review_exception(parent, original.clone(), wake)
                .await?;
        }
        // The report and its wake are handed over; only now does the ending Turn stop owing the
        // deliveries it covered. A later Turn's lease stays untouched.
        self.settle_native_child_wake_leases(&terminal.thread.id, terminal.settlement);
        let Some(report) = report.filter(|report| report.review.is_some()) else {
            self.settle_native_terminal(&terminal.thread.id, &original)
                .await?;
            return Ok(());
        };
        self.perform_review_delivery(ReviewDispatch {
            reviewer: terminal.thread.clone(),
            turn: report.turn,
            terminal_sequence: terminal.sequence,
            authority: terminal.authority.clone(),
            finish: terminal.finish.as_deref().cloned(),
            source: if terminal.revocation.load(Ordering::Acquire) >= terminal.sequence {
                ReviewDeliverySource::Reconciliation
            } else {
                terminal.source
            },
            revocation: terminal.revocation.clone(),
            original: original.clone(),
        })
        .await?;
        self.settle_native_terminal(&terminal.thread.id, &original)
            .await
    }
    /// Recover explicit source History obligations and Current markers, never ordinary reports.
    pub(crate) async fn recover_saved_review_deliveries(
        &self,
        reviewer: &crate::Thread,
    ) -> Result<()> {
        let services = self
            .0
            .state()
            .agent_services
            .clone()
            .context("review services unavailable")?;
        self.recover_pending_native_deliveries(reviewer).await?;
        self.recover_review_feedback_settlements(reviewer, &services)
            .await?;
        if let Some(parent) = reviewer.parent_thread_id.as_deref()
            && !self.parent_is_acp(parent)
        {
            let parent = services.record(parent).await?;
            self.recover_pending_native_deliveries(&parent).await?;
        }
        // Recipient markers retain the original live wake policy. Settle those exact markers
        // before a cold source can construct its storage-only, non-waking handoff.
        self.recover_native_terminal_obligations(reviewer).await?;
        self.recover_review_decisions(reviewer, &services).await?;
        Ok(())
    }

    async fn recover_review_feedback_settlements(
        &self,
        reviewer: &crate::Thread,
        services: &super::owner::StudioSessionOwner,
    ) -> Result<()> {
        let Some(current) = self.restore_delivery_snapshot(reviewer).await? else {
            return Ok(());
        };
        let settlements = ReviewFeedbackSettlement::saved_in(&current)?;
        if settlements.is_empty() {
            return Ok(());
        }
        let decisions = self
            .pending_native_deliveries(reviewer)
            .await?
            .into_iter()
            .filter(PendingNativeDelivery::is_review_decision)
            .collect::<Vec<_>>();
        for settlement in settlements {
            self.settle_native_terminal_id(&reviewer.id, settlement.decision_message_id())
                .await?;
            if let Some(decision) = decisions
                .iter()
                .find(|decision| decision.message().id == settlement.decision_message_id())
            {
                services
                    .clear_pending_native_source(self, &reviewer.id, decision.clone())
                    .await?;
            }
            services
                .clear_review_feedback_receipt(
                    self,
                    settlement.target_agent_id(),
                    settlement.message().clone(),
                    settlement.sequence(),
                )
                .await?;
            services
                .clear_review_feedback_settlement(self, &reviewer.id, settlement)
                .await?;
        }
        Ok(())
    }

    async fn recover_review_decisions(
        &self,
        reviewer: &crate::Thread,
        services: &super::owner::StudioSessionOwner,
    ) -> Result<()> {
        let decisions = self
            .pending_native_deliveries(reviewer)
            .await?
            .into_iter()
            .filter(PendingNativeDelivery::is_review_decision)
            .collect::<Vec<_>>();
        if decisions.is_empty() {
            return Ok(());
        }
        let checkpoint = self
            .restore_delivery_snapshot(reviewer)
            .await?
            .context("review decision source has no saved current")?;
        let authority = Arc::new(TerminalAuthority::capture(&checkpoint)?);
        drop(checkpoint);
        let material_channel = services
            .store
            .thread_persistence()
            .history_channel(&reviewer.id);
        let material = services
            .store
            .thread_persistence()
            .retain_terminal_material(
                &reviewer.id,
                &material_channel,
                authority.retained_bytes().saturating_add(4096),
                None,
            )?;
        for decision in decisions {
            let super::pending_delivery::PendingNativeDeliverySource::Terminal { child_id, .. } =
                decision.source()
            else {
                anyhow::bail!("review decision has no terminal source");
            };
            ensure!(
                child_id == &reviewer.id,
                "review decision is stored under a different source Thread"
            );
            let sequence = decision
                .terminal_sequence()
                .context("review decision has no terminal sequence")?;
            self.start_terminal_delivery(Arc::new(TerminalDelivery {
                thread: reviewer.clone(),
                sequence,
                authority: authority.clone(),
                original: Arc::new(decision.message().clone()),
                finish: None,
                source: ReviewDeliverySource::Reconciliation,
                revocation: Arc::new(AtomicU64::new(u64::MAX)),
                channel: None,
                wake: false,
                // A replayed decision has no live Turn cut: it drains the leases still registered
                // for this child without claiming any sequence.
                settlement:
                    crate::studio::session_runtime::wake_leases::NativeTerminalSettlement::DrainExisting,
                _material: Some(material.clone()),
            }))
            .await?;
        }
        Ok(())
    }

    pub(crate) async fn acknowledge_review_exception(
        &self,
        parent: &str,
        message: any_agent::thread::inbox::ThreadMessage,
        wake: bool,
    ) -> Result<()> {
        self.finish_report_receiver(parent).await?;
        let services = self
            .0
            .state()
            .agent_services
            .clone()
            .context("review services unavailable")?;
        let pending = PendingNativeDelivery::from_terminal_message(message.clone(), wake)?;
        services
            .deliver_pending_native(self, parent, pending)
            .await?;
        Ok(())
    }
    // Keep this owned handoff out of the much larger close/recovery future's inline state.
    // Otherwise nested cold close/ACK construction can overflow the default executor stack.
    async fn reconcile_review_without_finish(
        &self,
        request: ReviewDispatch,
        review: OriginalReview,
    ) -> Result<()> {
        if request.source == ReviewDeliverySource::Reconciliation
            && let Some(target) = review.target.as_ref().filter(|target| {
                target.feedback == Some(crate::AgentReviewFeedback::ToExecutor)
                    && review.disposition == ReviewDisposition::NeedsChanges
            })
        {
            // Cold recovery owns the saved decision marker, not a new execution grant.
            // Report its scheduling obligation without re-reading a historical finish or
            // manufacturing the missing live feedback body.
            let services = self
                .0
                .state()
                .agent_services
                .clone()
                .context("review services unavailable")?;
            let forward = ReviewForward::Unconfirmed {
                message_id: super::agent_review::review_message_id(
                    &request.reviewer.id,
                    &request.turn.turn_id,
                    request.terminal_sequence,
                ),
                reason: ReviewForwardReason::RecoveryRequiresScheduling,
            };
            let fact = ReviewDeliveryException::from_forward(
                &request.reviewer.id,
                &request.turn.turn_id,
                request.turn.input_id.as_deref(),
                (
                    request.terminal_sequence,
                    crate::studio::agent_close::terminal_report_run_id(&request.original)
                        .is_some()
                        .then_some(request.original.id.as_str()),
                ),
                &target.agent_id,
                request.source,
                &forward,
            )
            .context("recovery exception identity missing")?
            .into_fact()?;
            let fact =
                persist_or_reuse_review_delivery(self, &services, &request.reviewer, fact).await?;
            let parent = request
                .reviewer
                .parent_thread_id
                .as_deref()
                .context("reviewer has no parent")?;
            self.acknowledge_review_exception(parent, fact.message, false)
                .await?;
            services
                .clear_pending_native_source(
                    self,
                    &request.reviewer.id,
                    PendingNativeDelivery::review_decision(request.original)?,
                )
                .await?;
            return Ok(());
        }
        ensure!(
            review.reason.is_some() || review.disposition == ReviewDisposition::Inconclusive,
            TerminalIntegrityError(
                "immutable structured review has no successful committed finish receipt"
            )
        );
        Ok(())
    }

    fn perform_review_delivery(
        &self,
        mut request: ReviewDispatch,
    ) -> futures::future::BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            let Some(original) = original_report(&request.original)? else {
                return Ok(());
            };
            let Some(review) = original.review else {
                return Ok(());
            };
            ensure!(
                original.child_id == request.reviewer.id
                    && original.commit_sequence == request.terminal_sequence
                    && original.turn_id == request.turn.turn_id
                    && original.input_id == request.turn.input_id,
                TerminalIntegrityError("review dispatch differs from its immutable terminal")
            );
            let Some(finish) = request.finish.take() else {
                return self.reconcile_review_without_finish(request, review).await;
            };
            let Some(conclusion) = finish.review else {
                return Ok(());
            };
            if conclusion.disposition == ReviewDisposition::Inconclusive
                || !matches!(
                    request.turn.state,
                    any_agent::thread::TurnState::Finished(
                        any_agent::thread::TurnOutcome::Completed
                    )
                )
                || review.reason.is_some()
                || review.disposition != conclusion.disposition
            {
                return Ok(());
            }
            let Some(assignment) = request.authority.assignment()? else {
                return Ok(());
            };
            if assignment.mode != crate::AgentWorkspaceMode::Review
                || request.authority.profile_mode != Some(crate::AgentWorkspaceMode::Review)
            {
                return Ok(());
            }
            let Some(target) = assignment.review_target.as_ref().filter(|target| {
                target.baseline.is_some() && target.agent_id != request.reviewer.id
            }) else {
                return Ok(());
            };
            ensure!(
                review.target.as_ref() == Some(target),
                TerminalIntegrityError("saved review target differs from frozen authority")
            );
            if conclusion.disposition == ReviewDisposition::NeedsChanges
                && target.feedback != Some(crate::AgentReviewFeedback::ToExecutor)
            {
                return Ok(());
            }
            let target_id = target.agent_id.clone();
            let body = if conclusion.disposition == ReviewDisposition::NeedsChanges {
                finish.feedback_message.ok_or(TerminalIntegrityError(
                    "typed review has no saved feedback wrapper",
                ))?
            } else {
                String::new()
            };
            let services = self
                .0
                .state()
                .agent_services
                .clone()
                .context("review services unavailable")?;
            let owner = self.clone();
            let review_decision = if conclusion.disposition == ReviewDisposition::NeedsChanges {
                Some(PendingNativeDelivery::review_decision(
                    request.original.clone(),
                )?)
            } else {
                None
            };
            let reviewer = request.reviewer;
            let turn = request.turn;
            let sequence = request.terminal_sequence;
            let revocation = request.revocation;
            let source = request.source;
            let decision_message_id = request.original.id.clone();
            Box::pin(async move {
                if let Some(current) = owner.delivery_snapshot(&reviewer)? {
                    let settled = ReviewFeedbackSettlement::saved_in(&current)?
                        .iter().any(|settlement| settlement.decision_message_id() == decision_message_id);
                    if settled {
                        owner.settle_native_terminal(&reviewer.id, &request.original).await?;
                        owner.recover_review_feedback_settlements(&reviewer, &services).await?;
                        return Ok(());
                    }
                }
                // The source marker brackets the restricted inbox+continue operation. Recovery may
                // observe that exact receipt, but a fresh source never sends feedback after restart.
                if let Some(decision) = &review_decision {
                    services
                        .persist_pending_native_source(&owner, &reviewer.id, decision.clone())
                        .await?;
                }
                let (fact, feedback_settlement) = {
                    // Terminal is observable before its execution residency is released. Wait only
                    // for this exact execution, not for a later incarnation to become idle again.
                    if source == ReviewDeliverySource::LiveTerminal
                        && let Some(thread) = owner.thread(&reviewer.id)
                    {
                        let mut updates = thread.subscribe();
                        while thread
                            .snapshot()
                            .execution
                            .as_ref()
                            .is_some_and(|execution| {
                                execution.turn_id.as_deref() == Some(turn.turn_id.as_str())
                            })
                        {
                            updates
                                .next()
                                .await
                                .context("review execution ended without cleanup observation")?;
                        }
                    }
                    let source = if revocation.load(Ordering::Acquire) >= sequence {
                        ReviewDeliverySource::Reconciliation
                    } else {
                        source
                    };
                    let forward = match conclusion.disposition {
                        ReviewDisposition::NeedsChanges => {
                            owner
                                .forward_review(ReviewFeedbackDelivery {
                                    reviewer: &reviewer.id,
                                    turn_id: &turn.turn_id,
                                    terminal_sequence: sequence,
                                    assignment: &assignment,
                                    body: &body,
                                    source,
                                    revocation: Some(&revocation),
                                })
                                .await
                        }
                        ReviewDisposition::Approved
                            if source == ReviewDeliverySource::LiveTerminal =>
                        {
                            let parent = reviewer
                                .parent_thread_id
                                .as_deref()
                                .context("reviewer has no parent")?;
                            match owner.review_baseline_current(parent, &assignment).await {
                                Ok(true) => ReviewForward::NotRequired,
                                Ok(false) => ReviewForward::Rejected {
                                    message_id: super::agent_review::review_message_id(
                                        &reviewer.id,
                                        &turn.turn_id,
                                        sequence,
                                    ),
                                    reason: ReviewForwardReason::TargetChanged,
                                },
                                Err(error) => {
                                    let message_id = super::agent_review::review_message_id(&reviewer.id, &turn.turn_id, sequence);
                                    match error.downcast::<crate::studio::thread_factory::ReviewWorkspaceError>() {
                                        Ok(error) if !error.is_unconfirmed() => ReviewForward::Rejected { message_id, reason: ReviewForwardReason::WorkspaceCheckRejected(Arc::new(error)) },
                                        Ok(error) => ReviewForward::Unconfirmed { message_id, reason: ReviewForwardReason::WorkspaceCheckRejected(Arc::new(error)) },
                                        Err(error) => ReviewForward::Unconfirmed { message_id, reason: ReviewForwardReason::AdmissionRejected(Arc::new(super::ThreadAssemblyError::Resource { operation: "verify submitted review applicability", source: error.into() })) },
                                    }
                                        },
                            }
                        }
                        ReviewDisposition::Approved | ReviewDisposition::Inconclusive => {
                            ReviewForward::NotRequired
                        }
                    };
                    if review_decision.is_some()
                        && forward.remains_pending_with_source_marker()
                    {
                        anyhow::bail!("review feedback remains pending: {forward:?}");
                    }
                    let settlement = match (&forward, review_decision.as_ref()) {
                        (
                            ReviewForward::Accepted { sequence: accepted_sequence, .. },
                            Some(decision),
                        ) => Some(ReviewFeedbackSettlement::new(
                            decision.message().id.clone(),
                            target_id.clone(),
                            *accepted_sequence,
                            review_feedback_message(
                                &reviewer.id,
                                &turn.turn_id,
                                sequence,
                                &body,
                            ),
                        )?),
                        (ReviewForward::Accepted { .. }, None) => {
                            anyhow::bail!("review feedback receipt has no source decision marker")
                        }
                        _ => None,
                    };
                    let fact = match ReviewDeliveryException::from_forward(
                        &reviewer.id,
                        &turn.turn_id,
                        turn.input_id.as_deref(),
                        (
                            sequence,
                            crate::studio::agent_close::terminal_report_run_id(&request.original)
                                .is_some()
                                .then_some(request.original.id.as_str()),
                        ),
                        &target_id,
                        source,
                        &forward,
                    ) {
                        Some(exception) => Some(
                            persist_or_reuse_review_delivery(
                                &owner,
                                &services,
                                &reviewer,
                                exception.into_fact()?,
                            )
                            .await?,
                        ),
                        None => None,
                    };
                    (fact, settlement)
                };
                if let Some(fact) = fact {
                    let parent = reviewer
                        .parent_thread_id
                        .as_deref()
                        .context("reviewer has no parent")?;
                    // Receipt durability precedes the independent parent notification. Cold delivery
                    // uses the existing receive-only owner and never opens execution admission.
                    owner
                        .acknowledge_review_exception(
                            parent,
                            fact.message,
                            source == ReviewDeliverySource::LiveTerminal,
                        )
                        .await?;
                }
                if let Some(settlement) = feedback_settlement {
                    services
                        .persist_review_feedback_settlement(
                            &owner,
                            &reviewer.id,
                            settlement.clone(),
                        )
                        .await?;
                    // A durable source settlement owns receipt cleanup across restart. Mark the
                    // terminal operation settled before deleting that last feedback proof.
                    owner.settle_native_terminal(
                        &reviewer.id, &request.original,
                    ).await?;
                    let decision = review_decision
                        .as_ref()
                        .context("review feedback settlement has no source decision")?;
                    services
                        .clear_pending_native_source(&owner, &reviewer.id, decision.clone())
                        .await?;
                    services
                        .clear_review_feedback_receipt(
                            &owner,
                            settlement.target_agent_id(),
                            settlement.message().clone(),
                            settlement.sequence(),
                        )
                        .await?;
                    services
                        .clear_review_feedback_settlement(
                            &owner,
                            &reviewer.id,
                            settlement,
                        )
                        .await?;
                } else if let Some(decision) = review_decision {
                    services
                        .clear_pending_native_source(&owner, &reviewer.id, decision)
                        .await?;
                }
                Ok(())
            })
            .await
        })
    }

    /// Only the public synchronization boundary joins producers. The internal projection callback
    /// remains a fixed handoff wait so a producer cannot wait on itself through that callback.
    pub(crate) async fn join_review_delivery(&self, id: &str) -> Result<()> {
        self.join_root_operations(id).await
    }

    /// An explicit close retry may repair a failed producer, but never consumes its failure just
    /// to let shutdown pass. Recovery remains receipt-first/storage-only and uses the same key.
    pub(crate) async fn retry_failed_review_deliveries(&self, id: &str) -> Result<()> {
        let Some(services) = self.0.state().agent_services.clone() else {
            return Ok(());
        };
        if self.review_dispatcher().has_failed_producer(id) {
            let record = services.record(id).await?;
            Box::pin(self.recover_saved_review_deliveries(&record)).await?;
        }
        Ok(())
    }

    /// The existing public observation fence settles child producers before Current-backed pending
    /// markers are reconciled and the retained delivery operation is joined.
    pub(crate) async fn settle_review_deliveries(&self, id: &str) -> Result<()> {
        let Some(services) = self.0.state().agent_services.clone() else {
            return Ok(());
        };
        let record = services.record(id).await?;
        let records = if record.parent_thread_id.is_none() {
            services
                .store
                .list_threads_for_root(id)
                .await?
                .into_iter()
                .map(crate::Thread::from)
                .collect()
        } else {
            vec![record]
        };
        for child in records {
            if child.parent_thread_id.is_none() {
                continue;
            }
            if self.observed_thread(&child.id).is_some() {
                self.synchronize_observation(&child.id).await?;
            }
            // The ACK's cold-recovery state otherwise inflates every observation barrier, even
            // those with no children. Keep it out of the barrier's inline state; it still runs
            // under this same owner and is awaited before joining the original delivery jobs.
            Box::pin(self.acknowledge_parent_reports(&child)).await?;
        }
        self.join_review_delivery(id).await
    }
}

#[cfg(test)]
mod future_sizes {
    use super::*;

    use crate::test_support::bounded_future as check;

    #[test]
    fn review_settlement_futures_remain_bounded() {
        check("review settlement", |owner: &'static SessionRuntime| {
            owner.settle_review_deliveries("size")
        });
        check(
            "product observation barrier",
            |runtime: &'static crate::studio::StudioRuntime| {
                runtime.synchronize_thread_observation("size")
            },
        );
    }
}
