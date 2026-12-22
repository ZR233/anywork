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
}

#[derive(Default)]
pub(super) struct MaterialChanges {
    pub(super) performance: bool,
    pub(super) costs: bool,
    pub(super) usage: Vec<usage::UsageChange>,
    pub(super) native_cost: Option<crate::TerminalObservation>,
    pub(super) acp_cost: Option<cost_material::AcpCostChange>,
    pub(super) new_billing: bool,
    pub(super) agent_ledger: bool,
    pub(super) rejection: Option<String>,
}

pub(super) struct AppliedBatch {
    pub(super) completed: usize,
    pub(super) failures: Vec<(usize, String)>,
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
    let mut batch_gaps: Vec<gaps::MaterialRejectionGap> = Vec::new();
    let mut record_rejection_gap =
        |ticket: u64, agent: Option<&CallAgentKey>, record_id: Option<&str>, message: &str| {
            let lower = message.to_ascii_lowercase();
            let reason = if lower.contains("conflict")
                || lower.contains("already attributed")
                || lower.contains("differs")
            {
                crate::AdmissionGapReason::Conflict
            } else if lower.contains("overflow") || lower.contains("exceeds") {
                crate::AdmissionGapReason::Overflow
            } else {
                crate::AdmissionGapReason::Invalid
            };
            let (session_id, agent_id) = match agent {
                Some(agent) => (agent.session_id.clone(), agent.agent_id.clone()),
                None => (String::new(), String::new()),
            };
            let sub_index = u32::try_from(
                batch_gaps
                    .iter()
                    .filter(|existing| existing.ticket == ticket)
                    .count(),
            )
            .unwrap_or(u32::MAX);
            batch_gaps.push(gaps::MaterialRejectionGap {
                ticket,
                sub_index,
                session_id,
                agent_id,
                reason,
                at: crate::unix_seconds(),
                record_id: record_id.filter(|id| !id.is_empty()).map(ToOwned::to_owned),
            });
        };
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
                    record_rejection_gap(entry.ticket, agent, Some(event.record_id()), &message);
                    batch.failures.push((batch.completed, message));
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
                for change in change.usage {
                    let agent = agent.context("usage contribution requires an attributed Agent")?;
                    cost_batch.agents.apply(&tx, agent, change).await?;
                }
                if let Some(terminal) = change.native_cost.as_ref() {
                    let key =
                        material_agent.context("Native contribution requires a material key")?;
                    cost_batch
                        .apply_uncovered(&tx, key, terminal, false)
                        .await?;
                }
                if let Some(message) = change.rejection {
                    record_rejection_gap(entry.ticket, agent, entry.mutation.record_id(), &message);
                    batch.failures.push((batch.completed, message));
                }
                if (change.performance || change.costs || change.new_billing || change.agent_ledger)
                    && let Some(agent) = agent
                {
                    batch.changed_agents.insert(agent.clone());
                    cost_batch.agents.touch(&tx, agent).await?;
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
                record_rejection_gap(
                    entry.ticket,
                    agent,
                    entry.mutation.record_id(),
                    &failure.message,
                );
                batch.failures.push((batch.completed, failure.message));
            }
        }
        batch.completed += 1;
    }

    let revision = if changes.costs || cost_batch.agents.agents().next().is_some() {
        summary::advance_projection_revision(&tx).await?
    } else {
        revision
    };
    batch.revision = u64::try_from(revision)?;
    cost_batch.write(&tx, revision).await?;
    if changes.performance {
        #[cfg(feature = "benchmarks")]
        shared
            .observation
            .increment(observation::Metric::PerformanceTrimSql);
        performance::trim(&tx).await?;
    }
    let gap_batch = shared.progress().gap_records.take_batch();
    let deleted = if gap_batch.is_some() || !batch_gaps.is_empty() {
        shared
            .deleted_agents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    } else {
        BTreeSet::new()
    };
    if let Some(batch) = &gap_batch {
        gaps::flush_batch_in_tx(&tx, batch, |s, a| {
            deleted.contains(&(s.to_owned(), a.to_owned()))
        })
        .await?;
    }
    if !batch_gaps.is_empty() {
        gaps::apply_material_rejections_in_tx(&tx, &batch_gaps, |s, a| {
            deleted.contains(&(s.to_owned(), a.to_owned()))
        })
        .await?;
    }
    tx.commit().await?;
    if let Some(batch) = &gap_batch {
        shared.progress().gap_records.ack_flushed(batch.flush_id);
    }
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
                classify_failure(anyhow::anyhow!(
                    "{error}; savepoint rollback failed: {rollback}"
                ))
            })?;
            Err(classify_failure(error))
        }
    }
}

pub(super) fn classify_failure(error: anyhow::Error) -> BatchFailure {
    let message = error.to_string();
    BatchFailure {
        retryable: is_retryable_write(&message),
        message,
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
    let billing = native_billing.as_deref().unwrap_or(&record.line);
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
            billing_json: billing,
            identity: record.identity.as_ref(),
            effective_cost_account: terminal.account_id.as_deref(),
            effective_cost_at: terminal.completed_at,
        },
    )
    .await?;
    if !inserted {
        return Ok(MaterialChanges::default());
    }
    let identity = record.identity.as_ref();
    write_cost_assessments(db, "native", &record.call_id, 0, &terminal.costs).await?;
    let usage = match receipt {
        Some(receipt) => {
            native::add_thread_usage(
                db,
                &record.thread_id,
                receipt,
                run_id.map(str::to_owned),
                identity,
            )
            .await?
        }
        None => None,
    };
    let mut changes = MaterialChanges {
        new_billing: true,
        costs: true,
        usage: usage.into_iter().collect(),
        ..Default::default()
    };
    if record.status == CallStatus::Committed.as_str()
        && let Some(sample) = performance::sample_from_prepared(record)
    {
        #[cfg(feature = "benchmarks")]
        observation.increment(observation::Metric::PerformanceWriteSql);
        performance::record(db, &sample).await?;
        changes.performance = true;
    }
    changes.native_cost = Some(terminal);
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
