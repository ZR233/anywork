use super::*;
use pl_core::model::ApiCallEvent;
use pl_core::thread::ApiCallEventSink;

#[derive(Debug)]
pub(super) struct NativeCall {
    root_thread_id: Arc<str>,
    thread_id: Arc<str>,
    run_id: Option<Arc<str>>,
    receipt: ApiCallEvent,
}

pub(super) enum NativeQueueEntry {
    Call(NativeCall),
    Cut(tokio::sync::oneshot::Sender<u64>),
}

#[derive(Clone)]
pub(crate) struct NativeCallSink {
    root_thread_id: Arc<str>,
    thread_id: Arc<str>,
    run_id: Option<Arc<str>>,
    writer: Arc<CallsWriter>,
}

impl std::fmt::Debug for NativeCallSink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("NativeCallSink")
            .field("thread_id", &self.thread_id)
            .finish_non_exhaustive()
    }
}

impl ApiCallEventSink for NativeCallSink {
    fn publish(&self, receipt: ApiCallEvent) {
        let event = NativeCall {
            root_thread_id: self.root_thread_id.clone(),
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            receipt,
        };
        if self
            .writer
            .native_tx
            .try_send(NativeQueueEntry::Call(event))
            .is_err()
        {
            self.writer.native_gap.store(true, Ordering::Release);
            self.writer.work_notify.notify_one();
        }
    }
}

/// 一条已持久化的供应商请求结算记录。
#[derive(Debug)]
pub struct NativeCallLedgerEntry {
    pub position: (i64, String),
    pub receipt: pl_model::runtime::ModelSubAttemptReceipt,
}

/// 观察点之前调用事实的持久化覆盖范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeCallLedgerCoverage {
    /// 账本已处理调用方创建观察点之前交给 writer 的全部事实。
    Complete,
    /// writer 观测到有事实未能保存。已保存条目仍可查阅。
    Incomplete,
}

enum LedgerPage<'a> {
    Run {
        run_id: &'a str,
        after: Option<&'a (i64, String)>,
    },
    Thread {
        before: Option<&'a (i64, String)>,
    },
    ThreadForward {
        after: Option<&'a (i64, String)>,
    },
}

impl CallsStore {
    pub(crate) fn native_call_sink(
        &self,
        root: &str,
        thread: &str,
        run_id: Option<Arc<str>>,
    ) -> NativeCallSink {
        NativeCallSink {
            root_thread_id: Arc::from(root),
            thread_id: Arc::from(thread),
            run_id,
            writer: self.writer.clone(),
        }
    }

    pub(crate) async fn flush_native(&self) -> Result<NativeCallLedgerCoverage> {
        ensure!(
            !self.writer.stopping.load(Ordering::Acquire),
            "calls writer is stopping"
        );
        let (acknowledge, cut) = tokio::sync::oneshot::channel();
        self.writer
            .native_tx
            .send(NativeQueueEntry::Cut(acknowledge))
            .await
            .context("native calls writer stopped before admitting the cut")?;
        let target = cut
            .await
            .context("native calls writer stopped before observing the cut")?;
        let mut progress = self.writer.materials.subscribe();
        loop {
            let state = progress.borrow_and_update().clone();
            if state.processed_ticket >= target {
                return Ok(
                    if state.statistics_gap || self.writer.native_gap.load(Ordering::Acquire) {
                        NativeCallLedgerCoverage::Incomplete
                    } else {
                        NativeCallLedgerCoverage::Complete
                    },
                );
            }
            if let Some(error) = state.last_error {
                anyhow::bail!("native call ledger could not reach its cut: {error}");
            }
            progress
                .changed()
                .await
                .context("native call ledger writer stopped")?;
        }
    }

    pub(crate) async fn thread_usage(
        &self,
        thread_id: &str,
    ) -> Result<pl_core::thread::UsageSummary> {
        read_thread_usage(&self.writer.db, thread_id).await
    }

    pub(crate) async fn turn_usage(
        &self,
        thread_id: &str,
        turn_id: &str,
    ) -> Result<pl_core::thread::UsageSummary> {
        let mut summary = pl_core::thread::UsageSummary::default();
        let mut after = None;
        loop {
            let page = self
                .list_native_ledger(
                    thread_id,
                    LedgerPage::ThreadForward {
                        after: after.as_ref(),
                    },
                )
                .await?;
            let Some(last) = page.last() else {
                return Ok(summary);
            };
            after = Some(last.position.clone());
            for entry in page {
                if entry.receipt.turn_id.as_deref() == Some(turn_id) {
                    let billing = &entry.receipt.billing;
                    if let Some(model) = &billing.model_id {
                        summary.binding = Some(pl_core::model::ModelUsageBinding {
                            route_identity: None,
                            model: model.clone(),
                            context_window: billing.context_window,
                            max_context_window: None,
                            auto_compact_limit: None,
                        });
                    }
                    fold_receipt(&mut summary, thread_id, &entry.receipt);
                }
            }
        }
    }

    pub(crate) async fn list_run_ledger(
        &self,
        thread_id: &str,
        run_id: &str,
        after: Option<&(i64, String)>,
    ) -> Result<Vec<NativeCallLedgerEntry>> {
        self.list_native_ledger(thread_id, LedgerPage::Run { run_id, after })
            .await
    }

    pub(crate) async fn list_native_ledger_before(
        &self,
        thread_id: &str,
        before: Option<&(i64, String)>,
    ) -> Result<Vec<NativeCallLedgerEntry>> {
        self.list_native_ledger(thread_id, LedgerPage::Thread { before })
            .await
    }

    async fn list_native_ledger(
        &self,
        thread_id: &str,
        page: LedgerPage<'_>,
    ) -> Result<Vec<NativeCallLedgerEntry>> {
        const SELECT: &str =
            "SELECT recorded_at,inference_id,billing_json FROM api_call_ledger WHERE thread_id=?";
        let mut params = vec![thread_id.into()];
        let mut sql = String::from(SELECT);
        let (boundary, order) = match page {
            LedgerPage::Run { run_id, after } => {
                sql.push_str(" AND run_id=?");
                params.push(run_id.into());
                (
                    after.map(|value| (" > ", value)),
                    " ORDER BY recorded_at,inference_id LIMIT 64",
                )
            }
            LedgerPage::Thread { before } => (
                before.map(|value| (" < ", value)),
                " ORDER BY recorded_at DESC,inference_id DESC LIMIT 64",
            ),
            LedgerPage::ThreadForward { after } => (
                after.map(|value| (" > ", value)),
                " ORDER BY recorded_at,inference_id LIMIT 64",
            ),
        };
        if let Some((operator, (recorded_at, inference_id))) = boundary {
            sql.push_str(" AND (recorded_at,inference_id)");
            sql.push_str(operator);
            sql.push_str("(?,?)");
            params.extend([(*recorded_at).into(), inference_id.as_str().into()]);
        }
        sql.push_str(order);
        self.writer
            .db
            .query_all_raw(statement(&sql, params))
            .await?
            .into_iter()
            .map(|row| {
                let inference_id: String = row.try_get("", "inference_id")?;
                let payload = serde_json::from_str(&row.try_get::<String>("", "billing_json")?)?;
                let receipt = pl_model::runtime::model_saved_sub_attempt_receipt(&payload)?;
                ensure!(
                    receipt.billing.inference_id == inference_id,
                    "run ledger receipt identity mismatch"
                );
                Ok(NativeCallLedgerEntry {
                    position: (row.try_get("", "recorded_at")?, inference_id),
                    receipt,
                })
            })
            .collect()
    }
}

async fn read_thread_usage(
    db: &impl ConnectionTrait,
    thread_id: &str,
) -> Result<pl_core::thread::UsageSummary> {
    let row = db
        .query_one_raw(statement(
            "SELECT summary_json FROM call_usage_totals WHERE thread_id=?",
            vec![thread_id.into()],
        ))
        .await?;
    row.map(|row| {
        Ok(serde_json::from_str(
            &row.try_get::<String>("", "summary_json")?,
        )?)
    })
    .transpose()
    .map(Option::unwrap_or_default)
}

pub(super) async fn add_thread_usage(
    tx: &DatabaseTransaction,
    thread_id: &str,
    billing: &pl_core::context::OpaquePayload,
) -> Result<()> {
    let receipt = pl_model::runtime::model_saved_sub_attempt_receipt(billing)?;
    let mut summary = read_thread_usage(tx, thread_id).await?;
    fold_receipt(&mut summary, thread_id, &receipt);
    tx.execute_raw(statement(
        "INSERT INTO call_usage_totals(thread_id,summary_json) VALUES(?,?)
         ON CONFLICT(thread_id) DO UPDATE SET summary_json=excluded.summary_json",
        vec![thread_id.into(), serde_json::to_string(&summary)?.into()],
    ))
    .await?;
    Ok(())
}

pub(crate) fn fold_receipt(
    summary: &mut pl_core::thread::UsageSummary,
    thread_id: &str,
    receipt: &pl_model::runtime::ModelSubAttemptReceipt,
) -> CallStatus {
    use pl_core::usage::{UsageOutcome, UsageSource};
    use pl_model::completion::InferenceAttemptOutcome;

    let record = &receipt.billing;
    let attempt = record
        .attempt
        .as_ref()
        .expect("validated call ledger receipt");
    let (status, outcome) = match attempt.outcome {
        InferenceAttemptOutcome::Succeeded => (CallStatus::Committed, UsageOutcome::Succeeded),
        InferenceAttemptOutcome::Failed => (CallStatus::Failed, UsageOutcome::Failed),
        InferenceAttemptOutcome::Cancelled => (CallStatus::Cancelled, UsageOutcome::Cancelled),
    };
    let source = UsageSource {
        thread_id: thread_id.to_owned(),
        call_id: record.inference_id.clone(),
        turn_id: receipt.turn_id.clone(),
        effect_sequence: 0,
        observed_at: record.recorded_at,
        purpose: record.purpose.clone(),
        outcome,
    };
    let usage = pl_model::model::usage::model_usage(&record.accounting.usage);
    if status == CallStatus::Committed
        && record.purpose.as_deref() == Some("turn")
        && let Some(timing) = record.timing
        && let Some(output_tokens) =
            pl_model::model::usage::throughput_output_tokens(timing, &record.accounting.usage)
    {
        summary.observe_committed_usage(
            &usage,
            source.clone(),
            Some(pl_core::usage::UsageThroughputSample {
                output_tokens,
                response_millis: timing.response_millis,
            }),
        );
    }
    summary.add_usage_sample(&usage, source, false, None, Some(attempt.usage_is_terminal));
    crate::studio::thread_projection::fold_billing_pricing(summary, record);
    status
}

impl NativeCall {
    pub(super) fn prepare(self) -> Result<PreparedRecord> {
        use pl_model::completion::InferenceAttemptOutcome;

        let receipt = pl_model::runtime::model_sub_attempt_receipt(&self.receipt)?;
        let status = match receipt
            .billing
            .attempt
            .as_ref()
            .expect("validated call")
            .outcome
        {
            InferenceAttemptOutcome::Succeeded => CallStatus::Committed,
            InferenceAttemptOutcome::Failed => CallStatus::Failed,
            InferenceAttemptOutcome::Cancelled => CallStatus::Cancelled,
        };
        let retention = if matches!(
            receipt.billing.purpose.as_deref(),
            Some("title" | "review" | "compaction")
        ) {
            CallRetention::Internal
        } else {
            CallRetention::Turn
        };
        let mut record = event::billing_record(
            &self.root_thread_id,
            &self.thread_id,
            retention,
            &receipt.billing,
            status,
        );
        record.turn_id = receipt.turn_id;
        Ok(PreparedRecord::native(
            record,
            self.receipt.payload,
            self.run_id,
        ))
    }
}

pub(super) fn accept_native(shared: &CallsWriter, entry: NativeQueueEntry) {
    let event = match entry {
        NativeQueueEntry::Call(event) => event,
        NativeQueueEntry::Cut(reply) => {
            let _ = reply.send(shared.admitted_ticket.load(Ordering::Acquire));
            return;
        }
    };
    let record = match event.prepare() {
        Ok(record) => record,
        Err(error) => {
            fail_mutation(shared, &error.to_string());
            return;
        }
    };
    let mutation = CallMutation::Billing(Box::new(record));
    let bytes = mutation.estimated_bytes();
    let mut queue = shared
        .queue
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if queue.len() >= MAX_QUEUE_MUTATIONS
        || queue_bytes(&queue).saturating_add(bytes) > MAX_QUEUE_BYTES
    {
        drop(queue);
        fail_mutation(shared, "call writer queue is full");
        return;
    }
    let ticket = shared
        .admitted_ticket
        .fetch_add(1, Ordering::AcqRel)
        .wrapping_add(1);
    queue.push_back(QueuedCallMutation {
        ticket,
        accepted_at: tokio::time::Instant::now(),
        bytes,
        mutation,
    });
}
