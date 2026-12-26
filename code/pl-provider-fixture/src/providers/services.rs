use axum::{
    Json,
    extract::{FromRequest, Multipart, Request},
    http::Method,
    response::{IntoResponse, Response},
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
    let body = match service {
        Service::Upload => upload(provider.dialect, request).await?,
        Service::OpenAiSearch | Service::DeepSeekSearch | Service::DeepSeekFetch => {
            search(service, &json_body(request).await?)?
        }
        Service::Balance => json!({
            "base_resp":{"status_code":0,"status_msg":"success"},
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
                json!({"base_resp":{"status_code":0,"status_msg":"success"},"file":{"file_id":101,"created_at":created_at}}),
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
            if !search.valid() {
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
            let fetch: Fetch = parse(body)?;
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenAiSearch {
    id: String,
    model: String,
    commands: Map<String, Value>,
    settings: SearchSettings,
    #[serde(rename = "input")]
    _input: Option<Vec<Value>>,
    #[serde(rename = "max_output_tokens")]
    _max_output_tokens: Option<u64>,
}

impl OpenAiSearch {
    fn valid(&self) -> bool {
        nonempty(&self.id)
            && nonempty(&self.model)
            && !self.commands.is_empty()
            && self.commands.values().all(|value| {
                value
                    .as_array()
                    .is_some_and(|items| !items.is_empty() && items.iter().all(Value::is_object))
            })
            && self
                .settings
                .allowed_callers
                .iter()
                .all(|caller| caller == "direct")
            && (self.settings.external_web_access.is_boolean()
                || self.settings.external_web_access.as_str() == Some("indexed"))
    }
}

#[derive(Deserialize)]
struct SearchSettings {
    allowed_callers: Vec<String>,
    external_web_access: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeepSeekSearch {
    query: String,
    count: u8,
    #[serde(default)]
    need_content: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fetch {
    url: String,
}
