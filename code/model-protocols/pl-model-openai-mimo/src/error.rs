use pl_model_openai_wire::error::classify_openai_error;
use pl_model_wire::provider_error::{
    ClassifiedProviderError, ErrorDecodeError, ProviderErrorInput, ProviderErrorPolicy,
    ProviderFailureKind as Kind,
};

#[derive(Debug)]
pub(crate) struct MiMoErrorPolicy;

impl ProviderErrorPolicy for MiMoErrorPolicy {
    fn decode_error(
        &self,
        input: ProviderErrorInput<'_>,
    ) -> Result<Option<ClassifiedProviderError>, ErrorDecodeError> {
        classify_openai_error(
            &input,
            true,
            |status, fallback| match status {
                Some(402) => fallback.kind = Kind::Quota,
                Some(421) => fallback.kind = Kind::ContentBlocked,
                // 429 can mean either short rate limiting or a depleted Token Plan. The
                // adapter has no documented stable subcode that disambiguates these.
                _ => {}
            },
            |_, _| None,
        )
    }
}
