use super::*;
use pl_core::model::ApiCallEvent;
use pl_core::thread::ApiCallEventSink;

#[derive(Debug)]
pub(super) struct NativeCall {
    root_thread_id: Arc<str>,
    thread_id: Arc<str>,
    receipt: ApiCallEvent,
}

#[derive(Clone)]
pub(crate) struct NativeCallSink {
    root_thread_id: Arc<str>,
    thread_id: Arc<str>,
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
            receipt,
        };
        if self.writer.native_tx.try_send(event).is_err() {
            self.writer.native_gap.store(true, Ordering::Release);
            self.writer.work_notify.notify_one();
        }
    }
}

impl CallsStore {
    pub(crate) fn native_call_sink(&self, root: &str, thread: &str) -> NativeCallSink {
        NativeCallSink {
            root_thread_id: Arc::from(root),
            thread_id: Arc::from(thread),
            writer: self.writer.clone(),
        }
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
