use super::*;
use any_agent::model::ApiCallEvent;
use any_agent::thread::ApiCallEventSink;
use pl_model_types::model::session::{ReceiptAdmissionError, ReceiptTicket};

#[derive(Debug)]
pub(super) struct NativeCall {
    pub(super) root_thread_id: Arc<str>,
    pub(super) thread_id: Arc<str>,
    pub(super) run_id: Option<Arc<str>>,
    pub(super) identity: Option<CallIdentity>,
    pub(super) receipt: ApiCallEvent,
}

#[derive(Clone)]
pub struct NativeCallSink {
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

impl NativeCallSink {
    /// Synchronously admits one Native receipt into the single `CallsWriter` queue.
    ///
    /// Never awaits and never silently drops rejections: losses are counted in memory.
    pub(crate) fn try_admit_native(
        &self,
        mut receipt: ApiCallEvent,
    ) -> Result<u64, crate::StatisticsAdmissionError> {
        if self
            .identity
            .as_ref()
            .is_some_and(|identity| deleted_agent(&self.writer, &identity.agent))
        {
            return Err(crate::StatisticsAdmissionError::Closed);
        }
        if NativeCall::compact_diagnostic(&mut receipt).is_err() {
            self.writer.record_admission_loss_detailed(
                self.identity.as_ref().map(|identity| &identity.agent),
                self.run_id.as_deref(),
                crate::AdmissionGapReason::Invalid,
                Some(&receipt.attempt_id),
            );
            // The bounded gap buffer counts and rate-limits warnings by typed reason.
            return Err(crate::StatisticsAdmissionError::Invalid {
                reason: "oversized native receipt could not be decoded",
            });
        }
        let event = NativeCall {
            root_thread_id: self.root_thread_id.clone(),
            thread_id: self.thread_id.clone(),
            run_id: self.run_id.clone(),
            identity: self.identity.clone(),
            receipt,
        };
        self.writer
            .admit_mutation(CallMutation::Native(Box::new(event)))
            .map_err(|_error| {
                if self.writer.stopping.load(Ordering::Acquire)
                    || self
                        .identity
                        .as_ref()
                        .is_some_and(|identity| deleted_agent(&self.writer, &identity.agent))
                {
                    crate::StatisticsAdmissionError::Closed
                } else {
                    crate::StatisticsAdmissionError::QueueFull
                }
            })
    }
}

impl ApiCallEventSink for NativeCallSink {
    fn try_admit_receipt(
        &self,
        receipt: ApiCallEvent,
    ) -> Result<ReceiptTicket, ReceiptAdmissionError> {
        self.try_admit_native(receipt)
            .map(ReceiptTicket)
            .map_err(|error| match error {
                crate::StatisticsAdmissionError::QueueFull => ReceiptAdmissionError::QueueFull,
                crate::StatisticsAdmissionError::Closed => ReceiptAdmissionError::Closed,
                crate::StatisticsAdmissionError::Unattributed { reason }
                | crate::StatisticsAdmissionError::Invalid { reason }
                | crate::StatisticsAdmissionError::Conflict { reason } => {
                    ReceiptAdmissionError::Rejected { reason }
                }
            })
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
    pub fn native_call_sink_for_agent(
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

    pub async fn thread_usage(&self, thread_id: &str) -> Result<any_agent::thread::UsageSummary> {
        let tx = self.reads.begin().await?;
        let summary = read_thread_usage(&tx, thread_id).await?;
        tx.commit().await?;
        Ok(summary)
    }

    async fn list_run_ledger(
        &self,
        thread_id: &str,
        run_id: &str,
        after: Option<&(i64, String)>,
        execution: Option<&crate::AgentExecutionKey>,
    ) -> Result<Vec<RunLedgerEntry>> {
        const SELECT: &str =
            "SELECT recorded_at,inference_id,billing_json FROM native_call_receipts
            WHERE kind='native' AND thread_id=? AND run_id=?";
        const ORDER: &str = "ORDER BY recorded_at,inference_id LIMIT 64";
        let mut params = vec![thread_id.into(), run_id.into()];
        let filter = if let Some(execution) = execution {
            params.extend([
                execution.agent.session_id.as_str().into(),
                execution.agent.agent_id.as_str().into(),
                execution.instance_id.as_str().into(),
            ]);
            " AND session_id=? AND agent_id=? AND instance_id=?"
        } else {
            ""
        };
        let sql = if let Some((recorded_at, inference_id)) = after {
            params.extend([(*recorded_at).into(), inference_id.as_str().into()]);
            format!("{SELECT}{filter} AND (recorded_at,inference_id) > (?,?) {ORDER}")
        } else {
            format!("{SELECT}{filter} {ORDER}")
        };
        self.reads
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
    let mut summary = any_agent::thread::UsageSummary::default();
    // The richer execution summary includes ordered source diagnostics and
    // pricing breakdowns, not just counters. Bound each fetch to this thread's
    // index range, without exporting or accumulating all its receipts in RAM.
    const BASE: &str = "SELECT recorded_at,inference_id,run_id,billing_json,compact_receipt
                         FROM native_call_receipts WHERE kind='native' AND thread_id=?";
    const ORDER: &str = "ORDER BY recorded_at,inference_id LIMIT 256";
    let mut after: Option<(i64, String)> = None;
    loop {
        let (sql, values) = match &after {
            None => (format!("{BASE} {ORDER}"), vec![thread_id.into()]),
            Some((at, id)) => (
                format!("{BASE} AND (recorded_at,inference_id)>(?,?) {ORDER}"),
                vec![thread_id.into(), (*at).into(), id.clone().into()],
            ),
        };
        let rows = db.query_all_raw(statement(&sql, values)).await?;
        for row in &rows {
            let (terminal, is_terminal, receipt) = agent_read::current_native_row_decoded(row)?;
            if let Some(receipt) = receipt {
                fold_receipt(&mut summary, thread_id, &receipt);
            } else if terminal.source != crate::Source::LegacyUnknown {
                fold_terminal(&mut summary, thread_id, &terminal, is_terminal);
            }
            after = Some((row.try_get("", "recorded_at")?, terminal.record_id));
        }
        if rows.len() < 256 {
            break;
        }
    }
    apply_latest_thread_speed(db, thread_id, &mut summary).await?;
    if let Some(carry_row) = db
        .query_one_raw(statement(
            "SELECT carry_json FROM legacy_usage_carry WHERE thread_id=?",
            vec![thread_id.into()],
        ))
        .await?
    {
        let carry: crate::UsageContribution =
            serde_json::from_str(&carry_row.try_get::<String>("", "carry_json")?)?;
        let mut acc = crate::AgentUsageAccumulator::default();
        acc.apply_change(None, Some(&carry))?;
        let (totals, overflow) = acc.snapshot();
        summary.totals.prompt_tokens = summary
            .totals
            .prompt_tokens
            .saturating_add(totals.measured.input_tokens.known);
        summary.totals.completion_tokens = summary
            .totals
            .completion_tokens
            .saturating_add(totals.measured.output_tokens.known);
        summary.totals.cached_prompt_tokens = summary
            .totals
            .cached_prompt_tokens
            .saturating_add(totals.measured.cache_read_tokens.known);
        summary.totals.cache_write_tokens = summary
            .totals
            .cache_write_tokens
            .saturating_add(totals.measured.cache_write_tokens.known);
        summary.totals.reasoning_tokens = summary
            .totals
            .reasoning_tokens
            .saturating_add(totals.measured.reasoning_tokens.known);
        summary.totals.total_tokens = summary
            .totals
            .total_tokens
            .saturating_add(totals.measured.total_tokens.known);
        summary.totals.inference_count = summary
            .totals
            .inference_count
            .saturating_add(totals.native_inference_calls.known);
        summary
            .diagnostics
            .field_coverage
            .input
            .merge(&carry.measured.input);
        summary
            .diagnostics
            .field_coverage
            .output
            .merge(&carry.measured.output);
        summary
            .diagnostics
            .field_coverage
            .total
            .merge(&carry.measured.total);
        summary
            .diagnostics
            .field_coverage
            .cache_read
            .merge(&carry.measured.cache_read);
        summary
            .diagnostics
            .field_coverage
            .cache_write
            .merge(&carry.measured.cache_write);
        summary
            .diagnostics
            .field_coverage
            .reasoning
            .merge(&carry.measured.reasoning);
        if carry.cache.sample_count > 0
            || carry.cache.input_tokens > 0
            || carry.cache.read_tokens > 0
            || carry.cache.legacy_unknown_count > 0
        {
            summary.cache.sample_count = summary
                .cache
                .sample_count
                .saturating_add(u64::try_from(carry.cache.sample_count).unwrap_or(u64::MAX));
            summary.cache.input_tokens = summary
                .cache
                .input_tokens
                .saturating_add(u64::try_from(carry.cache.input_tokens).unwrap_or(u64::MAX));
            summary.cache.read_tokens = summary
                .cache
                .read_tokens
                .saturating_add(u64::try_from(carry.cache.read_tokens).unwrap_or(u64::MAX));
            if carry.cache.legacy_unknown_count > 0 {
                summary.cache.incomplete = true;
            }
        }
        summary.diagnostics.legacy_unknown = true;
        if overflow {
            summary.diagnostics.counts_overflowed = true;
        }
    }
    Ok(summary)
}

pub(super) const LATEST_THREAD_SPEED_SQL: &str =
    "SELECT json_extract(native_supplement_json,'$.turnId') AS turn_id
         FROM api_call_ledger WHERE thread_id=? AND kind='native'
           AND perf_source IS NOT NULL AND perf_throughput_valid=1 AND call_purpose='turn'
           AND json_extract(native_supplement_json,'$.turnId') IS NOT NULL
         ORDER BY perf_completed_at DESC,inference_id DESC,kind LIMIT 1";

/// Independent of model history's global LIMIT. Start at the indexed latest
/// eligible completion, then aggregate only that turn's valid pairs.
async fn apply_latest_thread_speed(
    db: &impl ConnectionTrait,
    thread_id: &str,
    summary: &mut any_agent::thread::UsageSummary,
) -> Result<()> {
    let Some(row) = db
        .query_one_raw(statement(LATEST_THREAD_SPEED_SQL, vec![thread_id.into()]))
        .await?
    else {
        return Ok(());
    };
    let turn_id: String = row.try_get("", "turn_id")?;
    let mut output = 0_u64;
    let mut response = 0_u64;
    for row in db
        .query_all_raw(statement(
            "SELECT usage_output,call_response FROM api_call_ledger
         WHERE thread_id=? AND kind='native' AND call_purpose='turn'
           AND perf_source IS NOT NULL AND perf_throughput_valid=1
           AND json_extract(native_supplement_json,'$.turnId')=?
         ORDER BY perf_completed_at,inference_id",
            vec![thread_id.into(), turn_id.clone().into()],
        ))
        .await?
    {
        let tokens: u64 = row.try_get::<String>("", "usage_output")?.parse()?;
        let millis: u64 = row.try_get::<String>("", "call_response")?.parse()?;
        if let Some((tokens, millis)) = output.checked_add(tokens).zip(response.checked_add(millis))
        {
            output = tokens;
            response = millis;
        }
    }
    summary.throughput = any_agent::usage::UsageThroughputSummary {
        turn_id,
        completion_tokens: output,
        response_millis: response,
    };
    Ok(())
}

/// Folds a normalized V1/V2 [`TerminalObservation`] into a thread [`UsageSummary`] during rebuild.
pub(super) fn fold_terminal(
    summary: &mut any_agent::thread::UsageSummary,
    thread_id: &str,
    terminal: &crate::TerminalObservation,
    is_terminal: Option<bool>,
) {
    use any_agent::usage::{UsageOutcome, UsageSource};
    let outcome = match terminal.outcome {
        crate::Outcome::Succeeded => UsageOutcome::Succeeded,
        crate::Outcome::Failed => UsageOutcome::Failed,
        crate::Outcome::Cancelled => UsageOutcome::Cancelled,
        crate::Outcome::Unknown => UsageOutcome::Interrupted,
    };
    let source = UsageSource {
        thread_id: thread_id.to_owned(),
        call_id: terminal.record_id.clone(),
        turn_id: terminal.correlation.turn_id.clone(),
        effect_sequence: 0,
        observed_at: terminal.completed_at,
        purpose: terminal.purpose.clone(),
        outcome,
    };
    let usage = pl_model_types::model::ModelUsage {
        input_tokens: terminal.usage.input_tokens,
        output_tokens: terminal.usage.output_tokens,
        cache_read_tokens: terminal.usage.cache_read_tokens,
        cache_write_tokens: terminal.usage.cache_write_tokens,
        reasoning_tokens: terminal.usage.reasoning_tokens,
        total_tokens: terminal.usage.total_tokens,
    };
    summary.add_usage_sample(&usage, source, false, None, is_terminal);
}

pub(super) fn fold_receipt(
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
    summary.pricing.add_costs(&record.accounting.costs);
    status
}

impl NativeCall {
    /// Only diagnostic prose is optional. Preserve typed failure, identity and billing
    /// evidence when an oversized receipt would otherwise consume the accounting budget.
    pub(super) fn compact_diagnostic(receipt: &mut ApiCallEvent) -> Result<()> {
        const DIAGNOSTIC_BUDGET: usize = 64 * 1024;
        if receipt.payload.byte_len() <= DIAGNOSTIC_BUDGET {
            return Ok(());
        }
        let mut decoded = pl_model::runtime::model_sub_attempt_receipt(receipt)?;
        decoded.message = None;
        if let Some(failure) = decoded.provider_failure.as_mut() {
            failure.message.clear();
            failure.details = None;
        }
        receipt.payload = any_agent::context::OpaquePayload::new(
            receipt.payload.format().to_owned(),
            receipt.payload.version(),
            serde_json::to_string(&decoded)?,
        )?;
        Ok(())
    }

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

/// 账本单行已提交事实；协议侧 `LedgerFact` 由装配层适配，statistics 不依赖上层协议。
pub struct RunLedgerRow {
    pub recorded_at: i64,
    pub inference_id: String,
    pub turn_id: Option<String>,
    pub status: &'static str,
    pub billing: crate::InferenceBillingRecord,
}

impl CallsStore {
    /// 已提交账本行按页读取并折叠进调用方 summary；顺序与普通记账一致。
    pub async fn read_capture_page(
        &self,
        thread_id: &str,
        run_id: &str,
        after: Option<&(i64, String)>,
        summary: &mut any_agent::thread::UsageSummary,
    ) -> Result<Vec<RunLedgerRow>> {
        self.read_run_page(thread_id, run_id, after, summary, None)
            .await
    }

    /// Read only ledger facts of this execution, without treating missing rows as proof of zero calls.
    pub async fn read_execution_capture_page(
        &self,
        execution: &crate::AgentExecutionKey,
        run_id: &str,
        after: Option<&(i64, String)>,
        summary: &mut any_agent::thread::UsageSummary,
    ) -> Result<Vec<RunLedgerRow>> {
        self.read_run_page(
            execution.thread_id.as_str(),
            run_id,
            after,
            summary,
            Some(execution),
        )
        .await
    }

    async fn read_run_page(
        &self,
        thread_id: &str,
        run_id: &str,
        after: Option<&(i64, String)>,
        summary: &mut any_agent::thread::UsageSummary,
        execution: Option<&crate::AgentExecutionKey>,
    ) -> Result<Vec<RunLedgerRow>> {
        let entries = self
            .list_run_ledger(thread_id, run_id, after, execution)
            .await?;
        Ok(entries
            .into_iter()
            .map(|entry| {
                let status = fold_receipt(summary, thread_id, &entry.receipt).as_str();
                let (recorded_at, inference_id) = entry.position;
                RunLedgerRow {
                    recorded_at,
                    inference_id,
                    turn_id: entry.receipt.turn_id,
                    billing: entry.receipt.billing,
                    status,
                }
            })
            .collect())
    }
}
