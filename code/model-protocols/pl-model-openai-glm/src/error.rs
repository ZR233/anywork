use pl_model_openai_wire::error::classify_openai_error;
use pl_model_wire::provider_error::{
    ClassifiedProviderError, ErrorDecodeError, ProviderErrorInput, ProviderErrorPolicy,
    ProviderFailureKind as Kind,
};

#[derive(Debug)]
pub(crate) struct GlmErrorPolicy;

impl ProviderErrorPolicy for GlmErrorPolicy {
    fn decode_error(
        &self,
        input: ProviderErrorInput<'_>,
    ) -> Result<Option<ClassifiedProviderError>, ErrorDecodeError> {
        classify_openai_error(
            &input,
            false,
            |_, _| {},
            |error, _| match error.code.as_deref() {
                Some(
                    "1113" | "1308" | "1309" | "1310" | "1316" | "1317" | "1318" | "1319" | "1320"
                    | "1321",
                ) => Some((Kind::Quota, false)),
                Some("1311" | "1313" | "1314" | "1315") => Some((Kind::Authorization, false)),
                Some("1302") => Some((Kind::RateLimit, true)),
                Some("1305") => Some((Kind::ServiceBusy, true)),
                // Domestic and international documentation disagree. The existing
                // adapter has no explicit international error-contract selection.
                Some("1234") => Some((Kind::Unknown, false)),
                _ => None,
            },
        )
    }
}
