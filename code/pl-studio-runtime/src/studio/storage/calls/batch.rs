use super::*;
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
    pub(super) usage: Option<usage::UsageChange>,
    pub(super) native_cost: Option<pl_studio_statistics::TerminalObservation>,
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
    for entry in pending {
        let thread_id = match &entry.mutation {
            #[cfg(test)]
            CallMutation::Records(records) => {
                records.first().map(|record| record.thread_id.as_str())
            }
            CallMutation::Billing(record) => Some(record.thread_id.as_str()),
            CallMutation::Native(event) => Some(event.thread_id.as_ref()),
            CallMutation::AcpTerminal(fact) => Some(fact.thread_id.as_str()),
            CallMutation::AcpMeasurement(fact) => Some(fact.thread_id.as_str()),
            CallMutation::AcpCost(fact) => Some(fact.thread_id.as_str()),
        };
        let agent = entry.mutation.agent();
        if thread_id.is_some_and(|id| deleted(shared, id))
            || agent.is_some_and(|agent| deleted_agent(shared, agent))
        {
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
                    batch.failures.push((batch.completed, error.to_string()));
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
                if let Some(change) = change.usage {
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
            Err(failure) => batch.failures.push((batch.completed, failure.message)),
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
        CallMutation::AcpMeasurement(fact) => acp::apply_measurement(&tx, fact).await,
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

/// 旧格式测试夹具复用历史日志写入。
#[cfg(test)]
pub(super) async fn apply_attempt(
    db: &DatabaseTransaction,
    log: &mut CallLog,
    record: &PreparedRecord,
) -> Result<()> {
    let existing = db
        .query_one_raw(statement(
            "SELECT revision FROM call_log_index WHERE thread_id=? AND call_id=? AND kind=?",
            vec![
                record.thread_id.clone().into(),
                record.call_id.clone().into(),
                record.kind.clone().into(),
            ],
        ))
        .await?;
    if let Some(row) = existing {
        let stored: i64 = row.try_get("", "revision")?;
        if record.revision <= stored {
            return Ok(());
        }
    }
    let now = crate::studio::unix_seconds();
    append_record(db, log, record, now).await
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
    let inserted = db
        .execute_raw(statement(
            "INSERT INTO api_call_ledger(
                kind,inference_id,root_thread_id,thread_id,run_id,recorded_at,content_hash,billing_json,
                session_id,agent_id,instance_id,effective_cost_account,effective_cost_at)
             VALUES('native',?,?,?,?,?,?,?,?,?,?,?,?) ON CONFLICT(kind,inference_id) DO NOTHING",
            vec![
                record.call_id.clone().into(),
                root.into(),
                record.thread_id.clone().into(),
                run_id.into(),
                record.recorded_at.into(),
                hash.into(),
                billing.into(),
                record
                    .identity
                    .as_ref()
                    .map(|identity| identity.agent.session_id.clone())
                    .into(),
                record
                    .identity
                    .as_ref()
                    .map(|identity| identity.agent.agent_id.clone())
                    .into(),
                record
                    .identity
                    .as_ref()
                    .map(|identity| identity.instance_id.clone())
                    .into(),
                terminal.account_id.clone().into(),
                terminal.completed_at.into(),
            ],
        ))
        .await?;
    if inserted.rows_affected() == 0 {
        let existing = db
            .query_one_raw(statement(
                "SELECT content_hash,root_thread_id,thread_id,run_id,session_id,agent_id
                 FROM api_call_ledger WHERE kind='native' AND inference_id=?",
                vec![record.call_id.clone().into()],
            ))
            .await?
            .context("conflicting inference is missing from the ledger")?;
        ensure!(
            existing.try_get::<String>("", "content_hash")? == hash
                && existing.try_get::<String>("", "root_thread_id")? == root
                && existing.try_get::<String>("", "thread_id")? == record.thread_id
                && existing.try_get::<Option<String>>("", "run_id")?.as_deref() == run_id
                && existing.try_get::<Option<String>>("", "session_id")?
                    == record
                        .identity
                        .as_ref()
                        .map(|identity| identity.agent.session_id.clone())
                && existing.try_get::<Option<String>>("", "agent_id")?
                    == record
                        .identity
                        .as_ref()
                        .map(|identity| identity.agent.agent_id.clone()),
            "model call {} conflicts with the durable call record",
            record.call_id
        );
        return Ok(MaterialChanges::default());
    }
    let identity = record.identity.as_ref();
    dual_costs::record(db, "native", &record.call_id, 0, &terminal.costs).await?;
    let usage = match receipt {
        Some(receipt) => native::add_thread_usage(db, &record.thread_id, receipt, identity).await?,
        None => None,
    };
    let mut changes = MaterialChanges {
        new_billing: true,
        costs: true,
        usage,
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

/// 追加一条记录到 JSONL 日志并在 SQLite 索引中登记位置；顺带回收被清理段的索引行。
pub(super) async fn append_record(
    db: &impl ConnectionTrait,
    log: &mut CallLog,
    record: &PreparedRecord,
    now: i64,
) -> Result<()> {
    if now.saturating_sub(record.recorded_at) >= log::LOG_RETENTION_SECONDS {
        return Ok(());
    }
    let outcome = log
        .append(event::record_day(record.recorded_at), now, &record.line)
        .await?;
    prune_index(db, &outcome.removed).await?;
    #[cfg(feature = "benchmarks")]
    log.observation
        .increment(observation::Metric::LogIndexWriteSql);
    index_record(db, record, &record.hash, &outcome.record, record.truncated).await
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
