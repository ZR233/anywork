//! 汇总旧框架 attempt 提供的已知计量，供应商实际请求计数继续来自调用账本。

use pl_core::{
    model::ModelUsageBinding,
    thread::UsageSummary,
    usage::{UsageOutcome, UsageSource},
};

use super::{HistoryDemand, HistoryLegacyAttemptOutcome, HistoryReader, Result, invalid};
use crate::studio::thread_projection::fold_inference_pricing;

impl HistoryReader {
    /// 将精确匹配的旧计量加到已保存的新账本汇总，保留可证实的实际请求数。
    /// 旧 attempt 覆盖存在时将用量标为不完整。调用方在每次归档时从新账本重新取汇总。
    pub async fn include_legacy_turn_usage(
        &self,
        thread_id: &str,
        turn_id: &str,
        mut summary: UsageSummary,
    ) -> Result<UsageSummary> {
        let supplier_request_count = summary.totals.inference_count;
        let mut cut = None;
        let mut cursor = None;
        let mut observed = 0;
        loop {
            let page = self
                .legacy_attempt_accounting_page(turn_id, cut, cursor, HistoryDemand::default())
                .await?;
            let Some(coverage) = page.coverage else {
                return Ok(summary);
            };
            summary.diagnostics.legacy_incomplete = true;
            for entry in page.entries {
                let billing = entry.billing;
                if summary.binding.is_none() {
                    summary.binding = Some(ModelUsageBinding {
                        route_identity: None,
                        model: billing.model.clone(),
                        context_window: None,
                        max_context_window: None,
                        auto_compact_limit: None,
                    });
                }
                let usage = pl_model::model::usage::model_usage(&billing.accounting.usage);
                summary.add_usage(
                    &usage,
                    UsageSource {
                        thread_id: thread_id.into(),
                        call_id: billing.attempt_id,
                        turn_id: Some(billing.turn_id),
                        effect_sequence: billing.effect_sequence,
                        observed_at: billing.committed_at,
                        purpose: Some(billing.purpose),
                        outcome: match entry.outcome {
                            HistoryLegacyAttemptOutcome::Committed => UsageOutcome::Succeeded,
                            HistoryLegacyAttemptOutcome::Rejected => UsageOutcome::Rejected,
                            HistoryLegacyAttemptOutcome::Failed => UsageOutcome::Failed,
                            HistoryLegacyAttemptOutcome::Cancelled => UsageOutcome::Cancelled,
                            HistoryLegacyAttemptOutcome::Interrupted => UsageOutcome::Interrupted,
                        },
                    },
                    false,
                    None,
                );
                fold_inference_pricing(&mut summary, &billing.accounting);
                observed += 1;
            }
            let Some(next) = page.next else {
                if observed != coverage.with_accounting {
                    return Err(invalid("旧计量事实的数量与覆盖收据不一致"));
                }
                summary.totals.inference_count = supplier_request_count;
                return Ok(summary);
            };
            cut = Some(page.cut);
            cursor = Some(next);
        }
    }
}
