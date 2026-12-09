use super::*;
use any_agent::model::ApiCallEvent;
use any_agent::thread::ApiCallEventSink;

#[derive(Debug)]
pub(super) struct NativeCall {
    pub(super) root_thread_id: Arc<str>,
    pub(super) thread_id: Arc<str>,
    run_id: Option<Arc<str>>,
    pub(super) identity: Option<CallIdentity>,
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
        let _ = self
            .writer
            .admit_mutation(CallMutation::Native(Box::new(event)));
    }
}

struct RunLedgerEntry {
    pub(crate) position: (i64, String),
    pub(crate) receipt: pl_model::runtime::ModelSubAttemptReceipt,
}

impl CallsStore {
    /// 未绑定 Agent 身份的 Native 入口；账本仍写 `kind='native'`，身份列留待回填。
    #[cfg(test)]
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
        read_thread_usage(&self.reads, thread_id).await
    }

    async fn list_run_ledger(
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

pub(super) async fn read_thread_usage(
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
    receipt: &pl_model::runtime::ModelSubAttemptReceipt,
    identity: Option<&CallIdentity>,
) -> Result<Option<usage::UsageChange>> {
    let row = tx
        .query_one_raw(statement(
            "SELECT summary_json, session_id FROM call_usage_totals WHERE thread_id=?",
            vec![thread_id.into()],
        ))
        .await?;
    let (mut summary, attributed) = if let Some(row) = row {
        (
            serde_json::from_str(&row.try_get::<String>("", "summary_json")?)?,
            row.try_get::<Option<String>>("", "session_id")?.is_some(),
        )
    } else {
        (any_agent::thread::UsageSummary::default(), false)
    };
    let before = if attributed && identity.is_some() {
        Some(usage::thread_contribution(&summary)?)
    } else {
        None
    };
    fold_receipt(&mut summary, thread_id, receipt);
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
    identity
        .map(|_| {
            Ok(usage::UsageChange {
                before,
                after: Some(usage::thread_contribution(&summary)?),
            })
        })
        .transpose()
}

fn fold_receipt(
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
    pub(super) fn retained_bytes(&self) -> usize {
        self.receipt.payload.content().len()
    }

    pub(super) fn prepare(
        &self,
    ) -> Result<(PreparedRecord, pl_model::runtime::ModelSubAttemptReceipt)> {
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
        record.turn_id.clone_from(&receipt.turn_id);
        let prepared = PreparedRecord::native(
            record,
            self.receipt.payload.clone(),
            self.run_id.clone(),
            self.identity.clone(),
        );
        Ok((prepared, receipt))
    }
}

impl pl_studio_protocol::run_capture::RunLedgerSource for CallsStore {
    fn has_statistics_gap(&self) -> bool {
        self.statistics_gap()
    }

    fn read_page<'a>(
        &'a self,
        thread_id: &'a str,
        run_id: &'a str,
        after: Option<&'a pl_studio_protocol::run_capture::LedgerPosition>,
        summary: &'a mut any_agent::thread::UsageSummary,
    ) -> pl_studio_protocol::run_capture::CaptureFuture<
        'a,
        Result<Vec<pl_studio_protocol::run_capture::LedgerFact>>,
    > {
        use pl_studio_protocol::run_capture::{LedgerFact, LedgerPosition};
        Box::pin(async move {
            let after = after.map(|pos| (pos.recorded_at, pos.inference_id.clone()));
            let entries = self
                .list_run_ledger(thread_id, run_id, after.as_ref())
                .await?;
            Ok(entries
                .into_iter()
                .map(|entry| {
                    let status = fold_receipt(summary, thread_id, &entry.receipt).as_str();
                    let (recorded_at, inference_id) = entry.position;
                    LedgerFact {
                        position: LedgerPosition {
                            recorded_at,
                            inference_id,
                        },
                        turn_id: entry.receipt.turn_id,
                        billing: entry.receipt.billing,
                        status,
                    }
                })
                .collect())
        })
    }
}
