use crate::*;
use std::num::NonZeroUsize;
mod sidebar_profile_tests {
    use super::*;

    #[tokio::test]
    async fn sidebar_profile_accepts_all_five_streams_in_order() -> Result<()> {
        let fixture = FixtureServer::start(sidebar_profile_script()).await?;
        let client = reqwest::Client::new();
        let url = format!("{}/responses", fixture.base_url());

        for index in 1..=5 {
            let response = client
                .post(&url)
                .json(&json!({
                    "stream": true,
                    "input": [{"role": "user", "content": format!("Sidebar profile agent {index}")}]
                }))
                .send()
                .await?;
            response.error_for_status()?;
        }

        assert_eq!(fixture.finish().await?.len(), 5);
        Ok(())
    }
}

mod timeline_history_20k_tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn read_profile_seed_has_200_required_zero_delay_turns_and_20000_distinct_texts() {
        let script = gui_timeline_read_profile_seed_script();
        let required: Vec<_> = script.iter().filter(|step| !step.optional).collect();
        assert_eq!(required.len(), 200);
        assert_eq!(script.len(), 200 * 3 + 199);
        for (index, step) in script.iter().enumerate() {
            assert_eq!(step.protocol, Protocol::ResponsesHttp);
            let RequestMatch::Prompt { step, .. } = &step.request else {
                panic!("expected strict prompt");
            };
            assert_eq!(*step, index);
        }
        let mut identities = HashSet::new();
        let mut text_items = 0;
        for (index, step) in required.iter().enumerate() {
            let batch = index + 1;
            let RequestMatch::Prompt { text, .. } = &step.request else {
                unreachable!();
            };
            assert_eq!(text, &gui_timeline_read_profile_seed_prompt(batch));
            let Reply::PacedEvents {
                initial_delay_ms,
                step_millis,
                events,
            } = &step.reply
            else {
                panic!("expected independent paced text events");
            };
            assert_eq!((*initial_delay_ms, *step_millis), (0, 0));
            assert_eq!(events.len(), 100 * 3 + 2);
            let response_id = events[0]["response"]["id"].as_str().unwrap();
            assert!(identities.insert(response_id.to_owned()));
            assert_eq!(events.last().unwrap()["response"]["id"], response_id);
            for (ordinal, triplet) in events[1..events.len() - 1]
                .as_chunks::<3>()
                .0
                .iter()
                .enumerate()
            {
                let [added, delta, done] = triplet;
                for event in triplet {
                    assert_eq!(event["output_index"], ordinal);
                }
                let item = &done["item"];
                assert_eq!(item["phase"], "final_answer");
                let text = item["content"][0]["text"].as_str().unwrap();
                assert_eq!(text.len(), 32);
                assert_eq!(text, GUI_TIMELINE_HISTORY_20K_TEXT);
                assert_eq!(delta["delta"], text);
                let item_id = item["id"].as_str().unwrap();
                let part_id = item["content"][0]["id"].as_str().unwrap();
                assert_eq!(added["item"]["id"], item_id);
                assert_eq!(delta["item_id"], item_id);
                assert!(identities.insert(item_id.to_owned()));
                assert!(identities.insert(part_id.to_owned()));
                text_items += 1;
            }
        }
        assert_eq!(text_items, 20_000);
        assert_eq!(text_items, GUI_TIMELINE_READ_PROFILE_MODEL_TEXT_ITEMS);
    }

    async fn read_profile_prompt(
        client: &reqwest::Client,
        fixture: &FixtureServer,
        prompt: &str,
    ) -> (StatusCode, String) {
        let response = client
            .post(format!("{}/responses", fixture.base_url()))
            .json(&json!({"stream": true, "input": [{"role": "user", "content": prompt}]}))
            .send()
            .await
            .unwrap();
        (response.status(), response.text().await.unwrap())
    }

    #[tokio::test]
    async fn read_profile_consumes_every_required_batch_with_optional_titles_and_compaction() {
        const BATCHES: usize = 3;
        const ITEMS: usize = 2;
        let client = reqwest::Client::new();
        for compact in [false, true] {
            let fixture = FixtureServer::start(read_profile_seed_script_with(BATCHES, ITEMS))
                .await
                .unwrap();
            let mut completed_items = 0;
            for batch in 1..=BATCHES {
                if compact && batch > 1 {
                    let (status, body) = read_profile_prompt(
                        &client,
                        &fixture,
                        "Preserve the finished read-profile batches.\n\n\n请根据以上完整上下文生成压缩摘要。",
                    )
                    .await;
                    assert_eq!(status, StatusCode::OK, "{body}");
                    assert!(body.contains(&format!(
                        "{} seed batches of {GUI_TIMELINE_READ_PROFILE_SEED_ITEMS} model text items completed ({} model text items)",
                        batch - 1,
                        (batch - 1) * GUI_TIMELINE_READ_PROFILE_SEED_ITEMS
                    )));
                    assert!(!body.contains("-item-"));
                }
                let prompt = gui_timeline_read_profile_seed_prompt(batch);
                // Exercise both normal title positions, including the first turn.
                if batch % 2 == 1 {
                    let (status, body) =
                        read_profile_prompt(&client, &fixture, &session_title_prompt(&prompt))
                            .await;
                    assert_eq!(status, StatusCode::OK, "{body}");
                    assert!(body.contains("Fixture Session"));
                }
                let (status, body) = read_profile_prompt(&client, &fixture, &prompt).await;
                assert_eq!(status, StatusCode::OK, "batch {batch}: {body}");
                let done = body
                    .lines()
                    .filter_map(|line| line.strip_prefix("data: "))
                    .filter(|data| *data != "[DONE]")
                    .map(|data| serde_json::from_str::<Value>(data).unwrap())
                    .filter(|event| event["type"] == "response.output_item.done")
                    .count();
                assert_eq!(done, ITEMS, "batch {batch}");
                completed_items += done;
                if batch % 2 == 0 {
                    let (status, body) =
                        read_profile_prompt(&client, &fixture, &session_title_prompt(&prompt))
                            .await;
                    assert_eq!(status, StatusCode::OK, "{body}");
                    assert!(body.contains("Fixture Session"));
                }
            }
            assert_eq!(completed_items, BATCHES * ITEMS);
            let requests = fixture.finish().await.unwrap();
            assert_eq!(
                requests.len(),
                BATCHES * 2 + if compact { BATCHES - 1 } else { 0 }
            );
            assert!(requests.iter().all(|request| request.accepted));
        }
    }

    #[tokio::test]
    async fn read_profile_rejects_early_repeated_or_inexact_compaction_and_missing_batches() {
        let fixture = FixtureServer::start(read_profile_seed_script_with(3, 1))
            .await
            .unwrap();
        let client = reqwest::Client::new();
        let compact = "Preserve profile history.\n\n\n请根据以上完整上下文生成压缩摘要。";
        assert_eq!(
            read_profile_prompt(&client, &fixture, compact).await.0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            read_profile_prompt(&client, &fixture, &gui_timeline_read_profile_seed_prompt(1))
                .await
                .0,
            StatusCode::OK
        );
        // The exact last prompt is required; a marker elsewhere is insufficient.
        assert_eq!(
            read_profile_prompt(&client, &fixture, &format!("{compact}\nUnrelated request."))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            read_profile_prompt(&client, &fixture, compact).await.0,
            StatusCode::OK
        );
        assert_eq!(
            read_profile_prompt(&client, &fixture, compact).await.0,
            StatusCode::BAD_REQUEST
        );
        let report = fixture.shutdown().await.unwrap();
        assert!(!report.remaining_optional, "199 required turns remain");
        assert_eq!(
            report
                .requests
                .iter()
                .filter(|request| !request.accepted)
                .count(),
            3
        );
        assert!(report.verify().is_err());
    }

    #[tokio::test]
    async fn seed_batches_finish_with_and_without_text_compaction() {
        const BATCHES: usize = 3;
        const ITEMS: usize = 2;
        let client = reqwest::Client::new();
        for compact in [false, true] {
            let fixture = FixtureServer::start(timeline_history_seed_script_with(BATCHES, ITEMS))
                .await
                .unwrap();
            for batch in 1..=BATCHES {
                if compact && batch > 1 {
                    // Synthetic instructions exercise the production prefix/suffix shape
                    // without copying the private production prompt or captured input.
                    let response = client
                        .post(format!("{}/responses", fixture.base_url()))
                        .json(&json!({
                            "stream": true,
                            "input": [
                                {
                                    "role": "user",
                                    "content": gui_timeline_history_20k_seed_prompt(batch - 1)
                                },
                                {
                                    "role": "assistant",
                                    "content": GUI_TIMELINE_HISTORY_20K_TEXT
                                },
                                {
                                    "role": "user",
                                    "content": concat!(
                                        "Summarize the completed timeline batches and preserve ",
                                        "the remaining task for the next explicit batch prompt.",
                                        "\n\n\n请根据以上完整上下文生成压缩摘要。"
                                    )
                                }
                            ]
                        }))
                        .send()
                        .await
                        .unwrap();
                    assert_eq!(response.status(), StatusCode::OK, "batch {batch}");
                    let body = response.text().await.unwrap();
                    assert!(
                        body.contains(&format!("timeline-history-20k-seed-{batch:02}-compaction")),
                        "{body}"
                    );
                    assert!(!body.contains("-item-"));
                    assert!(!fixture.live_status().remaining_optional);
                }
                let response = client
                    .post(format!("{}/responses", fixture.base_url()))
                    .json(&json!({
                        "stream": true,
                        "input": [{
                            "role": "user",
                            "content": gui_timeline_history_20k_seed_prompt(batch)
                        }]
                    }))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(
                    response.status(),
                    StatusCode::OK,
                    "batch {batch}, compact={compact}"
                );
                let body = response.text().await.unwrap();
                assert!(body.contains(&format!("timeline-history-20k-seed-{batch:02}-response")));
                let completed_items = body
                    .lines()
                    .filter_map(|line| line.strip_prefix("data: "))
                    .filter(|data| *data != "[DONE]")
                    .map(|data| serde_json::from_str::<Value>(data).unwrap())
                    .filter(|event| event["type"] == "response.output_item.done")
                    .count();
                assert_eq!(completed_items, ITEMS);
            }
            assert!(fixture.live_status().remaining_optional);
            let requests = fixture.finish().await.unwrap();
            assert_eq!(
                requests.len(),
                BATCHES + if compact { BATCHES - 1 } else { 0 }
            );
            assert!(requests.iter().all(|request| request.accepted));
        }
    }

    #[tokio::test]
    async fn invalid_compaction_requests_still_fail_verification_after_all_seed_batches() {
        const BATCHES: usize = 3;
        let fixture = FixtureServer::start(timeline_history_seed_script_with(BATCHES, 2))
            .await
            .unwrap();
        let client = reqwest::Client::new();
        let compaction = json!({
            "stream": true,
            "input": [{
                "role": "user",
                "content": concat!(
                    "Preserve completed timeline history for the next batch.",
                    "\n\n\n请根据以上完整上下文生成压缩摘要。"
                )
            }]
        });
        for batch in 1..=BATCHES {
            if batch <= 2 {
                let response = client
                    .post(format!("{}/responses", fixture.base_url()))
                    .json(&compaction)
                    .send()
                    .await
                    .unwrap();
                let expected = if batch == 1 {
                    StatusCode::BAD_REQUEST
                } else {
                    StatusCode::OK
                };
                assert_eq!(response.status(), expected);
                let body = response.text().await.unwrap();
                if batch == 1 {
                    assert!(body.contains("fixture_mismatch"));
                } else {
                    assert!(body.contains("timeline-history-20k-seed-02-compaction"));
                    for invalid in [
                        compaction.clone(),
                        json!({
                            "stream": true,
                            "input": [{
                                "role": "user",
                                "content": "请根据以上完整上下文生成压缩摘要。\nUnrelated request."
                            }]
                        }),
                    ] {
                        let response = client
                            .post(format!("{}/responses", fixture.base_url()))
                            .json(&invalid)
                            .send()
                            .await
                            .unwrap();
                        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
                        assert!(response.text().await.unwrap().contains("fixture_mismatch"));
                    }
                }
            }
            let response = client
                .post(format!("{}/responses", fixture.base_url()))
                .json(&json!({
                    "stream": true,
                    "input": [{
                        "role": "user",
                        "content": gui_timeline_history_20k_seed_prompt(batch)
                    }]
                }))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "batch {batch}");
            assert!(
                response
                    .text()
                    .await
                    .unwrap()
                    .contains(&format!("timeline-history-20k-seed-{batch:02}-response"))
            );
        }
        let report = fixture.shutdown().await.unwrap();
        assert!(report.remaining_optional);
        assert_eq!(
            report
                .requests
                .iter()
                .filter(|request| !request.accepted)
                .count(),
            3
        );
        assert!(
            report
                .verify()
                .unwrap_err()
                .to_string()
                .contains("3 rejected")
        );
    }

    #[tokio::test]
    async fn omitting_accepted_bodies_preserves_duplicate_detection_and_rejection_evidence() {
        let step = |index| {
            Step::prompt(
                Protocol::ResponsesHttp,
                "same",
                index,
                Reply::Sse(responses_text("ok", "id", "fixture-model")),
            )
        };
        let fixture = FixtureServer::start_with_options(
            vec![step(0), step(1).optional()],
            FixtureOptions {
                omit_accepted_bodies: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let client = reqwest::Client::new();
        assert_eq!(
            read_profile_prompt(&client, &fixture, "same").await.0,
            StatusCode::OK
        );
        assert_eq!(
            read_profile_prompt(&client, &fixture, "same").await.0,
            StatusCode::BAD_REQUEST
        );
        let report = fixture.shutdown().await.unwrap();
        assert_eq!(report.consumed_steps, 1);
        assert_eq!(report.requests.len(), 2);
        assert!(report.requests[0].accepted && report.requests[0].body.is_null());
        assert!(!report.requests[1].accepted);
        assert_eq!(prompt(&report.requests[1].body), Some("same"));
        assert!(report.verify().is_err());
    }

    #[tokio::test]
    async fn large_history_request_capacity_is_explicit_and_still_bounded() {
        assert_eq!(
            GUI_TIMELINE_HISTORY_20K_REQUEST_BODY_BYTES.get(),
            16 * 1024 * 1024
        );
        let client = reqwest::Client::new();
        let body = json!({"padding": "a".repeat(1024 * 1024)});
        let ordinary = FixtureServer::start(Vec::new()).await.unwrap();
        let response = client
            .post(format!("{}/responses", ordinary.base_url()))
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert!(
            ordinary
                .finish()
                .await
                .unwrap_err()
                .to_string()
                .contains("payload_too_large")
        );

        let custom_limit = NonZeroUsize::new(2 * 1024 * 1024).expect("2 MiB is nonzero");
        let large = FixtureServer::start_with_options(
            vec![Step::exact(
                Protocol::ResponsesHttp,
                body.clone(),
                Reply::Sse(responses_text("ok", "large-request", "fixture-model")),
            )],
            FixtureOptions {
                request_body_limit: Some(custom_limit),
                ..FixtureOptions::default()
            },
        )
        .await
        .unwrap();
        let response = client
            .post(format!("{}/responses", large.base_url()))
            .body(vec![b' '; custom_limit.get() + 1])
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        let response = client
            .post(format!("{}/responses", large.base_url()))
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.text().await.unwrap().contains("large-request"));
        let report = large.shutdown().await.unwrap();
        assert_eq!(report.consumed_steps, 1);
        assert!(
            report
                .verify()
                .unwrap_err()
                .to_string()
                .contains("payload_too_large")
        );
    }

    fn paced_events(step: &Step) -> (&[Value], u64) {
        match &step.reply {
            Reply::PacedEvents {
                events,
                step_millis,
                ..
            } => (events, *step_millis),
            reply => panic!("expected paced events, got {reply:?}"),
        }
    }

    #[test]
    fn cumulative_history_script_has_exact_batches_items_and_unique_identities() {
        let script = gui_timeline_history_20k_script();
        let compactions: HashSet<_> = script
            .iter()
            .enumerate()
            .filter_map(|(index, step)| {
                let RequestMatch::Prompt {
                    text,
                    step: request_step,
                } = &step.request
                else {
                    panic!("expected prompt request");
                };
                assert_eq!(*request_step, index);
                if text != "请根据以上完整上下文生成压缩摘要。" {
                    return None;
                }
                assert!(step.optional);
                let Reply::Sse(events) = &step.reply else {
                    panic!("expected text compaction SSE");
                };
                Some(events[0]["response"]["id"].as_str().unwrap().to_owned())
            })
            .collect();
        let expected_compactions: HashSet<_> = (2..=GUI_TIMELINE_HISTORY_20K_SEED_BATCHES)
            .map(|batch| format!("timeline-history-20k-seed-{batch:02}-compaction"))
            .chain(
                (1..=GUI_TIMELINE_HISTORY_20K_GROWTH_BATCHES)
                    .map(|batch| format!("timeline-history-20k-growth-{batch:02}-compaction")),
            )
            .collect();
        assert_eq!(compactions, expected_compactions);
        let required: Vec<&Step> = script.iter().filter(|step| !step.optional).collect();
        assert_eq!(
            required.len(),
            GUI_TIMELINE_HISTORY_20K_SEED_BATCHES + 1 + GUI_TIMELINE_HISTORY_20K_GROWTH_BATCHES
        );
        assert_eq!(GUI_TIMELINE_HISTORY_20K_TEXT.len(), 32);

        let mut identities = HashSet::new();
        let mut completed_text_items = 0usize;
        for (index, step) in required.iter().enumerate() {
            let (events, step_millis) = paced_events(step);
            let (phase, batch, expected_items, expected_step_millis) =
                if index < GUI_TIMELINE_HISTORY_20K_SEED_BATCHES {
                    ("seed", index + 1, GUI_TIMELINE_HISTORY_20K_SEED_ITEMS, 0)
                } else if index == GUI_TIMELINE_HISTORY_20K_SEED_BATCHES {
                    ("switch", 1, 1, 0)
                } else {
                    (
                        "growth",
                        index - GUI_TIMELINE_HISTORY_20K_SEED_BATCHES,
                        GUI_TIMELINE_HISTORY_20K_GROWTH_ITEMS,
                        GUI_TIMELINE_HISTORY_20K_GROWTH_STEP_MILLIS,
                    )
                };
            assert_eq!(step_millis, expected_step_millis);
            assert_eq!(events.len(), expected_items * 3 + 2);
            let done: Vec<&Value> = events
                .iter()
                .filter(|event| event["type"] == "response.output_item.done")
                .collect();
            assert_eq!(done.len(), expected_items);
            for (ordinal, event) in done.into_iter().enumerate() {
                let item = &event["item"];
                assert_eq!(item["phase"], "final_answer");
                assert_eq!(item["content"][0]["text"], GUI_TIMELINE_HISTORY_20K_TEXT);
                let id = item["id"].as_str().expect("completed item id");
                assert_eq!(
                    id,
                    format!("timeline-history-20k-{phase}-{batch:02}-item-{ordinal:04}")
                );
                assert!(identities.insert(id.to_owned()), "duplicate item id {id}");
                completed_text_items += 1;
            }
        }
        assert_eq!(
            completed_text_items,
            GUI_TIMELINE_HISTORY_20K_SEED_BATCHES * GUI_TIMELINE_HISTORY_20K_SEED_ITEMS
                + 1
                + GUI_TIMELINE_HISTORY_20K_GROWTH_BATCHES * GUI_TIMELINE_HISTORY_20K_GROWTH_ITEMS
        );
    }

    #[test]
    fn existing_timeline_history_keeps_2000_items_and_128k_reference_payload() {
        let script = gui_timeline_history_script();
        assert_eq!(script.len(), 4);
        assert_eq!(GUI_TIMELINE_HISTORY_ITEMS, 2_000);
        assert_eq!(GUI_STREAMING_OUTPUT_REFERENCE_TOKENS, 128_000);
        let (events, step_millis) = paced_events(&script[1]);
        assert_eq!(step_millis, 1);
        assert_eq!(
            events
                .iter()
                .filter(|event| event["type"] == "response.output_item.done")
                .count(),
            GUI_TIMELINE_HISTORY_ITEMS
        );
        assert_eq!(
            events
                .last()
                .and_then(|event| { event["response"]["usage"]["output_tokens"].as_u64() }),
            Some(GUI_STREAMING_OUTPUT_REFERENCE_TOKENS as u64)
        );
    }
}

mod agent_report_tests {
    use super::*;

    #[tokio::test]
    async fn agent_report_matcher_accepts_turn_report_and_rejects_plain_or_compaction_prompts() {
        let step = Step::agent_report(
            Protocol::ResponsesHttp,
            "child finished",
            0,
            Reply::Sse(responses_text("noted", "resp-report", "fixture-model")),
        );
        let fixture = FixtureServer::start(vec![step]).await.unwrap();
        let client = reqwest::Client::new();
        let url = format!("{}/responses", fixture.base_url());

        let plain = client
            .post(&url)
            .json(&json!({
                "model": "fixture-model",
                "stream": true,
                "input": [{"role": "user", "content": "child finished"}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(plain.status(), reqwest::StatusCode::BAD_REQUEST);

        let report_context = concat!(
            "[child_report] childId=child-1 outcome=completed contentState=complete\n",
            "reportRef=exact\nrunRef=one\nturnId=turn-1 status=completed\n",
            "history: read_agent_session target=child-1 turnId=turn-1\n\nchild finished",
        );
        let compaction = client
            .post(&url)
            .json(&json!({
                "model": "fixture-model",
                "stream": true,
                "input": [
                    {"role": "user", "content": report_context},
                    {"role": "user", "content": "你负责将当前对话压缩为可交接给下一轮模型的上下文摘要。"}
                ]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(compaction.status(), reqwest::StatusCode::BAD_REQUEST);

        let valid = client
            .post(&url)
            .json(&json!({
                "model": "fixture-model",
                "stream": true,
                "input": [
                    {"role": "user", "content": report_context},
                    {"role": "user", "content": "[当前宿主事实：workspace=/tmp]"}
                ]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(valid.status(), reqwest::StatusCode::OK);
        let _body = valid.text().await.unwrap();

        let err = fixture.finish().await.unwrap_err().to_string();
        assert!(
            err.contains("1 accepted") && err.contains("2 rejected (0 owned, 2 unexpected)"),
            "unexpected report: {err}"
        );
    }
}
