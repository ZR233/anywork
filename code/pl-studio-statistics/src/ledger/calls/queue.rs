use super::*;

/// 受理一次调用写入的轻量工作单元。
pub(super) enum CallMutation {
    /// 从 effect 提取的实际 attempt/delivery 记录，不携带全 effect 水位。
    #[cfg(test)]
    Records(Vec<PreparedRecord>),
    Billing(Box<PreparedRecord>),
    Native(Box<native::NativeCall>),
    /// 一个 ACP prompt 的终态（含可选正文估算样本）。
    AcpTerminal(Box<acp::AcpTerminalFact>),
    /// 一条已归属的 AGY 生成明细；可以先于所属 prompt 终态入队。
    AcpGeneration(Box<acp::AcpGenerationFact>),
    /// 对端累计费用的最新快照。
    AcpCost(Box<acp::AcpCostFact>),
}

impl CallMutation {
    pub(super) fn agent(&self) -> Option<&CallAgentKey> {
        match self {
            Self::Native(event) => event.identity.as_ref().map(|identity| &identity.agent),
            Self::Billing(record) => record.identity.as_ref().map(|identity| &identity.agent),
            Self::AcpTerminal(fact) => Some(&fact.agent),
            Self::AcpGeneration(fact) => Some(&fact.agent),
            Self::AcpCost(fact) => Some(&fact.agent),
            #[cfg(test)]
            Self::Records(_) => None,
        }
    }

    /// Native run export IDs are explicit on the producer; ACP prompt correlation
    /// IDs are not export run IDs and must not rule out an unattributed loss.
    pub(super) fn export_run_id(&self) -> Option<&str> {
        match self {
            Self::Native(event) => event.run_id.as_deref(),
            Self::Billing(record) => record.run_id.as_deref(),
            _ => None,
        }
    }

    /// Physical record identifier for bounded admission-gap diagnostics (never payloads).
    pub(super) fn record_id(&self) -> Option<&str> {
        match self {
            Self::Native(event) => Some(event.record_id()),
            Self::Billing(record) => Some(record.call_id.as_str()),
            Self::AcpTerminal(fact) => Some(fact.record_id.as_str()),
            Self::AcpGeneration(fact) => Some(fact.record_id.as_str()),
            Self::AcpCost(_) => None,
            #[cfg(test)]
            Self::Records(records) => records.first().map(|record| record.call_id.as_str()),
        }
    }

    pub(super) fn cost_session(&self) -> Option<&str> {
        self.agent()
            .map(|agent| agent.session_id.as_str())
            .or_else(|| match self {
                Self::Native(event) => Some(&event.root_thread_id),
                Self::Billing(record) => record.root_thread_id.as_deref(),
                _ => None,
            })
    }

    /// 估算条目保留字节，用于队列与批次的压力预算；只序列化轻量记录。
    pub(super) fn estimated_bytes(&self) -> usize {
        match self {
            #[cfg(test)]
            Self::Records(records) => {
                128 + records
                    .iter()
                    .map(PreparedRecord::retained_bytes)
                    .sum::<usize>()
            }
            Self::Billing(record) => record.retained_bytes(),
            Self::Native(event) => event.retained_bytes(),
            Self::AcpTerminal(fact) => fact.retained_bytes(),
            Self::AcpGeneration(fact) => fact.retained_bytes(),
            Self::AcpCost(fact) => fact.retained_bytes(),
        }
    }
}

/// The final (possibly truncated) fact and its bytes are selected before the queue lock.
/// SQL identity checks, JSONL and samples all consume this same fact.
#[derive(Clone)]
pub(super) struct PreparedRecord {
    pub(super) record: CallLogRecord,
    pub(super) line: String,
    pub(super) hash: String,
    pub(super) billing: Option<any_agent::context::OpaquePayload>,
    pub(super) run_id: Option<Arc<str>>,
    /// 绑定到执行实例的 Agent 身份；未接线身份的生产者为 `None`，旧行保持 `NULL`。
    pub(super) identity: Option<CallIdentity>,
    pub(super) truncated: bool,
    /// Bound to `record` after final truncation selection; never decoded from JSONL.
    pub(super) throughput_valid: bool,
}

impl std::ops::Deref for PreparedRecord {
    type Target = CallLogRecord;
    fn deref(&self) -> &Self::Target {
        &self.record
    }
}

impl PreparedRecord {
    pub(super) fn new(record: CallLogRecord) -> Result<Self> {
        Self::with_usage_analysis(record, pl_model::model::usage::analyze)
    }

    pub(super) fn native(
        mut record: CallLogRecord,
        receipt: any_agent::context::OpaquePayload,
        run_id: Option<Arc<str>>,
        identity: Option<CallIdentity>,
    ) -> Self {
        let analysis = record
            .usage
            .as_ref()
            .map(|usage| pl_model::model::usage::analyze(&usage.report()));
        record.usage_status = analysis.as_ref().map(|analysis| analysis.status);
        let throughput_valid = analysis
            .as_ref()
            .is_some_and(|analysis| record.throughput_sample_with_analysis(analysis).is_some());
        Self {
            record,
            line: String::new(),
            hash: String::new(),
            billing: Some(receipt),
            run_id,
            identity,
            truncated: false,
            throughput_valid,
        }
    }

    pub(super) fn with_usage_analysis(
        mut record: CallLogRecord,
        analyze: impl FnOnce(&crate::UsageReport) -> any_agent::usage::UsageAnalysis,
    ) -> Result<Self> {
        let analysis = if record.version == event::CALL_LOG_RECORD_VERSION
            && matches!(
                record.kind.as_str(),
                event::CALL_LOG_KIND_BILLING | event::CALL_LOG_KIND_MIGRATED
            )
            && record.usage_status != Some(any_agent::usage::UsageStatus::LegacyUnknown)
            && let Some(usage) = &record.usage
        {
            let analysis = analyze(&usage.report());
            record.usage_status = Some(analysis.status);
            Some(analysis)
        } else {
            None
        };
        let mut line = serde_json::to_string(&record)?;
        if line.len() >= event::CALL_LOG_RECORD_MAX_BYTES {
            record = record.truncated_fallback();
            line = serde_json::to_string(&record)?;
        }
        ensure!(
            line.len() < event::CALL_LOG_RECORD_MAX_BYTES,
            "call identity exceeds log record budget"
        );
        // Derive the pair only after selecting the final fact. Fallback keeps the explanatory
        // status but has neither the raw numerator nor timing, so it cannot inherit a valid pair.
        let throughput_valid = analysis
            .as_ref()
            .is_some_and(|analysis| record.throughput_sample_with_analysis(analysis).is_some());
        let hash = any_agent::context::content_hash(line.as_bytes());
        let truncated = record.truncated;
        Ok(Self {
            record,
            line,
            hash,
            billing: None,
            run_id: None,
            identity: None,
            truncated,
            throughput_valid,
        })
    }

    pub(super) fn retained_bytes(&self) -> usize {
        self.line.len()
            + 1
            + std::mem::size_of::<bool>()
            + self
                .billing
                .as_ref()
                .map_or(0, |event| event.content().len())
    }
}

#[derive(Default)]
pub(super) struct MutationQueue {
    pub(super) entries: VecDeque<QueuedCallMutation>,
    pub(super) bytes: usize,
    pub(super) cuts: BTreeSet<u64>,
}
impl std::ops::Deref for MutationQueue {
    type Target = VecDeque<QueuedCallMutation>;
    fn deref(&self) -> &Self::Target {
        &self.entries
    }
}
impl MutationQueue {
    pub(super) fn push_back(&mut self, entry: QueuedCallMutation) {
        self.bytes += entry.bytes;
        self.entries.push_back(entry);
    }
    fn push_front(&mut self, entry: QueuedCallMutation) {
        self.bytes += entry.bytes;
        self.entries.push_front(entry);
    }
    fn pop_front(&mut self) -> Option<QueuedCallMutation> {
        let entry = self.entries.pop_front()?;
        self.bytes -= entry.bytes;
        Some(entry)
    }
}

pub(super) struct QueuedCallMutation {
    pub(super) ticket: u64,
    pub(super) accepted_at: tokio::time::Instant,
    pub(super) accepted_at_millis: i64,
    pub(super) bytes: usize,
    pub(super) mutation: CallMutation,
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct QueuePressure {
    pub(super) mutations: usize,
    pub(super) bytes: usize,
    pub(super) oldest_accepted_at: Option<tokio::time::Instant>,
}

/// 从队首按条目/字节预算取一批 entry；保持 FIFO 顺序。
#[cfg(test)]
pub(super) fn drain_batch(shared: &CallsWriter) -> Vec<QueuedCallMutation> {
    take_batch(shared, false)
}

pub(super) fn take_batch(shared: &CallsWriter, reserve: bool) -> Vec<QueuedCallMutation> {
    let mut queue = shared
        .queue
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let processed = *shared.processed_ticket.borrow();
    queue.cuts.retain(|cut| *cut > processed);
    let cut = queue.cuts.first().copied();
    let mut entries = Vec::with_capacity(MAX_BATCH_MUTATIONS.min(queue.len().max(1)));
    let mut bytes = 0usize;
    while entries.len() < MAX_BATCH_MUTATIONS {
        let Some(front) = queue.front() else {
            break;
        };
        let next_bytes = bytes.saturating_add(front.bytes);
        if !entries.is_empty()
            && (next_bytes > MAX_BATCH_BYTES || cut.is_some_and(|cut| front.ticket > cut))
        {
            break;
        }
        bytes = next_bytes;
        #[cfg(feature = "benchmarks")]
        shared.observation.dequeued(front.accepted_at.elapsed());
        entries.push(queue.pop_front().expect("front entry checked"));
    }
    if reserve && !entries.is_empty() {
        shared
            .in_flight_mutations
            .store(entries.len() as u64, Ordering::Release);
        shared
            .in_flight_bytes
            .store(bytes as u64, Ordering::Release);
        shared.queue_changed();
    }
    entries
}

/// 瞬时失败后把未完成条目按原顺序放回队首等待重试。
pub(super) fn requeue(shared: &CallsWriter, entries: VecDeque<QueuedCallMutation>) {
    let mut queue = shared
        .queue
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    shared.in_flight_bytes.store(0, Ordering::Release);
    shared.in_flight_mutations.store(0, Ordering::Release);
    for entry in entries.into_iter().rev() {
        queue.push_front(entry);
    }
    shared.queue_changed();
}

pub(super) fn clear_reservation(shared: &CallsWriter) {
    let _queue = shared
        .queue
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    shared.in_flight_bytes.store(0, Ordering::Release);
    shared.in_flight_mutations.store(0, Ordering::Release);
    shared.queue_changed();
}

pub(super) fn queue_pressure(shared: &CallsWriter) -> QueuePressure {
    let queue = shared
        .queue
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    QueuePressure {
        mutations: queue.len(),
        bytes: queue.bytes,
        oldest_accepted_at: queue.front().map(|entry| entry.accepted_at),
    }
}
