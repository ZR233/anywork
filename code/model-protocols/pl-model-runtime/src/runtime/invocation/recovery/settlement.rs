//! Finalize every started transport attempt before its outcome enters recovery.
use super::{Invocation, Outcome};
use crate::completion::{
    CompletionFailure, InferenceAttemptMetadata, InferenceAttemptOutcome, InferenceBillingRecord,
    InferenceTiming,
};
use crate::runtime::billing::{ModelSubAttemptReceipt, model_sub_attempt_id};
use pl_protocol::{ProviderFailureStage, PureError};

impl Invocation<'_> {
    pub(super) fn settle(
        &mut self,
        mut result: Outcome,
        generation: u32,
        request_started_at: i64,
        timing: Option<InferenceTiming>,
    ) -> Result<Outcome, CompletionFailure> {
        self.report.retry = Some(self.retry);
        self.report.usage_is_terminal = usage_is_terminal(&result);
        let billing_context = self.billing_for(&result, request_started_at);
        self.account_attempt(&mut result, timing, &billing_context);
        let receipt = self.sub_attempt_receipt(&result, generation, &billing_context);
        self.publish_receipt(generation, receipt)?;
        Ok(result)
    }

    fn billing_for(
        &self,
        result: &Outcome,
        request_started_at: i64,
    ) -> crate::model::BillingContext {
        let mut billing_context = self.runtime.billing_context.clone();
        billing_context.started_at = request_started_at;
        billing_context.service_tier = self.request.service_tier.clone();
        let reported = match result {
            Ok(response) => response.model_observation.as_ref(),
            Err(error) => error.model_observation.as_deref(),
        };
        if let Some(tier) =
            reported.and_then(|observation| observation.reported_service_tier.as_deref())
        {
            // OpenAI reports `default` for the ordinary unnamed table.
            billing_context.service_tier = (tier != "default").then(|| tier.to_owned());
        }
        if reported.is_some_and(|observation| {
            let model = &self.runtime.model;
            let canonical = billing_context.model_identity.model_id();
            let sent = if model.rates.explicit_reference {
                model
                    .spec
                    .binding
                    .request
                    .api_model
                    .as_deref()
                    .unwrap_or(&model.spec.metadata.model_id)
            } else {
                canonical
            };
            observation.sent_model != sent
                || observation
                    .reported_model
                    .as_deref()
                    .is_some_and(|reported| reported != canonical && reported != sent)
        }) {
            billing_context.standard_tariffs = Vec::new();
        }

        billing_context
    }

    fn account_attempt(
        &self,
        result: &mut Outcome,
        timing: Option<InferenceTiming>,
        billing_context: &crate::model::BillingContext,
    ) {
        let context = self.context;
        let usage = match &*result {
            Ok(response) => response.accounting.usage.clone(),
            Err(error) => error.accounting.usage.clone(),
        };
        let accounting = crate::model::account_usage(
            usage,
            billing_context,
            &crate::model::ChargeEvidence::None,
        );
        match result {
            Ok(response) => {
                let metrics = context.session.orchestration_snapshot();
                response.orchestration.transport_attempts = u64::from(self.sent);
                response.orchestration.continuation_attempts = metrics
                    .continuation_attempts
                    .saturating_sub(self.started_metrics.continuation_attempts);
                response.orchestration.continuation_used = metrics
                    .continuation_used
                    .saturating_sub(self.started_metrics.continuation_used);
                response.orchestration.continuation_invalid = metrics
                    .continuation_invalid
                    .saturating_sub(self.started_metrics.continuation_invalid);
                response.orchestration.http_fallbacks = self.http_fallbacks;
                response.timing = timing;
                response.accounting = accounting;
            }
            Err(error) => {
                context.close_live_usage();
                error.timing = timing.map(Box::new);
                *error.accounting = accounting;
            }
        }
    }

    fn publish_receipt(
        &mut self,
        generation: u32,
        receipt: ModelSubAttemptReceipt,
    ) -> Result<(), CompletionFailure> {
        let context = self.context;
        let payload = receipt.encode().map_err(PureError::from)?;
        if let Some(current) = self.current.as_deref_mut() {
            current.settle(payload.clone());
        }
        if let Some(port) = &context.call_port
            && let Err(error) = port.publish(generation, payload.clone())
        {
            tracing::warn!(
                thread_id = port.thread_id(),
                turn_id = port.turn_id(),
                attempt_id = port.attempt_id(),
                generation,
                %error,
                "terminal API call receipt admission rejected"
            );
        }
        self.report.settlements.push(payload);

        Ok(())
    }
    fn sub_attempt_receipt(
        &self,
        result: &Outcome,
        generation: u32,
        billing_context: &crate::model::BillingContext,
    ) -> ModelSubAttemptReceipt {
        let context = self.context;
        let trace = self.identity;
        let request = &self.request;
        let turn_id = context.call_port.as_ref().and_then(|port| port.turn_id());
        let logical_id = self.logical_id;
        let retry = self.retry;
        let recorded_at = billing_context.started_at;
        let account_name = self.runtime.endpoint.name.trim();
        let (
            outcome,
            provider_failure,
            message,
            accounting,
            model_observation,
            timing,
            mut orchestration,
        ) = match result {
            Ok(response) => (
                InferenceAttemptOutcome::Succeeded,
                None,
                None,
                response.accounting.clone(),
                response.model_observation.clone(),
                response.timing,
                response.orchestration.clone(),
            ),
            Err(error) => (
                if error.is_cancelled() {
                    InferenceAttemptOutcome::Cancelled
                } else {
                    InferenceAttemptOutcome::Failed
                },
                error.source.provider_failure_ref().cloned(),
                Some(error.to_string()),
                (*error.accounting).clone(),
                error.model_observation().cloned(),
                error.timing.as_deref().copied(),
                Default::default(),
            ),
        };
        orchestration.transport_attempts = 1;
        let stage = provider_failure
            .as_ref()
            .map_or(ProviderFailureStage::Stream, |failure| {
                failure.context.stage
            });
        ModelSubAttemptReceipt {
            turn_id: turn_id.map(str::to_owned),
            attempt_id: trace.inference_id.clone(),
            logical_request_id: logical_id.to_owned(),
            generation,
            retry,
            provider_failure,
            message,
            billing: InferenceBillingRecord {
                billing_context: Some(billing_context.clone()),
                legacy_accounting: None,
                attempt: Some(InferenceAttemptMetadata {
                    logical_request_id: logical_id.to_owned(),
                    core_attempt_id: trace.inference_id.clone(),
                    generation,
                    stage,
                    outcome,
                    usage_is_terminal: usage_is_terminal(result),
                }),
                inference_id: model_sub_attempt_id(&trace.inference_id, generation),
                purpose: Some(context.billing_purpose.to_owned()),
                account_id: self.runtime.account_id.clone(),
                account_display_name: (!account_name.is_empty()).then(|| account_name.to_owned()),
                model_id: Some(self.runtime.model.spec.metadata.model_id.clone()),
                model_observation,
                effort: request
                    .reasoning
                    .as_ref()
                    .and_then(|reasoning| reasoning.effort.clone()),
                requested_service_tier: Some(crate::runtime::thread_model::requested_service_tier(
                    self.runtime,
                    request,
                )),
                context_window: self.runtime.context().context_window,
                accounting,
                prompt_generation: context
                    .billing_prompt
                    .as_ref()
                    .map(|prompt| prompt.generation),
                prompt_cache_policy: context
                    .billing_prompt
                    .as_ref()
                    .map(|prompt| prompt.prompt_cache_policy.clone()),
                prefix_changed_reason: context
                    .billing_prompt
                    .as_ref()
                    .map(|prompt| prompt.prefix_changed_reason),
                orchestration,
                timing,
                recorded_at,
            },
        }
    }
}
fn usage_is_terminal(result: &Outcome) -> bool {
    match result {
        Ok(response) => response.usage_is_terminal,
        Err(error) => error.usage_is_terminal,
    }
}
