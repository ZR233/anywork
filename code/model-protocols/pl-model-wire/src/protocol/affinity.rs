//! Session affinity on compatible inference requests, separate from body cache fields.
use super::ProtocolEndpoint;
use crate::model::ModelDefinition;

impl ProtocolEndpoint {
    /// Names populated from the runtime scope. Account and model headers are checked separately.
    pub fn session_affinity_headers(&self, model: &ModelDefinition) -> &'static [&'static str] {
        use crate::model::{ModelProtocolOptions, SessionAffinityFormat::*};
        const RESPONSES: &[&str] = &["session-id", "x-client-request-id"];
        let url = reqwest::Url::parse(&self.base_url).ok();
        let host = url
            .as_ref()
            .and_then(reqwest::Url::host_str)
            .unwrap_or_default();
        let router = matches!(host, "openrouter.ai" | "api.openrouter.ai");
        let default_format = if router { OpenRouter } else { OpenAi };
        match &model.extra.binding.request.protocol {
            ModelProtocolOptions::Responses(options) => {
                if !self
                    .effective_prompt_cache_policy(model)
                    .uses_prompt_cache_key()
                {
                    return &[];
                }
                if self.chatgpt_subscription().is_some() {
                    return RESPONSES;
                }
                let default = if host == "opencode.ai" {
                    OpenAiNoSession
                } else {
                    default_format
                };
                match options.session_affinity_format.unwrap_or(default) {
                    OpenAi => RESPONSES,
                    OpenAiNoSession => &["x-client-request-id"],
                    OpenRouter => &["x-session-id"],
                }
            }
            ModelProtocolOptions::ChatCompletions(options) => {
                let enabled = router
                    || matches!(
                        host,
                        "api.fireworks.ai" | "inference.baseten.co" | "gateway.ai.cloudflare.com"
                    )
                    || (host == "api.cloudflare.com"
                        && url
                            .as_ref()
                            .is_some_and(|url| url.path().contains("/ai/v1")));
                if !options.send_session_affinity_headers.unwrap_or(enabled) {
                    return &[];
                }
                match options.session_affinity_format.unwrap_or(default_format) {
                    OpenAi => &["session_id", "x-client-request-id", "x-session-affinity"],
                    OpenAiNoSession => &["x-client-request-id", "x-session-affinity"],
                    OpenRouter => &["x-session-id"],
                }
            }
            ModelProtocolOptions::GeminiGenerateContent(_) => &[],
        }
    }
}
