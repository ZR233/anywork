use std::io::Cursor;

use icu_properties::{CodePointSetData, props::UnifiedIdeograph};
use reqwest::{
    RequestBuilder, Response, StatusCode,
    header::{ACCEPT, CONTENT_TYPE},
    multipart::{Form, Part},
};
use serde::{Deserialize, Serialize};

use super::{CancellationToken, ToolsClient, ToolsError, http_error_message};

const ASR_SAMPLE_RATE: u32 = 16_000;
const TTS_SAMPLE_RATE: u32 = 24_000;
const PCM_SAMPLE_BYTES: usize = size_of::<i16>();
const MAX_ASR_SECONDS: usize = 120;
const MAX_WAV_BYTES: usize = 8 * 1024 * 1024;
// ASR returns only text and metadata for at most two minutes of audio.
const MAX_ASR_RESPONSE_BYTES: usize = 256 * 1024;
const MAX_TTS_CHARACTERS: usize = 10_000;
const MAX_TTS_REQUEST_BYTES: usize = 64 * 1024;
const MAX_TTS_PCM_BYTES: usize = TTS_SAMPLE_RATE as usize * PCM_SAMPLE_BYTES * 30 * 60;
const JSON: &str = "application/json";
const PCM: &str = "audio/pcm";

#[derive(Deserialize)]
struct Transcription {
    text: String,
}

#[derive(Serialize)]
struct SpeechRequest<'a> {
    text: &'a str,
    voice_id: &'a str,
    format: &'static str,
    filter_markdown: bool,
}

impl ToolsClient {
    /// 将 16 kHz、16 位、小端有符号单声道 PCM 转写为文本。
    /// 输入须非空、样本对齐且不超过 120 秒。空转写文本（如静音）是有效结果。
    pub async fn transcribe(
        &self,
        pcm: Vec<u8>,
        cancel: &CancellationToken,
    ) -> Result<String, ToolsError> {
        self.transcribe_pcm(pcm, ASR_SAMPLE_RATE, cancel).await
    }

    /// 以 `stella` 或 `tide` 合成 24 kHz、16 位、小端有符号单声道 PCM。
    /// 每次回调收到非空的完整样本；返回 `false` 时立即结束读取并返回 `Ok(())`。
    /// 即使已交付部分样本，网络断流、取消或不完整的末尾样本仍会返回错误。
    pub async fn synthesize(
        &self,
        text: &str,
        voice_id: &str,
        cancel: &CancellationToken,
        on_pcm: impl FnMut(Vec<u8>) -> bool + Send,
    ) -> Result<(), ToolsError> {
        if cancel.is_cancelled() {
            return Err(ToolsError::Cancelled { observed: None });
        }
        let body = speech_request(text, voice_id)?;
        let request = self
            .client
            .post(&self.tts_endpoint)
            .header(ACCEPT, PCM)
            .header(CONTENT_TYPE, JSON)
            .body(body);
        let response = self.send_voice(request, cancel, PCM).await?;
        self.read_pcm(response, cancel, on_pcm).await
    }

    async fn transcribe_pcm(
        &self,
        pcm: Vec<u8>,
        sample_rate: u32,
        cancel: &CancellationToken,
    ) -> Result<String, ToolsError> {
        if cancel.is_cancelled() {
            return Err(ToolsError::Cancelled { observed: None });
        }
        let wav = encode_wav(&pcm, sample_rate)?;
        drop(pcm);
        let part = Part::bytes(wav)
            .file_name("speech.wav")
            .mime_str("audio/wav")
            .map_err(|_| ToolsError::InvalidVoiceInput {
                reason: "could not construct the WAV upload",
            })?;
        let request = self
            .client
            .post(&self.asr_endpoint)
            .header(ACCEPT, JSON)
            .multipart(Form::new().part("file", part));
        let response = self.send_voice(request, cancel, JSON).await?;
        let mut body = Vec::new();
        self.read_voice(response, cancel, MAX_ASR_RESPONSE_BYTES, |chunk| {
            body.extend_from_slice(chunk);
            true
        })
        .await?;
        serde_json::from_slice::<Transcription>(&body)
            .map(|response| response.text)
            .map_err(|_| ToolsError::InvalidVoiceResponse {
                reason: "expected JSON with a text string",
            })
    }

    async fn send_voice(
        &self,
        request: RequestBuilder,
        cancel: &CancellationToken,
        content_type: &str,
    ) -> Result<Response, ToolsError> {
        let response = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(ToolsError::Cancelled { observed: None }),
            result = request.send() => result.map_err(|error| self.voice_transport_error(error))?,
        };
        let status = response.status();
        if status != StatusCode::OK {
            return Err(ToolsError::HttpStatus {
                status: status.as_u16(),
                message: http_error_message(status.as_u16(), None),
                observed: None,
            });
        }
        let actual_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next());
        if !actual_type.is_some_and(|value| value.trim().eq_ignore_ascii_case(content_type)) {
            return Err(ToolsError::InvalidVoiceResponse {
                reason: "unexpected content type",
            });
        }
        Ok(response)
    }

    async fn read_pcm(
        &self,
        response: Response,
        cancel: &CancellationToken,
        mut on_pcm: impl FnMut(Vec<u8>) -> bool + Send,
    ) -> Result<(), ToolsError> {
        let mut pending = None;
        let mut delivered = false;
        self.read_voice(response, cancel, MAX_TTS_PCM_BYTES, |chunk| {
            let mut pcm = Vec::with_capacity(chunk.len() + usize::from(pending.is_some()));
            pcm.extend(pending.take());
            pcm.extend_from_slice(chunk);
            if !pcm.len().is_multiple_of(PCM_SAMPLE_BYTES) {
                pending = pcm.pop();
            }
            if pcm.is_empty() {
                true
            } else {
                delivered = true;
                let keep_reading = on_pcm(pcm);
                if !keep_reading {
                    pending = None;
                }
                keep_reading
            }
        })
        .await?;
        if !delivered || pending.is_some() {
            return Err(ToolsError::InvalidVoiceResponse {
                reason: "PCM is empty or ends with an incomplete sample",
            });
        }
        Ok(())
    }

    async fn read_voice(
        &self,
        mut response: Response,
        cancel: &CancellationToken,
        max_bytes: usize,
        mut on_bytes: impl FnMut(&[u8]) -> bool + Send,
    ) -> Result<(), ToolsError> {
        let limit_error = ToolsError::InvalidVoiceResponse {
            reason: "response exceeds the size limit",
        };
        if response
            .content_length()
            .is_some_and(|length| length > max_bytes as u64)
        {
            return Err(limit_error);
        }
        let mut received = 0;
        loop {
            let chunk = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(ToolsError::Cancelled { observed: None }),
                result = response.chunk() => result.map_err(|error| self.voice_transport_error(error))?,
            };
            let Some(chunk) = chunk else { return Ok(()) };
            if chunk.len() > max_bytes - received {
                return Err(limit_error);
            }
            received += chunk.len();
            if !on_bytes(&chunk) {
                return Ok(());
            }
        }
    }

    fn voice_transport_error(&self, error: reqwest::Error) -> ToolsError {
        if error.is_timeout() {
            ToolsError::VoiceTimeout {
                timeout: self.options.timeout,
            }
        } else {
            ToolsError::VoiceTransport
        }
    }
}

fn speech_request(text: &str, voice_id: &str) -> Result<Vec<u8>, ToolsError> {
    if !matches!(voice_id, "stella" | "tide") {
        return Err(ToolsError::InvalidVoiceInput {
            reason: "unsupported voice ID",
        });
    }
    if text.trim().is_empty() {
        return Err(ToolsError::InvalidVoiceInput {
            reason: "text must not be empty",
        });
    }
    let ideographs = CodePointSetData::new::<UnifiedIdeograph>();
    let mut billable = 0;
    for ch in text.chars() {
        // DeepSeek counts Han ideographs twice and other characters once.
        billable += if ideographs.contains(ch) || ch == '〇' {
            2
        } else {
            1
        };
        if billable > MAX_TTS_CHARACTERS {
            return Err(ToolsError::InvalidVoiceInput {
                reason: "text exceeds 10000 billable characters",
            });
        }
    }
    let body = serde_json::to_vec(&SpeechRequest {
        text,
        voice_id,
        format: "pcm",
        filter_markdown: true,
    })
    .map_err(|_| ToolsError::InvalidVoiceInput {
        reason: "could not encode the synthesis request",
    })?;
    if body.len() > MAX_TTS_REQUEST_BYTES {
        return Err(ToolsError::InvalidVoiceInput {
            reason: "JSON request exceeds 64 KiB",
        });
    }
    Ok(body)
}

fn encode_wav(pcm: &[u8], sample_rate: u32) -> Result<Vec<u8>, ToolsError> {
    if pcm.is_empty() || !pcm.len().is_multiple_of(PCM_SAMPLE_BYTES) {
        return Err(ToolsError::InvalidVoiceInput {
            reason: "PCM must contain a non-empty sequence of complete 16-bit samples",
        });
    }
    if pcm.len() / PCM_SAMPLE_BYTES > sample_rate as usize * MAX_ASR_SECONDS {
        return Err(ToolsError::InvalidVoiceInput {
            reason: "audio exceeds 120 seconds",
        });
    }
    let mut wav = Vec::new();
    write_wav(&mut wav, pcm, sample_rate).map_err(|_| ToolsError::InvalidVoiceInput {
        reason: "could not encode PCM as WAV",
    })?;
    if wav.len() > MAX_WAV_BYTES {
        return Err(ToolsError::InvalidVoiceInput {
            reason: "WAV exceeds 8 MiB",
        });
    }
    Ok(wav)
}

fn write_wav(wav: &mut Vec<u8>, pcm: &[u8], sample_rate: u32) -> hound::Result<()> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::new(Cursor::new(wav), spec)?;
    for &pair in pcm.as_chunks::<PCM_SAMPLE_BYTES>().0 {
        writer.write_sample(i16::from_le_bytes(pair))?;
    }
    writer.finalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "calls the real DeepSeek voice APIs and incurs a small charge"]
    async fn deepseek_voice_live_round_trip() {
        let key = std::env::var("DEEPSEEK_API_KEY")
            .expect("set DEEPSEEK_API_KEY explicitly before running this paid test");
        let mut endpoint = crate::endpoint::endpoint(None);
        endpoint.bearer_token = Some(key);
        let client = ToolsClient::new(&endpoint, super::super::ToolsOptions::default()).unwrap();
        let cancel = CancellationToken::new();
        let mut pcm = Vec::new();
        client
            .synthesize(
                "你好，这是语音测试。",
                "stella",
                &cancel,
                |chunk| {
                    pcm.extend(chunk);
                    true
                },
            )
            .await
            .expect("DeepSeek returned PCM");
        // The official ASR endpoint also accepts TTS's 24 kHz sample rate.
        let text = client
            .transcribe_pcm(pcm, TTS_SAMPLE_RATE, &cancel)
            .await
            .expect("DeepSeek transcribed the synthesized PCM");
        assert!(
            text.contains("你好") && text.contains("测试"),
            "missing expected speech"
        );
    }
}
