//! Explicit-account Studio speech execution.

use anyhow::{Result, anyhow, ensure};
use pl_model::protocol::providers::deepseek::tools::ToolsError;
use pl_studio_config::speech::SpeechService;
use tokio_util::sync::CancellationToken;

use super::StudioRuntime;
use crate::{StudioError, StudioErrorCode};

impl StudioRuntime {
    /// Transcribe 16 kHz mono signed 16-bit little-endian PCM with the saved input account.
    pub async fn transcribe_speech(
        &self,
        account_id: String,
        pcm: Vec<u8>,
        cancel: CancellationToken,
    ) -> Result<String> {
        ensure!(!cancel.is_cancelled(), "Speech request was cancelled");
        let state = self
            .config_runtime
            .read()
            .map_err(|_| anyhow!("Speech settings are unavailable"))?;
        let client = SpeechService::Input
            .configured_client(&state.config, &account_id)
            .map_err(|error| {
                StudioError::new(StudioErrorCode::Unavailable, error.to_string(), false)
            })?;
        client
            .transcribe(pcm, &cancel)
            .await
            .map_err(|error| speech_request_error(&error))
    }

    /// Stream 24 kHz signed 16-bit little-endian PCM with the saved read-aloud account and voice.
    pub async fn synthesize_speech(
        &self,
        account_id: String,
        text: String,
        cancel: CancellationToken,
        on_pcm: impl FnMut(Vec<u8>) -> bool + Send,
    ) -> Result<()> {
        ensure!(!cancel.is_cancelled(), "Speech request was cancelled");
        let state = self
            .config_runtime
            .read()
            .map_err(|_| anyhow!("Speech settings are unavailable"))?;
        let client = SpeechService::ReadAloud
            .configured_client(&state.config, &account_id)
            .map_err(|error| {
                StudioError::new(StudioErrorCode::Unavailable, error.to_string(), false)
            })?;
        let voice = state.canonical_config().ui.read_aloud_voice;
        client
            .synthesize(&text, voice.as_str(), &cancel, on_pcm)
            .await
            .map_err(|error| speech_request_error(&error))
    }
}

fn speech_request_error(error: &ToolsError) -> anyhow::Error {
    // Do not wrap the provider error or expose its body, message, URL, or request details.
    use StudioErrorCode as Code;
    let (code, reason, retryable) = match error {
        ToolsError::Cancelled { .. } => (Code::Cancelled, "Speech request was cancelled", false),
        ToolsError::VoiceTimeout { .. } => {
            (Code::Protocol, "DeepSeek speech request timed out", true)
        }
        ToolsError::HttpStatus {
            status: 401 | 403, ..
        } => (
            Code::PermissionDenied,
            "DeepSeek denied access to the speech service; check the selected account",
            false,
        ),
        ToolsError::HttpStatus { status: 402, .. } => {
            return StudioError::new(
                Code::PermissionDenied,
                "The selected DeepSeek account requires payment",
                false,
            )
            .with_reason(
                crate::StudioErrorReason::SpeechPaymentRequired,
                serde_json::Value::Null,
            )
            .into();
        }
        ToolsError::HttpStatus { status: 429, .. } => (
            Code::Overloaded,
            "DeepSeek speech rate limit was reached",
            true,
        ),
        ToolsError::HttpStatus {
            status: 404 | 405, ..
        } => (
            Code::Unavailable,
            "The selected endpoint does not provide the DeepSeek speech service",
            false,
        ),
        ToolsError::VoiceTransport => (
            Code::Protocol,
            "Could not reach the DeepSeek speech service",
            true,
        ),
        ToolsError::InvalidVoiceInput { .. } => (
            Code::InvalidArgument,
            "Speech request does not meet the input limits",
            false,
        ),
        ToolsError::InvalidVoiceResponse { .. } => (
            Code::Protocol,
            "DeepSeek returned an invalid or incomplete speech response",
            true,
        ),
        _ => (Code::Protocol, "DeepSeek speech request failed", false),
    };
    StudioError::new(code, reason, retryable).into()
}

#[cfg(test)]
#[path = "speech_tests.rs"]
mod tests;
