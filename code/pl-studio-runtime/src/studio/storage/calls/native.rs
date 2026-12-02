use super::*;
use any_agent::model::ApiCallEvent;
use any_agent::thread::ApiCallEventSink;

#[derive(Debug)]
pub(super) struct NativeCall {
    root_thread_id: Arc<str>,
    thread_id: Arc<str>,
    run_id: Option<Arc<str>>,
    identity: Option<CallIdentity>,
    receipt: ApiCallEvent,
}

#[derive(Clone)]
pub(crate) struct NativeCallSink {
    root_thread_id: Arc<str>,
    thread_id: Arc<str>,
    run_id: Option<Arc<str>>,
    identity: Option<CallIdentity>,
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
            identity: self.identity.clone(),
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
    /// 未绑定 Agent 身份的 Native 入口；账本仍写 `kind='native'`，身份列留待回填。
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "测试夹具用的无身份入口；生产只经 native_call_sink_for_agent"
        )
    )]
    pub(crate) fn native_call_sink(
        &self,
        root: &str,
        thread: &str,
        run_id: Option<Arc<str>>,
    ) -> NativeCallSink {
        self.native_call_sink_for_agent(root, thread, run_id, None)
    }

    /// 绑定执行实例身份的 Native 入口；身份随终态一起进入账本、累计摘要与样本。
    pub(crate) fn native_call_sink_for_agent(
        &self,
        root: &str,
        thread: &str,
        run_id: Option<Arc<str>>,
        identity: Option<CallIdentity>,
    ) -> NativeCallSink {
        NativeCallSink {
            root_thread_id: Arc::from(root),
            thread_id: Arc::from(thread),
            run_id,
            identity,
            writer: self.writer.clone(),
        }
    }

    pub(crate) async fn thread_usage(
        &self,
        thread_id: &str,
    ) -> Result<any_agent::thread::UsageSummary> {
        read_thread_usage(&self.writer.db, thread_id).await
    }

    pub(crate) async fn list_run_ledger(
        &self,
        thread_id: &str,
        run_id: &str,
        after: Option<&(i64, String)>,
    ) -> Result<Vec<RunLedgerEntry>> {
        const SELECT: &str = "SELECT recorded_at,inference_id,billing_json FROM api_call_ledger
            WHERE kind='native' AND thread_id=? AND run_id=?";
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

async fn read_thread_usage(
    db: &impl ConnectionTrait,
    thread_id: &str,
) -> Result<any_agent::thread::UsageSummary> {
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
    billing: &any_agent::context::OpaquePayload,
    identity: Option<&CallIdentity>,
) -> Result<()> {
    let receipt = pl_model::runtime::model_saved_sub_attempt_receipt(billing)?;
    let mut summary = read_thread_usage(tx, thread_id).await?;
    fold_receipt(&mut summary, thread_id, &receipt);
    tx.execute_raw(statement(
        "INSERT INTO call_usage_totals(thread_id,summary_json,session_id,agent_id) VALUES(?,?,?,?)
         ON CONFLICT(thread_id) DO UPDATE SET summary_json=excluded.summary_json,
            session_id=COALESCE(call_usage_totals.session_id,excluded.session_id),
            agent_id=COALESCE(call_usage_totals.agent_id,excluded.agent_id)",
        vec![
            thread_id.into(),
            serde_json::to_string(&summary)?.into(),
            identity
                .map(|identity| identity.agent.session_id.clone())
                .into(),
            identity
                .map(|identity| identity.agent.agent_id.clone())
                .into(),
        ],
    ))
    .await?;
    Ok(())
}

pub(crate) fn fold_receipt(
    summary: &mut any_agent::thread::UsageSummary,
    thread_id: &str,
    receipt: &pl_model::runtime::ModelSubAttemptReceipt,
) -> CallStatus {
    use any_agent::usage::{UsageOutcome, UsageSource};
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
            Some(any_agent::usage::UsageThroughputSample {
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
            self.identity,
        ))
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
