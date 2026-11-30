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
        if self.writer.native_tx.try_send(event).is_err() {
            self.writer.native_gap.store(true, Ordering::Release);
            self.writer.work_notify.notify_one();
        }
    }
}

pub(crate) struct RunLedgerEntry {
    pub(crate) position: (i64, String),
    pub(crate) receipt: pl_model::runtime::ModelSubAttemptReceipt,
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

    pub(crate) async fn list_run_ledger(
        &self,
        thread_id: &str,
        run_id: &str,
        after: Option<&(i64, String)>,
    ) -> Result<Vec<RunLedgerEntry>> {
        const SELECT: &str = "SELECT recorded_at,inference_id,billing_json FROM api_call_ledger
            WHERE thread_id=? AND run_id=?";
        const ORDER: &str = "ORDER BY recorded_at,inference_id LIMIT 64";
        let mut params = vec![thread_id.into(), run_id.into()];
        let sql = if let Some((recorded_at, inference_id)) = after {
            params.extend([(*recorded_at).into(), inference_id.as_str().into()]);
            format!("{SELECT} AND (recorded_at,inference_id) > (?,?) {ORDER}")
        } else {
            format!("{SELECT} {ORDER}")
        };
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
                Ok(RunLedgerEntry {
                    position: (row.try_get("", "recorded_at")?, inference_id),
                    receipt,
                })
            })
            .collect()
    }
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
        let mut prepared = PreparedRecord::new(record)?;
        prepared.billing = Some(self.receipt.payload);
        prepared.run_id = self.run_id;
        Ok(prepared)
    }
}

pub(super) fn accept_native(shared: &CallsWriter, event: NativeCall) {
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
