//! Single realtime projection and retained reliable handoff.

use super::registry::ObservationServices;
use super::reports;
use super::slot::ObservationSlot;
use super::worker::WorkerState;
use crate::studio::storage::thread_writer::{
    HistoryChannel, HistoryStatus, PendingProjectionRetention, ProjectionRetention,
    ProjectionTransfer,
};
use crate::studio::thread_projection::{
    LiveProjection, project_activity, project_interactions, storage_state,
};
use crate::thread_assembler::agent_review::ReviewDeliverySource;
use crate::timeline::{MetaEventBus, SessionMetaSnapshot};
use any_agent::thread::{AgentHost, HistoryExport, ThreadSnapshot, UsageSummary};
use anyhow::{Context, Result};
use std::sync::Arc;

/// 同一稳定 Store 的串行执行驱动；借用投影，退出时将原批次归还 Store。
pub(in crate::studio) struct RetainedProjection {
    pub(in crate::studio) projection: LiveProjection,
    pub(in crate::studio) pending: Option<PendingHandoff>,
}

pub(super) struct ProjectionLease {
    pub(super) store: Arc<crate::studio::conversation_store::ConversationStore>,
    value: Option<RetainedProjection>,
}
impl ProjectionLease {
    fn claim(store: Arc<crate::studio::conversation_store::ConversationStore>) -> Result<Self> {
        let value = store.take_projection()?;
        Ok(Self { store, value })
    }
}
impl std::ops::Deref for ProjectionLease {
    type Target = RetainedProjection;
    fn deref(&self) -> &Self::Target {
        self.value.as_ref().expect("initialized projection lease")
    }
}
impl std::ops::DerefMut for ProjectionLease {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.value.as_mut().expect("initialized projection lease")
    }
}
impl Drop for ProjectionLease {
    fn drop(&mut self) {
        self.store.retain_projection(self.value.take());
    }
}

pub(super) struct LiveOwner {
    pub(super) export_history: Option<crate::history::RunHistoryLease>,
    pub(super) native_directory: Option<crate::studio::directory_state::NativeAgentObservation>,
    terminal_transfer: Arc<
        std::sync::Mutex<Option<Arc<crate::thread_assembler::review_dispatch::TerminalDelivery>>>,
    >,
    terminal_revocation: Arc<std::sync::atomic::AtomicU64>,
    terminal_floor: u64,
    pub(super) first_send: bool,
    config: crate::config::ConfigRuntime,
    model_updates: Option<tokio::sync::watch::Receiver<u64>>,
    qualification_revision: u64,
    pub(super) retained: ProjectionLease,
    pub(super) binding: Arc<crate::studio::ThreadStorageBinding>,
    activity_published: Option<crate::ThreadActivity>,
    runtime_published: Option<crate::ThreadRuntimeSnapshot>,
    committed_usage: Option<Arc<UsageSummary>>,
    incomplete_usage: bool,
    model_route_published: Option<crate::ThreadModelRouteSnapshot>,
    storage_published: Option<crate::ThreadStorageState>,
    display_readiness: DisplayReadiness,
    displayed_owner_revision: Option<u64>,
    terminal_display_dirty: bool,
    state: Arc<WorkerState>,
    meta_revision: u64,
    pub(super) channel: Arc<HistoryChannel>,
    thread: crate::Thread,
    pub(super) bus: MetaEventBus,
    slot: Arc<ObservationSlot>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DisplayReadiness {
    Pending,
    Ready,
    Revoked,
}

/// Which path a retained handoff batch came from; a retry never re-decides it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HandoffMode {
    /// The realtime path: accounting folded and the projection advanced with the delivery decision
    /// of the moment it was projected.
    Live,
    /// A commit the owner already held before this projection existed: folded for durability only,
    /// it never gains realtime publication rights.
    Behind,
}

pub(super) struct DisplayInputs<'a> {
    pub(super) history: &'a HistoryStatus,
    pub(super) committed_usage: Option<&'a Arc<UsageSummary>>,
    pub(super) incomplete_usage: bool,
    pub(super) live_usage: Option<&'a crate::ThreadRuntimeLiveUsage>,
}

/// One committed batch this projection owner prepared but has not handed to the writer yet.
pub(in crate::studio) struct PendingHandoff {
    pub(in crate::studio) write: Arc<HistoryExport>,
    pub(in crate::studio) prepared: Arc<crate::studio::thread_projection::PreparedEffect>,
    pub(in crate::studio) admitted: bool,
    /// 准入那一刻记录的首次准入事实；重入不重算。
    newly_admitted: bool,
    terminal: Option<Arc<crate::thread_assembler::review_dispatch::TerminalDelivery>>,
    pub(super) mode: HandoffMode,
    /// 可重入顺序的阶段与冻结事实；一笔批次只前进、只冻结一次。
    stage: HandoffStage,
    frozen: Option<FrozenFacts>,
}

/// 一个 retained handoff 的可重入阶段。只前进不回退；重入从当前阶段继续，
/// 不重复冻结，也不越过未完成的阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum HandoffStage {
    /// 已准备，尚未准入。
    Prepared,
    /// 已准入，事实尚未冻结。
    Admitted,
    /// 事实已冻结；固定窗口可能仍未签发。
    Frozen,
    /// 原批本地 handoff 已完成。
    Staged,
    /// 实际 terminal transfer 明确成功。
    Transferred,
    /// 显示 feed 已发。
    Displayed,
    /// RunCapture 已送。
    Exported,
}

/// 一笔批次只冻结一次的最小不可变事实与原窗口。
struct FrozenFacts {
    recorded_at: i64,
    display_eligible: bool,
    export: bool,
    usage: UsageSummary,
    /// 基线来源：owner snapshot 的 commit 序号，不与本批 effect 序号合并。
    current_revision: u64,
    owner_id: String,
    window: Option<Result<Arc<dyn pl_studio_protocol::run_capture::RunHistoryWindow>>>,
}

impl LiveOwner {
    pub(super) fn terminal_display_is_dirty(&self) -> bool {
        self.terminal_display_dirty
    }

    pub(super) async fn open(
        projector: &ObservationServices,
        handle: &AgentHost,
        thread: crate::Thread,
        slot: Arc<ObservationSlot>,
        state: Arc<WorkerState>,
    ) -> Result<Self> {
        let channel = state.channel.clone();
        let id = thread.id.clone();
        let conversation = projector.store.conversation_store(&id).await?;
        let binding = projector
            .session_of(&id)
            .map(|session| session.projection_storage_binding(&id))
            .transpose()?
            .flatten()
            .context("execution has no storage binding")?;
        let history = projector.store.history(&id).await?;
        conversation.validate_history(&history)?;
        anyhow::ensure!(
            Arc::ptr_eq(&channel, &binding.channel),
            "observer has a stale History channel"
        );
        let export_history = if projector
            .run_export
            .as_ref()
            .is_some_and(|port| port.is_member(&id))
        {
            let resources = projector.store.session_resources(&id)?;
            Some(crate::history::RunHistoryLease::new(&history, resources))
        } else {
            None
        };
        let runtime_epoch = handle.runtime_epoch();
        conversation.require_current_owner(runtime_epoch).await?;
        conversation.attach_execution(&binding)?;
        let bus = MetaEventBus::open(history.clone(), runtime_epoch);
        let prepared = async {
            bus.observe_loop(handle.clone());
            *state
                .bus
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(bus.clone());
            let runtime_epoch = handle.runtime_epoch();
            conversation
                .initialize_projection(Arc::new({
                    let channel = channel.clone();
                    move || {
                        let channel = channel.clone();
                        let database_id = history.database_id().to_owned();
                        Box::pin(async move {
                            let mut projection = LiveProjection::new();
                            projection.bind_execution(
                                channel.order_index(),
                                runtime_epoch,
                                database_id,
                            )?;
                            projection.restore_current()?;
                            Ok(RetainedProjection {
                                projection,
                                pending: None,
                            })
                        })
                    }
                }))
                .await?;
            let retained = ProjectionLease::claim(conversation.clone())?;
            let owner = Self {
                export_history,
                native_directory: state.native_directory.clone(),
                terminal_transfer: state.terminal_transfer.clone(),
                terminal_revocation: state.reconciliation_through.clone(),
                terminal_floor: state.progress.borrow().applied,
                first_send: state.observed_before_execution,
                config: projector.config.clone(),
                model_updates: None,
                qualification_revision: 0,
                retained,
                binding,
                activity_published: None,
                runtime_published: None,
                committed_usage: None,
                incomplete_usage: true,
                model_route_published: None,
                storage_published: None,
                display_readiness: DisplayReadiness::Pending,
                displayed_owner_revision: None,
                terminal_display_dirty: false,
                state: state.clone(),
                meta_revision: 1,
                channel,
                thread,
                bus: bus.clone(),
                slot,
            };
            owner.publish_retained()?;
            Ok(owner)
        }
        .await;
        match prepared {
            Ok(owner) => Ok(owner),
            Err(error) => {
                bus.close().await;
                match conversation
                    .close_current(handle, crate::thread_assembler::ClosePurpose::Preserve)
                    .await
                {
                    Ok(()) => Err(error),
                    Err(close) => Err(error.context(format!(
                        "closing current after observation initialization failure: {close:#}"
                    ))),
                }
            }
        }
    }

    /// Publishes how much this projection currently retains in its own tables.
    ///
    /// The projection owns the retained bodies and the Turn report accumulator, and both outlive
    /// the batch the writer already committed. The reliable channel's budget is what pauses new
    /// model/tool admission at a safe gap, so it has to see this number; nothing here waits for a
    /// GUI, because the owner publishes whether or not anyone is subscribed.
    fn retention(&self) -> ProjectionRetention {
        ProjectionRetention {
            resident_bytes: self.retained.projection.retained_bytes(),
            pending: self
                .retained
                .pending
                .as_ref()
                .filter(|pending| !pending.admitted)
                .map(|pending| PendingProjectionRetention {
                    sequence: pending.prepared.sequence,
                    prepared_bytes: pending.prepared.retained_bytes(),
                }),
        }
    }

    fn publish_retained(&self) -> Result<()> {
        self.channel.set_projection_retention(self.retention())
    }

    /// Projects the original cut once. Retry resumes the retained handoff.
    pub(super) async fn advance(
        &mut self,
        services: &ObservationServices,
        write: &Arc<HistoryExport>,
        snapshot: &ThreadSnapshot,
        mode: HandoffMode,
    ) -> Result<()> {
        let effect = &write.effect;
        anyhow::ensure!(
            self.retained.pending.is_none(),
            "a retained handoff must finish before projecting another effect"
        );
        let started = std::time::Instant::now();
        let prepared = match self.retained.projection.prepare_committed(
            (&self.thread).into(),
            effect,
            &write.state,
        ) {
            Ok(prepared) => prepared,
            Err(error) => {
                self.channel.fail_projection(
                    effect.sequence,
                    format!("live Thread projection failed: {error}"),
                );
                return Err(anyhow::anyhow!("live Thread projection failed: {error}"));
            }
        };
        self.retained.pending = Some(PendingHandoff {
            admitted: false,
            newly_admitted: false,
            write: Arc::clone(write),
            prepared,
            terminal: None,
            mode,
            stage: HandoffStage::Prepared,
            frozen: None,
        });
        let result = self.finish_pending(services, snapshot).await;
        tracing::debug!(
            target: "conversation_work",
            thread_id = self.thread.id,
            projection_handoff_elapsed_us = started.elapsed().as_micros() as u64,
            success = result.is_ok(),
            "live owner projection and handoff"
        );
        result
    }

    pub(super) async fn finish_pending(
        &mut self,
        services: &ObservationServices,
        snapshot: &ThreadSnapshot,
    ) -> Result<()> {
        // 仅 Prepared 阶段执行原四项准备、原资格检查与准入，并记录首次准入事实；其余阶段
        // 从各自守卫重入，不再重读当前 generation 的显示目录 patch 或 Mode::Ready。
        if self
            .retained
            .pending
            .as_ref()
            .is_some_and(|pending| pending.stage == HandoffStage::Prepared)
        {
            self.publish_retained()?;
            self.prepare_parent_report()?;
            self.prepare_terminal_delivery(services)?;
            self.prepare_handoff(services, snapshot)?;
            let newly_admitted = self
                .retained
                .pending
                .as_ref()
                .is_some_and(|pending| !pending.admitted);
            self.binding
                .conversation
                .admit_prepared(&self.binding, &mut self.retained)?;
            self.mark_admitted(newly_admitted);
        }
        // 可重入顺序：同一 retained handoff 只前进不回退，重入从当前阶段继续；
        // 本批未结清前不会处理下一批（advance 要求 pending 为空）。
        self.freeze_pending(services, snapshot)?;
        self.issue_pending_window().await;
        self.stage_local_handoff();
        self.transfer_pending_terminal(services).await?;
        self.publish_pending_display();
        self.export_pending(services).await;
        self.finish_pending_handoff();
        // 未走完阶段就不返回成功：让本遍失败并按原水位重试，避免在同一保留批次上空转。
        if self.retained.pending.is_some() {
            anyhow::bail!("retained handoff has not reached its terminal stage");
        }
        Ok(())
    }

    /// 准入成功后立即记录本批是否首次准入并推进到 `Admitted`；重入不再重算。
    fn mark_admitted(&mut self, newly_admitted: bool) {
        if let Some(pending) = self.retained.pending.as_mut()
            && pending.stage == HandoffStage::Prepared
        {
            pending.newly_admitted = newly_admitted;
            pending.stage = HandoffStage::Admitted;
        }
    }

    /// 阶段一：冻结本批事实（只一次）。时间戳换算失败时阶段仍为 `Admitted`，下一遍重试。
    fn freeze_pending(
        &mut self,
        services: &ObservationServices,
        snapshot: &ThreadSnapshot,
    ) -> Result<()> {
        let Some(pending) = self.retained.pending.as_ref() else {
            return Ok(());
        };
        if pending.stage != HandoffStage::Admitted {
            return Ok(());
        }
        let recorded_at = crate::history::milliseconds_from_seconds(pending.prepared.committed_at)?;
        let export = self.export_history.is_some()
            && services.run_export.as_ref().is_some_and(|exporter| {
                exporter.should_admit_effect(&self.thread.id, pending.prepared.sequence)
            });
        let owner_id = self
            .retained
            .projection
            .owner_id()
            .unwrap_or(&self.thread.id)
            .to_owned();
        let facts = FrozenFacts {
            recorded_at,
            display_eligible: pending.newly_admitted,
            export,
            usage: snapshot.usage_summary.clone(),
            current_revision: snapshot.commit_sequence,
            owner_id,
            window: None,
        };
        if let Some(pending) = self.retained.pending.as_mut() {
            pending.frozen = Some(facts);
            pending.stage = HandoffStage::Frozen;
        }
        Ok(())
    }

    /// 阶段一（续）：按原合同签发固定窗口；已签发则跳过。await 前不移走唯一状态。
    async fn issue_pending_window(&mut self) {
        let Some(pending) = self.retained.pending.as_ref() else {
            return;
        };
        if pending.stage != HandoffStage::Frozen {
            return;
        }
        let Some(frozen) = pending.frozen.as_ref() else {
            return;
        };
        if !frozen.export || frozen.window.is_some() {
            return;
        }
        let Some(history) = self.export_history.as_ref() else {
            return;
        };
        let window = history.issue_window().await;
        if let Some(pending) = self.retained.pending.as_mut()
            && let Some(frozen) = pending.frozen.as_mut()
        {
            frozen.window = Some(window);
        }
    }

    /// 阶段二：原批本地 handoff；窗口未签发时不推进阶段。
    fn stage_local_handoff(&mut self) {
        let Some(pending) = self.retained.pending.as_ref() else {
            return;
        };
        if pending.stage != HandoffStage::Frozen {
            return;
        }
        let Some(frozen) = pending.frozen.as_ref() else {
            return;
        };
        if frozen.export && frozen.window.is_none() {
            return;
        }
        if let Some(turn) =
            crate::studio::thread_projection::prepared_terminal_turn(&pending.prepared)
        {
            self.terminal_display_dirty |= self.slot.set_last_turn(turn);
        }
        let terminal = pending.terminal.clone();
        if let Some(terminal) = terminal {
            let mut transfer = self
                .terminal_transfer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            assert!(
                transfer.is_none(),
                "terminal responsibility was validated before admission"
            );
            *transfer = Some(terminal);
        }
        if let Some(pending) = self.retained.pending.as_mut() {
            pending.stage = HandoffStage::Staged;
        }
    }

    /// 阶段三：实际 terminal transfer 明确成功后才推进。
    async fn transfer_pending_terminal(&mut self, services: &ObservationServices) -> Result<()> {
        let Some(pending) = self.retained.pending.as_ref() else {
            return Ok(());
        };
        if pending.stage != HandoffStage::Staged {
            return Ok(());
        }
        super::worker::transfer_terminal(services, &self.state).await?;
        if let Some(pending) = self.retained.pending.as_mut() {
            pending.stage = HandoffStage::Transferred;
        }
        Ok(())
    }

    /// 阶段四：显示 feed；已过本阶段不重发。
    fn publish_pending_display(&mut self) {
        let Some(pending) = self.retained.pending.as_ref() else {
            return;
        };
        if pending.stage != HandoffStage::Transferred {
            return;
        }
        let Some(frozen) = pending.frozen.as_ref() else {
            return;
        };
        if frozen.display_eligible {
            self.bus.observe_effect(
                pending.write.effect.turn.as_ref(),
                &pending.prepared.history_events,
                frozen.recorded_at,
            );
        }
        if let Some(pending) = self.retained.pending.as_mut() {
            pending.stage = HandoffStage::Displayed;
        }
    }

    /// 阶段五：RunCapture；原 sink 返回后才推进，取消时留在 `Displayed` 由下一遍重试。
    async fn export_pending(&mut self, services: &ObservationServices) {
        let Some(pending) = self.retained.pending.as_ref() else {
            return;
        };
        if pending.stage != HandoffStage::Displayed {
            return;
        }
        let Some(frozen) = pending.frozen.as_ref() else {
            return;
        };
        if frozen.export {
            let Some(window) = frozen.window.as_ref() else {
                // 窗口仍不可用：义务保留，不推进阶段。
                return;
            };
            let Some(exporter) = services.run_export.as_ref() else {
                return;
            };
            // 原窗口始终留在槽位直到 sink 返回：成功只克隆 Arc；失败保留原错误与完整错误链，
            // 按现行 exporter 只格式化的合同重放错误链文本，不吞错误。
            let history = match window {
                Ok(window) => Ok(Arc::clone(window)),
                Err(error) => Err(anyhow::anyhow!("{error:#}")),
            };
            let thread_id = self.thread.id.clone();
            let sequence = pending.prepared.sequence;
            let lifecycle = crate::history::capture_lifecycle(&pending.prepared.history_events);
            let usage = frozen.usage.clone();
            let owner_id = frozen.owner_id.clone();
            let current_revision = frozen.current_revision;
            exporter
                .admit_live_handoff(pl_studio_protocol::run_capture::LiveEffect {
                    thread_id: &thread_id,
                    sequence,
                    lifecycle,
                    usage: &usage,
                    current_owner_id: &owner_id,
                    current_revision,
                    history,
                })
                .await;
        }
        if let Some(pending) = self.retained.pending.as_mut() {
            pending.stage = HandoffStage::Exported;
        }
    }

    /// 完成清槽：只有走完全部阶段才释放 retained handoff。
    fn finish_pending_handoff(&mut self) {
        if self
            .retained
            .pending
            .as_ref()
            .is_some_and(|pending| pending.stage == HandoffStage::Exported)
        {
            self.retained.pending = None;
        }
    }

    /// Freezes the managed terminal-delivery authority beside the retained batch.
    ///
    /// The delivery is not published to `WorkerState` yet: while `HistoryChannel::prepare` may still
    /// refuse the batch, this pending slot remains its sole owner. That prevents the next worker pass
    /// from starting delivery before the reliable handoff and keeps cancellation/retry on one batch.
    fn prepare_terminal_delivery(&mut self, services: &ObservationServices) -> Result<()> {
        let Some(pending) = self.retained.pending.as_ref() else {
            return Ok(());
        };
        if pending.terminal.is_some() {
            return Ok(());
        }
        let Some(original) = pending.prepared.parent_report.clone() else {
            return Ok(());
        };
        // Ordinary effects have no terminal material to transfer. Measure only after that
        // qualification; the retained batch cannot change during these synchronous borrows.
        let before = self.retention();
        let pending = self
            .retained
            .pending
            .as_mut()
            .expect("terminal batch was checked above");
        anyhow::ensure!(
            self.terminal_transfer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_none(),
            "terminal responsibility has not been handed over"
        );
        let authority = Arc::new(
            crate::thread_assembler::review_dispatch::TerminalAuthority::capture(
                &pending.write.state,
            )?,
        );
        let finish = pending.prepared.parent_finish.clone();
        let bytes = self
            .channel
            .terminal_material_bytes(&authority, &original, finish.as_deref());
        let source = before
            .pending
            .context("terminal batch has no charged identity")?;
        let prepared_bytes = source
            .prepared_bytes
            .checked_sub(pending.prepared.parent_report_retained_bytes())
            .context("terminal report exceeds its prepared batch charge")?;
        let transfer = ProjectionTransfer {
            source,
            after: ProjectionRetention {
                resident_bytes: before.resident_bytes,
                pending: Some(PendingProjectionRetention {
                    sequence: source.sequence,
                    prepared_bytes,
                }),
            },
        };
        let sequence = pending.write.effect.sequence;
        let Some(prepared) = Arc::get_mut(&mut pending.prepared) else {
            anyhow::bail!(
                "live Thread pending batch of commit {sequence} is unexpectedly shared before terminal retention"
            );
        };
        let retention = services
            .store
            .thread_persistence()
            .retain_terminal_material(&self.thread.id, &self.channel, bytes, Some(transfer))?;
        prepared.terminal_retention = Some(retention.clone());
        pending.terminal = Some(Arc::new(
            crate::thread_assembler::review_dispatch::TerminalDelivery {
                thread: self.thread.clone(),
                sequence,
                authority,
                original,
                finish,
                source: if self.first_send && sequence > self.terminal_floor {
                    ReviewDeliverySource::LiveTerminal
                } else {
                    ReviewDeliverySource::Reconciliation
                },
                revocation: self.terminal_revocation.clone(),
                channel: Some(self.channel.clone()),
                wake: sequence > self.terminal_floor,
                settlement: pending.prepared.parent_settlement,
                _material: Some(retention),
            },
        ));
        // The report moved from the pending-batch estimate to the managed terminal-material charge.
        // Publish the new absolute projection value before attempting the synchronous handoff.
        self.publish_retained()?;
        Ok(())
    }

    fn prepare_terminal_runtime(
        &mut self,
        services: &ObservationServices,
        snapshot: &ThreadSnapshot,
        sequence: u64,
        committed_at: i64,
    ) -> Result<()> {
        // Only this worker's original AgentHost supplies the live cut, including on retry.
        // Same-generation observation revisions are monotonic with its commit sequence, so a newer
        // accepted cut also covers this terminal; checkpoint revisions cannot establish that fact.
        anyhow::ensure!(
            snapshot.commit_sequence >= sequence,
            "terminal handoff requires its owner's snapshot through commit {} (got {})",
            sequence,
            snapshot.commit_sequence,
        );
        let accepted = services.events.patch_thread_runtime(
            self.native_directory.as_ref(),
            crate::studio::thread_projection::status(snapshot),
            committed_at,
            snapshot,
            None,
        )?;
        if self.native_directory.is_some()
            && accepted.is_none()
            && !services
                .events
                .native_observation_covers(self.native_directory.as_ref(), snapshot)
        {
            // A revoked token or resource is not an accepted cut.
            self.display_readiness = DisplayReadiness::Revoked;
            self.slot.retire_bus(&self.bus);
        }
        Ok(())
    }

    fn prepare_handoff(
        &mut self,
        services: &ObservationServices,
        snapshot: &ThreadSnapshot,
    ) -> Result<()> {
        let Some(pending) = &self.retained.pending else {
            return Ok(());
        };
        if crate::studio::thread_projection::prepared_terminal_turn(&pending.prepared).is_some() {
            // Behind also publishes a retained terminal, including a restart commit not saved yet.
            // Qualify the current live cut before any handoff, never the historical transfer's state.
            // This preserves newer Turns, version/token guards and explicit close; Behind still
            // produces no realtime frames. A failed patch leaves the original batch pending.
            let sequence = pending.write.effect.sequence;
            let committed_at = pending.write.effect.committed_at;
            self.prepare_terminal_runtime(services, snapshot, sequence, committed_at)?;
        }
        Ok(())
    }

    /// Freezes the original terminal report of the retained batch into its prepared content.
    ///
    /// Every await in here belongs to the pending slot: the slot keeps holding the original write
    /// and prepared content, a local clone carries the waits, and only a fully successful build is
    /// written back. A failure or a cancelled wait leaves the slot exactly as it was, so the next
    /// pass reuses the same batch instead of rebuilding the report from a later checkpoint.
    fn prepare_parent_report(&mut self) -> Result<()> {
        let (write, prepared) = match self.retained.pending.as_ref() {
            Some(pending) => (Arc::clone(&pending.write), Arc::clone(&pending.prepared)),
            None => return Ok(()),
        };
        let Some(turn) = write.effect.turn.as_ref().filter(|turn| {
            turn.state != any_agent::thread::TurnState::Running
                && self.thread.parent_thread_id.is_some()
        }) else {
            return Ok(());
        };
        // The retry of a batch whose report already exists reuses the original copy: the report is
        // the frozen receipt of this very commit, never rebuilt from a DTO or a newer checkpoint.
        if prepared.parent_report.is_some() {
            return Ok(());
        }
        let turn = turn.clone();
        let result = self
            .retained
            .projection
            .turn_result(&turn.turn_id)
            .cloned()
            .unwrap_or_default();
        // The report is built from read-only local clones while the slot keeps the only prepared
        // batch; only once the complete message exists are the clones dropped, so the write-back
        // below takes the slot's single strong reference and never copies the whole batch.
        let report = reports::terminal_message(
            &self.thread,
            &write.state,
            &turn,
            write.effect.sequence,
            &result,
        )?;
        drop(prepared);
        let shared = {
            let Some(pending) = self.retained.pending.as_mut() else {
                unreachable!(
                    "the pending handoff slot cannot vanish while its owner prepares its report"
                );
            };
            let settlement = reports::native_terminal_settlement(&write.state, &turn);
            match Arc::get_mut(&mut pending.prepared) {
                Some(batch) => {
                    batch.parent_report = Some(Arc::new(report));
                    batch.parent_finish = result.finish.map(Arc::new);
                    batch.parent_settlement = settlement;
                    None
                }
                // Before the handoff only this owner holds the batch; a second strong reference
                // is an internal invariant violation, reported while the slot stays retained.
                None => Some(pending.write.effect.sequence),
            }
        };
        if let Some(sequence) = shared {
            anyhow::bail!(
                "live Thread pending batch of commit {sequence} is unexpectedly shared before its handoff"
            );
        }
        // The report is now part of the retained batch: the Thread budget sees it before any
        // handoff attempt, and a refused handoff keeps the batch together with its report.
        self.publish_retained()?;
        Ok(())
    }

    pub(super) fn publish_display(
        &mut self,
        snapshot: &ThreadSnapshot,
        display: &DisplayInputs<'_>,
    ) {
        // A request arriving during this attempt must wait for the next one.
        let requested = *self.state.display_request.borrow();
        if self.display_readiness == DisplayReadiness::Revoked {
            self.state.display_failure.send_replace(Some((
                requested,
                Arc::new(anyhow::anyhow!("Thread display source was revoked")),
            )));
            return;
        }
        #[cfg(test)]
        self.state
            .display_passes
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let result = self.stream(snapshot, display);
            if result.is_err() && self.display_readiness == DisplayReadiness::Ready {
                self.publish_storage(snapshot, display.history);
            }
            result
        }))
        .unwrap_or_else(|_| Err(anyhow::anyhow!("Thread display projection panicked")));
        if let Err(error) = result {
            tracing::warn!(thread_id = self.thread.id, %error, "could not publish Thread display");
            self.displayed_owner_revision = None;
            if self.display_readiness == DisplayReadiness::Pending {
                self.state
                    .display_failure
                    .send_replace(Some((requested, Arc::new(error))));
            }
        }
    }

    fn stream(&mut self, snapshot: &ThreadSnapshot, display: &DisplayInputs<'_>) -> Result<()> {
        #[cfg(test)]
        if self.display_readiness == DisplayReadiness::Pending
            && self
                .slot
                .fail_initial_display
                .load(std::sync::atomic::Ordering::Relaxed)
        {
            anyhow::bail!("injected initial metadata projection failure");
        }
        let owner_changed = self.displayed_owner_revision != Some(snapshot.observation_revision);
        let usage_changed = display.committed_usage.is_some()
            && display.committed_usage != self.committed_usage.as_ref();
        let incomplete_usage = display.incomplete_usage || display.committed_usage.is_none();
        let live_usage_changed = self
            .runtime_published
            .as_ref()
            .and_then(|runtime| runtime.live_usage.as_ref())
            != display.live_usage;
        let model_changed = self
            .model_updates
            .as_ref()
            .is_some_and(|updates| *updates.borrow() != self.qualification_revision);
        let runtime_dirty = owner_changed
            || usage_changed
            || model_changed
            || live_usage_changed
            || incomplete_usage != self.incomplete_usage;
        if runtime_dirty {
            if usage_changed {
                self.committed_usage = display.committed_usage.cloned();
            }
            self.incomplete_usage = incomplete_usage;
            self.observe_runtime(snapshot, display)?;
        }
        if owner_changed {
            self.observe_activity(snapshot);
        }
        if self.update_storage(snapshot, display.history)
            || runtime_dirty
            || self.terminal_display_dirty
        {
            self.publish_session_meta(snapshot)?;
            self.terminal_display_dirty = false;
        }
        self.displayed_owner_revision = Some(snapshot.observation_revision);
        Ok(())
    }

    pub(super) async fn model_changed(&mut self) {
        if let Some(updates) = &mut self.model_updates
            && updates
                .wait_for(|revision| *revision != self.qualification_revision)
                .await
                .is_ok()
        {
            return;
        }
        std::future::pending::<()>().await;
    }

    fn observe_runtime(
        &mut self,
        snapshot: &ThreadSnapshot,
        display: &DisplayInputs<'_>,
    ) -> Result<()> {
        let at = self
            .runtime_published
            .as_ref()
            .map_or(self.thread.updated_at, |runtime| runtime.updated_at);
        let usage = usage_for_display(self.committed_usage.as_deref(), snapshot);
        let mut runtime = crate::studio::thread_projection::project_runtime(
            &self.thread.id,
            snapshot,
            at,
            &usage,
        )?;
        let mut model_route = crate::studio::model_route::projected(snapshot)?;
        runtime.live_usage = display.live_usage.cloned();
        runtime.usage.has_incomplete_usage |= self.incomplete_usage;
        let previous_model = self.model_route_published.as_ref();
        let same_model = match (previous_model, model_route.as_ref()) {
            (Some(previous), Some(current)) => {
                previous.account_id == current.account_id && previous.model_id == current.model_id
            }
            (None, None) => true,
            _ => false,
        };
        let same_selector = match (previous_model, model_route.as_ref()) {
            (Some(previous), Some(current)) => {
                same_model
                    && previous.revision == current.revision
                    && previous.effort == current.effort
                    && previous.service_tier == current.service_tier
            }
            (None, None) => true,
            _ => false,
        };
        if !same_model {
            self.model_updates = subscribe_model(&self.config, model_route.as_ref())?;
        }
        let qualification_revision = self
            .model_updates
            .as_mut()
            .map_or(0, |updates| *updates.borrow_and_update());
        if qualification_revision == self.qualification_revision && same_selector {
            if let (Some(previous), Some(current)) =
                (self.model_route_published.as_ref(), model_route.as_mut())
            {
                current.available = previous.available;
                current.unavailable_reason = previous.unavailable_reason.clone();
            }
        } else if model_route.is_some() {
            let config = self.config.read()?;
            crate::studio::model_route::annotate_availability(
                model_route.as_mut(),
                &self.thread,
                &config.config,
            )?;
        }
        if self.runtime_published.as_ref() == Some(&runtime)
            && self.model_route_published == model_route
        {
            self.qualification_revision = qualification_revision;
            return Ok(());
        }
        runtime.updated_at = crate::studio::unix_seconds();
        runtime.usage.updated_at = runtime.updated_at;
        self.qualification_revision = qualification_revision;
        self.model_route_published.clone_from(&model_route);
        self.runtime_published = Some(runtime);
        Ok(())
    }

    fn observe_activity(&mut self, snapshot: &ThreadSnapshot) {
        let activity =
            project_activity(&self.thread.id, snapshot, self.activity_published.as_ref());
        if activity != self.activity_published {
            self.activity_published = activity;
        }
    }

    fn publish_storage(&mut self, snapshot: &ThreadSnapshot, history: &HistoryStatus) {
        if self.update_storage(snapshot, history) {
            let _ = self.publish_session_meta(snapshot);
        }
    }

    fn update_storage(&mut self, snapshot: &ThreadSnapshot, history: &HistoryStatus) -> bool {
        let storage = Some(storage_state(snapshot, history));
        if storage == self.storage_published {
            return false;
        }
        self.storage_published = storage;
        true
    }

    fn publish_session_meta(&mut self, snapshot: &ThreadSnapshot) -> Result<()> {
        #[cfg(test)]
        if self.terminal_display_dirty
            && self
                .state
                .fail_terminal_display
                .load(std::sync::atomic::Ordering::Relaxed)
        {
            self.state
                .terminal_display_failures
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            anyhow::bail!("injected post-handoff metadata failure");
        }
        self.meta_revision = self.meta_revision.saturating_add(1);
        let active_turn = crate::studio::thread_projection::project_active_turn(
            &self.thread.id,
            snapshot,
            crate::studio::unix_seconds(),
        )?;
        let last_turn = self.slot.last_turn().as_deref().cloned();
        let interactions = project_interactions(&self.thread.id, snapshot)?;
        let pending_interaction_count = u32::try_from(interactions.len()).unwrap_or(u32::MAX);
        let plan = self
            .runtime_published
            .as_ref()
            .and_then(|runtime| runtime.plan.clone());
        let context_metrics = self
            .runtime_published
            .as_ref()
            .map(|runtime| runtime.usage.clone());
        let status = crate::studio::thread_projection::status(snapshot);
        let mode = crate::studio::thread_projection::saved_mode(snapshot)
            .ok()
            .flatten();
        let meta = SessionMetaSnapshot {
            thread_id: self.thread.id.clone(),
            status,
            title: Some(self.thread.title.clone()),
            parent_thread_id: self.thread.parent_thread_id.clone(),
            root_thread_id: self.thread.root_thread_id.clone(),
            owner_epoch: self.bus.runtime_epoch().to_string(),
            revision: self.meta_revision,
            active_turn,
            last_turn,
            activity: self.activity_published.clone(),
            usage: usage_for_display(self.committed_usage.as_deref(), snapshot),
            context_metrics,
            model_route: self.model_route_published.clone(),
            runtime: self.runtime_published.clone(),
            storage_state: self.storage_published.clone(),
            interactions,
            pending_interaction_count,
            plan,
            mode,
            execution_present: snapshot.execution.is_some(),
        };
        self.bus.update_session_meta(meta);
        if self.display_readiness == DisplayReadiness::Pending {
            self.display_readiness = DisplayReadiness::Ready;
            // Expose the source only after its first real metadata frame is published.
            self.slot.install_bus(self.bus.clone());
        }
        Ok(())
    }
}

fn usage_for_display(committed: Option<&UsageSummary>, snapshot: &ThreadSnapshot) -> UsageSummary {
    match committed {
        Some(committed) => {
            crate::studio::thread_projection::conversation_usage(committed, &snapshot.usage_summary)
        }
        None => {
            let missing = UsageSummary {
                pricing: any_agent::thread::UsagePricingSummary {
                    standard: any_agent::thread::UsageCostSummary {
                        incomplete: true,
                        ..Default::default()
                    },
                    actual: any_agent::thread::UsageCostSummary {
                        incomplete: true,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ..Default::default()
            };
            crate::studio::thread_projection::conversation_usage(&missing, &snapshot.usage_summary)
        }
    }
}

fn subscribe_model(
    config: &crate::config::ConfigRuntime,
    route: Option<&crate::ThreadModelRouteSnapshot>,
) -> Result<Option<tokio::sync::watch::Receiver<u64>>> {
    route
        .map(|route| {
            config.subscribe_native_model(
                pl_model::config::AccountModelKey {
                    account_id: route.account_id.clone(),
                    model_id: route.model_id.clone(),
                },
                false,
            )
        })
        .transpose()
        .map_err(Into::into)
}

impl Drop for LiveOwner {
    fn drop(&mut self) {
        self.slot.retire_bus(&self.bus);
        // The execution's storage binding owns attachment through all retries and close joins.
        // Dropping a failed projection must not revoke that still-resident binding.
    }
}
