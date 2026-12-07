use std::sync::Arc;

use any_agent::{
    model::presentation::{PresentationPart, presentation_item_id, presentation_prefix},
    model::{
        ModelConnectionReasonKind, ModelProgress, ModelProgressSender, ModelRecoveryMeta,
        ModelRecoveryPhase, ModelTextChannel, ObservedItemKind, ObservedPart, ObservedPartIdentity,
        ObservedPartKind, ProviderPartIdentity,
    },
};

fn part(text: &str) -> ObservedPart {
    ObservedPart::new(ObservedPartIdentity::Provider(ProviderPartIdentity {
        item_id: Arc::from("same-provider-id"),
        output_index: Some(0),
        item_kind: ObservedItemKind::Text(ModelTextChannel::Final),
        part: ObservedPartKind::OutputText,
        content_index: 0,
    }))
    .authorized(text)
}

#[test]
fn latest_snapshot_retains_failed_boundary_and_shared_content_for_a_slow_observer() {
    let sender = ModelProgressSender::detached(1024);
    sender.edit_parts(|parts| parts.push(part("failed body")));
    sender.charge_output(11).unwrap();
    let held = sender.latest();
    sender
        .stage_recovery_with_meta(
            5,
            1,
            Arc::from("connection interrupted"),
            None,
            ModelRecoveryPhase::Repairing,
            ModelRecoveryMeta {
                transport: Some("ws".into()),
                fallback_transport: Some("http".into()),
                reason_kind: Some(ModelConnectionReasonKind::ConnectionReset),
                started_at_ms: Some(1_700_000_000_000),
                retry_after_ms: Some(1_500),
            },
        )
        .unwrap();
    let repairing = sender.latest();
    assert_eq!(repairing.observation().generation, 0);
    assert_eq!(repairing.observation().failed.len(), 1);
    let recovery = repairing.observation().recovery.as_ref().unwrap();
    assert_eq!(recovery.phase, ModelRecoveryPhase::Repairing);
    assert_eq!(recovery.transport.as_deref(), Some("ws"));
    assert_eq!(recovery.fallback_transport.as_deref(), Some("http"));
    assert_eq!(
        recovery.reason_kind,
        Some(ModelConnectionReasonKind::ConnectionReset)
    );
    assert_eq!(recovery.started_at_ms, Some(1_700_000_000_000));
    assert_eq!(recovery.message.as_deref(), Some("connection interrupted"));
    assert_eq!(recovery.retry_after_ms, Some(1_500));
    sender.finish_recovery(ModelRecoveryPhase::Waiting);
    assert_eq!(sender.latest().observation().generation, 0);
    assert_eq!(sender.latest().observation().failed.len(), 1);
    sender.start_recovery_send();
    sender.start_recovery_send();
    assert_eq!(sender.latest().observation().generation, 1);
    sender.edit_parts(|parts| parts.push(part("successful body")));
    sender.charge_output(26).unwrap();
    sender.finish_recovery(ModelRecoveryPhase::Recovered);
    let latest = sender.latest();
    assert_eq!(latest.observation().generation, 1);
    assert_eq!(latest.observation().failed.len(), 1);
    let failed = &latest.observation().failed[0];
    assert_eq!(failed.parts[0].text(), "failed body");
    assert!(Arc::ptr_eq(
        held.parts()[0].content(),
        failed.parts[0].content()
    ));
    assert_eq!(latest.parts()[0].text(), "successful body");
    assert_eq!(held.parts()[0].text(), "failed body");
    assert_eq!(
        sender.charged_output(),
        26,
        "retry must not reset the shared quota"
    );
    assert_eq!(
        latest.observation().recovery.as_ref().unwrap().phase,
        ModelRecoveryPhase::Recovered
    );
    let stored: ModelProgress =
        serde_json::from_str(&serde_json::to_string(&latest).unwrap()).unwrap();
    assert_eq!(
        stored.observation().failed[0].parts[0].text(),
        "failed body"
    );
}

#[test]
fn preparation_retries_share_the_budget_without_creating_inference_generations() {
    let sender = ModelProgressSender::detached(1024);
    for retry in 1..=2 {
        sender
            .stage_preparation_recovery(
                5,
                retry,
                Arc::from("upload rejected"),
                None,
                ModelRecoveryPhase::Waiting,
            )
            .unwrap();
    }
    sender.start_recovery_send();
    assert_eq!(sender.latest().observation().generation, 0);
    sender.edit_parts(|parts| parts.push(part("first inference")));
    sender
        .stage_recovery(
            5,
            3,
            Arc::from("file reference expired"),
            None,
            ModelRecoveryPhase::Repairing,
        )
        .unwrap();
    sender
        .stage_preparation_recovery(
            5,
            4,
            Arc::from("replacement upload rejected"),
            None,
            ModelRecoveryPhase::Waiting,
        )
        .unwrap();
    assert_eq!(sender.latest().observation().generation, 0);
    sender.start_recovery_send();
    let latest = sender.latest();
    let observation = latest.observation();
    assert_eq!(observation.generation, 1);
    assert_eq!(observation.recovery.as_ref().unwrap().retry, 4);
    assert_eq!(observation.failed.len(), 4);
    let original = &observation.failed[2];
    assert!(!original.preparation);
    assert_eq!(original.parts[0].text(), "first inference");
    for index in [0, 1, 3] {
        let preparation = &observation.failed[index];
        assert!(preparation.preparation);
        assert!(preparation.parts.is_empty());
    }
}

#[test]
fn exhausted_observation_policy_never_discards_an_earlier_boundary() {
    let sender = ModelProgressSender::detached(1024);
    for generation in 0..5 {
        sender.edit_parts(|parts| parts.push(part(&format!("generation {generation}"))));
        sender.begin_recovery(5, Arc::from("retry")).unwrap();
    }
    sender.edit_parts(|parts| parts.push(part("last body")));
    assert!(
        sender
            .begin_recovery(5, Arc::from("cannot reset budget"))
            .is_err()
    );
    let latest = sender.latest();
    assert_eq!(latest.observation().failed.len(), 5);
    assert_eq!(latest.observation().generation, 5);
    assert_eq!(latest.parts()[0].text(), "last body");
    assert_eq!(
        latest.observation().failed[0].parts[0].text(),
        "generation 0"
    );
}

#[test]
fn old_v2_observations_default_to_original_generation_and_original_display_identity() {
    let original = ModelProgress::new(7, vec![part("old saved body")]);
    let mut encoded = serde_json::to_value(original).unwrap();
    encoded.as_object_mut().unwrap().remove("observation");
    let old: ModelProgress = serde_json::from_value(encoded).unwrap();
    assert_eq!(old.observation().generation, 0);
    assert!(old.observation().failed.is_empty());
    assert!(old.observation().recovery.is_none());
    assert_eq!(old.parts()[0].text(), "old saved body");
    let part = Some(PresentationPart::OutputText(0));
    assert_eq!(
        presentation_item_id("attempt", 0, "same-provider-id", part),
        "model:7:attempt:presentation:item:16:same-provider-id:text:0"
    );
    let next = presentation_item_id("attempt", 1, "same-provider-id", part);
    assert_ne!(
        next,
        presentation_item_id("attempt", 0, "same-provider-id", part)
    );
    assert!(next.starts_with(&presentation_prefix("attempt")));
}

#[test]
fn live_usage_is_typed_monotonic_and_not_persisted() {
    let sender = ModelProgressSender::detached(1024);
    sender.publish(ModelProgress::live("turn-1", "attempt-1"));
    sender.observe_usage(Some(12), Some(100));
    sender.observe_response_millis(8);
    let first = sender.latest();
    let usage = first.usage_observation().unwrap();
    assert_eq!(usage.turn_id, "turn-1");
    assert_eq!(usage.attempt_id, "attempt-1");
    assert_eq!(usage.completion_tokens, Some(12));
    assert_eq!(usage.latest_context_tokens, Some(100));
    assert_eq!(usage.response_millis, Some(8));
    assert_eq!(usage.observation_sequence, 2);

    // Unknown or smaller later reports cannot erase a confirmed live value.
    sender.observe_usage(None, Some(90));
    sender.observe_usage(Some(7), None);
    sender.observe_response_millis(4);
    assert_eq!(sender.latest().usage_observation(), Some(usage));

    let encoded = serde_json::to_value(&first).unwrap();
    assert!(
        !encoded.as_object().unwrap().contains_key("usage"),
        "live usage must not cross a durable boundary"
    );
    let restored: ModelProgress = serde_json::from_value(encoded).unwrap();
    assert!(restored.usage_observation().is_none());
}

#[test]
fn recovery_clears_the_abandoned_generation_usage_and_restarts_its_clock() {
    let sender = ModelProgressSender::detached(1024);
    sender.publish(ModelProgress::live("turn-1", "attempt-1"));
    sender.observe_usage(Some(40), Some(900));
    sender.observe_response_millis(30_000);
    let abandoned = sender.latest();
    let abandoned_usage = abandoned.usage_observation().unwrap().clone();
    assert_eq!(abandoned_usage.response_millis, Some(30_000));

    sender
        .begin_recovery(3, Arc::from("connection interrupted"))
        .unwrap();
    let retried = sender.latest();
    let usage = retried.usage_observation().unwrap();
    assert_eq!(
        usage.completion_tokens, None,
        "the abandoned generation's output must not count for the retry"
    );
    assert_eq!(
        usage.response_millis, None,
        "the abandoned generation's clock must not cap the retry"
    );
    assert!(
        usage.observation_sequence > abandoned_usage.observation_sequence,
        "the observation sequence stays monotonic across generations"
    );
    assert!(retried.version() > abandoned.version());

    // 新代次从自己的起点重新计时：小于旧代次高水位的值必须被接受。
    sender.observe_response_millis(250);
    sender.observe_usage(Some(3), Some(120));
    let fresh = sender.latest();
    let usage = fresh.usage_observation().unwrap();
    assert_eq!(usage.response_millis, Some(250));
    assert_eq!(usage.completion_tokens, Some(3));
    assert_eq!(usage.latest_context_tokens, Some(120));
}

#[test]
fn closing_the_live_usage_withdraws_the_pair_and_refuses_later_observations() {
    let sender = ModelProgressSender::detached(1024);
    sender.publish(ModelProgress::live("turn-1", "attempt-1"));
    sender.edit_parts(|parts| parts.push(part("observed body")));
    sender.observe_usage(Some(12), Some(100));
    sender.observe_response_millis(900);
    let paired = sender.latest();
    let paired_usage = paired.usage_observation().unwrap();
    assert_eq!(paired_usage.completion_tokens, Some(12));
    assert_eq!(paired_usage.response_millis, Some(900));

    sender.close_live_usage();
    let withdrawn = sender.latest();
    let usage = withdrawn.usage_observation().unwrap();
    assert_eq!(
        usage.completion_tokens, None,
        "a stopped attempt publishes no speed numerator"
    );
    assert_eq!(
        usage.response_millis, None,
        "a stopped attempt publishes no speed denominator"
    );
    assert!(
        usage.observation_sequence > paired_usage.observation_sequence,
        "the withdrawal is one observable step, not a silent edit"
    );
    assert_eq!(
        withdrawn.parts()[0].text(),
        "observed body",
        "the observed content survives the withdrawal"
    );

    // 终态时钟与在途观察都不得把已撤销的 pair 重新发布出来。
    sender.observe_response_millis(8_000);
    sender.observe_usage(Some(40), Some(900));
    let still = sender.latest();
    let usage = still.usage_observation().unwrap();
    assert_eq!(usage.response_millis, None);
    assert_eq!(usage.completion_tokens, None);
    assert_eq!(still.version(), withdrawn.version());

    // 重新发布一个全新的 live 快照不得重开闭闩：闭闩属于这个被停止的代次，只有
    // `begin_recovery` 能把下一次尝试变成新一代，因此版本与观察序号也必须继续前进。
    sender.publish(ModelProgress::live("turn-1", "attempt-1"));
    let republished = sender.latest();
    let republished_usage = republished.usage_observation().unwrap();
    assert_eq!(
        republished_usage.completion_tokens, None,
        "a republished live preview must not resurrect a stopped numerator"
    );
    assert_eq!(
        republished_usage.response_millis, None,
        "a republished live preview must not resurrect a stopped denominator"
    );
    assert!(
        republished.version() > still.version(),
        "the replacement is a new observable version, not a regression to zero"
    );
    assert!(
        republished_usage.observation_sequence > usage.observation_sequence,
        "the replacement keeps the observation sequence monotonic"
    );
    sender.observe_response_millis(7_000);
    sender.observe_usage(Some(50), Some(910));
    let still_closed = sender.latest();
    let usage = still_closed.usage_observation().unwrap();
    assert_eq!(
        usage.response_millis, None,
        "observations after a republication cannot reopen the closed generation"
    );
    assert_eq!(usage.completion_tokens, None);
    assert_eq!(still_closed.version(), republished.version());

    // 下一代会重新拥有自己的测量；撤销只作用于被停止的代次。
    sender
        .begin_recovery(3, Arc::from("connection interrupted"))
        .unwrap();
    sender.observe_response_millis(120);
    sender.observe_usage(Some(2), None);
    let retried = sender.latest();
    let usage = retried.usage_observation().unwrap();
    assert_eq!(usage.response_millis, Some(120));
    assert_eq!(usage.completion_tokens, Some(2));
}
