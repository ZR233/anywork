//! Native source obligation, atomically appended with the original terminal History batch.
//! Recipient Current is independent: its accepted marker is retained until the source's
//! acknowledgement is durable. No History scan, checkpoint reconstruction or new report store.
use super::{
    SessionRuntime,
    agent_review::ReviewDeliverySource,
    pending_delivery::{PendingNativeDelivery, PendingNativeDeliverySource},
    review_dispatch::{TerminalAuthority, TerminalDelivery},
};
use crate::history::{
    HistoryDemand, HistoryError, HistoryEvent, HistoryEventKind, HistoryEventRecord, HistoryStore,
    HistoryTimelineRole,
};
use any_agent::thread::{ThreadSnapshot, inbox::ThreadMessage};
use anyhow::{Context, Result, ensure};
use pl_studio_storage::resource_store::FileResourceStore;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, atomic::AtomicU64};

const KIND: &str = "native_terminal_obligation";
const SETTLED: &str = "native_terminal_settled:";
const ACCEPTED: &str = "native_terminal_parent_accepted:";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TerminalReportIdentity {
    child_id: String,
    commit_sequence: u64,
    turn_id: String,
    input_id: Option<String>,
    turn: TerminalTurnIdentity,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TerminalTurnIdentity {
    turn_id: String,
    input_id: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FrozenNativeTerminal {
    version: u32,
    message: ThreadMessage,
    digest: String,
    authority: Arc<TerminalAuthority>,
    finish: Option<Arc<pl_tool::finish_turn::SavedFinishTurn>>,
}

/// The original message exists only in parent_report:{message_id}. This persisted obligation
/// retains identity and authority, not a second permanent copy of that report's payload/context.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct NativeTerminalObligation {
    version: u32,
    message_id: String,
    report_event_id: String,
    digest: String,
    authority: Arc<TerminalAuthority>,
    finish: Option<Arc<pl_tool::finish_turn::SavedFinishTurn>>,
}

fn obligation_id(message_id: &str) -> String {
    format!("{KIND}:{message_id}")
}

/// Called only by the Native History writer, before the terminal transaction is committed.
pub(crate) async fn obligation_event(
    original: &ThreadMessage,
    snapshot: &ThreadSnapshot,
    finish: Option<Arc<pl_tool::finish_turn::SavedFinishTurn>>,
    resources: &FileResourceStore,
    recorded_at: i64,
    run_id: any_agent::thread::current::RuntimeEpoch,
) -> Result<HistoryEvent> {
    let pending = PendingNativeDelivery::from_terminal_message(original.clone(), false)?;
    let PendingNativeDeliverySource::Terminal { child_id, .. } = pending.source() else {
        anyhow::bail!("Native terminal obligation has no terminal source");
    };
    let frozen = NativeTerminalObligation {
        version: 1,
        message_id: original.id.clone(),
        report_event_id: format!("parent_report:{}", original.id),
        digest: original.digest(),
        authority: Arc::new(TerminalAuthority::capture(snapshot)?),
        finish,
    };
    let reference =
        pl_studio_storage::thread_writer::store_json(resources, serde_json::to_vec(&frozen)?)
            .await?;
    let mut event = HistoryEvent::new(
        obligation_id(&original.id),
        HistoryEventKind::Other(KIND.into()),
        HistoryTimelineRole::Hidden,
        recorded_at,
    );
    event.run_id = Some(run_id.to_string());
    event.message_id = Some(original.id.clone());
    event.source = Some(pl_studio_storage::thread_writer::delivery::source(
        child_id, KIND,
    ));
    event.payload_schema = "pl.studio.native-terminal-obligation/1".into();
    event.payload_json = serde_json::to_string(&serde_json::json!({
        "messageDigest": frozen.digest,
        "content": {"obligation": reference}
    }))?;
    Ok(event)
}

async fn read_frozen(
    event: &HistoryEventRecord,
    resources: &FileResourceStore,
    child: &str,
    store: &crate::studio::StudioStore,
) -> Result<FrozenNativeTerminal> {
    ensure!(
        event.kind.as_str() == KIND
            && event.payload_schema == "pl.studio.native-terminal-obligation/1",
        "invalid Native terminal obligation envelope"
    );
    let payload: serde_json::Value = serde_json::from_str(&event.payload_json)?;
    let bytes = pl_studio_storage::thread_writer::resources::read_material(
        resources,
        &payload["content"]["obligation"],
        None,
    )
    .await?
    .context("Native terminal obligation has no frozen material")?;
    let frozen: NativeTerminalObligation = serde_json::from_slice(&bytes)?;
    ensure!(
        frozen.report_event_id == format!("parent_report:{}", frozen.message_id),
        "Native terminal obligation original reference conflict"
    );
    let reader = store.open_history_reader(child).await?;
    let original_event = reader
        .read_event(frozen.report_event_id.clone(), HistoryDemand::default())
        .await;
    reader.close().await;
    let original_event = original_event?;
    ensure!(
        original_event.kind == HistoryEventKind::ParentReportRecorded
            && original_event.message_id.as_deref() == Some(frozen.message_id.as_str())
            && original_event.source
                == Some(pl_studio_storage::thread_writer::delivery::source(
                    child,
                    "parent_report"
                )),
        "Native terminal original event identity conflict"
    );
    let original_payload: serde_json::Value = serde_json::from_str(&original_event.payload_json)?;
    let original_bytes = pl_studio_storage::thread_writer::resources::read_material(
        resources,
        &original_payload["deliveryRef"],
        None,
    )
    .await?
    .context("Native terminal original has no material")?;
    let original: any_agent::context::OpaquePayload = serde_json::from_slice(&original_bytes)?;
    ensure!(
        original.format() == "pl.studio.parent-report" && original.version() == 1,
        "Native terminal original payload format conflict"
    );
    let message: ThreadMessage = serde_json::from_str(original.content())?;
    let pending = PendingNativeDelivery::from_terminal_message(message.clone(), false)?;
    ensure!(
        frozen.version == 1
            && payload["messageDigest"].as_str() == Some(frozen.digest.as_str())
            && message.id == frozen.message_id
            && message.digest() == frozen.digest
            && event.event_id == obligation_id(&frozen.message_id)
            && event.message_id.as_deref() == Some(frozen.message_id.as_str())
            && event.source
                == Some(pl_studio_storage::thread_writer::delivery::source(
                    child, KIND
                ))
            && pl_studio_session::native_report::terminal_report_run_id(&message).is_none_or(
                |run_id| {
                    original_event.run_id.as_deref() == Some(run_id.as_str())
                        && event.run_id.as_deref() == Some(run_id.as_str())
                }
            )
            && matches!(pending.source(), PendingNativeDeliverySource::Terminal {child_id, ..} if child_id == child),
        "Native terminal obligation identity conflict"
    );
    Ok(FrozenNativeTerminal {
        version: frozen.version,
        message,
        digest: frozen.digest,
        authority: frozen.authority,
        finish: frozen.finish,
    })
}

async fn event_optional(history: &HistoryStore, id: String) -> Result<Option<HistoryEventRecord>> {
    let reader = history.reader();
    let result = reader.read_event(id, HistoryDemand::default()).await;
    reader.close().await;
    match result {
        Ok(event) => Ok(Some(event)),
        Err(HistoryError::NotFound(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Startup discovery reads only explicit source obligations, never all terminal History.
pub(crate) async fn saved_obligations(
    store: &crate::studio::StudioStore,
    child: &crate::Thread,
) -> Result<Vec<FrozenNativeTerminal>> {
    let reader = match store.open_history_reader(&child.id).await {
        Ok(reader) => reader,
        Err(error)
            if error
                .downcast_ref::<crate::StudioError>()
                .is_some_and(|error| error.code == crate::StudioErrorCode::NotFound) =>
        {
            return Ok(Vec::new());
        }
        Err(error) => return Err(error),
    };
    let events = reader
        .unsettled_source_events(
            pl_studio_storage::thread_writer::delivery::source(&child.id, KIND),
            KIND.into(),
            SETTLED.into(),
        )
        .await;
    reader.close().await;
    let resources = FileResourceStore::new(store.product().session_resources_dir(&child.id)?);
    let mut frozen = Vec::new();
    for event in events? {
        frozen.push(read_frozen(&event, &resources, &child.id, store).await?);
    }
    Ok(frozen)
}

impl SessionRuntime {
    pub(crate) async fn saved_native_terminal_obligations(
        &self,
        child: &crate::Thread,
    ) -> Result<Vec<FrozenNativeTerminal>> {
        if child
            .parent_thread_id
            .as_deref()
            .is_none_or(|parent| self.parent_is_acp(parent))
        {
            return Ok(Vec::new());
        }
        let services = self
            .0
            .state()
            .host
            .agent_services
            .clone()
            .context("terminal services unavailable")?;
        saved_obligations(&services.store, child).await
    }

    pub(crate) async fn recover_native_terminal_obligations(
        &self,
        child: &crate::Thread,
    ) -> Result<()> {
        for frozen in self.saved_native_terminal_obligations(child).await? {
            let pending =
                PendingNativeDelivery::from_terminal_message(frozen.message.clone(), false)?;
            let services = self
                .0
                .state()
                .host
                .agent_services
                .clone()
                .context("terminal services unavailable")?;
            let channel = services
                .store
                .product()
                .thread_persistence()
                .history_channel(&child.id);
            let retained = services
                .store
                .product()
                .thread_persistence()
                .retain_terminal_material(
                    &child.id,
                    &channel,
                    (serde_json::to_vec(&frozen)?.len() as u64)
                        .saturating_mul(4)
                        .saturating_add(8192),
                    None,
                )?;
            self.start_terminal_delivery(Arc::new(TerminalDelivery {
                thread: child.clone(),
                sequence: pending
                    .terminal_sequence()
                    .context("Native terminal sequence missing")?,
                authority: frozen.authority,
                original: Arc::new(frozen.message),
                finish: frozen.finish,
                source: ReviewDeliverySource::Reconciliation,
                revocation: Arc::new(AtomicU64::new(u64::MAX)),
                channel: None,
                wake: false,
                settlement: super::wake_leases::NativeTerminalSettlement::DrainExisting,
                _material: Some(retained),
            }))
            .await?;
        }
        Ok(())
    }

    async fn native_terminal_phase(
        &self,
        child: &str,
        original: &ThreadMessage,
        phase: &str,
        write: bool,
    ) -> Result<bool> {
        let services = self
            .0
            .state()
            .host
            .agent_services
            .clone()
            .context("terminal services unavailable")?;
        if services
            .store
            .product()
            .catalog()
            .agent_by_thread(child)
            .is_none()
        {
            // No surviving source identity can discover an obligation on a future restart.
            return Ok(false);
        }
        let history = services.store.history(child).await?;
        let Some(event) = event_optional(&history, obligation_id(&original.id)).await? else {
            // Legacy originals are not inferred to be owed work.
            return Ok(false);
        };
        let resources =
            FileResourceStore::new(services.store.product().session_resources_dir(child)?);
        let frozen = read_frozen(&event, &resources, child, &services.store).await?;
        ensure!(
            frozen.message == *original,
            "Native terminal phase conflicts with frozen original"
        );
        let id = format!("{phase}{}", original.id);
        if let Some(saved) = event_optional(&history, id.clone()).await? {
            let payload: serde_json::Value = serde_json::from_str(&saved.payload_json)?;
            ensure!(
                payload["messageDigest"].as_str() == Some(frozen.digest.as_str())
                    && saved.kind.as_str() == phase.trim_end_matches(':')
                    && saved.payload_schema == "pl.studio.native-terminal-phase/1"
                    && saved.message_id.as_deref() == Some(original.id.as_str())
                    && saved.source
                        == Some(pl_studio_storage::thread_writer::delivery::source(
                            child, KIND
                        )),
                "Native terminal phase identity conflict"
            );
            return Ok(true);
        }
        if !write {
            return Ok(false);
        }
        // Stable timestamps and material make a cancelled append retry the identical event.
        let mut event = HistoryEvent::new(
            id,
            HistoryEventKind::Other(phase.trim_end_matches(':').into()),
            HistoryTimelineRole::Hidden,
            0,
        );
        event.message_id = Some(original.id.clone());
        event.source = Some(pl_studio_storage::thread_writer::delivery::source(
            child, KIND,
        ));
        event.payload_schema = "pl.studio.native-terminal-phase/1".into();
        event.payload_json =
            serde_json::to_string(&serde_json::json!({"messageDigest": frozen.digest}))?;
        history.accept_batch(&[event]).await?;
        Ok(true)
    }

    pub(crate) async fn native_terminal_parent_accepted(
        &self,
        child: &str,
        original: &ThreadMessage,
    ) -> Result<bool> {
        self.native_terminal_phase(child, original, ACCEPTED, false)
            .await
    }

    pub(crate) async fn native_terminal_is_settled(
        &self,
        child: &str,
        original: &ThreadMessage,
    ) -> Result<bool> {
        self.native_terminal_phase(child, original, SETTLED, false)
            .await
    }

    pub(crate) async fn settle_native_terminal(
        &self,
        child: &str,
        original: &ThreadMessage,
    ) -> Result<()> {
        self.native_terminal_phase(child, original, SETTLED, true)
            .await?;
        Ok(())
    }

    pub(crate) async fn settle_native_terminal_id(
        &self,
        child: &str,
        message_id: &str,
    ) -> Result<()> {
        let services = self
            .0
            .state()
            .host
            .agent_services
            .clone()
            .context("terminal services unavailable")?;
        let history = services.store.history(child).await?;
        if let Some(event) = event_optional(&history, obligation_id(message_id)).await? {
            let resources =
                FileResourceStore::new(services.store.product().session_resources_dir(child)?);
            let frozen = read_frozen(&event, &resources, child, &services.store).await?;
            self.settle_native_terminal(child, &frozen.message).await?;
        }
        Ok(())
    }

    /// Recipient accepted is already durable. The source ACK must precede recipient cleanup.
    pub(crate) async fn acknowledge_native_terminal_pending(
        &self,
        pending: &PendingNativeDelivery,
    ) -> Result<()> {
        let PendingNativeDeliverySource::Terminal {
            child_id,
            terminal_sequence: _,
        } = pending.source()
        else {
            return Ok(());
        };
        if pending.is_review_decision() {
            return Ok(());
        }
        if pending.message().payload.format() == "pl.studio.turn-report" {
            return self
                .native_terminal_phase(child_id, pending.message(), ACCEPTED, true)
                .await
                .map(drop);
        }
        self.acknowledge_native_terminal_aux(child_id, pending)
            .await
    }

    // Report recovery is a deep close path; keep the exceptional review decoder and its
    // History reread out of the ordinary acknowledgement frame.
    fn acknowledge_native_terminal_aux<'a>(
        &'a self,
        child_id: &'a str,
        pending: &'a PendingNativeDelivery,
    ) -> impl std::future::Future<Output = Result<()>> + Send + 'a {
        Box::pin(async move {
            if pending.message().payload.format() == super::review_delivery::MESSAGE_FORMAT
                && matches!(
                    pending.message().payload.version(),
                    super::review_delivery::LEGACY_MESSAGE_VERSION
                        | super::review_delivery::MESSAGE_VERSION
                )
            {
                let exception: super::review_delivery::ReviewDeliveryException =
                    serde_json::from_str(pending.message().payload.content())?;
                let message_id = match pending.message().payload.version() {
                    super::review_delivery::MESSAGE_VERSION => exception
                        .original_report_id
                        .clone()
                        .context("versioned review exception has no frozen source report ID")?,
                    super::review_delivery::LEGACY_MESSAGE_VERSION => {
                        ensure!(
                            exception.original_report_id.is_none(),
                            "legacy review exception unexpectedly carries a source report ID"
                        );
                        pl_studio_session::native_report::legacy_terminal_report_id(
                            child_id,
                            std::num::NonZeroU64::new(exception.terminal_sequence)
                                .context("legacy review exception has a zero terminal sequence")?,
                        )
                    }
                    _ => unreachable!("review exception version was checked above"),
                };
                let services = self
                    .0
                    .state()
                    .host
                    .agent_services
                    .clone()
                    .context("terminal services unavailable")?;
                let history = services.store.history(child_id).await?;
                let event = event_optional(&history, obligation_id(&message_id))
                    .await?
                    .context("review exception source obligation is missing")?;
                let resources = FileResourceStore::new(
                    services.store.product().session_resources_dir(child_id)?,
                );
                let frozen = read_frozen(&event, &resources, child_id, &services.store).await?;
                let report: TerminalReportIdentity =
                    serde_json::from_str(frozen.message.payload.content())?;
                ensure!(
                    frozen.message.id == message_id
                        && frozen.message.payload.format() == "pl.studio.turn-report"
                        && frozen.message.payload.version() == 3
                        && (pending.message().payload.version()
                            != super::review_delivery::LEGACY_MESSAGE_VERSION
                            || frozen.message.id
                                == pl_studio_session::native_report::legacy_terminal_report_id(
                                    child_id,
                                    std::num::NonZeroU64::new(exception.terminal_sequence)
                                        .context(
                                            "legacy review exception has a zero terminal sequence",
                                        )?,
                                ))
                        && pl_studio_session::native_report::terminal_report_matches(
                            &frozen.message,
                            child_id,
                            exception.terminal_sequence,
                        )
                        && report.child_id == child_id
                        && report.commit_sequence == exception.terminal_sequence
                        && report.turn_id == exception.turn_id
                        && report.turn.turn_id == exception.turn_id
                        && report.input_id == exception.input_id
                        && report.turn.input_id == exception.input_id,
                    "review exception source report identity or turn association conflict"
                );
                self.settle_native_terminal(child_id, &frozen.message)
                    .await?;
            } else {
                let services = self
                    .0
                    .state()
                    .host
                    .agent_services
                    .clone()
                    .context("terminal services unavailable")?;
                let history = services.store.history(child_id).await?;
                let id = pending.message().id.as_str();
                if let Some(event) = event_optional(&history, obligation_id(id)).await? {
                    let resources = FileResourceStore::new(
                        services.store.product().session_resources_dir(child_id)?,
                    );
                    let frozen = read_frozen(&event, &resources, child_id, &services.store).await?;
                    self.settle_native_terminal(child_id, &frozen.message)
                        .await?;
                }
            }
            Ok(())
        })
    }
}
