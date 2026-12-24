ALTER TABLE performance_samples RENAME TO legacy_performance_evidence;
ALTER TABLE api_call_ledger ADD COLUMN perf_completed_at INTEGER;
ALTER TABLE api_call_ledger ADD COLUMN perf_account_id TEXT;
ALTER TABLE api_call_ledger ADD COLUMN perf_account_display_name TEXT;
ALTER TABLE api_call_ledger ADD COLUMN perf_model_id TEXT;
ALTER TABLE api_call_ledger ADD COLUMN perf_sent_model TEXT;
ALTER TABLE api_call_ledger ADD COLUMN perf_reported_model TEXT;
ALTER TABLE api_call_ledger ADD COLUMN perf_effort TEXT;
ALTER TABLE api_call_ledger ADD COLUMN perf_output_tokens INTEGER;
ALTER TABLE api_call_ledger ADD COLUMN perf_ttft_millis INTEGER;
ALTER TABLE api_call_ledger ADD COLUMN perf_decode_millis INTEGER;
ALTER TABLE api_call_ledger ADD COLUMN perf_response_millis INTEGER;
ALTER TABLE api_call_ledger ADD COLUMN perf_purpose TEXT;
ALTER TABLE api_call_ledger ADD COLUMN perf_usage_status TEXT;
ALTER TABLE api_call_ledger ADD COLUMN perf_first_output_source TEXT;
ALTER TABLE api_call_ledger ADD COLUMN perf_throughput_valid INTEGER;
ALTER TABLE api_call_ledger ADD COLUMN perf_requested_service_tier TEXT;
ALTER TABLE api_call_ledger ADD COLUMN perf_source TEXT;
ALTER TABLE api_call_ledger ADD COLUMN perf_evidence TEXT;
ALTER TABLE api_call_ledger ADD COLUMN perf_unit TEXT;
ALTER TABLE api_call_ledger ADD COLUMN perf_call_count INTEGER;
ALTER TABLE api_call_ledger ADD COLUMN perf_native_columns INTEGER NOT NULL DEFAULT 0;

UPDATE api_call_ledger AS l
SET (perf_completed_at,perf_account_id,perf_account_display_name,perf_model_id,
     perf_sent_model,perf_reported_model,perf_effort,perf_output_tokens,
     perf_ttft_millis,perf_decode_millis,perf_response_millis,perf_purpose,
     perf_usage_status,perf_first_output_source,perf_throughput_valid,
     perf_requested_service_tier,perf_source,perf_evidence,perf_unit,perf_call_count) =
    (s.completed_at,s.account_id,s.account_display_name,s.model_id,
     s.sent_model,s.reported_model,s.effort,s.output_tokens,
     s.ttft_millis,s.decode_millis,s.response_millis,s.purpose,
     s.usage_status,s.first_output_source,s.throughput_valid,
     s.requested_service_tier,s.source,s.evidence,s.unit,s.call_count)
FROM legacy_performance_evidence AS s
WHERE s.source IN ('nativeApi','agyLog','acpTextEstimate')
  AND l.kind=CASE s.source WHEN 'nativeApi' THEN 'native' ELSE 'acp' END
  AND l.thread_id=s.thread_id AND l.inference_id=s.call_id
  AND s.session_id IS l.session_id AND s.agent_id IS l.agent_id;

CREATE INDEX api_call_ledger_performance_window
    ON api_call_ledger(perf_completed_at DESC,thread_id DESC,inference_id DESC,perf_source)
    WHERE perf_source IS NOT NULL;
CREATE INDEX legacy_performance_evidence_window
    ON legacy_performance_evidence(completed_at DESC,thread_id DESC,call_id DESC,source);
CREATE INDEX api_call_ledger_thread_speed
    ON api_call_ledger(thread_id,perf_completed_at DESC,inference_id DESC,kind)
    WHERE perf_source IS NOT NULL AND perf_throughput_valid=1;

CREATE VIEW call_performance_current_facts AS
    SELECT thread_id,inference_id AS call_id,perf_completed_at AS completed_at,
           CASE perf_native_columns WHEN 1 THEN NULLIF(call_account_id,'') ELSE perf_account_id END AS account_id,
           CASE perf_native_columns WHEN 1 THEN call_account_name ELSE perf_account_display_name END AS account_display_name,
           CASE perf_native_columns WHEN 1 THEN call_model_id ELSE perf_model_id END AS model_id,
           CASE perf_native_columns WHEN 1 THEN call_sent_model ELSE perf_sent_model END AS sent_model,
           CASE perf_native_columns WHEN 1 THEN call_reported_model ELSE perf_reported_model END AS reported_model,
           CASE perf_native_columns WHEN 1 THEN call_effort ELSE perf_effort END AS effort,
           CASE perf_native_columns WHEN 0 THEN perf_output_tokens
                WHEN CAST(CAST(usage_output AS INTEGER) AS TEXT)=usage_output THEN CAST(usage_output AS INTEGER) END AS output_tokens,
           CASE perf_native_columns WHEN 0 THEN perf_ttft_millis
                WHEN CAST(CAST(call_ttft AS INTEGER) AS TEXT)=call_ttft THEN CAST(call_ttft AS INTEGER) END AS ttft_millis,
           CASE perf_native_columns WHEN 0 THEN perf_decode_millis
                WHEN CAST(CAST(call_decode AS INTEGER) AS TEXT)=call_decode THEN CAST(call_decode AS INTEGER) END AS decode_millis,
           CASE perf_native_columns WHEN 0 THEN perf_response_millis
                WHEN CAST(CAST(call_response AS INTEGER) AS TEXT)=call_response THEN CAST(call_response AS INTEGER) END AS response_millis,
           CASE perf_native_columns WHEN 1 THEN call_purpose ELSE perf_purpose END AS purpose,
           perf_usage_status AS usage_status,
           CASE perf_native_columns WHEN 1 THEN COALESCE(call_first_output_source,'unobserved')
                ELSE perf_first_output_source END AS first_output_source,
           perf_throughput_valid AS throughput_valid,
           CASE perf_native_columns WHEN 1 THEN call_requested_tier
                ELSE perf_requested_service_tier END AS requested_service_tier,session_id,agent_id,
           perf_source AS source,perf_evidence AS evidence,perf_unit AS unit,
           perf_call_count AS call_count
    FROM api_call_ledger WHERE perf_source IS NOT NULL;

CREATE VIEW call_performance_legacy_facts AS
    SELECT s.thread_id,s.call_id,s.completed_at,s.account_id,s.account_display_name,
           s.model_id,s.sent_model,s.reported_model,s.effort,s.output_tokens,
           s.ttft_millis,s.decode_millis,s.response_millis,s.purpose,s.usage_status,
           s.first_output_source,s.throughput_valid,s.requested_service_tier,
           s.session_id,s.agent_id,s.source,s.evidence,s.unit,s.call_count
    FROM legacy_performance_evidence AS s
    WHERE NOT EXISTS (
        SELECT 1 FROM api_call_ledger AS l
        WHERE s.source IN ('nativeApi','agyLog','acpTextEstimate')
          AND l.kind=CASE s.source WHEN 'nativeApi' THEN 'native' ELSE 'acp' END
          AND l.inference_id=s.call_id AND l.thread_id=s.thread_id
          AND l.perf_source IS NOT NULL
    );

CREATE VIEW call_performance_facts AS
    SELECT * FROM call_performance_current_facts
    UNION ALL
    SELECT * FROM call_performance_legacy_facts;
