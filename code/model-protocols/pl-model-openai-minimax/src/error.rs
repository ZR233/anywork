use pl_model_openai_wire::error::decode_openai_error;
use pl_model_wire::provider_error::{
    ClassifiedProviderError, ErrorDecodeError, ProviderErrorInput, ProviderErrorPolicy,
    ProviderFailureKind as Kind,
};

#[derive(Debug)]
pub(crate) struct MiniMaxErrorPolicy;

impl ProviderErrorPolicy for MiniMaxErrorPolicy {
    fn decode_error(
        &self,
        input: ProviderErrorInput<'_>,
    ) -> Result<Option<ClassifiedProviderError>, ErrorDecodeError> {
        if let Some(base) = input.payload.and_then(|payload| payload.get("base_resp")) {
            let base: BaseResponse = serde::Deserialize::deserialize(base)?;
            if base.status_code != 0 {
                return Ok(Some(base.classify()));
            }
        }
        let error = decode_openai_error(&input)?;
        let status = input.failure_status(error.as_ref().and_then(|error| error.http_status));
        let mut fallback = ClassifiedProviderError::from_http_status(status);
        if status == Some(429) {
            fallback.kind = Kind::RateLimit;
        }
        let Some(error) = error else {
            return Ok(status.filter(|status| *status >= 400).map(|_| fallback));
        };
        let (kind, retryable) = error.terminal_kind.map_or_else(
            || {
                // A generic HTTP status or an unknown subcode must not hide a known cause.
                let reasons = [error.code.as_deref(), error.error_type.as_deref()];
                reasons
                    .into_iter()
                    .flatten()
                    .filter_map(|reason| reason.parse().ok().and_then(business_reason))
                    .min_by_key(|(_, retryable)| *retryable)
                    .unwrap_or((fallback.kind, fallback.retryable))
            },
            |kind| (kind, false),
        );
        Ok(Some(error.classify(kind, retryable)))
    }
}

// https://platform.minimax.io/docs/api-reference/errorcode.md
pub(crate) fn business_reason(code: i64) -> Option<(Kind, bool)> {
    Some(match code {
        1024 | 1033 | 2064 => (Kind::ServiceBusy, true),
        1001 | 2066 => (Kind::Transport, true),
        1002 | 1041 | 1045 | 2045..=2047 | 2056 | 2062 => (Kind::RateLimit, true),
        1004 | 2049 => (Kind::Authentication, false),
        1008 | 2053 | 2067 => (Kind::Quota, false),
        1026 | 1027 | 1046 => (Kind::ContentBlocked, false),
        1000 | 1039 => (Kind::Unknown, true),
        1042 | 2013 | 2014 | 2022 | 2069 => (Kind::InvalidRequest, false),
        2057 | 2061 | 2068 => (Kind::Authorization, false),
        _ => return None,
    })
}

#[derive(serde::Deserialize)]
pub(crate) struct BaseResponse {
    pub status_code: i64,
    status_msg: Option<String>,
}

impl BaseResponse {
    pub fn classify(self) -> ClassifiedProviderError {
        let (kind, retryable) = business_reason(self.status_code).unwrap_or((Kind::Unknown, false));
        let mut error = ClassifiedProviderError::new(
            kind,
            retryable,
            self.status_msg
                .unwrap_or_else(|| "MiniMax reported a failure".into()),
        );
        error.code = Some(self.status_code.to_string());
        error
    }
}
