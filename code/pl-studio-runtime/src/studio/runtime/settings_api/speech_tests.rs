use super::*;
use crate::config::{AccountId, ConfigPaths, ConfigStore, StudioConfig};
use crate::{
    AccountSecretUpdate, CommandEffectPoint, PatchAccountRequest, RemoveAccountRequest,
    SettingsCommandReply, SettingsFieldUpdate, StudioHostKind, StudioReadAloudVoice,
    StudioRuntimeOptions, StudioSpeechOption, UpdateSettingsFieldRequest,
};
use axum::{Json, Router, extract::Request, http::StatusCode, routing::post};
use pl_model::config::AccountConfig;
use pl_model::protocol::providers::openai;
use pl_studio_config::current_document::main::parse_current_config;
use serde_json::{Value, json};

const INPUT: &str = "voice-input";
const READ_ALOUD: &str = "voice-output";
const INPUT_KEY: &str = "synthetic-input-test-key";
const OUTPUT_KEY: &str = "synthetic-output-test-key";

#[tokio::test]
async fn speech_settings_commit_reload_and_preserve_a_removed_selection() -> Result<()> {
    use SettingsFieldUpdate::*;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let home = tempfile::tempdir()?;
    let store = ConfigStore::new(
        ConfigPaths::from_config_dir(home.path()),
        crate::config::test_config_environment(),
    );
    store.save(&fixture_config(&base)?)?;
    let runtime = StudioRuntime::initialize(StudioRuntimeOptions {
        studio_home: Some(home.path().to_owned()),
        host: StudioHostKind::Test,
        ..StudioRuntimeOptions::desktop()
    })
    .await?;
    let fixture = tokio::spawn(async move { axum::serve(listener, speech_fixture()).await });
    let result = async {
        let initial_without_keys = runtime.settings().read()?.config;
        let general = &initial_without_keys.settings.general;
        assert!(general.follow_active_turn);
        assert!(general.interaction_sound);
        assert!(general.keep_screen_awake);
        assert_eq!(general.speech_input_account_id, None);
        assert_eq!(general.read_aloud_account_id, None);
        assert_eq!(general.read_aloud_voice, StudioReadAloudVoice::Stella);
        assert!(general.speech_input_options.is_empty());
        assert!(general.read_aloud_options.is_empty());

        // The fixture store writes declarations only. Install synthetic credentials through
        // the running owner's isolated store, including keys for the negative controls.
        install_fixture_keys(&runtime).await?;
        let initial = runtime.settings().read()?.config;
        let general = &initial.settings.general;
        let options = [
            StudioSpeechOption {
                account_id: INPUT.into(),
                account_name: "Speech Input API".into(),
            },
            StudioSpeechOption {
                account_id: READ_ALOUD.into(),
                account_name: "Read Aloud API".into(),
            },
        ];
        assert_eq!(general.speech_input_options, options);
        assert_eq!(general.read_aloud_options, options);
        for (index, unavailable) in ["disabled", "messages", "missing", "unknown", "lookalike"]
            .into_iter()
            .enumerate()
        {
            assert!(
                update(
                    &runtime,
                    &format!("reject-{index}"),
                    GeneralSpeechInputAccount {
                        value: Some(unavailable.into())
                    }
                )
                .await
                .is_err()
            );
        }
        assert!(
            update(
                &runtime,
                "reject-voice",
                GeneralReadAloudVoice {
                    value: "other".into()
                }
            )
            .await
            .is_err()
        );
        assert_eq!(runtime.settings().read()?.config, initial);

        for (operation, field) in [
            (
                "scene-input",
                GeneralSpeechInputAccount {
                    value: Some(INPUT.into()),
                },
            ),
            (
                "scene-read",
                GeneralReadAloudAccount {
                    value: Some(READ_ALOUD.into()),
                },
            ),
            (
                "scene-voice",
                GeneralReadAloudVoice {
                    value: "tide".into(),
                },
            ),
            ("scene-sound", GeneralInteractionSound { value: false }),
            ("scene-awake", GeneralKeepScreenAwake { value: false }),
            ("scene-follow", GeneralFollowActiveTurn { value: false }),
        ] {
            let reply = update(&runtime, operation, field).await?;
            assert_eq!(reply.receipt.effect, CommandEffectPoint::Immediate);
            assert!(reply.receipt.durable);
        }
        let saved = runtime.settings().read()?.config;
        // Read declarations without reopening a second credential owner. The runtime's
        // reload below must still resolve its own keys and pass both HTTP fixture checks.
        let source = std::fs::read_to_string(store.paths().config_file())?;
        assert!(!source.contains(INPUT_KEY) && !source.contains(OUTPUT_KEY));
        let disk = parse_current_config(&source, || {
            crate::config::system_profile_ids(store.agents())
        })?;
        assert_eq!(
            disk.ui.speech_input_account_id.as_ref().unwrap().as_str(),
            INPUT
        );
        assert_eq!(
            disk.ui.read_aloud_account_id.as_ref().unwrap().as_str(),
            READ_ALOUD
        );
        assert_eq!(disk.ui.read_aloud_voice, StudioReadAloudVoice::Tide);
        assert!(
            !disk.ui.interaction_sound && !disk.ui.keep_screen_awake && !disk.ui.follow_active_turn
        );
        let reloaded = runtime.settings().reload(saved.revision).await?;
        assert_eq!(reloaded.config.settings, saved.settings);
        assert_eq!(
            reloaded.config.settings.mode_model_routes,
            initial.settings.mode_model_routes
        );
        assert_eq!(
            runtime
                .transcribe_speech(INPUT.into(), vec![0, 0], CancellationToken::new())
                .await?,
            "fixture transcription",
        );
        let mut audio = Vec::new();
        runtime
            .synthesize_speech(
                READ_ALOUD.into(),
                "Text".into(),
                CancellationToken::new(),
                |chunk| {
                    audio.extend(chunk);
                    true
                },
            )
            .await?;
        assert_eq!(audio, [0, 1, 2, 3]);

        assert!(
            runtime
                .transcribe_speech(READ_ALOUD.into(), vec![0, 0], CancellationToken::new())
                .await
                .unwrap_err()
                .to_string()
                .contains("not the saved selection")
        );
        assert!(
            runtime
                .synthesize_speech(
                    INPUT.into(),
                    "Text".into(),
                    CancellationToken::new(),
                    |_| { panic!("Wrong-purpose account must not stream audio") }
                )
                .await
                .unwrap_err()
                .to_string()
                .contains("not the saved selection")
        );

        let removed = runtime
            .accounts()
            .remove(RemoveAccountRequest {
                operation_id: "remove-voice-input".into(),
                expected_revision: reloaded.config.revision,
                account_id: INPUT.into(),
                replacement_account_id: None,
            })
            .await?;
        let general = removed.snapshot.config.settings.general;
        assert_eq!(general.speech_input_account_id.as_deref(), Some(INPUT));
        assert_eq!(general.speech_input_options, [options[1].clone()]);
        assert_eq!(general.read_aloud_options, [options[1].clone()]);
        assert!(
            update(
                &runtime,
                "reject-reselect-removed-input",
                GeneralSpeechInputAccount {
                    value: Some(INPUT.into())
                },
            )
            .await
            .is_err()
        );
        assert!(
            runtime
                .transcribe_speech(INPUT.into(), vec![0, 0], CancellationToken::new())
                .await
                .unwrap_err()
                .to_string()
                .contains("no longer exists")
        );
        let reply = update(
            &runtime,
            "toggle-sound-with-stale-selection",
            GeneralInteractionSound { value: true },
        )
        .await?;
        assert_eq!(
            reply
                .snapshot
                .config
                .settings
                .general
                .speech_input_account_id
                .as_deref(),
            Some(INPUT)
        );
        let stale = runtime
            .settings()
            .reload(reply.snapshot.config.revision)
            .await?;
        assert_eq!(
            stale
                .config
                .settings
                .general
                .speech_input_account_id
                .as_deref(),
            Some(INPUT)
        );
        let cleared = update(
            &runtime,
            "clear-stale-input",
            GeneralSpeechInputAccount { value: None },
        )
        .await?;
        assert_eq!(
            cleared
                .snapshot
                .config
                .settings
                .general
                .speech_input_account_id,
            None
        );
        assert_eq!(
            cleared
                .snapshot
                .config
                .settings
                .general
                .read_aloud_account_id
                .as_deref(),
            Some(READ_ALOUD)
        );
        Ok(())
    }
    .await;
    fixture.abort();
    runtime.shutdown_runtime().await?;
    result
}

fn fixture_config(base: &str) -> Result<StudioConfig> {
    let mut config = StudioConfig::default_config()?;
    // These services do not need or advertise conversation models.
    let endpoint = pl_model::protocol::providers::deepseek::endpoint;
    for (id, name, path, enabled) in [
        (INPUT, "Speech Input API", "/input/v1", true),
        (READ_ALOUD, "Read Aloud API", "/output", true),
        ("disabled", "Disabled API", "/v1", false),
        ("messages", "Messages API", "/anthropic/v1", true),
        ("missing", "Missing Key API", "/v1", true),
    ] {
        let mut account =
            AccountConfig::from_explicit_models(endpoint(Some(format!("{base}{path}"))), vec![]);
        account.name = name.into();
        account.enabled = enabled;
        config.models.accounts.insert(AccountId::new(id)?, account);
    }
    let impersonator = AccountConfig::from_explicit_models(
        openai::compatible_endpoint("DeepSeek Lookalike", base),
        vec![],
    );
    config
        .models
        .accounts
        .insert(AccountId::new("lookalike")?, impersonator);
    Ok(config)
}

fn speech_fixture() -> Router {
    Router::new()
        .route(
            "/input/v1/tools/asr",
            post(|request: Request| async move {
                check_fixture_key(request.headers(), INPUT_KEY)?;
                Ok::<_, StatusCode>(Json(json!({"text": "fixture transcription"})))
            }),
        )
        .route(
            "/output/v1/tools/tts",
            post(
                |headers: axum::http::HeaderMap, Json(body): Json<Value>| async move {
                    check_fixture_key(&headers, OUTPUT_KEY)?;
                    if body["text"] != "Text" || body["voice_id"] != "tide" {
                        return Err(StatusCode::BAD_REQUEST);
                    }
                    Ok(([("content-type", "audio/pcm")], vec![0_u8, 1, 2, 3]))
                },
            ),
        )
}

fn check_fixture_key(headers: &axum::http::HeaderMap, key: &str) -> Result<(), StatusCode> {
    let expected = format!("Bearer {key}");
    if headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        == Some(expected.as_str())
    {
        Ok(())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

async fn install_fixture_keys(runtime: &StudioRuntime) -> Result<()> {
    for (account_id, key) in [
        (INPUT, INPUT_KEY),
        (READ_ALOUD, OUTPUT_KEY),
        ("disabled", INPUT_KEY),
        ("messages", INPUT_KEY),
        ("lookalike", INPUT_KEY),
    ] {
        let expected_revision = runtime.settings().read()?.config.revision;
        runtime
            .accounts()
            .patch(PatchAccountRequest {
                operation_id: format!("install-fixture-key-{account_id}"),
                expected_revision,
                account_id: account_id.into(),
                enabled: None,
                authentication: Default::default(),
                remote_compaction_policy: None,
                response_idle_timeout_secs: Default::default(),
                name: Default::default(),
                base_url: Default::default(),
                template_id: Default::default(),
                protocol: Default::default(),
                secret: AccountSecretUpdate::Replace { value: key.into() },
                custom_models: Default::default(),
            })
            .await?;
    }
    Ok(())
}

async fn update(
    runtime: &StudioRuntime,
    operation_id: &str,
    update: SettingsFieldUpdate,
) -> Result<SettingsCommandReply> {
    runtime
        .settings()
        .apply_field(UpdateSettingsFieldRequest {
            operation_id: operation_id.into(),
            update,
        })
        .await
}

#[test]
fn speech_payment_is_distinct_from_bad_credentials_and_throttling() {
    for (status, code, reason) in [
        (401, StudioErrorCode::PermissionDenied, None),
        (
            402,
            StudioErrorCode::PermissionDenied,
            Some("speechPaymentRequired"),
        ),
        (403, StudioErrorCode::PermissionDenied, None),
        (429, StudioErrorCode::Overloaded, None),
    ] {
        let error = speech_request_error(&ToolsError::HttpStatus {
            status,
            message: "private provider response".into(),
            observed: None,
        });
        let failure = error.downcast_ref::<StudioError>().unwrap();
        assert_eq!(failure.code, code);
        assert_eq!(failure.reason(), reason);
        assert!(!format!("{failure:?}").contains("private provider response"));
    }
}

#[test]
fn provider_errors_never_expose_message_or_cause() {
    let sensitive = "synthetic response with key query and submitted text";
    let error = speech_request_error(&ToolsError::HttpStatus {
        status: 403,
        message: sensitive.into(),
        observed: None,
    });
    assert!(error.to_string().contains("denied access"));
    assert!(!format!("{error:?}").contains(sensitive));
    assert!(error.chain().nth(1).is_none());
}
