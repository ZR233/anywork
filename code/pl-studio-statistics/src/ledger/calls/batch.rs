use super::*;
use crate::ledger::terminal::{
    NativeTerminalEntry, insert_native_terminal, write_cost_assessments,
};
use pl_model::runtime::ModelSubAttemptReceipt;

/// 不可重试的批量失败；保留消息用于错误上报与诊断。
#[derive(Debug)]
pub(super) struct BatchFailure {
    pub(super) message: String,
    pub(super) retryable: bool,
    pub(super) reason: crate::AdmissionGapReason,
}

#[derive(Default)]
pub(super) struct MaterialChanges {
    pub(super) performance: bool,
    pub(super) costs: bool,
    pub(super) acp_cost: Option<cost_material::AcpCostChange>,
    pub(super) new_billing: bool,
    pub(super) agent_ledger: bool,
    pub(super) rejection: Option<String>,
}

pub(super) struct AppliedBatch {
    pub(super) completed: usize,
    pub(super) failures: Vec<(usize, String, crate::AdmissionGapReason)>,
    pub(super) changed_agents: BTreeSet<CallAgentKey>,
    pub(super) revision: u64,
    pub(super) deferred: Option<BatchFailure>,
    pub(super) diagnostics: Vec<PreparedRecord>,
}

pub(super) async fn apply_material_batch(
    shared: &CallsWriter,
    pending: &VecDeque<QueuedCallMutation>,
) -> Result<AppliedBatch> {
    let tx = shared
        .db
        .begin_with_options(TransactionOptions {
            sqlite_transaction_mode: Some(SqliteTransactionMode::Immediate),
            ..Default::default()
        })
        .await?;
    let revision = summary::projection_revision(&tx).await?;
    // ACP report admission state belongs to this transaction and is never kept across commits.
    let mut report_states = BTreeMap::new();
    let mut batch = AppliedBatch {
        completed: 0,
        failures: Vec::new(),
        changed_agents: BTreeSet::new(),
        revision: u64::try_from(revision)?,
        deferred: None,
        diagnostics: Vec::new(),
    };
    let mut changes = MaterialChanges::default();
    let mut cost_batch = cost_material::CostBatch::default();
    for entry in pending {
        let thread_id = match &entry.mutation {
            #[cfg(test)]
            CallMutation::Records(records) => {
                records.first().map(|record| record.thread_id.as_str())
            }
            CallMutation::Billing(record) => Some(record.thread_id.as_str()),
            CallMutation::Native(event) => Some(event.thread_id.as_ref()),
            CallMutation::AcpTerminal(fact) => Some(fact.thread_id.as_str()),
            CallMutation::AcpGeneration(fact) => Some(fact.thread_id.as_str()),
            CallMutation::AcpCost(fact) => Some(fact.thread_id.as_str()),
        };
        let agent = entry.mutation.agent();
        if thread_id.is_some_and(|id| deleted(shared, id))
            || agent.is_some_and(|agent| deleted_agent(shared, agent))
        {
            batch.failures.push((
                batch.completed,
                "call statistics were deleted before commit".into(),
                crate::AdmissionGapReason::PostLeaseRejected,
            ));
            batch.completed += 1;
            continue;
        }
        #[cfg(test)]
        if let CallMutation::Records(records) = &entry.mutation {
            batch.diagnostics.extend(records.iter().cloned());
            batch.completed += 1;
            continue;
        }
        let prepared;
        let receipt;
        let (mutation, native_receipt) = if let CallMutation::Native(event) = &entry.mutation {
            match event.prepare() {
                Ok((record, decoded)) => {
                    prepared = CallMutation::Billing(Box::new(record));
                    receipt = decoded;
                    (&prepared, Some(&receipt))
                }
                Err(error) => {
                    let message = error.to_string();
                    batch.failures.push((
                        batch.completed,
                        message,
                        crate::AdmissionGapReason::Invalid,
                    ));
                    batch.completed += 1;
                    continue;
                }
            }
        } else {
            (&entry.mutation, None)
        };
        let unbound = match (agent, mutation) {
            (None, CallMutation::Billing(record)) => {
                record.root_thread_id.as_deref().map(CallAgentKey::unbound)
            }
            _ => None,
        };
        let material_agent = agent.or(unbound.as_ref());
        let report_agent = match mutation {
            CallMutation::AcpCost(fact) => {
                Some((fact.agent.clone(), fact.observation.session.clone()))
            }
            _ => None,
        };
        let mut state = report_agent
            .as_ref()
            .and_then(|key| report_states.remove(key));
        match apply_mutation(
            &tx,
            mutation,
            native_receipt,
            &mut state,
            #[cfg(feature = "benchmarks")]
            &shared.observation,
        )
        .await
        {
            Ok(change) => {
                if change.new_billing {
                    let key = material_agent.context("Native call requires a root scope")?;
                    cost_batch.touch_session(&key.session_id);
                }
                if let Some(message) = change.rejection {
                    batch.failures.push((
                        batch.completed,
                        message,
                        crate::AdmissionGapReason::Invalid,
                    ));
                }
                if (change.performance || change.costs || change.new_billing || change.agent_ledger)
                    && let Some(agent) = agent
                {
                    batch.changed_agents.insert(agent.clone());
                    cost_batch.touch_agent(agent);
                }
                changes.performance |= change.performance;
                changes.costs |= change.costs;
                if let Some(cost) = change.acp_cost {
                    let agent = agent.context("ACP contribution requires an attributed Agent")?;
                    cost_batch.apply_acp(&tx, agent, cost).await?;
                }
                if change.new_billing
                    && let CallMutation::Billing(record) = mutation
                {
                    batch.diagnostics.push((**record).clone());
                }
                if let (Some(key), Some(state)) = (report_agent, state) {
                    report_states.insert(key, state);
                }
            }
            Err(failure) if failure.retryable => {
                batch.deferred = Some(failure);
                break;
            }
            Err(failure) => {
                batch
                    .failures
                    .push((batch.completed, failure.message, failure.reason));
            }
        }
        batch.completed += 1;
    }

    let revision = if changes.costs || !batch.changed_agents.is_empty() {
        summary::advance_projection_revision(&tx).await?
    } else {
        revision
    };
    batch.revision = u64::try_from(revision)?;
    cost_batch.write(&tx, revision).await?;
    tx.commit().await?;
    #[cfg(feature = "benchmarks")]
    shared
        .observation
        .increment(observation::Metric::BatchCommit);
    shared.materials.send_if_modified(|progress| {
        if changes.performance {
            progress.versions.performance += 1;
        }
        if changes.costs {
            progress.versions.costs += 1;
        }
        changes.performance || changes.costs
    });
    Ok(batch)
}

pub(super) fn deleted(shared: &CallsWriter, thread_id: &str) -> bool {
    shared
        .deleted_threads
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(thread_id)
}

/// 已永久删除的 Agent 不再接受任何迟到统计，旧 sink 不能复活它。
pub(super) fn deleted_agent(shared: &CallsWriter, agent: &CallAgentKey) -> bool {
    shared
        .deleted_agents
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(&(agent.session_id.clone(), agent.agent_id.clone()))
}

async fn apply_mutation(
    db: &DatabaseTransaction,
    mutation: &CallMutation,
    native_receipt: Option<&ModelSubAttemptReceipt>,
    state: &mut Option<agent_read::AgentCostState>,
    #[cfg(feature = "benchmarks")] observation: &observation::Observation,
) -> Result<MaterialChanges, BatchFailure> {
    let tx = db
        .begin()
        .await
        .map_err(|error| classify_failure(error.into()))?;
    let result = match mutation {
        #[cfg(test)]
        CallMutation::Records(_) => {
            unreachable!("diagnostic-only mutations do not write materials")
        }
        CallMutation::Native(_) => unreachable!("native receipt must be prepared by the writer"),
        CallMutation::Billing(record) => {
            apply_billing(
                &tx,
                record,
                native_receipt,
                #[cfg(feature = "benchmarks")]
                observation,
            )
            .await
        }
        CallMutation::AcpTerminal(fact) => acp::apply_terminal(&tx, fact).await,
        CallMutation::AcpGeneration(fact) => acp::apply_generation(&tx, fact).await,
        CallMutation::AcpCost(fact) => acp::apply_cost(&tx, fact, state).await,
    };
    match result {
        Ok(changes) => {
            tx.commit()
                .await
                .map_err(|error| classify_failure(error.into()))?;
            Ok(changes)
        }
        Err(error) => {
            tx.rollback().await.map_err(|rollback| {
                let rollback = classify_failure(rollback.into());
                BatchFailure {
                    message: format!("{error}; savepoint rollback failed: {}", rollback.message),
                    retryable: false,
                    reason: rollback.reason,
                }
            })?;
            Err(classify_failure(error))
        }
    }
}

pub(super) fn classify_failure(error: anyhow::Error) -> BatchFailure {
    use sea_orm::{ConnAcquireErr, DbErr, RuntimeErr, SqlxError};
    let code = error.chain().find_map(|cause| {
        let db = cause.downcast_ref::<DbErr>()?;
        match db {
            DbErr::Conn(RuntimeErr::SqlxError(error))
            | DbErr::Exec(RuntimeErr::SqlxError(error))
            | DbErr::Query(RuntimeErr::SqlxError(error)) => match error.as_ref() {
                SqlxError::Database(error) => {
                    error.code()?.parse::<i32>().ok().map(|code| code & 0xff)
                }
                _ => None,
            },
            _ => None,
        }
    });
    let retryable = matches!(code, Some(5 | 6 | 10))
        || error
            .chain()
            .any(|cause| match cause.downcast_ref::<DbErr>() {
                Some(DbErr::ConnectionAcquire(ConnAcquireErr::Timeout)) => true,
                Some(DbErr::Conn(RuntimeErr::SqlxError(source)))
                | Some(DbErr::Exec(RuntimeErr::SqlxError(source)))
                | Some(DbErr::Query(RuntimeErr::SqlxError(source))) => match source.as_ref() {
                    SqlxError::PoolTimedOut => true,
                    SqlxError::Io(io) => matches!(
                        io.kind(),
                        std::io::ErrorKind::Interrupted
                            | std::io::ErrorKind::WouldBlock
                            | std::io::ErrorKind::TimedOut
                    ),
                    _ => false,
                },
                _ => false,
            });
    BatchFailure {
        retryable,
        reason: if code == Some(19) {
            crate::AdmissionGapReason::Conflict
        } else {
            crate::AdmissionGapReason::Invalid
        },
        message: error.to_string(),
    }
}

/// 幂等写入一次计费/性能事实；同一身份不同正文或不同归属明确失败。
///
/// 账本行固定为 `kind='native'`；带身份的新写入先把归属写入账本、累计摘要、线程用量与样本，
/// 重放只比对不覆盖，旧库未归属的行只能由目录回填补齐身份。
async fn apply_billing(
    db: &DatabaseTransaction,
    record: &PreparedRecord,
    receipt: Option<&ModelSubAttemptReceipt>,
    #[cfg(feature = "benchmarks")] observation: &observation::Observation,
) -> Result<MaterialChanges> {
    #[cfg(feature = "benchmarks")]
    observation.increment(observation::Metric::BillingIdentitySql);
    let root = record
        .root_thread_id
        .as_deref()
        .context("billing record is missing its root thread")?;
    let native_billing = record
        .billing
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let run_id = record.run_id.as_deref();
    let native_hash = native_billing
        .as_ref()
        .map(|billing| any_agent::context::content_hash(billing.as_bytes()));
    let hash = native_hash.as_deref().unwrap_or(&record.hash);
    if let Some(identity) = &record.identity {
        ensure_thread_owner(db, &record.thread_id, &identity.agent).await?;
    }
    let terminal = match receipt {
        Some(receipt) => agent_read::native_receipt_terminal(receipt, run_id.map(str::to_owned)),
        // Plain CallLogRecord JSON is not an OpaquePayload. Keep the same unknown-terminal
        // interpretation that cold replay uses for a ledger row containing log bytes.
        None => agent_read::legacy_unknown_terminal(
            record.call_id.clone(),
            run_id.map(str::to_owned),
            record.recorded_at,
        ),
    };
    terminal.validate()?;
    // 账本行的字段、身份与重放比对由统计账本持有；重放 no-op 不推进任何材料。
    let inserted = insert_native_terminal(
        db,
        &NativeTerminalEntry {
            inference_id: &record.call_id,
            root_thread_id: root,
            thread_id: &record.thread_id,
            run_id,
            recorded_at: record.recorded_at,
            content_hash: hash,
            identity: record.identity.as_ref(),
            effective_cost_account: terminal.account_id.as_deref(),
            effective_cost_at: terminal.completed_at,
        },
    )
    .await?;
    if !inserted {
        return Ok(MaterialChanges::default());
    }
    write_cost_assessments(db, "native", &record.call_id, 0, &terminal.costs).await?;
    if let Some(receipt) = receipt {
        native_facts::write(db, receipt, &terminal.costs).await?;
    }
    let mut changes = MaterialChanges {
        new_billing: true,
        costs: true,
        ..Default::default()
    };
    if record.status == CallStatus::Committed.as_str()
        && let Some(sample) = performance::sample_from_prepared(record)
    {
        #[cfg(feature = "benchmarks")]
        observation.increment(observation::Metric::PerformanceWriteSql);
        if receipt.is_some() {
            crate::ledger::performance::record_native(db, &sample).await?;
        } else {
            performance::record(db, "native", &sample).await?;
        }
        changes.performance = true;
    }
    Ok(changes)
}

pub(super) async fn index_record(
    db: &impl ConnectionTrait,
    record: &CallLogRecord,
    content_hash: &str,
    location: &log::AppendedRecord,
    truncated: bool,
) -> Result<()> {
    index_locator(
        db,
        &event::CallLogLocator::from(record),
        content_hash,
        location,
        truncated,
    )
    .await
}

pub(super) async fn index_locator(
    db: &impl ConnectionTrait,
    record: &event::CallLogLocator,
    content_hash: &str,
    location: &log::AppendedRecord,
    truncated: bool,
) -> Result<()> {
    db.execute_raw(statement(
        "INSERT INTO call_log_index(
            thread_id,call_id,kind,revision,content_hash,segment,offset,length,truncated,recorded_at)
         VALUES(?,?,?,?,?,?,?,?,?,?)
         ON CONFLICT(thread_id,call_id,kind) DO UPDATE SET
            revision=MAX(excluded.revision,call_log_index.revision),
            content_hash=excluded.content_hash,
            segment=excluded.segment,
            offset=excluded.offset,
            length=excluded.length,
            truncated=excluded.truncated,
            recorded_at=excluded.recorded_at WHERE excluded.revision >= call_log_index.revision",
        vec![
            record.thread_id.clone().into(),
            record.call_id.clone().into(),
            record.kind.clone().into(),
            record.revision.into(),
            content_hash.into(),
            location.segment.clone().into(),
            integer(location.offset)?.into(),
            integer(location.length)?.into(),
            (truncated as i32).into(),
            record.recorded_at.into(),
        ],
    ))
    .await?;
    Ok(())
}

/// 删除被清理段的索引行。
pub(super) async fn prune_index(db: &impl ConnectionTrait, segments: &[String]) -> Result<()> {
    for segment in segments {
        db.execute_raw(statement(
            "DELETE FROM call_log_index WHERE segment=?",
            vec![segment.clone().into()],
        ))
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod failure_tests {
    use super::*;
    use sea_orm::{ConnAcquireErr, DbErr, RuntimeErr};

    #[test]
    fn display_text_never_authorizes_a_write_retry() {
        let text =
            classify_failure(DbErr::Exec(RuntimeErr::Internal("database is locked".into())).into());
        assert!(!text.retryable);
        assert_eq!(text.reason, crate::AdmissionGapReason::Invalid);
        let timeout = classify_failure(DbErr::ConnectionAcquire(ConnAcquireErr::Timeout).into());
        assert!(timeout.retryable);
    }
}
