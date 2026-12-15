use pl_model_openai_wire::error::classify_openai_error;
use pl_model_wire::provider_error::{
    ClassifiedProviderError, ErrorDecodeError, ProviderErrorInput, ProviderErrorPolicy,
    ProviderFailureKind as Kind, ProviderRecovery,
};

#[derive(Debug)]
pub(crate) struct DeepSeekErrorPolicy;

impl ProviderErrorPolicy for DeepSeekErrorPolicy {
    fn decode_error(
        &self,
        input: ProviderErrorInput<'_>,
    ) -> Result<Option<ClassifiedProviderError>, ErrorDecodeError> {
        let mut attachment_expired = false;
        let result = classify_openai_error(
            &input,
            true,
            |status, fallback| match status {
                Some(402) => fallback.kind = Kind::Quota,
                Some(429) => fallback.kind = Kind::RateLimit,
                _ => {}
            },
            |error, status| {
                let code = error.code.as_deref();
                if matches!(code, Some("file_not_found" | "file_expired")) {
                    attachment_expired = true;
                    return Some((Kind::InvalidRequest, false));
                }
                [code, error.error_type.as_deref()]
                    .into_iter()
                    .flatten()
                    .find_map(|reason| match reason {
                        "insufficient_balance" | "insufficient_quota" => Some((Kind::Quota, false)),
                        "context_length_exceeded" => Some((Kind::ContextLimit, false)),
                        "authentication_error" | "invalid_api_key" => {
                            Some((Kind::Authentication, false))
                        }
                        "invalid_request_error"
                            if matches!(status, None | Some(400 | 413 | 422)) =>
                        {
                            Some((Kind::InvalidRequest, false))
                        }
                        _ => None,
                    })
            },
        )?;
        Ok(result.map(|mut failure| {
            if attachment_expired {
                failure.recovery = ProviderRecovery::RefreshAttachments;
            }
            failure
        }))
    }
}
