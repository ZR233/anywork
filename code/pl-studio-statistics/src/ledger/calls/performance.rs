//! Convert admitted Native records into the Statistics ledger's performance inputs.
use super::*;
pub(crate) use crate::ledger::performance::{ACP_TEXT_ESTIMATE, PERFORMANCE_SAMPLE_LIMIT};
#[cfg(test)]
use crate::ledger::performance::{EVIDENCE_ESTIMATED, SOURCE_LEGACY_UNKNOWN, UNIT_ACP_PROMPT};
pub(super) use crate::ledger::performance::{
    EVIDENCE_MEASURED, EVIDENCE_UNKNOWN, PerformanceSample, SOURCE_ACP_TEXT_ESTIMATE,
    SOURCE_AGY_LOG, SOURCE_NATIVE_API, UNIT_ACP_GENERATION, UNIT_API_ATTEMPT, UNIT_UNKNOWN,
    read_history, read_summary, record,
};

/// 从轻量日志记录构造性能样本；旧统计口径的记录只保留为原始调用日志。
#[cfg(test)]
pub(super) fn sample_from_record(record: &CallLogRecord) -> Option<PerformanceSample> {
    sample_with_validity(record, record.throughput_sample().is_some())
}

/// Live writes consume a bound preparation fact, not a deserialized UsageStatus as proof.
pub(super) fn sample_from_prepared(record: &PreparedRecord) -> Option<PerformanceSample> {
    let mut sample = sample_with_validity(record, record.throughput_valid)?;
    sample.session_id = record
        .identity
        .as_ref()
        .map(|identity| identity.agent.session_id.clone());
    sample.agent_id = record
        .identity
        .as_ref()
        .map(|identity| identity.agent.agent_id.clone());
    Some(sample)
}

fn sample_with_validity(
    record: &CallLogRecord,
    throughput_valid: bool,
) -> Option<PerformanceSample> {
    if !record.is_current_throughput_epoch() {
        return None;
    }
    let usage = record.usage.as_ref();
    let timing = record.timing.as_ref();
    Some(PerformanceSample {
        thread_id: record.thread_id.clone(),
        call_id: record.call_id.clone(),
        purpose: record.purpose.clone(),
        usage_status: record
            .usage_status
            .unwrap_or(any_agent::usage::UsageStatus::LegacyUnknown),
        first_output_source: timing.map_or(crate::FirstOutputSource::Unobserved, |timing| {
            timing.first_output_source
        }),
        throughput_valid,
        completed_at: record.recorded_at,
        account_id: record.account_id.clone(),
        account_display_name: record.account_display_name.clone(),
        model_id: record.model_id.clone(),
        sent_model: record.sent_model.clone(),
        reported_model: record.reported_model.clone(),
        effort: record.effort.clone(),
        requested_service_tier: record.requested_service_tier.clone(),
        output_tokens: usage
            .and_then(|usage| usage.output_tokens)
            .and_then(opt_i64),
        // 未测得的时延保持 NULL，绝不折叠成零；成对有效性由读取汇总的查询判定。
        ttft_millis: timing
            .and_then(|timing| timing.ttft_millis)
            .and_then(opt_i64),
        decode_millis: timing
            .and_then(|timing| timing.decode_millis)
            .and_then(opt_i64),
        response_millis: timing
            .and_then(|timing| timing.response_millis)
            .and_then(opt_i64),
        session_id: None,
        agent_id: None,
        source: SOURCE_NATIVE_API,
        evidence: EVIDENCE_MEASURED,
        unit: UNIT_API_ATTEMPT,
        call_count: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn record(db: &DatabaseTransaction, sample: &PerformanceSample) -> Result<()> {
        let kind = if sample.source == SOURCE_NATIVE_API {
            "native"
        } else {
            "acp"
        };
        db.execute_raw(statement(
            "INSERT INTO api_call_ledger(kind,inference_id,root_thread_id,thread_id,recorded_at,
                                        content_hash,session_id,agent_id)
             VALUES(?,?,?3,?3,?4,'fixture',?5,?6)",
            vec![
                kind.into(),
                sample.call_id.clone().into(),
                sample.thread_id.clone().into(),
                sample.completed_at.into(),
                sample.session_id.clone().into(),
                sample.agent_id.clone().into(),
            ],
        ))
        .await?;
        super::record(db, kind, sample).await
    }

    #[tokio::test]
    async fn latest_thread_speed_seeks_the_partial_thread_index() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
        let rows = store
            .writer
            .db
            .query_all_raw(statement(
                &format!("EXPLAIN QUERY PLAN {}", native::LATEST_THREAD_SPEED_SQL),
                vec!["thread-with-independent-speed".into()],
            ))
            .await?;
        let plan = rows
            .iter()
            .map(|row| row.try_get::<String>("", "detail"))
            .collect::<std::result::Result<Vec<_>, _>>()?
            .join("\n");
        assert!(
            plan.contains("api_call_ledger_thread_speed (thread_id=?)"),
            "{plan}"
        );
        assert!(!plan.contains("TEMP B-TREE"), "{plan}");
        store.close().await
    }

    #[tokio::test]
    async fn performance_window_seeks_both_sources_without_sorting_full_history() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
        for (view, index) in [
            (
                "call_performance_current_facts",
                "api_call_ledger_performance_window",
            ),
            (
                "call_performance_legacy_facts",
                "legacy_performance_evidence_window",
            ),
        ] {
            let rows = store
                .writer
                .db
                .query_all_raw(statement(
                    &format!(
                        "EXPLAIN QUERY PLAN SELECT * FROM {view}
                          ORDER BY completed_at DESC,thread_id DESC,call_id DESC,source LIMIT ?"
                    ),
                    vec![i64::try_from(PERFORMANCE_SAMPLE_LIMIT)?.into()],
                ))
                .await?;
            let plan = rows
                .iter()
                .map(|row| row.try_get::<String>("", "detail"))
                .collect::<std::result::Result<Vec<_>, _>>()?
                .join("\n");
            assert!(plan.contains(index), "{view}: {plan}");
            assert!(!plan.contains("TEMP B-TREE"), "{view}: {plan}");
        }
        store.close().await
    }

    #[tokio::test]
    async fn performance_window_merges_before_filtering_and_excludes_shadowed_legacy_rows()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = CallsStore::prepare(&temp.path().join("calls.sqlite")).await?;
        store
            .writer
            .db
            .execute_unprepared(
                "WITH RECURSIVE ids(n) AS (
                 SELECT 1 UNION ALL SELECT n+1 FROM ids WHERE n<2999
             )
             INSERT INTO api_call_ledger(
                 kind,inference_id,root_thread_id,thread_id,recorded_at,content_hash,
                 perf_completed_at,perf_account_id,perf_model_id,perf_output_tokens,
                 perf_response_millis,perf_usage_status,perf_first_output_source,
                 perf_throughput_valid,perf_source,perf_evidence,perf_unit)
             SELECT 'native',printf('new-%04d',n),'root','thread',0,'fixture',
                    10000+n,'account','model',10,100,'partial','unobserved',
                    CASE WHEN n=2999 THEN 0 ELSE 1 END,
                    'nativeApi','measured','apiAttempt' FROM ids;
             INSERT INTO legacy_performance_evidence(
                 thread_id,call_id,completed_at,account_id,model_id,output_tokens,
                 response_millis,usage_status,first_output_source,throughput_valid,
                 source,evidence,unit)
             VALUES
                 ('thread','new-2999',30000,'account','model',999,100,
                  'partial','unobserved',1,'nativeApi','measured','apiAttempt'),
                 ('thread','legacy-1',9000,'account','model',10,100,
                  'partial','unobserved',1,'nativeApi','measured','apiAttempt'),
                 ('thread','legacy-2',8999,'account','model',10,100,
                  'partial','unobserved',1,'nativeApi','measured','apiAttempt');",
            )
            .await?;
        let history = store.recent_performance_samples(5_000).await?;
        assert_eq!(history.len(), PERFORMANCE_SAMPLE_LIMIT);
        assert_eq!(history[0].call_id, "new-2999");
        assert_eq!(history.last().unwrap().call_id, "legacy-1");
        assert!(!history.iter().any(|row| row.call_id == "legacy-2"));
        assert_eq!(
            history
                .iter()
                .filter(|row| row.call_id == "new-2999")
                .count(),
            1
        );
        let statistics = store.read_performance_statistics().await?;
        let account = statistics
            .summary
            .iter()
            .find(|row| row.account_id == "account" && row.model_id == "model")
            .expect("eligible account/model");
        assert_eq!(
            account.sample_count, 2999,
            "the invalid newest row consumes a window slot"
        );
        assert_eq!(account.completion_tokens, 29_990);
        store.close().await
    }

    #[tokio::test]
    async fn agy_summary_requires_measured_reported_model_and_preserves_native_scope() -> Result<()>
    {
        let temp = tempfile::tempdir()?;
        let store = CallsStore::open(&temp.path().join("calls.sqlite")).await?;
        let tx = store.writer.db.begin().await?;
        let base = PerformanceSample {
            thread_id: "thread".into(),
            call_id: "native".into(),
            purpose: None,
            usage_status: any_agent::usage::UsageStatus::Partial,
            first_output_source: crate::FirstOutputSource::Unobserved,
            throughput_valid: true,
            completed_at: 1,
            account_id: Some("agy".into()),
            account_display_name: Some("AGY".into()),
            model_id: Some("gemini-4-neon".into()),
            sent_model: None,
            reported_model: None,
            effort: None,
            requested_service_tier: None,
            output_tokens: Some(100),
            ttft_millis: None,
            decode_millis: None,
            response_millis: Some(2_000),
            session_id: None,
            agent_id: None,
            source: SOURCE_NATIVE_API,
            evidence: EVIDENCE_MEASURED,
            unit: UNIT_API_ATTEMPT,
            call_count: None,
        };
        record(&tx, &base).await?;
        let mut agy = base.clone();
        agy.call_id = "agy".into();
        agy.model_id = None;
        agy.reported_model = Some("gemini-4-neon".into());
        agy.source = SOURCE_AGY_LOG;
        agy.unit = UNIT_ACP_PROMPT;
        agy.output_tokens = Some(120);
        agy.response_millis = Some(1_000);
        agy.call_count = Some(3);
        record(&tx, &agy).await?;
        // Historical ACP rows may have a configured model with the same identity as Native.
        let mut configured_agy = agy.clone();
        configured_agy.call_id = "configured-agy".into();
        configured_agy.model_id = Some("gemini-4-neon".into());
        record(&tx, &configured_agy).await?;
        let mut legacy = base.clone();
        legacy.call_id = "legacy".into();
        legacy.account_id = Some("legacy-account".into());
        legacy.source = SOURCE_LEGACY_UNKNOWN;
        record(&tx, &legacy).await?;
        let mut acp = base.clone();
        acp.call_id = "configured-acp".into();
        acp.source = SOURCE_ACP_TEXT_ESTIMATE;
        acp.unit = UNIT_ACP_PROMPT;
        record(&tx, &acp).await?;
        for (id, model, evidence, unit, valid) in [
            ("missing", None, EVIDENCE_MEASURED, UNIT_ACP_PROMPT, true),
            (
                "blank",
                Some("  "),
                EVIDENCE_MEASURED,
                UNIT_ACP_PROMPT,
                true,
            ),
            (
                "estimated",
                Some("gemini-4-neon"),
                EVIDENCE_ESTIMATED,
                UNIT_ACP_PROMPT,
                true,
            ),
            (
                "wrong-unit",
                Some("gemini-4-neon"),
                EVIDENCE_MEASURED,
                UNIT_API_ATTEMPT,
                true,
            ),
            (
                "invalid",
                Some("gemini-4-neon"),
                EVIDENCE_MEASURED,
                UNIT_ACP_PROMPT,
                false,
            ),
        ] {
            let mut row = agy.clone();
            row.call_id = id.into();
            row.reported_model = model.map(str::to_owned);
            row.evidence = evidence;
            row.unit = unit;
            row.throughput_valid = valid;
            record(&tx, &row).await?;
        }
        tx.commit().await?;
        let read = store.read_performance_statistics().await?;
        let display = read.summary;
        let agy_display = display.iter().find(|row| row.account_id == "agy").unwrap();
        // ACP estimate with a configured model retains the pre-existing display rule.
        assert_eq!(agy_display.sample_count, 4);
        assert_eq!(agy_display.completion_tokens, 440);
        assert_eq!(agy_display.total_response_millis, 6_000);
        let native = read.native_summary;
        let agy_native = native.iter().find(|row| row.account_id == "agy").unwrap();
        assert_eq!(agy_native.sample_count, 1);
        assert_eq!(agy_native.completion_tokens, 100);
        assert_eq!(agy_native.total_response_millis, 2_000);
        let legacy_native = native
            .iter()
            .find(|row| row.account_id == "legacy-account")
            .unwrap();
        assert_eq!(legacy_native.sample_count, 1);
        assert_eq!(legacy_native.completion_tokens, 100);
        let history = read.history;
        let measured = history.iter().find(|row| row.call_id == "agy").unwrap();
        assert_eq!(measured.model_id, None);
        assert_eq!(measured.call_count, Some(3));
        store.stop_best_effort();
        Ok(())
    }

    /// 当前口径样本：`b` 没有首字，`e` 输出为零，`f` 的首字边界与总响应矛盾。
    const CURRENT_EPOCH_SAMPLES: &str = "
INSERT INTO legacy_performance_evidence(
    thread_id,call_id,completed_at,account_id,account_display_name,model_id,sent_model,
    reported_model,effort,output_tokens,ttft_millis,decode_millis,response_millis,
    usage_status,first_output_source,throughput_valid,source,evidence,unit
) VALUES
 ('thread','a',10,'deepseek','DeepSeek','deepseek-flash','deepseek-flash',NULL,'high',100,200,800,1000,'partial','incremental',1,'nativeApi','measured','apiAttempt'),
 ('thread','b',11,'deepseek','DeepSeek','deepseek-flash','deepseek-flash',NULL,'low',1,NULL,NULL,100,'partial','unobserved',1,'nativeApi','measured','apiAttempt'),
 ('thread','c',12,'deepseek','DeepSeek',NULL,'deepseek-flash',NULL,'high',30,40,300,340,'partial','incremental',1,'nativeApi','measured','apiAttempt'),
 ('thread','d',13,'second','Second','deepseek-reasoner','alias-sent',NULL,'high',40,50,400,450,'partial','incremental',1,'nativeApi','measured','apiAttempt'),
 ('thread','e',14,'deepseek','DeepSeek','deepseek-flash','deepseek-flash',NULL,'high',0,10,90,100,'partial','incremental',0,'nativeApi','measured','apiAttempt'),
 ('thread','f',15,'deepseek','DeepSeek','deepseek-flash','deepseek-flash',NULL,'high',5,90,5,100,'partial','incremental',0,'nativeApi','measured','apiAttempt');
";

    #[tokio::test]
    async fn summary_weights_output_by_total_response_time_and_counts_known_first_tokens()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("calls.sqlite");
        let store = CallsStore::open(&path).await?;
        store
            .writer
            .db
            .execute_unprepared(CURRENT_EPOCH_SAMPLES)
            .await?;
        let summary = store.read_performance_statistics().await?.summary;
        let flashes: Vec<_> = summary
            .iter()
            .filter(|row| row.account_id == "deepseek" && row.model_id == "deepseek-flash")
            .collect();
        assert_eq!(flashes.len(), 2, "effort stays a secondary breakdown");
        let total: u64 = flashes.iter().map(|row| row.sample_count).sum();
        assert_eq!(
            total, 2,
            "zero-output and inconsistent samples stay excluded"
        );
        let high = flashes
            .iter()
            .find(|row| row.effort.as_deref() == Some("high"))
            .expect("high effort group");
        assert_eq!(high.completion_tokens, 100);
        assert_eq!(high.total_response_millis, 1_000);
        assert_eq!(high.total_ttft_millis, 200);
        assert_eq!(high.ttft_sample_count, 1);
        let low = flashes
            .iter()
            .find(|row| row.effort.as_deref() == Some("low"))
            .expect("low effort group");
        assert_eq!(low.completion_tokens, 1);
        assert_eq!(low.total_response_millis, 100);
        assert_eq!(
            low.ttft_sample_count, 0,
            "an unmeasured first token is not a zero-millisecond sample"
        );
        assert_eq!(low.total_ttft_millis, 0);
        assert!(
            summary
                .iter()
                .all(|row| row.account_id != "deepseek" || row.model_id == "deepseek-flash"),
            "unknown configured models never mix into a known account model"
        );
        let alias = summary
            .iter()
            .find(|row| row.account_id == "second")
            .expect("sent-model alias does not hide the configured model");
        assert_eq!(alias.model_id, "deepseek-reasoner");
        store.stop_best_effort();
        Ok(())
    }

    #[test]
    fn only_current_epoch_records_enter_the_performance_projection() {
        let mut record = CallLogRecord {
            version: event::CALL_LOG_RECORD_VERSION,
            status: "committed".to_owned(),
            usage_status: Some(any_agent::usage::UsageStatus::Partial),
            usage: Some(event::CallUsageRecord {
                output_tokens: Some(100),
                ..Default::default()
            }),
            timing: Some(event::CallTimingRecord {
                first_output_source: crate::FirstOutputSource::Incremental,
                ttft_millis: Some(200),
                decode_millis: Some(800),
                response_millis: Some(1_000),
            }),
            ..Default::default()
        };
        assert!(
            record.throughput_sample().is_none(),
            "a record without the current epoch marker is old diagnostics"
        );
        assert!(sample_from_record(&record).is_none());

        record.throughput_epoch = event::THROUGHPUT_EPOCH;
        let sample = sample_from_record(&record).expect("current epoch records are projected");
        assert_eq!(sample.response_millis, Some(1_000));
        assert_eq!(sample.ttft_millis, Some(200));
        assert_eq!(sample.decode_millis, Some(800));
        let (output_tokens, timing) = record.throughput_sample().expect("paired sample");
        assert_eq!(output_tokens, 100);
        assert_eq!(timing.response_millis, 1_000);

        let mut inconsistent = record;
        inconsistent.timing = Some(event::CallTimingRecord {
            first_output_source: crate::FirstOutputSource::Incremental,
            ttft_millis: Some(900),
            decode_millis: Some(5),
            response_millis: Some(1_000),
        });
        assert!(
            inconsistent.throughput_sample().is_none(),
            "a first-token boundary that disagrees with the total is not a speed sample"
        );
        assert!(
            sample_from_record(&inconsistent).is_some(),
            "raw timing stays visible in history even when it is not a speed sample"
        );
    }

    #[test]
    fn invalid_cache_report_is_visible_but_not_a_throughput_pair() {
        let record = CallLogRecord {
            version: event::CALL_LOG_RECORD_VERSION,
            status: "committed".into(),
            throughput_epoch: event::THROUGHPUT_EPOCH,
            usage_status: Some(any_agent::usage::UsageStatus::Invalid),
            usage: Some(event::CallUsageRecord {
                input_tokens: Some(10),
                output_tokens: Some(20),
                cache_read_tokens: Some(11),
                ..Default::default()
            }),
            timing: Some(event::CallTimingRecord {
                first_output_source: crate::FirstOutputSource::CompletedToolInput,
                response_millis: Some(100),
                ..Default::default()
            }),
            ..Default::default()
        };
        let sample = sample_from_record(&record).unwrap();
        assert_eq!(sample.output_tokens, Some(20));
        assert_eq!(
            sample.first_output_source,
            crate::FirstOutputSource::CompletedToolInput
        );
        assert!(!sample.throughput_valid);
        let mut unknown = record;
        unknown.usage.as_mut().unwrap().output_tokens = None;
        let sample = sample_from_record(&unknown).unwrap();
        assert_eq!(
            sample.output_tokens, None,
            "an unknown numerator is not an explicit zero"
        );
        assert!(!sample.throughput_valid);
    }

    #[test]
    fn restored_samples_validate_raw_status_pairs_and_version_boundaries() {
        use any_agent::usage::UsageStatus;

        let mut record = CallLogRecord {
            version: event::CALL_LOG_RECORD_VERSION,
            status: "committed".into(),
            throughput_epoch: event::THROUGHPUT_EPOCH,
            usage_status: Some(UsageStatus::Reported),
            usage: Some(event::CallUsageRecord {
                input_tokens: Some(10),
                output_tokens: Some(20),
                cache_read_tokens: Some(0),
                ..Default::default()
            }),
            timing: Some(event::CallTimingRecord {
                response_millis: Some(100),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(sample_from_record(&record).unwrap().throughput_valid);
        for status in [
            UsageStatus::Invalid,
            UsageStatus::LegacyUnknown,
            UsageStatus::Partial,
        ] {
            record.usage_status = Some(status);
            assert!(!sample_from_record(&record).unwrap().throughput_valid);
        }
        record.usage_status = Some(UsageStatus::Reported);
        record.usage.as_mut().unwrap().cache_read_tokens = Some(11);
        assert!(!sample_from_record(&record).unwrap().throughput_valid);
        record.usage.as_mut().unwrap().cache_read_tokens = Some(0);
        record.version += 1;
        assert!(!sample_from_record(&record).unwrap().throughput_valid);
        record.version = event::CALL_LOG_RECORD_VERSION - 1;
        assert!(!sample_from_record(&record).unwrap().throughput_valid);
    }
}
