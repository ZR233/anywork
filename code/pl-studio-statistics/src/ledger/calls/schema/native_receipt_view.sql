-- Compatibility of the exported value, not a second copy of the receipt in the database.
-- OpaquePayload.content is a string. printf strips SQLite's JSON subtype so
-- the outer json_object quotes the assembled document rather than embedding it.
CREATE VIEW native_call_receipts AS
SELECT kind,inference_id,thread_id,root_thread_id,run_id,recorded_at,session_id,agent_id,instance_id,
       effective_cost_account,effective_cost_at,
       native_supplement_json IS NOT NULL AS compact_receipt,
       CASE WHEN native_supplement_json IS NULL THEN legacy_billing_evidence
       ELSE json_object(
           'format','pl.model.sub-attempt-settlement','version',3,
           'content',printf('%s',json_set(
               json_remove(native_supplement_json,'$.originalStandard','$.originalActual'),
               '$.billing.inferenceId',inference_id,
               '$.billing.purpose',call_purpose,
               '$.billing.accountId',call_account_id,
               '$.billing.accountDisplayName',call_account_name,
               '$.billing.modelId',call_model_id,
               '$.billing.effort',call_effort,
               '$.billing.requestedServiceTier',call_requested_tier,
               '$.billing.recordedAt',call_completed_at,
               '$.billing.attempt.coreAttemptId',json_extract(native_supplement_json,'$.attemptId'),
               '$.billing.attempt.logicalRequestId',json_extract(native_supplement_json,'$.logicalRequestId'),
               '$.billing.attempt.generation',json_extract(native_supplement_json,'$.generation'),
               '$.billing.attempt.outcome',call_outcome,
               '$.billing.attempt.usageIsTerminal',json(CASE usage_terminal WHEN 1 THEN 'true' ELSE 'false' END),
               '$.billing.modelObservation',
                   json(CASE WHEN call_sent_model IS NOT NULL THEN json_set(
                       json_extract(native_supplement_json,'$.billing.modelObservation'),
                       '$.sentModel',call_sent_model,'$.reportedModel',call_reported_model)
                   END),
               '$.billing.timing',
                   json(CASE WHEN call_first_output_source IS NOT NULL THEN json_object(
                       'firstOutputSource',call_first_output_source,
                       'ttftMillis',json(call_ttft),'decodeMillis',json(call_decode),
                       'responseMillis',json(call_response))
                   END),
               '$.billing.accounting',json_object(
                   'requestStartedAt',call_started_at,
                   'usage',json_object(
                       'inputTokens',json(usage_input),'outputTokens',json(usage_output),
                       'cacheReadTokens',json(usage_cache_read),'cacheWriteTokens',json(usage_cache_write),
                       'reasoningTokens',json(usage_reasoning),'totalTokens',json(usage_total)),
                   'costs',json_object(
                       'standard',json(COALESCE(json_extract(native_supplement_json,'$.originalStandard'),(
                           SELECT assessment_json FROM cost_assessments AS c
                           WHERE c.ledger_kind='native' AND c.inference_id=l.inference_id
                             AND c.cost_kind='standard' AND c.evidence_revision=0))),
                       'actual',json(COALESCE(json_extract(native_supplement_json,'$.originalActual'),(
                           SELECT assessment_json FROM cost_assessments AS c
                           WHERE c.ledger_kind='native' AND c.inference_id=l.inference_id
                             AND c.cost_kind='actual' AND c.evidence_revision=0))))))))
       END AS billing_json
FROM api_call_ledger AS l WHERE kind='native';

CREATE VIEW call_terminal_read AS
SELECT l.kind,l.inference_id,l.thread_id,l.root_thread_id,l.run_id,l.recorded_at,
       l.session_id,l.agent_id,l.instance_id,l.agy_generation_index,
       l.acp_remote_id,l.effective_cost_account,l.effective_cost_at,
       l.effective_observation_json,l.observation_json,
       l.native_supplement_json IS NOT NULL AS compact_receipt,
       CASE WHEN l.kind='native' THEN (
           SELECT r.billing_json FROM native_call_receipts AS r WHERE r.inference_id=l.inference_id
       ) END AS billing_json
FROM api_call_ledger AS l;
