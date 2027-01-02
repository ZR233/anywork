use std::io::Cursor;

use super::*;

const KEY: &str = "fixture-voice-secret";
const TEXT: &str = "你好，语音输入测试。";
const PCM_CHUNKED: &str = "HTTP/1.1 200 OK\r\nContent-Type: audio/pcm\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";

#[tokio::test]
async fn deepseek_voice_asr_sends_a_single_wav_upload() {
    let mut server = mock_server(Reply::Json {
        status: 200,
        body: json!({"text":" 你好。 ", "request_id":"fixture", "duration_ms":1}),
    })
    .await;
    let client = voice_client(&server, ToolsOptions::default());
    let samples = [i16::MIN, -1, 0, 128, i16::MAX];
    let pcm = samples.into_iter().flat_map(i16::to_le_bytes).collect();
    assert_eq!(
        client
            .transcribe(pcm, &CancellationToken::new())
            .await
            .unwrap(),
        " 你好。 "
    );
    let request = server.request_bytes().await;
    let (head, body) = split_headers(&request);
    assert!(head.starts_with("POST /proxy/v1/tools/asr HTTP/1.1\r\n"));
    assert_auth_and_accept(head, "application/json");
    let content_type = header(head, "content-type").unwrap();
    let boundary = content_type
        .strip_prefix("multipart/form-data; boundary=")
        .unwrap();
    let part = body
        .strip_prefix(format!("--{boundary}\r\n").as_bytes())
        .unwrap();
    let (part_headers, part_body) = split_headers(part);
    assert_eq!(
        header(part_headers, "content-disposition").as_deref(),
        Some("form-data; name=\"file\"; filename=\"speech.wav\"")
    );
    assert_eq!(
        header(part_headers, "content-type").as_deref(),
        Some("audio/wav")
    );
    let wav = part_body
        .strip_suffix(format!("\r\n--{boundary}--\r\n").as_bytes())
        .unwrap();
    let mut reader = hound::WavReader::new(Cursor::new(wav)).unwrap();
    assert_eq!(reader.spec().sample_rate, 16_000);
    assert_eq!(reader.spec().channels, 1);
    assert_eq!(reader.spec().bits_per_sample, 16);
    assert_eq!(reader.spec().sample_format, hound::SampleFormat::Int);
    assert_eq!(
        reader
            .samples::<i16>()
            .collect::<Result<Vec<_>, _>>()
            .unwrap(),
        samples
    );
    assert_eq!(reader.into_inner().position() as usize, wav.len());
    server.finish().await;
}

#[tokio::test]
async fn deepseek_voice_tts_sends_exact_json_and_aligns_split_samples() {
    let mut server = mock_server(Reply::Wire {
        head: PCM_CHUNKED,
        body: b"3\r\n\x80\xff\x01\r\n2\r\n\x02\x03\r\n1\r\n\x04\r\n0\r\n\r\n",
        hang: false,
    })
    .await;
    let client = voice_client(&server, ToolsOptions::default());
    let mut pcm = Vec::new();
    client
        .synthesize(TEXT, "tide", &CancellationToken::new(), |chunk| {
            assert!(!chunk.is_empty() && chunk.len().is_multiple_of(2));
            pcm.extend(chunk);
            true
        })
        .await
        .unwrap();
    assert_eq!(pcm, [0x80, 0xff, 1, 2, 3, 4]);
    let request = server.request().await;
    let (head, _) = request.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("POST /proxy/v1/tools/tts HTTP/1.1\r\n"));
    assert_auth_and_accept(head, "audio/pcm");
    assert_eq!(
        header(head, "content-type").as_deref(),
        Some("application/json")
    );
    assert_eq!(
        body_json(&request),
        json!({
            "text": TEXT, "voice_id": "tide", "format": "pcm", "filter_markdown": true
        })
    );
    server.finish().await;
}

#[tokio::test]
async fn deepseek_voice_rejects_invalid_inputs_before_http() {
    let mut server = mock_server(Reply::UnexpectedRequest).await;
    let client = voice_client(&server, ToolsOptions::default());
    let cancel = CancellationToken::new();
    for pcm in [vec![], vec![1], vec![0; 16_000 * 2 * 120 + 2]] {
        assert!(matches!(
            client.transcribe(pcm, &cancel).await,
            Err(ToolsError::InvalidVoiceInput { .. })
        ));
    }
    let too_many_han = format!("{}x", "𠮷".repeat(5000));
    let too_many_ascii = "x".repeat(10_001);
    for (text, voice) in [
        (" ", "stella"),
        (TEXT, "private-voice"),
        (&too_many_han, "stella"),
        (&too_many_ascii, "tide"),
    ] {
        assert!(matches!(
            client
                .synthesize(text, voice, &cancel, |_| panic!(
                    "invalid input produced audio"
                ))
                .await,
            Err(ToolsError::InvalidVoiceInput { .. })
        ));
    }
    cancel.cancel();
    assert!(matches!(
        client.transcribe(vec![0, 0], &cancel).await,
        Err(ToolsError::Cancelled { observed: None })
    ));
    assert!(matches!(
        client
            .synthesize(TEXT, "tide", &cancel, |_| panic!(
                "cancelled request produced audio"
            ))
            .await,
        Err(ToolsError::Cancelled { observed: None })
    ));
    server.assert_no_request().await;
}

#[tokio::test]
async fn deepseek_voice_accepts_exact_billing_and_duration_limits() {
    let server = mock_server_sequence(vec![
        Reply::Raw {
            status: 200,
            content_type: "audio/pcm",
            body: vec![0, 0],
        },
        Reply::Json {
            status: 200,
            body: json!({"text": ""}),
        },
    ])
    .await;
    let client = voice_client(&server, ToolsOptions::default());
    let cancel = CancellationToken::new();
    client
        .synthesize(&"𠮷".repeat(5000), "stella", &cancel, |_| true)
        .await
        .unwrap();
    assert_eq!(
        client
            .transcribe(vec![0; 16_000 * 2 * 120], &cancel)
            .await
            .unwrap(),
        ""
    );
    server.finish().await;
}

#[tokio::test]
async fn deepseek_voice_validates_asr_responses_without_exposing_content() {
    let server = mock_server_sequence(vec![
        Reply::Raw { status: 200, content_type: "text/plain", body: TEXT.as_bytes().to_vec() },
        Reply::Raw { status: 200, content_type: "application/json", body: KEY.as_bytes().to_vec() },
        Reply::Json { status: 200, body: json!({"text":42, "detail":TEXT}) },
        Reply::Wire {
            head: "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 262145\r\nConnection: close\r\n\r\n",
            body: b"",
            hang: false,
        },
        Reply::Json { status: 400, body: json!({"error":{"message":format!("{KEY} {TEXT}")}}) },
    ])
    .await;
    let client = voice_client(&server, ToolsOptions::default());
    for _ in 0..4 {
        let error = client
            .transcribe(vec![0, 0], &CancellationToken::new())
            .await
            .unwrap_err();
        assert!(matches!(error, ToolsError::InvalidVoiceResponse { .. }));
        assert_redacted(&error);
    }
    let error = client
        .transcribe(vec![0, 0], &CancellationToken::new())
        .await
        .unwrap_err();
    assert!(matches!(error, ToolsError::HttpStatus { status: 400, .. }));
    assert_redacted(&error);
    server.finish().await;
}

#[tokio::test]
async fn deepseek_voice_rejects_wrong_empty_odd_and_oversized_tts_responses() {
    let server = mock_server_sequence(vec![
        Reply::Json { status: 200, body: json!({"error":TEXT}) },
        Reply::Raw { status: 200, content_type: "audio/pcm", body: vec![] },
        Reply::Raw { status: 200, content_type: "audio/pcm", body: vec![1] },
        Reply::Wire {
            head: "HTTP/1.1 200 OK\r\nContent-Type: audio/pcm\r\nContent-Length: 86400001\r\nConnection: close\r\n\r\n",
            body: b"",
            hang: false,
        },
    ])
    .await;
    let client = voice_client(&server, ToolsOptions::default());
    for _ in 0..4 {
        let error = client
            .synthesize(TEXT, "tide", &CancellationToken::new(), |_| {
                panic!("invalid audio emitted a sample")
            })
            .await
            .unwrap_err();
        assert!(matches!(error, ToolsError::InvalidVoiceResponse { .. }));
        assert_redacted(&error);
    }
    server.finish().await;
}

#[tokio::test]
async fn deepseek_voice_tts_detects_truncated_transport_after_aligned_audio() {
    let server = mock_server(Reply::Wire {
        head: PCM_CHUNKED,
        body: b"2\r\n\x80\xff\r\n", // No final chunk even though samples are aligned.
        hang: false,
    })
    .await;
    let client = voice_client(&server, ToolsOptions::default());
    let error = client
        .synthesize(TEXT, "tide", &CancellationToken::new(), |_| true)
        .await
        .unwrap_err();
    assert!(matches!(error, ToolsError::VoiceTransport));
    assert_redacted(&error);
    server.finish().await;
}

#[tokio::test]
async fn deepseek_voice_tts_stops_on_callback_false_even_with_a_pending_byte() {
    let server = mock_server(Reply::Wire {
        head: PCM_CHUNKED,
        body: b"3\r\n\x80\xff\x01\r\n",
        hang: true,
    })
    .await;
    let client = voice_client(
        &server,
        ToolsOptions {
            timeout: Duration::from_secs(3),
            ..Default::default()
        },
    );
    let mut callbacks = 0;
    client
        .synthesize(TEXT, "tide", &CancellationToken::new(), |chunk| {
            assert_eq!(chunk, [0x80, 0xff]);
            callbacks += 1;
            false
        })
        .await
        .unwrap();
    assert_eq!(callbacks, 1);
}

#[tokio::test]
async fn deepseek_voice_tts_covers_body_cancellation_and_total_timeout() {
    for cancel_on_audio in [true, false] {
        let server = mock_server(Reply::Wire {
            head: PCM_CHUNKED,
            body: b"2\r\n\x80\xff\r\n",
            hang: true,
        })
        .await;
        let timeout = if cancel_on_audio {
            Duration::from_secs(3)
        } else {
            Duration::from_millis(500)
        };
        let client = voice_client(
            &server,
            ToolsOptions {
                timeout,
                ..Default::default()
            },
        );
        let cancel = CancellationToken::new();
        let mut heard = false;
        let error = client
            .synthesize(TEXT, "tide", &cancel, |_| {
                heard = true;
                if cancel_on_audio {
                    cancel.cancel();
                }
                true
            })
            .await
            .unwrap_err();
        assert!(heard, "fixture must reach the audio body");
        if cancel_on_audio {
            assert!(matches!(error, ToolsError::Cancelled { observed: None }));
        } else {
            assert!(
                matches!(error, ToolsError::VoiceTimeout { timeout: observed } if observed == timeout)
            );
        }
        assert_redacted(&error);
    }
}

#[tokio::test]
async fn deepseek_voice_does_not_follow_redirects_or_report_response_text() {
    let server = mock_server(Reply::Redirect {
        status: 302,
        location: "http://127.0.0.1:0/missing".to_string(),
    })
    .await;
    let client = voice_client(&server, ToolsOptions::default());
    let error = client
        .synthesize(TEXT, "stella", &CancellationToken::new(), |_| {
            panic!("redirect returned audio")
        })
        .await
        .unwrap_err();
    assert!(matches!(error, ToolsError::HttpStatus { status: 302, .. }));
    assert_redacted(&error);
    server.finish().await;
}

fn voice_client(server: &MockServer, options: ToolsOptions) -> ToolsClient {
    let mut endpoint = endpoint(format!("{}/proxy/v1/", server.base_url()), Some(KEY));
    endpoint.http_headers = Some(HashMap::from([
        ("Content-Type".into(), "text/plain".into()),
        ("Accept".into(), "text/plain".into()),
        ("Authorization".into(), "unsafe default".into()),
    ]));
    ToolsClient::new(&endpoint, options).unwrap()
}

fn split_headers(bytes: &[u8]) -> (&str, &[u8]) {
    let end = bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap();
    (
        std::str::from_utf8(&bytes[..end]).unwrap(),
        &bytes[end + 4..],
    )
}

fn assert_auth_and_accept(head: &str, media_type: &str) {
    assert_eq!(header(head, "authorization"), Some(format!("Bearer {KEY}")));
    assert_eq!(header(head, "accept").as_deref(), Some(media_type));
}

fn assert_redacted(error: &ToolsError) {
    assert!(error.observed_response().is_none());
    for data in [KEY, TEXT] {
        assert!(!error.to_string().contains(data));
        assert!(!format!("{error:?}").contains(data));
    }
}
