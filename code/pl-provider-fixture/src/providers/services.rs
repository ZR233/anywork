use axum::{
    Json,
    extract::{FromRequest, Multipart, Request},
    http::{Method, header},
    response::{IntoResponse, Response},
};
use pl_model_openai_schema::search::{
    DeepSeekFetch, DeepSeekSearch, ExternalWebAccess, SearchAllowedCaller, SearchRequest,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{
    Behavior, Dialect, Operation, Provider, Rejection, Usage, error,
    request::{json_body, nonempty, parse},
};

const RESULT_URL: &str = "https://fixture.test/provider-search-result";
const RESULT_TITLE: &str = "Local fixture search result";
const RESULT_TEXT: &str = "Search result from the local provider fixture.";

#[derive(Clone, Copy)]
pub(super) enum Service {
    Upload,
    OpenAiSearch,
    DeepSeekSearch,
    DeepSeekFetch,
    SpeechAsr,
    SpeechTts,
    Balance,
    SubscriptionUsage,
}

impl Service {
    pub(super) fn recognize(provider: &Provider, path: &str, method: &Method) -> Option<Self> {
        match (method, provider.dialect, path) {
            (&Method::POST, Dialect::DeepSeek, "v1/files")
            | (&Method::POST, Dialect::MiniMax, "v1/files/upload")
                if provider.services.upload =>
            {
                Some(Self::Upload)
            }
            (&Method::POST, Dialect::OpenAi, "v1/alpha/search")
                if provider.services.standalone_search =>
            {
                Some(Self::OpenAiSearch)
            }
            (&Method::POST, Dialect::DeepSeek, "v1/tools/search")
                if provider.services.standalone_search =>
            {
                Some(Self::DeepSeekSearch)
            }
            (&Method::POST, Dialect::DeepSeek, "v1/tools/fetch")
                if provider.services.standalone_search =>
            {
                Some(Self::DeepSeekFetch)
            }
            (&Method::POST, Dialect::DeepSeek, "v1/tools/asr") if provider.services.speech => {
                Some(Self::SpeechAsr)
            }
            (&Method::POST, Dialect::DeepSeek, "v1/tools/tts") if provider.services.speech => {
                Some(Self::SpeechTts)
            }
            (&Method::GET, Dialect::MiniMax, "account/query_balance")
                if provider.services.usage == Some(Usage::Balance) =>
            {
                Some(Self::Balance)
            }
            (&Method::GET, Dialect::MiniMax, "v1/token_plan/remains")
                if provider.services.usage == Some(Usage::Subscription) =>
            {
                Some(Self::SubscriptionUsage)
            }
            _ => None,
        }
    }

    pub(super) fn operation(self) -> Operation {
        match self {
            Self::Upload => Operation::Upload,
            Self::OpenAiSearch | Self::DeepSeekSearch => Operation::Search,
            Self::DeepSeekFetch => Operation::Fetch,
            Self::SpeechAsr => Operation::SpeechAsr,
            Self::SpeechTts => Operation::SpeechTts,
            Self::Balance => Operation::Balance,
            Self::SubscriptionUsage => Operation::SubscriptionUsage,
        }
    }
}

pub(super) async fn serve(
    provider: &Provider,
    service: Service,
    request: Request,
) -> Result<Response, Rejection> {
    if matches!(service, Service::SpeechTts) {
        return tts(&json_body(request).await?);
    }
    let body = match service {
        Service::Upload => upload(provider.dialect, request).await?,
        Service::SpeechAsr => asr(request).await?,
        Service::SpeechTts => unreachable!("handled before JSON service dispatch"),
        Service::OpenAiSearch | Service::DeepSeekSearch | Service::DeepSeekFetch => {
            search(service, &json_body(request).await?)?
        }
        Service::Balance => json!({
            "base_resp":minimax_success(),
            "available_amount":"12.50","cash_balance":"10.00","voucher_balance":"2.50"
        }),
        Service::SubscriptionUsage => json!({
            "model_remains": provider.models.iter().map(|model| json!({
                "model_name":model.id, "current_interval_total_count":100,
                "current_interval_usage_count":25, "current_interval_remaining_percent":75.0
            })).collect::<Vec<_>>()
        }),
    };
    if matches!(provider.behavior, Behavior::ProviderError) {
        return Ok(error::provider(provider.dialect));
    }
    Ok(Json(body).into_response())
}

const TRANSCRIPTION: &str = "本地语音测试转写。";
const TTS_PCM_SECONDS: usize = 3;
const TTS_SAMPLE_RATE: usize = 24_000;

async fn asr(request: Request) -> Result<Value, Rejection> {
    let mut multipart = Multipart::from_request(request, &())
        .await
        .map_err(|_| Rejection::InvalidRequest)?;
    let field = multipart
        .next_field()
        .await
        .map_err(|_| Rejection::InvalidRequest)?
        .ok_or(Rejection::InvalidRequest)?;
    let valid_headers = field.name() == Some("file")
        && field.file_name() == Some("speech.wav")
        && field.content_type() == Some("audio/wav");
    let wav = field.bytes().await.map_err(|_| Rejection::InvalidRequest)?;
    if !valid_headers
        || wav.len() < 44
        || wav.len() > 8 * 1024 * 1024
        || &wav[..4] != b"RIFF"
        || &wav[8..12] != b"WAVE"
        || multipart
            .next_field()
            .await
            .map_err(|_| Rejection::InvalidRequest)?
            .is_some()
    {
        return Err(Rejection::InvalidRequest);
    }
    Ok(json!({"text": TRANSCRIPTION}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SpeechTtsRequest {
    text: String,
    voice_id: String,
    format: String,
    filter_markdown: bool,
}

fn tts(body: &[u8]) -> Result<Response, Rejection> {
    let request: SpeechTtsRequest = parse(body)?;
    if request.text.trim().is_empty()
        || request.text.chars().count() > 10_000
        || !matches!(request.voice_id.as_str(), "stella" | "tide")
        || request.format != "pcm"
        || !request.filter_markdown
    {
        return Err(Rejection::InvalidRequest);
    }
    let pcm_bytes = TTS_SAMPLE_RATE * TTS_PCM_SECONDS * size_of::<i16>();
    Ok(([(header::CONTENT_TYPE, "audio/pcm")], vec![0; pcm_bytes]).into_response())
}

async fn upload(dialect: Dialect, request: Request) -> Result<Value, Rejection> {
    let multipart = Multipart::from_request(request, &())
        .await
        .map_err(|_| Rejection::InvalidRequest)?;
    let body = crate::transport::read_fields(multipart)
        .await
        .ok_or(Rejection::InvalidRequest)?;
    let upload: Upload = serde_json::from_value(body).map_err(|_| Rejection::InvalidRequest)?;
    if !upload.file.purpose_precedes_file
        || !nonempty(&upload.file.filename)
        || upload.file.sha256 == "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    {
        return Err(Rejection::InvalidRequest);
    }
    match dialect {
        Dialect::DeepSeek if upload.valid_deepseek() => Ok(json!({"id":"file-fixture-deepseek"})),
        Dialect::MiniMax if upload.valid_minimax() => {
            let created_at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("fixture clock after epoch")
                .as_secs();
            Ok(
                json!({"base_resp":minimax_success(),"file":{"file_id":101,"created_at":created_at}}),
            )
        }
        _ => Err(Rejection::InvalidRequest),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Upload {
    purpose: String,
    file: UploadedPart,
    #[serde(rename = "expires_after[anchor]")]
    expiry_anchor: Option<String>,
    #[serde(rename = "expires_after[seconds]")]
    expiry_seconds: Option<String>,
}

impl Upload {
    fn valid_deepseek(&self) -> bool {
        let purpose = if self.file.mime_type == "application/pdf" {
            "text_recognition"
        } else {
            "user_data"
        };
        self.purpose == purpose
            && nonempty(&self.file.mime_type)
            && self.expiry_anchor.as_deref() == Some("created_at")
            && self.expiry_seconds.as_deref() == Some("86400")
    }

    fn valid_minimax(&self) -> bool {
        self.purpose == "video_understanding"
            && self.file.mime_type.starts_with("video/")
            && self.expiry_anchor.is_none()
            && self.expiry_seconds.is_none()
    }
}

#[derive(Deserialize)]
struct UploadedPart {
    filename: String,
    mime_type: String,
    sha256: String,
    purpose_precedes_file: bool,
}

fn search(service: Service, body: &[u8]) -> Result<Value, Rejection> {
    match service {
        Service::OpenAiSearch => {
            let search: OpenAiSearch = parse(body)?;
            if !valid_search(&search) {
                return Err(Rejection::InvalidRequest);
            }
            Ok(json!({"output":RESULT_TEXT,"results":[result()]}))
        }
        Service::DeepSeekSearch => {
            let search: DeepSeekSearch = parse(body)?;
            if !nonempty(&search.query) || !(1..=50).contains(&search.count) || search.need_content
            {
                return Err(Rejection::InvalidRequest);
            }
            Ok(json!({"results":[result()]}))
        }
        Service::DeepSeekFetch => {
            let fetch: DeepSeekFetch = parse(body)?;
            let address = url::Url::parse(&fetch.url).map_err(|_| Rejection::InvalidRequest)?;
            if !matches!(address.scheme(), "http" | "https")
                || address.host_str().is_none()
                || !address.username().is_empty()
                || address.password().is_some()
            {
                return Err(Rejection::InvalidRequest);
            }
            Ok(json!({"title":RESULT_TITLE,"content":RESULT_TEXT}))
        }
        _ => Err(Rejection::UnknownRoute),
    }
}

fn result() -> Value {
    json!({"url":RESULT_URL,"title":RESULT_TITLE,"snippet":RESULT_TEXT})
}

type OpenAiSearch = SearchRequest<Map<String, Value>, SearchSettings>;

fn valid_search(search: &OpenAiSearch) -> bool {
    nonempty(&search.id)
        && nonempty(&search.model)
        && !search.commands.is_empty()
        && search.commands.values().all(|value| {
            value
                .as_array()
                .is_some_and(|items| !items.is_empty() && items.iter().all(Value::is_object))
        })
}

#[derive(Deserialize)]
struct SearchSettings {
    #[serde(rename = "allowed_callers")]
    _allowed_callers: Vec<SearchAllowedCaller>,
    #[serde(rename = "external_web_access")]
    _external_web_access: ExternalWebAccess,
}

fn minimax_success() -> pl_model_openai_schema::error::MiniMaxBaseResponse {
    pl_model_openai_schema::error::MiniMaxBaseResponse {
        status_code: 0,
        status_msg: Some("success".into()),
    }
}
