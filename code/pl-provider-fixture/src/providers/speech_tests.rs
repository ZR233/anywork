use super::*;
use serde_json::json;

#[tokio::test]
async fn speech_account_accepts_only_authenticated_root_balance_queries() -> Result<()> {
    let server = start().await?;
    let client = reqwest::Client::new();
    let url = format!("http://{}/user/balance", server.address());
    let response = client.get(&url).bearer_auth(TOKEN).send().await?;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let body: serde_json::Value = response.json().await?;
    assert_eq!(body["is_available"], true);
    assert_eq!(body["balance_infos"][0]["currency"], "USD");
    for (request, status) in [
        (client.get(&url), reqwest::StatusCode::UNAUTHORIZED),
        (
            client.post(&url).bearer_auth(TOKEN),
            reqwest::StatusCode::NOT_FOUND,
        ),
        (
            client.get(format!("{url}?unexpected=1")).bearer_auth(TOKEN),
            reqwest::StatusCode::BAD_REQUEST,
        ),
    ] {
        assert_eq!(request.send().await?.status(), status);
    }
    let report = server.shutdown().await?;
    assert_eq!(report.requests.len(), 4);
    assert_eq!(report.requests[0].operation, Some(Operation::Balance));
    assert!(!report.requests[0].rejected);
    assert!(report.requests.iter().skip(1).all(|record| record.rejected));
    assert!(report.verify().is_err());
    Ok(())
}

#[tokio::test]
async fn speech_asr_accepts_wav_and_records_only_redacted_operation_metadata() -> Result<()> {
    let server = start().await?;
    let response = reqwest::Client::new()
        .post(endpoint(&server, "tools/asr"))
        .bearer_auth(TOKEN)
        .multipart(
            reqwest::multipart::Form::new().part(
                "file",
                reqwest::multipart::Part::bytes(wav_header())
                    .file_name("speech.wav")
                    .mime_str("audio/wav")?,
            ),
        )
        .send()
        .await?;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(
        response.json::<serde_json::Value>().await?,
        json!({"text":"本地语音测试转写。"})
    );
    let report = server.shutdown().await?;
    assert_eq!(report.requests.len(), 1);
    let record = report.requests.front().unwrap();
    assert_eq!(record.operation, Some(Operation::SpeechAsr));
    assert_eq!(record.status, 200);
    assert!(!record.rejected);
    Ok(())
}

#[tokio::test]
async fn speech_services_reject_bad_credentials_and_invalid_wire_inputs() -> Result<()> {
    let server = start().await?;
    let client = reqwest::Client::new();
    let unauthorized = client
        .post(endpoint(&server, "tools/asr"))
        .bearer_auth("wrong-fixture-key")
        .multipart(
            reqwest::multipart::Form::new().part(
                "file",
                reqwest::multipart::Part::bytes(wav_header())
                    .file_name("speech.wav")
                    .mime_str("audio/wav")?,
            ),
        )
        .send()
        .await?;
    assert_eq!(unauthorized.status(), reqwest::StatusCode::UNAUTHORIZED);
    let invalid_asr = client
        .post(endpoint(&server, "tools/asr"))
        .bearer_auth(TOKEN)
        .multipart(
            reqwest::multipart::Form::new().part(
                "file",
                reqwest::multipart::Part::bytes(vec![1, 2, 3])
                    .file_name("speech.wav")
                    .mime_str("audio/wav")?,
            ),
        )
        .send()
        .await?;
    assert_eq!(invalid_asr.status(), reqwest::StatusCode::BAD_REQUEST);
    let invalid_tts = client
        .post(endpoint(&server, "tools/tts"))
        .bearer_auth(TOKEN)
        .json(&json!({
            "text":"fixture test",
            "voice_id":"unknown",
            "format":"pcm",
            "filter_markdown":true
        }))
        .send()
        .await?;
    assert_eq!(invalid_tts.status(), reqwest::StatusCode::BAD_REQUEST);
    let report = server.shutdown().await?;
    assert_eq!(report.requests.len(), 3);
    assert!(report.requests.iter().all(|record| record.rejected));
    Ok(())
}

#[tokio::test]
async fn speech_tts_returns_three_seconds_of_aligned_mono_pcm() -> Result<()> {
    let server = start().await?;
    let response = reqwest::Client::new()
        .post(endpoint(&server, "tools/tts"))
        .bearer_auth(TOKEN)
        .json(&json!({
            "text":"fixture playback test",
            "voice_id":"tide",
            "format":"pcm",
            "filter_markdown":true
        }))
        .send()
        .await?;
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(
        response.headers()[reqwest::header::CONTENT_TYPE],
        "audio/pcm"
    );
    let pcm = response.bytes().await?;
    assert_eq!(pcm.len(), 24_000 * 3 * size_of::<i16>());
    assert!(pcm.len().is_multiple_of(size_of::<i16>()));
    assert!(pcm.iter().all(|sample| *sample == 0));
    let report = server.shutdown().await?;
    assert_eq!(report.requests.len(), 1);
    assert_eq!(
        report.requests.front().unwrap().operation,
        Some(Operation::SpeechTts)
    );
    assert!(!report.requests.front().unwrap().rejected);
    Ok(())
}

#[tokio::test]
async fn speech_routes_stay_disabled_on_ordinary_deepseek_providers() -> Result<()> {
    let server = ProviderServer::start(
        ProviderSet::new([Provider::new(
            "ordinary-deepseek",
            Dialect::DeepSeek,
            vec![Model::new(
                "ordinary-model",
                vec![Operation::ChatCompletions],
            )],
        )])?,
        None,
    )
    .await?;
    let response = reqwest::Client::new()
        .post(format!(
            "{}/tools/asr",
            server.endpoint("ordinary-deepseek").unwrap()
        ))
        .send()
        .await?;
    assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND);
    let balance = reqwest::Client::new()
        .get(format!("http://{}/user/balance", server.address()))
        .bearer_auth(TOKEN)
        .send()
        .await?;
    assert_eq!(balance.status(), reqwest::StatusCode::NOT_FOUND);
    let report = server.shutdown().await?;
    assert_eq!(report.requests.len(), 2);
    assert!(report.requests.iter().all(|record| record.rejected));
    Ok(())
}

async fn start() -> Result<ProviderServer> {
    ProviderServer::start(ProviderSet::new([speech_fixture_provider()])?, None).await
}

fn endpoint(server: &ProviderServer, route: &str) -> String {
    format!(
        "{}/{}",
        server.endpoint(SPEECH_FIXTURE_PROVIDER_ID).unwrap(),
        route
    )
}

fn wav_header() -> Vec<u8> {
    let mut wav = vec![0; 44];
    wav[0..4].copy_from_slice(b"RIFF");
    wav[8..12].copy_from_slice(b"WAVE");
    wav
}
