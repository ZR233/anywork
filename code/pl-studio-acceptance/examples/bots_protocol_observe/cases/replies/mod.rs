//! Reports Feishu delivery from the peer’s accepted messages and CardKit facts.

use super::Session;
use anyhow::Result;

/// Counts accepted formal-reply messages whose delivered content matches every
/// marker of a group.
///
/// The delivered content of one message is either its decoded `post.md` text or
/// the card entity it references, including every accepted cumulative body and
/// settings summary of that entity. That keeps "one formal reply" provable for
/// both shapes without trusting a particular send payload: the count is per
/// platform message identity, not per request.
pub(super) async fn delivered_counts(
    session: &Session,
    marker_groups: &[&[&str]],
) -> Result<(usize, Vec<usize>)> {
    use pl_provider_fixture::feishu::CallKind;

    let report = session.control()?.snapshot_report().await;
    // One platform message = one `assigned_message_id`. A retried identical
    // request is deduplicated and must neither add a message nor a marker match.
    let mut deliveries: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    for call in report.calls.iter().filter(|call| {
        call.kind == Some(CallKind::MessageSend) && call.accepted && !call.deduplicated
    }) {
        let Some(message_id) = call
            .assigned_message_id
            .as_deref()
            .filter(|message_id| !message_id.is_empty())
        else {
            continue;
        };
        let mut delivered = String::new();
        if let Some(text) = &call.md_text {
            delivered.push_str(text);
            delivered.push('\n');
        }
        if let Some(card_id) = &call.card_id {
            for entity in report
                .card_entities
                .iter()
                .filter(|entity| &entity.card_id == card_id)
            {
                delivered.push_str(&entity.content);
                delivered.push('\n');
            }
            for operation in report
                .cards
                .iter()
                .filter(|operation| &operation.card_id == card_id && operation.accepted)
            {
                if let Some(content) = &operation.content {
                    delivered.push_str(content);
                    delivered.push('\n');
                }
                if let Some(summary) = &operation.summary {
                    delivered.push_str(summary);
                    delivered.push('\n');
                }
            }
        }
        deliveries
            .entry(message_id.to_owned())
            .or_default()
            .push_str(&delivered);
    }
    let mut counts = vec![0usize; marker_groups.len()];
    for delivered in deliveries.values() {
        for (index, group) in marker_groups.iter().enumerate() {
            if group.iter().all(|marker| delivered.contains(marker)) {
                counts[index] += 1;
            }
        }
    }
    Ok((deliveries.len(), counts))
}

/// Every payload string the peer actually received or holds, for one hidden
/// marker audit over all channels and shapes.
pub(super) async fn delivered_payloads(session: &Session) -> Result<Vec<String>> {
    let report = session.control()?.snapshot_report().await;
    let mut payloads = Vec::new();
    for call in report.calls.iter() {
        if let Some(body) = &call.send_body {
            payloads.push(body.to_string());
        }
        if let Some(text) = &call.md_text {
            payloads.push(text.clone());
        }
    }
    for item in report.cards.iter() {
        if let Some(content) = &item.content {
            payloads.push(content.clone());
        }
        if let Some(summary) = &item.summary {
            payloads.push(summary.clone());
        }
    }
    for entity in report.card_entities.iter() {
        // The whole card JSON, not only the selected markdown element: headers
        // and additional elements are visible platform payloads too.
        payloads.push(entity.entity_json.clone());
        payloads.push(entity.content.clone());
    }
    Ok(payloads)
}

/// Fails when any delivered payload carries one of the hidden markers.
pub(super) async fn assert_no_hidden_markers(
    session: &Session,
    phase: &str,
    markers: &[&str],
) -> Result<()> {
    for payload in delivered_payloads(session).await? {
        let lowered = payload.to_ascii_lowercase();
        for marker in markers {
            anyhow::ensure!(
                !lowered.contains(&marker.to_ascii_lowercase()),
                "{phase} must not deliver hidden marker {marker} in any payload"
            );
        }
    }
    Ok(())
}
