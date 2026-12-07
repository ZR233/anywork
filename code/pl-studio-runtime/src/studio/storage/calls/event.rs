//! 轻量调用事件与版本化 JSONL 记录的编解码。
//!
//! 队列只承载这里提取出的轻量记录：绝不 clone/encode 整个 [`any_agent::thread::ThreadEffectBatch`]，
//! 记录里不包含 context、tools 或其它重型正文。每条记录序列化成一行版本化 JSON，写入滚动日志。

use super::*;

/// 单条 JSONL 记录的 schema 版本；写入每行的 `version` 字段，构成“版本化 JSONL”。
///
/// v2 把账号/模型接入身份改为 `accountId`/`modelId`/`effort`。v1 行只在读取边界按
/// 已知字段转换后交给当前类型，不做全局文本替换，也不改写既有日志正文。
/// v3 保存 core 用量状态与首次内容观测来源；v1/v2 的轻量投影在读取边界明确标为历史未知。
pub(super) const CALL_LOG_RECORD_VERSION: u32 = 3;
/// 单条记录的最大字节数；超过即显式 `truncated`，绝不静默截断正文。
pub(super) const CALL_LOG_RECORD_MAX_BYTES: usize = 1024 * 1024;

/// 迁移自旧 `model_calls` 的调用记录类别。
#[cfg(test)]
pub(super) const CALL_LOG_KIND_ATTEMPT: &str = "attempt";
pub(super) const CALL_LOG_KIND_BILLING: &str = "billing";
pub(super) const CALL_LOG_KIND_MIGRATED: &str = "migrated";

/// 六个 token 计数；`None` 表示未测得，绝不以零冒充。
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct CallUsageRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) cache_read_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) cache_write_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) reasoning_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) total_tokens: Option<u64>,
}

impl CallUsageRecord {
    pub(super) fn report(&self) -> crate::UsageReport {
        crate::UsageReport {
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
            reasoning_tokens: self.reasoning_tokens,
            total_tokens: self.total_tokens,
        }
    }
}

/// 当前统计口径的标识；旧记录没有该字段，解码后为 0，不会被当作当前口径样本。
///
/// 口径从 decode 分母切换到含首字等待的总响应分母时递增一次。原始调用日志保留可读，
/// 只有派生统计以此为门槛，避免旧日志回填复活旧口径。
pub(super) const THROUGHPUT_EPOCH: u32 = 1;

/// 一次成功调用的耗时事实；缺失的计时不会被折叠成零样本。
#[derive(Debug, Clone, Copy, Default, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct CallTimingRecord {
    #[serde(default = "legacy_output_source")]
    pub(super) first_output_source: crate::FirstOutputSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) ttft_millis: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) decode_millis: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) response_millis: Option<u64>,
}

impl CallTimingRecord {
    /// 投影一次计时的原始事实。
    pub(super) fn measured(timing: crate::InferenceTiming) -> Self {
        Self {
            first_output_source: timing.first_output_source,
            ttft_millis: timing.ttft_millis,
            decode_millis: timing.decode_millis,
            response_millis: Some(timing.response_millis),
        }
    }

    /// 旧调用结构的耗时列；它们只作诊断，不进入速度样本。
    pub(super) fn legacy(
        ttft_millis: Option<u64>,
        decode_millis: Option<u64>,
        response_millis: Option<u64>,
    ) -> Self {
        Self {
            first_output_source: crate::FirstOutputSource::LegacyUnknown,
            ttft_millis,
            decode_millis,
            response_millis,
        }
    }

    fn protocol_timing(self) -> crate::InferenceTiming {
        crate::InferenceTiming {
            first_output_source: self.first_output_source,
            ttft_millis: self.ttft_millis,
            decode_millis: self.decode_millis,
            response_millis: self.response_millis.unwrap_or(0),
        }
    }
}

fn legacy_output_source() -> crate::FirstOutputSource {
    crate::FirstOutputSource::LegacyUnknown
}

/// 一行版本化 JSONL 日志记录；也是队列事件的载荷。
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct CallLogRecord {
    #[serde(default = "legacy_record_version")]
    pub(super) version: u32,
    pub(super) kind: String,
    pub(super) thread_id: String,
    pub(super) call_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) root_thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) retry_of: Option<String>,
    pub(super) status: String,
    pub(super) terminal: bool,
    pub(super) revision: i64,
    pub(super) recorded_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) retention: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) purpose: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) account_display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) sent_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) reported_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) requested_service_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) usage: Option<CallUsageRecord>,
    pub(super) usage_status: Option<any_agent::usage::UsageStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) usage_is_terminal: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) cost: Option<LegacyCostAmount>,
    /// Frozen current fees; `cost` is only the old diagnostic field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) costs: Option<Box<pl_studio_statistics::UsageCosts>>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub(super) has_unpriced_usage: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) timing: Option<CallTimingRecord>,
    /// 写出该记录时的统计口径；缺失或低于当前值时只作为原始调用日志保留。
    #[serde(default)]
    pub(super) throughput_epoch: u32,
    /// 正文超过单条上限，字段被显式丢弃；读取端据此区分截断与完整记录。
    #[serde(default, skip_serializing_if = "is_false")]
    pub(super) truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) input_revision: Option<u64>,
    /// Bounded JSON text of this result/error only, never a request or context snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) diagnostic: Option<String>,
}

impl CallLogRecord {
    /// 该记录是否由当前统计口径写出；旧口径记录只保留为原始调用日志。
    pub(super) fn is_current_throughput_epoch(&self) -> bool {
        self.throughput_epoch == THROUGHPUT_EPOCH
    }

    /// Speed is a derived, paired fact. Raw counters and timings remain in the log even when this
    /// validation rejects them for performance statistics.
    #[cfg(test)]
    pub(super) fn throughput_sample(&self) -> Option<(u64, crate::InferenceTiming)> {
        if self.version != CALL_LOG_RECORD_VERSION
            || !self.is_current_throughput_epoch()
            || self.status != CallStatus::Committed.as_str()
            || self.usage_status == Some(any_agent::usage::UsageStatus::LegacyUnknown)
        {
            return None;
        }
        let analysis = pl_model::model::usage::analyze(&self.usage.as_ref()?.report());
        self.throughput_sample_with_analysis(&analysis)
    }

    /// Product timing stays here; usage validity comes only from core analysis, never from the
    /// serialized status alone. Recovery also rejects a raw/status pair that disagrees.
    pub(super) fn throughput_sample_with_analysis(
        &self,
        analysis: &any_agent::usage::UsageAnalysis,
    ) -> Option<(u64, crate::InferenceTiming)> {
        if self.status != CallStatus::Committed.as_str() || !self.is_current_throughput_epoch() {
            return None;
        }
        let usage = self.usage.as_ref()?;
        let timing = self.timing?.protocol_timing();
        if self.version != CALL_LOG_RECORD_VERSION
            || self.usage_status != Some(analysis.status)
            || analysis.status == any_agent::usage::UsageStatus::Invalid
            || !timing.has_throughput_sample()
        {
            return None;
        }
        usage
            .output_tokens
            .filter(|tokens| *tokens > 0)
            .map(|output_tokens| (output_tokens, timing))
    }

    /// 构造一条最小身份的显式截断记录。
    pub(super) fn truncated_fallback(&self) -> Self {
        Self {
            version: self.version,
            kind: self.kind.clone(),
            thread_id: self.thread_id.clone(),
            call_id: self.call_id.clone(),
            root_thread_id: self.root_thread_id.clone(),
            turn_id: None,
            retry_of: None,
            status: self.status.clone(),
            terminal: self.terminal,
            revision: self.revision,
            recorded_at: self.recorded_at,
            retention: self.retention.clone(),
            purpose: None,
            account_id: None,
            account_display_name: None,
            model_id: None,
            sent_model: None,
            reported_model: None,
            effort: None,
            requested_service_tier: None,
            usage: None,
            usage_status: self.usage_status,
            usage_is_terminal: None,
            cost: None,
            costs: None,
            has_unpriced_usage: self.has_unpriced_usage,
            timing: None,
            throughput_epoch: self.throughput_epoch,
            truncated: true,
            input_revision: self.input_revision,
            diagnostic: None,
        }
    }
}

fn legacy_record_version() -> u32 {
    1
}

/// An old record may contain both spellings. Use the legacy value only when the
/// current field is absent or null.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredCallRecord {
    #[serde(flatten)]
    record: CallLogRecord,
    provider_instance_id: Option<String>,
    provider_display_name: Option<String>,
    configured_model: Option<String>,
    reasoning_effort: Option<String>,
}

impl StoredCallRecord {
    fn into_current(self) -> Result<CallLogRecord> {
        let mut record = self.record;
        ensure!(
            record.version <= CALL_LOG_RECORD_VERSION,
            "unsupported call log record version"
        );
        if record.version < 3 {
            record.usage_status = Some(any_agent::usage::UsageStatus::LegacyUnknown);
        }
        record.version = CALL_LOG_RECORD_VERSION;
        record.account_id = record.account_id.or(self.provider_instance_id);
        record.account_display_name = record.account_display_name.or(self.provider_display_name);
        record.model_id = record.model_id.or(self.configured_model);
        record.effort = record.effort.or(self.reasoning_effort);
        Ok(record)
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// 从一次 effect 的 attempt 更新提取轻量记录；`tools`、context 与 request 元数据一律不进入记录。
#[cfg(test)]
pub(super) fn attempt_record(
    thread_id: &str,
    revision: i64,
    committed_at: i64,
    attempt: &AttemptUpdate,
) -> CallLogRecord {
    let status = attempt_status(&attempt.outcome);
    let (diagnostic, truncated) = diagnostic(&attempt.outcome);
    CallLogRecord {
        version: CALL_LOG_RECORD_VERSION,
        kind: CALL_LOG_KIND_ATTEMPT.to_owned(),
        thread_id: thread_id.to_owned(),
        call_id: attempt.attempt_id.clone(),
        root_thread_id: None,
        turn_id: Some(attempt.turn_id.clone()),
        retry_of: attempt.retry_of.clone(),
        status: status.as_str().to_owned(),
        terminal: status.is_terminal(),
        revision,
        recorded_at: committed_at,
        retention: None,
        purpose: None,
        account_id: None,
        account_display_name: None,
        model_id: None,
        sent_model: None,
        reported_model: None,
        effort: None,
        requested_service_tier: None,
        usage: outcome_usage(&attempt.outcome).map(usage_record_from_model),
        usage_status: outcome_usage(&attempt.outcome)
            .map(|usage| any_agent::usage::analyze_usage(usage).status),
        usage_is_terminal: None,
        cost: None,
        costs: None,
        has_unpriced_usage: false,
        timing: None,
        throughput_epoch: 0,
        truncated,
        input_revision: Some(attempt.input_revision),
        diagnostic: Some(diagnostic),
    }
}

/// 从一次计费观察提取轻量记录；只保留展示与统计所需的身份、用量、价格与时延。
pub(super) fn billing_record(
    root_thread_id: &str,
    thread_id: &str,
    retention: CallRetention,
    billing: &InferenceBillingRecord,
    status: CallStatus,
) -> CallLogRecord {
    let usage = &billing.accounting.usage;
    // 统计身份只取冻结的账号与目录配置模型；发送/返回模型保持独立诊断维度。
    let (sent_model, reported_model) = match &billing.model_observation {
        Some(observation) => (
            Some(observation.sent_model.clone()),
            observation.reported_model.clone(),
        ),
        None => (None, None),
    };
    let timing = billing.timing.map(CallTimingRecord::measured);
    CallLogRecord {
        version: CALL_LOG_RECORD_VERSION,
        kind: CALL_LOG_KIND_BILLING.to_owned(),
        thread_id: thread_id.to_owned(),
        call_id: billing.inference_id.clone(),
        root_thread_id: Some(root_thread_id.to_owned()),
        turn_id: None,
        retry_of: None,
        status: status.as_str().to_owned(),
        terminal: true,
        revision: 0,
        recorded_at: billing.recorded_at,
        retention: Some(retention.as_str().to_owned()),
        purpose: billing.purpose.clone(),
        account_id: Some(billing.account_id.clone()),
        account_display_name: billing.account_display_name.clone(),
        model_id: billing.model_id.clone(),
        sent_model,
        reported_model,
        effort: billing.effort.clone(),
        requested_service_tier: billing.requested_service_tier.clone(),
        usage: Some(CallUsageRecord {
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cache_read_tokens: usage.cache_read_tokens,
            cache_write_tokens: usage.cache_write_tokens,
            reasoning_tokens: usage.reasoning_tokens,
            total_tokens: usage.total_tokens,
        }),
        // PreparedRecord binds the core analysis to the encoded record and SQL validity.
        usage_status: None,
        usage_is_terminal: billing
            .attempt
            .as_ref()
            .map(|attempt| attempt.usage_is_terminal),
        cost: None,
        costs: Some(Box::new(billing.accounting.costs.clone())),
        has_unpriced_usage: false,
        timing,
        throughput_epoch: THROUGHPUT_EPOCH,
        truncated: false,
        input_revision: None,
        diagnostic: None,
    }
}

#[cfg(test)]
fn usage_record_from_model(usage: &ModelUsage) -> CallUsageRecord {
    CallUsageRecord {
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        cache_read_tokens: usage.cache_read_tokens,
        cache_write_tokens: usage.cache_write_tokens,
        reasoning_tokens: usage.reasoning_tokens,
        total_tokens: usage.total_tokens,
    }
}

/// 记录所属的日志日（UTC 自然日）；跨日时轮转到新段。
pub(super) fn record_day(recorded_at: i64) -> i64 {
    recorded_at.div_euclid(SECONDS_PER_DAY)
}

/// 编码一行记录；返回 `(line, truncated)`，`line` 不含换行。
///
/// 正文超过 [`CALL_LOG_RECORD_MAX_BYTES`] 时逐步丢弃可选字段并显式标记 `truncated`，绝不写出
/// 超长或非法的单行，也绝不静默截断。
#[cfg(test)]
pub(super) fn encode_record(record: &CallLogRecord) -> Result<(String, bool)> {
    let prepared = PreparedRecord::new(record.clone())?;
    Ok((prepared.line, prepared.truncated))
}

/// 解析一行版本化 JSONL 记录；损坏的行返回错误而不猜测内容。
/// Deletion and locator repair consume identities only, never validate disposable bodies.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CallLogLocator {
    pub thread_id: String,
    pub call_id: String,
    pub kind: String,
    #[serde(default)]
    pub root_thread_id: Option<String>,
    #[serde(default)]
    pub revision: i64,
    #[serde(default)]
    pub recorded_at: i64,
    #[serde(default)]
    pub truncated: bool,
}

impl From<&CallLogRecord> for CallLogLocator {
    fn from(record: &CallLogRecord) -> Self {
        Self {
            thread_id: record.thread_id.clone(),
            call_id: record.call_id.clone(),
            kind: record.kind.clone(),
            root_thread_id: record.root_thread_id.clone(),
            revision: record.revision,
            recorded_at: record.recorded_at,
            truncated: record.truncated,
        }
    }
}

/// 解析一行版本化 JSONL 记录；损坏的行返回错误而不猜测内容。
pub(super) fn decode_record(line: &str) -> Result<CallLogRecord> {
    ensure!(
        line.len() <= CALL_LOG_RECORD_MAX_BYTES,
        "oversized call log record"
    );
    serde_json::from_str::<StoredCallRecord>(line)?.into_current()
}

/// Stops encoding before allocating an unbounded diagnostic buffer.
pub(super) fn diagnostic(value: &impl serde::Serialize) -> (String, bool) {
    struct Bounded(Vec<u8>);
    impl std::io::Write for Bounded {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let keep = bytes
                .len()
                .min((128 * 1024_usize).saturating_sub(self.0.len()));
            self.0.extend_from_slice(&bytes[..keep]);
            if keep < bytes.len() {
                return Err(std::io::Error::other("diagnostic truncated"));
            }
            Ok(keep)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut writer = Bounded(Vec::new());
    let truncated = serde_json::to_writer(&mut writer, value).is_err();
    (String::from_utf8_lossy(&writer.0).into_owned(), truncated)
}

pub(super) fn tool_record(
    thread_id: &str,
    turn_id: Option<String>,
    revision: i64,
    recorded_at: i64,
    delivery: &any_agent::thread::ToolDelivery,
) -> CallLogRecord {
    let (diagnostic, truncated) = diagnostic(delivery);
    let status = match delivery.outcome {
        any_agent::thread::ToolOutcome::Succeeded => "committed",
        any_agent::thread::ToolOutcome::Failed(_) => "failed",
        any_agent::thread::ToolOutcome::Cancelled => "cancelled",
        any_agent::thread::ToolOutcome::TimedOut => "timedOut",
        any_agent::thread::ToolOutcome::Interrupted => "interrupted",
    };
    CallLogRecord {
        version: CALL_LOG_RECORD_VERSION,
        kind: "tool".into(),
        thread_id: thread_id.into(),
        call_id: delivery.call_id.clone(),
        turn_id,
        revision,
        recorded_at,
        status: status.into(),
        terminal: true,
        diagnostic: Some(diagnostic),
        truncated,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v1_log_record_identity_fields_convert_only_at_the_read_boundary() {
        let line = r#"{
            "version": 1,
            "kind": "billing",
            "threadId": "thread",
            "callId": "call",
            "status": "committed",
            "terminal": true,
            "revision": 3,
            "recordedAt": 11,
            "providerInstanceId": "deepseek",
            "providerDisplayName": "DeepSeek",
            "configuredModel": "deepseek-flash",
            "sentModel": "deepseek-flash",
            "reasoningEffort": "high",
            "usage": { "outputTokens": 12 }
        }"#;
        // 走真实解码门（日志读取与重建索引都经过它），而不是绕过版本检查的 serde 调用。
        let record = decode_record(line).expect("v1 record passes the current decode gate");
        assert_eq!(record.version, CALL_LOG_RECORD_VERSION);
        assert_eq!(record.account_display_name.as_deref(), Some("DeepSeek"));
        assert_eq!(record.model_id.as_deref(), Some("deepseek-flash"));
        assert_eq!(record.sent_model.as_deref(), Some("deepseek-flash"));
        assert_eq!(record.effort.as_deref(), Some("high"));
        assert_eq!(
            record.usage.as_ref().and_then(|usage| usage.output_tokens),
            Some(12)
        );
    }

    #[test]
    fn unknown_future_log_version_is_rejected_by_the_shared_gate() {
        let mut record = serde_json::json!({
            "version": CALL_LOG_RECORD_VERSION,
            "kind": "billing",
            "threadId": "thread",
            "callId": "call",
            "status": "committed",
            "terminal": true,
            "recordedAt": 11
        });
        assert!(decode_record(&record.to_string()).is_ok());
        record["version"] = (CALL_LOG_RECORD_VERSION + 1).into();
        assert!(decode_record(&record.to_string()).is_err());
    }

    #[test]
    fn v1_record_without_configured_model_keeps_identity_unknown() {
        let line = r#"{
            "version": 1,
            "kind": "billing",
            "threadId": "thread",
            "callId": "call",
            "status": "committed",
            "terminal": true,
            "recordedAt": 11,
            "providerInstanceId": "deepseek",
            "sentModel": "deepseek-flash"
        }"#;
        let record = decode_record(line).expect("v1 record decodes");
        assert!(
            record.model_id.is_none(),
            "sent model never becomes configured"
        );
        assert_eq!(record.sent_model.as_deref(), Some("deepseek-flash"));
    }

    #[test]
    fn unversioned_records_accept_both_current_and_legacy_field_spellings() -> Result<()> {
        let record = decode_record(
            r#"{
            "accountId":"current-account", "providerInstanceId":"old-account",
            "accountDisplayName":null, "providerDisplayName":"old name",
            "modelId":"current-model", "configuredModel":"old-model",
            "reasoningEffort":"high", "usageStatus":"reported"
        }"#,
        )?;
        assert_eq!(record.version, CALL_LOG_RECORD_VERSION);
        assert_eq!(record.account_id.as_deref(), Some("current-account"));
        assert_eq!(record.account_display_name.as_deref(), Some("old name"));
        assert_eq!(record.model_id.as_deref(), Some("current-model"));
        assert_eq!(record.effort.as_deref(), Some("high"));
        assert_eq!(
            record.usage_status,
            Some(any_agent::usage::UsageStatus::LegacyUnknown)
        );
        Ok(())
    }
}
