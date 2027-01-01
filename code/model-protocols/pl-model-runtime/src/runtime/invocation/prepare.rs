//! Input validation, attachment preparation and wire-body assembly.
use crate::completion::{CompletionFailure, CompletionRequest, InferenceModelObservation};
use crate::runtime::invocation_context::InvocationPurpose;
use crate::runtime::{ModelInvocationContext, ModelRuntime};
use pl_model_wire::wire_codec::{EncodeHttpRequestInput, PreparedAttempt};
use pl_protocol::{PureError, Result};

impl ModelRuntime {
    pub(in crate::runtime) async fn prepare_attachments(
        &self,
        request: &mut CompletionRequest,
        context: &ModelInvocationContext,
    ) -> std::result::Result<(), (CompletionFailure, bool)> {
        self.endpoint
            .validate_chatgpt_binding(&self.model.spec)
            .map_err(|error| (error.into(), false))?;
        self.endpoint
            .validate_bound_headers(&self.model.spec.binding.request.headers)
            .map_err(|error| (error.into(), true))?;
        let prepare = self.prepare_file_parts(request, context);
        let result = if let Some(token) = &context.cancellation {
            tokio::select! {
                biased;
                _ = token.cancelled() => return Err((CompletionFailure::cancelled(
                    PureError::LlmError("attachment preparation cancelled".into()), Box::default()), false)),
                result = prepare => result,
            }
        } else {
            prepare.await
        };
        result.map_err(|error| {
            let failure = if error.cancelled {
                CompletionFailure::cancelled(error.source, Box::default())
            } else {
                error.source.into()
            };
            (failure, error.replay_safe)
        })?;
        Ok(())
    }
    pub(in crate::runtime) fn prompt_cache_key(
        &self,
        context: &ModelInvocationContext,
    ) -> Result<Option<String>> {
        context
            .prompt_cache_scope
            .as_ref()
            .map(|scope| scope.resolve(&self.account_id, &self.endpoint, &self.model))
            .transpose()
            .map(Option::flatten)
    }
    // A capacity rejection is rare. Only then rebuild the full upload for
    // the shrink proof. Receipts, private frames and WS suffixes are not a
    // measure of how much of the conversation the provider must receive.
    pub(in crate::runtime) fn recovery_input_bytes(
        &self,
        request: &CompletionRequest,
    ) -> Result<usize> {
        if self.model().spec.binding.api() == crate::protocol::WireApi::Responses
            && request.attachments.is_empty()
        {
            let (prepared, _) =
                self.prepare_request_body(request.clone(), None, &InvocationPurpose::Completion)?;
            if let Some(input) = prepared.request.body.get("input") {
                return Ok(
                    usize::try_from(pl_model_types::context::encoded_json_bytes(input)?)
                        .unwrap_or(usize::MAX),
                );
            }
        }
        Ok(
            usize::try_from(pl_model_types::context::encoded_json_bytes(&request.input)?)
                .unwrap_or(usize::MAX),
        )
    }

    pub(in crate::runtime) fn prepare_request_body(
        &self,
        request: CompletionRequest,
        prompt_cache_key: Option<&str>,
        purpose: &InvocationPurpose,
    ) -> Result<(PreparedAttempt, InferenceModelObservation)> {
        if request.service_tier.is_some() && !matches!(purpose, InvocationPurpose::Completion) {
            return Err(PureError::ConfigError(
                "service_tier is only supported for completions".into(),
            ));
        }
        let prompt_cache_key = prompt_cache_key.filter(|_| {
            self.endpoint
                .effective_prompt_cache_policy(&self.model)
                .uses_prompt_cache_key()
        });
        let request = crate::runtime::context::project_request(
            &self.endpoint,
            &self.model,
            &self.account_id,
            self.codec,
            request,
        )?;
        let prepared = self.codec.prepare_attempt(EncodeHttpRequestInput {
            endpoint: &self.endpoint,
            model: &self.model.spec,
            request: &request,
            prompt_cache_key,
            compaction_body: None,
            is_compaction: matches!(purpose, InvocationPurpose::RemoteCompaction),
        })?;
        let sent_model = prepared.request.sent_model.clone();
        Ok((
            prepared,
            InferenceModelObservation {
                configured_model: self.model.spec.metadata.model_id.clone(),
                sent_model,
                reported_model: None,
                reported_service_tier: None,
            },
        ))
    }
}
