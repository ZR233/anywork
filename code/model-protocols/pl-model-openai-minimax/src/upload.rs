use std::time::Duration;

use pl_model_wire::{
    files::{
        FileUploadFailure, FileUploadRequest, FileUploadService, UPLOAD_EXPIRY_SAFETY_SECONDS,
        UploadFailureOutcome, UploadedFile, streaming_body,
    },
    protocol::{FileUploadCapability, ProtocolEndpoint, WireApi},
    provider_error::{
        ClassifiedProviderError, ErrorObservedAt, ErrorPolicyBinding, ObservedRetry,
        ProviderErrorContext, reqwest_body_error_to_pure,
    },
    transport::{self, RequestDiagnostics},
};
use pl_protocol::{ProviderFailureKind, ProviderFailureStage, PureError};
use serde::Deserialize;

use crate::{
    endpoint::{ID, Region},
    error::BaseResponse,
    models,
};

pub(crate) const PURPOSE: &str = "video_understanding";
const LIFETIME_SECONDS: i64 = 7 * 24 * 60 * 60;

pub(crate) static FILE_UPLOAD: FileUploadService = FileUploadService {
    id: FileUploadCapability::from_static("minimax"),
    cache_revision: "minimax:video-understanding:v1",
    upload: |request| Box::pin(upload(request)),
};

pub(crate) fn is_official(endpoint: &ProtocolEndpoint) -> bool {
    endpoint.protocol == ID
        && [Region::Global, Region::China]
            .into_iter()
            .any(|region| region.matches_base_url(&endpoint.base_url))
}

async fn upload(request: FileUploadRequest<'_>) -> Result<Option<UploadedFile>, FileUploadFailure> {
    if !is_official(request.endpoint)
        || request.endpoint.service_capabilities.files != FILE_UPLOAD.id
    {
        return Err(rejected(
            "MiniMax video upload requires an official MiniMax endpoint",
        ));
    }
    upload_to_endpoint(request).await
}

async fn upload_to_endpoint(
    request: FileUploadRequest<'_>,
) -> Result<Option<UploadedFile>, FileUploadFailure> {
    let length = request.source.byte_len();
    if !models::VIDEO_TYPES.contains(&request.input.media_type.as_str())
        || request.input.modality != pl_model_wire::completion::AttachmentModality::Video
        || length == 0
        || length > models::UPLOAD_VIDEO_BYTES
    {
        return Err(rejected("unsupported MiniMax video upload source"));
    }
    let headers = request
        .endpoint
        .request_headers(
            request.endpoint.bearer_token.as_deref(),
            request.model_headers,
        )
        .map_err(|source| FileUploadFailure {
            source,
            outcome: UploadFailureOutcome::Rejected,
        })?;
    let diagnostics = RequestDiagnostics::from_headers(&headers);
    let part = reqwest::multipart::Part::stream_with_length(streaming_body(request.source), length)
        .file_name(
            request
                .input
                .filename
                .clone()
                .unwrap_or_else(|| "video".into()),
        )
        .mime_str(&request.input.media_type)
        .map_err(|cause| {
            attachment_error(
                transport::reqwest_error_to_pure(cause),
                &diagnostics,
                UploadFailureOutcome::Rejected,
            )
        })?;
    let request_body = reqwest::multipart::Form::new()
        .text("purpose", PURPOSE)
        .part("file", part);
    let upload = request
        .client
        .post(format!(
            "{}/files/upload",
            request.endpoint.base_url.trim_end_matches('/')
        ))
        .headers(headers)
        .multipart(request_body)
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|cause| {
            attachment_error(
                transport::reqwest_error_to_pure(cause),
                &diagnostics,
                UploadFailureOutcome::Rejected,
            )
        })?;
    let mut response = request.client.execute(upload).await.map_err(|cause| {
        attachment_error(
            transport::reqwest_error_to_pure(cause),
            &diagnostics,
            UploadFailureOutcome::Unknown,
        )
    })?;
    let observed = ErrorObservedAt::now();
    let status = response.status().as_u16();
    if !response.status().is_success() {
        let (result, no_creation_evidence) = transport::read_response_error_with_observation(
            response,
            Some(ErrorPolicyBinding {
                policy: crate::adapter::ADAPTER.error_policy,
                wire_api: WireApi::ChatCompletions,
                endpoint: Some(request.endpoint),
            }),
            ProviderFailureStage::Attachment,
            Some(&diagnostics),
            observed,
            receipt_without_creation_evidence,
        )
        .await;
        if no_creation_evidence == Some(true)
            && matches!(status, 404 | 405)
            && result.failure.kind == ProviderFailureKind::InvalidRequest
            && result.failure.code.is_none()
            && result.failure.error_type.is_none()
        {
            // The route explicitly does not expose the upload method; plain Chat may still work.
            return Ok(None);
        }
        let outcome = if no_creation_evidence == Some(true)
            && matches!(status, 400 | 401 | 402 | 403 | 413 | 415 | 422 | 429)
            && match result
                .failure
                .code
                .as_deref()
                .or(result.failure.error_type.as_deref())
            {
                Some(code) => code.parse().is_ok_and(upload_rejection),
                None => !matches!(
                    result.failure.kind,
                    ProviderFailureKind::Protocol
                        | ProviderFailureKind::Transport
                        | ProviderFailureKind::ServiceBusy
                ),
            } {
            UploadFailureOutcome::Rejected
        } else {
            UploadFailureOutcome::Unknown
        };
        return Err(FileUploadFailure {
            source: result.failure.into(),
            outcome,
        });
    }
    let headers = response.headers().clone();
    let mut bytes = Vec::new();
    let mut oversized = false;
    while let Some(chunk) = response.chunk().await.map_err(|cause| {
        attachment_error(
            reqwest_body_error_to_pure(cause),
            &diagnostics,
            UploadFailureOutcome::Unknown,
        )
    })? {
        if chunk.len() > 16_384_usize.saturating_sub(bytes.len()) {
            oversized = true;
            break;
        }
        bytes.extend_from_slice(&chunk);
    }
    let redact = |text: &str| diagnostics.redact_text(text);
    let context = ProviderErrorContext {
        stage: ProviderFailureStage::Attachment,
        request_id: pl_model_wire::provider_error::request_id(&headers),
        http_status: Some(status),
        header_retry: ObservedRetry::from_headers(&headers, observed),
        observed_at: ErrorObservedAt::now(),
        redact: &redact,
    };
    if oversized {
        return Err(invalid_response(
            "MiniMax upload response exceeds the receipt limit",
            &context,
        ));
    }
    parse_receipt(&bytes, request.now, &context)
}

fn receipt_without_creation_evidence(bytes: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct Evidence {
        file: Option<serde::de::IgnoredAny>,
        file_id: Option<serde::de::IgnoredAny>,
        base_resp: Option<BaseResponse>,
    }

    if bytes.iter().all(u8::is_ascii_whitespace) {
        return true;
    }
    // Deserialize the envelope fields directly: a duplicate field must not erase
    // earlier evidence of creation. An undecodable receipt establishes no rejection.
    serde_json::from_slice::<Evidence>(bytes).is_ok_and(|receipt| {
        receipt.file.is_none()
            && receipt.file_id.is_none()
            && receipt.base_resp.is_none_or(|base| base.status_code != 0)
    })
}

#[derive(Deserialize)]
struct Receipt {
    base_resp: BaseResponse,
    file: Option<File>,
    file_id: Option<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct File {
    file_id: i64,
    created_at: i64,
}

fn parse_receipt(
    bytes: &[u8],
    now: i64,
    context: &ProviderErrorContext<'_>,
) -> Result<Option<UploadedFile>, FileUploadFailure> {
    let receipt: Receipt = serde_json::from_slice(bytes)
        .map_err(|_| invalid_response("invalid MiniMax upload envelope", context))?;
    let code = receipt.base_resp.status_code;
    if code != 0 {
        // Only the explicit rejection statuses documented for UploadFile establish
        // that no object was created. A contradictory object never releases Pending.
        let outcome =
            if receipt.file.is_none() && receipt.file_id.is_none() && upload_rejection(code) {
                UploadFailureOutcome::Rejected
            } else {
                UploadFailureOutcome::Unknown
            };
        return Err(FileUploadFailure {
            outcome,
            source: crate::error::classify_base(receipt.base_resp)
                .into_failure(context)
                .into(),
        });
    }
    let file: File = receipt
        .file
        .filter(|file: &File| file.file_id > 0 && file.created_at > 0)
        .ok_or_else(|| {
            invalid_response(
                "MiniMax upload did not return a positive int64 file_id and creation time",
                context,
            )
        })?;
    // An ahead-of-client provider clock cannot extend the lifetime we'll grant.
    let expires_at = file.created_at.min(now).saturating_add(LIFETIME_SECONDS);
    if expires_at <= now.saturating_add(UPLOAD_EXPIRY_SAFETY_SECONDS) {
        return Err(invalid_response(
            "MiniMax upload returned an expired or nearly expired file",
            context,
        ));
    }
    Ok(Some(UploadedFile {
        id: file.file_id.to_string(),
        expires_at,
    }))
}

fn upload_rejection(code: i64) -> bool {
    matches!(code, 1002 | 1004 | 1008 | 1026 | 2013 | 2049)
}

fn invalid_response(
    message: &'static str,
    context: &ProviderErrorContext<'_>,
) -> FileUploadFailure {
    FileUploadFailure {
        source: ClassifiedProviderError::new(ProviderFailureKind::Protocol, false, message)
            .into_failure(context)
            .into(),
        outcome: UploadFailureOutcome::Unknown,
    }
}

fn rejected(message: &str) -> FileUploadFailure {
    FileUploadFailure {
        source: PureError::ConfigError(message.into()),
        outcome: UploadFailureOutcome::Rejected,
    }
}

fn attachment_error(
    mut source: PureError,
    diagnostics: &RequestDiagnostics,
    outcome: UploadFailureOutcome,
) -> FileUploadFailure {
    if let PureError::Provider(failure) = &mut source {
        failure.context.stage = ProviderFailureStage::Attachment;
    }
    diagnostics.redact_error(&mut source);
    FileUploadFailure { source, outcome }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_model_wire::{
        completion::{AttachmentInput, AttachmentModality, AttachmentSource},
        files::{MediaDelivery, VerifiedSource},
        model::MediaWireFormat,
    };
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };

    const NOW: i64 = 1_800_000_000;
    const VIDEO: &[u8] = b"fixture-video-bytes";

    async fn multipart_peer(listener: &TcpListener, status: u16, body: &str, extra_length: usize) {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = BufReader::new(socket);
        let mut first = String::new();
        socket.read_line(&mut first).await.unwrap();
        assert_eq!(first, "POST /v1/files/upload HTTP/1.1\r\n");
        let mut length = None;
        let mut boundary = None;
        let mut authorization = None;
        loop {
            let mut line = String::new();
            assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                match name.to_ascii_lowercase().as_str() {
                    "content-length" => length = Some(value.trim().parse::<usize>().unwrap()),
                    "content-type" => {
                        boundary = value
                            .trim()
                            .strip_prefix("multipart/form-data; boundary=")
                            .map(str::to_owned)
                    }
                    "authorization" => authorization = Some(value.trim().to_owned()),
                    _ => {}
                }
            }
        }
        assert_eq!(authorization.as_deref(), Some("Bearer upload-fixture-key"));
        let mut sent = vec![0; length.unwrap()];
        socket.read_exact(&mut sent).await.unwrap();
        let sent = String::from_utf8(sent).unwrap();
        let boundary = boundary.unwrap();
        assert!(sent.starts_with(&format!("--{boundary}\r\n")));
        assert!(sent.ends_with(&format!("--{boundary}--\r\n")));
        assert!(sent.contains("name=\"purpose\"\r\n\r\nvideo_understanding\r\n"));
        assert!(sent.contains("name=\"file\"; filename=\"clip.mkv\"\r\nContent-Type: video/x-matroska\r\n\r\nfixture-video-bytes\r\n"), "{sent}");
        socket.get_mut().write_all(format!(
        "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len() + extra_length
    ).as_bytes()).await.unwrap();
    }

    #[tokio::test]
    async fn multipart_video_preserves_int64_and_distinguishes_rejection_from_unknown_commit() {
        tokio::time::timeout(Duration::from_secs(10), async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut endpoint = Region::Global.endpoint();
            endpoint.base_url = format!("http://{}/v1/", listener.local_addr().unwrap());
            endpoint.bearer_token = Some("upload-fixture-key".into());
            let client = reqwest::Client::builder().no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never()).build().unwrap();
            let input = AttachmentInput {
                attachment_id: "clip".into(), modality: AttachmentModality::Video,
                media_type: "video/x-matroska".into(), filename: Some("clip.mkv".into()),
                source: AttachmentSource::Bytes { bytes: VIDEO.into() },
            };
            endpoint.service_capabilities.bearer_key_guard =
                Some(crate::endpoint::AccountKind::Api.bearer_key_guard());
            let model_headers = Default::default();
            let request = || FileUploadRequest {
                client: &client, endpoint: &endpoint, model_headers: &model_headers,
                input: &input, source: VerifiedSource::from_bytes("clip".into(), input.media_type.clone(), VIDEO.into()).unwrap(),
                now: NOW,
            };
            assert_eq!(upload(request()).await.err().unwrap().outcome, UploadFailureOutcome::Rejected,
                "public service must reject this loopback even when an upload capability is forged");
            let wrong_headers = [("authorization".into(), "Bearer sk-cp-DO-NOT-PRINT".into())].into();
            let rejected = tokio::select! {
                result = upload_to_endpoint(FileUploadRequest {
                    model_headers: &wrong_headers,
                    ..request()
                }) => result.err().expect("wrong effective upload header must fail"),
                incoming = listener.accept() => panic!("wrong upload credential opened a connection: {incoming:?}"),
            };
            assert_eq!(rejected.outcome, UploadFailureOutcome::Rejected);
            assert!(!rejected.to_string().contains("DO-NOT-PRINT"));
            assert!(rejected.to_string().contains("accounts cannot use"));


            for (status, body, extra_length, expected) in [
                (200, r#"{"base_resp":{"status_code":0},"file":{"file_id":9223372036854775807,"created_at":1799999900}}"#, 0, None),
                (200, r#"{"base_resp":{"status_code":1002,"status_msg":"rate limit"},"file":null}"#, 0, Some((UploadFailureOutcome::Rejected, ProviderFailureKind::RateLimit))),
                (200, r#"{"base_resp":{"status_code":1024}}"#, 0, Some((UploadFailureOutcome::Unknown, ProviderFailureKind::ServiceBusy))),
                (200, r#"{"base_resp":{"status_code":1002},"file":{"file_id":123,"created_at":1800000000}}"#, 0, Some((UploadFailureOutcome::Unknown, ProviderFailureKind::RateLimit))),
                (200, r#"{"file":{"file_id":1,"created_at":1800000000}}"#, 0, Some((UploadFailureOutcome::Unknown, ProviderFailureKind::Protocol))),
                (200, r#"{"base_resp":{"status_code":0},"file":{"file_id":"123","created_at":1800000000}}"#, 0, Some((UploadFailureOutcome::Unknown, ProviderFailureKind::Protocol))),
                (200, r#"{"base_resp":{"status_code":0},"file":{"file_id":0,"created_at":1800000000}}"#, 0, Some((UploadFailureOutcome::Unknown, ProviderFailureKind::Protocol))),
                (200, r#"{"base_resp":{"status_code":0},"file":{"file_id":1,"created_at":1799395260}}"#, 0, Some((UploadFailureOutcome::Unknown, ProviderFailureKind::Protocol))),
                (200, r#"{"base_resp":{"status_code":0},"file":{"file_id":1,"created_at":1800000000}}"#, 1, Some((UploadFailureOutcome::Unknown, ProviderFailureKind::Transport))),
                (503, r#"{"base_resp":{"status_code":1024}}"#, 0, Some((UploadFailureOutcome::Unknown, ProviderFailureKind::ServiceBusy))),
                (429, r#"{"base_resp":{"status_code":1002}}"#, 0, Some((UploadFailureOutcome::Rejected, ProviderFailureKind::RateLimit))),
                (404, r#"{"file":{"file_id":123}}"#, 0, Some((UploadFailureOutcome::Unknown, ProviderFailureKind::InvalidRequest))),
                (405, r#"{"base_resp":{"status_code":0},"file":null}"#, 0, Some((UploadFailureOutcome::Unknown, ProviderFailureKind::InvalidRequest))),
                (404, "", 0, None),
            ] {
                let peer = multipart_peer(&listener, status, body, extra_length);
                // Only the transport is redirected to loopback; production authorization is
                // independently exercised above and cannot be bypassed through Adapter.
                let (result, _) = tokio::join!(upload_to_endpoint(request()), peer);
                if status == 404 && expected.is_none() {
                    assert!(result.unwrap().is_none());
                } else if let Some((outcome, kind)) = expected {
                    let error = result.err().unwrap_or_else(|| panic!("expected upload error for {body}"));
                    assert_eq!(error.outcome, outcome, "{body}");
                    assert_eq!(error.source.provider_failure_ref().unwrap().kind, kind, "{body}");
                } else {
                    let receipt = result.unwrap().unwrap();
                    assert_eq!(receipt.expires_at, NOW - 100 + LIFETIME_SECONDS);
                    let part = crate::media::format_part(
                        WireApi::ChatCompletions, Some(MediaWireFormat::ChatVideoUrl),
                        &input, false, MediaDelivery::ProviderFile(&receipt.id),
                    ).unwrap();
                    assert_eq!(part["video_url"]["url"], "mm_file://9223372036854775807");
                }
            }
        }).await.unwrap();
    }
    #[tokio::test]
    async fn contradictory_rate_limit_keeps_upload_pending_after_exactly_one_post() {
        use pl_model_wire::files::{
            CancellationToken, NativeFileIo, NativeFileSources,
            attachment_delivery::{FileFacts, MethodFailure, Phase, prepare_batch},
            bind_media,
        };
        use std::{future::Future, pin::Pin, sync::Arc};

        struct Source(AttachmentInput);
        impl NativeFileSources for Source {
            fn input(&self, _: usize) -> &AttachmentInput {
                &self.0
            }
            fn is_tool_output(&self, _: usize) -> bool {
                false
            }
            fn open<'a>(
                &'a self,
                _: usize,
                _: CancellationToken,
            ) -> Pin<Box<dyn Future<Output = Result<VerifiedSource, MethodFailure>> + Send + 'a>>
            {
                Box::pin(std::future::ready(Ok(VerifiedSource::from_bytes(
                    self.0.attachment_id.clone(),
                    self.0.media_type.clone(),
                    VIDEO.into(),
                )
                .unwrap())))
            }
        }

        // Bypass only the production official-URL check for the local peer; keep the real
        // multipart call, receipt classification, media fallback planner and upload cache.
        static LOOPBACK_UPLOAD: FileUploadService = FileUploadService {
            id: FileUploadCapability::from_static("minimax"),
            cache_revision: "fixture",
            upload: |request| Box::pin(upload_to_endpoint(request)),
        };
        tokio::time::timeout(Duration::from_secs(10), async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut endpoint = Region::Global.endpoint();
            endpoint.base_url = format!("http://{}/v1", listener.local_addr().unwrap());
            endpoint.bearer_token = Some("upload-fixture-key".into());
            let model = models::models(Region::Global).remove(0);
            let methods = bind_media(
                &endpoint, &model, crate::media::format_part, |wire, _| wire == MediaWireFormat::ChatVideoUrl,
                Some((&LOOPBACK_UPLOAD, |_| PURPOSE)),
            ).unwrap();
            let io = NativeFileIo {
                client: reqwest::Client::builder().no_proxy()
                    .redirect(reqwest::redirect::Policy::none()).retry(reqwest::retry::never()).build().unwrap(),
                endpoint, model, cancellation: Default::default(), location_resolver: None,
                sources: Arc::new(Source(AttachmentInput {
                    attachment_id: "clip".into(), modality: AttachmentModality::Video,
                    media_type: "video/x-matroska".into(), filename: Some("clip.mkv".into()),
                    source: AttachmentSource::Bytes { bytes: VIDEO.into() },
                })),
                uploads: Default::default(), fingerprint: 7, now: NOW,
            };
            let file = [FileFacts {
                slot: 0, source_id: "clip".into(), phase: Phase::FirstSend,
                modality: AttachmentModality::Video, media_type: Some("video/x-matroska".into()),
                bytes: Some(VIDEO.len() as u64), dimensions: None, has_safe_url: false,
                may_disclose_location: false, has_readable_location: false,
            }];
            let (first, _) = tokio::join!(
                prepare_batch(&io, &file, &methods),
                multipart_peer(&listener, 429, r#"{"base_resp":{"status_code":1002,"status_msg":"rate limited"},"file":{"file_id":123,"created_at":1800000000}}"#, 0),
            );
            let Err(MethodFailure::UnknownEffect(cause)) = first else {
                panic!("a contradictory 429 must stop, not release Pending or switch inline: {first:?}");
            };
            let failure = cause.downcast_ref::<PureError>().unwrap().provider_failure_ref().unwrap();
            assert_eq!(failure.kind, ProviderFailureKind::RateLimit);
            assert_eq!(failure.code.as_deref(), Some("1002"));
            assert!(matches!(failure.retry, pl_protocol::RetryDisposition::Retryable { .. }));
            let second = tokio::select! {
                biased;
                incoming = listener.accept() => panic!("unexpected second upload: {incoming:?}"),
                result = prepare_batch(&io, &file, &methods) => result,
            };
            assert!(matches!(second, Err(MethodFailure::UnknownEffect(error)) if error.to_string().contains("previous attachment upload outcome is unknown")));
        }).await.unwrap();
    }
}
