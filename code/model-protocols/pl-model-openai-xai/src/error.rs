use pl_model_openai_wire::error::classify_openai_error;
use pl_model_wire::provider_error::{
    ClassifiedProviderError, ErrorDecodeError, ProviderErrorInput, ProviderErrorPolicy,
    ProviderFailureKind as Kind,
};

#[derive(Debug)]
pub(crate) struct XaiErrorPolicy;

impl ProviderErrorPolicy for XaiErrorPolicy {
    fn decode_error(
        &self,
        input: ProviderErrorInput<'_>,
    ) -> Result<Option<ClassifiedProviderError>, ErrorDecodeError> {
        classify_openai_error(
            &input,
            true,
            |status, fallback| {
                if status == Some(429) {
                    fallback.kind = Kind::RateLimit;
                }
            },
            |error, _| match error.error_type.as_deref() {
                Some("invalid_request_error") => Some((Kind::InvalidRequest, false)),
                Some("authentication_error") => Some((Kind::Authentication, false)),
                Some("permission_error") => Some((Kind::Authorization, false)),
                _ => None,
            },
        )
    }
}
