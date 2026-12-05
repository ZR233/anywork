use std::collections::BTreeSet;

use super::{body::decode_business_head_raw, *};

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PayloadValidationProbe {
    #[serde(default)]
    meta: Option<PayloadMetaProbe>,
    #[serde(default)]
    bodies: Vec<HistoryBodyManifestEntry>,
    #[serde(default)]
    data_ref: Option<HistoryEventBodyRef>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PayloadMetaProbe {
    #[serde(default)]
    wait: Option<HistoryWaitHead>,
}

pub(super) fn event(event: &HistoryEvent) -> Result<usize> {
    if event.seq != 0 {
        return Err(HistoryError::InvalidEvent(
            "caller must not assign event sequence".into(),
        ));
    }
    if event.payload_schema == body::LEGACY_EVENT_SCHEMA {
        return Err(HistoryError::InvalidEvent(
            "legacy product event requires explicit maintenance".into(),
        ));
    }
    validate_common(event)
}

pub(super) fn validate_common(event: &HistoryEvent) -> Result<usize> {
    if event.event_id.is_empty() {
        return Err(HistoryError::InvalidEvent(
            "event_id must not be empty".into(),
        ));
    }
    if event.kind.as_str().is_empty() {
        return Err(HistoryError::InvalidEvent(
            "event kind must not be empty".into(),
        ));
    }
    if event.payload_schema.is_empty() {
        return Err(HistoryError::InvalidEvent(
            "payload_schema must not be empty".into(),
        ));
    }
    if event.payload_schema == EVENT_SCHEMA {
        validate_product_envelope(event)?;
    } else {
        let parsed: serde_json::Value =
            serde_json::from_str(&event.payload_json).map_err(|error| {
                HistoryError::InvalidEvent(format!("payload_json is not valid JSON: {error}"))
            })?;
        if !parsed.is_object() {
            return Err(HistoryError::InvalidEvent(
                "payload_json must be a JSON object".into(),
            ));
        }
    }

    match (event.row_scope, &event.row_key) {
        (Some(scope), Some(row_key)) => {
            if event.timeline_role != HistoryTimelineRole::Hidden {
                return Err(HistoryError::InvalidEvent(
                    "business anchor row must use timeline_role = hidden".into(),
                ));
            }
            if row_key.is_empty() {
                return Err(HistoryError::InvalidEvent(
                    "row_key must not be empty".into(),
                ));
            }
            let head = decode_business_head_raw(scope, &event.payload_json)?;
            match (&head, scope) {
                (HistoryBusinessRowHead::Turn(turn), HistoryBusinessRowScope::Turn) => {
                    if row_key != &format!("turn:{}", turn.turn_id)
                        || event.turn_id.as_deref() != Some(turn.turn_id.as_str())
                    {
                        return Err(HistoryError::InvalidEvent(
                            "turn business row identity differs from turn_id or row_key".into(),
                        ));
                    }
                }
                (HistoryBusinessRowHead::Source(src), HistoryBusinessRowScope::Source) => {
                    let expected = format!("source:{}", serde_json::to_string(&src.source)?);
                    if row_key != &expected || event.source.as_ref() != Some(&src.source) {
                        return Err(HistoryError::InvalidEvent(
                            "source business row identity differs from source or row_key".into(),
                        ));
                    }
                }
                (HistoryBusinessRowHead::Cost(cost), HistoryBusinessRowScope::Cost) => {
                    if row_key != &cost.row_key()? || cost.currency.is_empty() {
                        return Err(HistoryError::InvalidEvent(
                            "cost business row identity differs or currency is empty".into(),
                        ));
                    }
                }
                (HistoryBusinessRowHead::Accounting(_), HistoryBusinessRowScope::Accounting) => {
                    if row_key != "accounting:session" {
                        return Err(HistoryError::InvalidEvent(
                            "accounting row must use accounting:session row_key".into(),
                        ));
                    }
                }
                _ => {
                    return Err(HistoryError::InvalidEvent(
                        "business row head scope mismatch".into(),
                    ));
                }
            }
        }
        (None, None) => {
            if event.is_anchor {
                return Err(HistoryError::InvalidEvent(
                    "is_anchor requires row_scope and row_key".into(),
                ));
            }
        }
        _ => {
            return Err(HistoryError::InvalidEvent(
                "row_scope and row_key must both be set or both be absent".into(),
            ));
        }
    }

    if let Some(original) = &event.original {
        if original.query_class.is_empty() {
            return Err(HistoryError::InvalidEvent(
                "original query_class must not be empty".into(),
            ));
        }
        if let Some(tool) = &original.tool_name
            && event.tool_name.as_deref() != Some(tool.as_str())
        {
            return Err(HistoryError::InvalidEvent(
                "original tool_name differs from indexed tool_name".into(),
            ));
        }
    }

    let mut body_ids = BTreeSet::new();
    let mut body_keys = BTreeSet::new();
    let mut retained_bytes = event.event_id.len()
        + event.kind.as_str().len()
        + event.payload_schema.len()
        + event.payload_json.len()
        + 256;
    for body in &event.bodies {
        if body.body_id.is_empty() || body.body_key.is_empty() {
            return Err(HistoryError::InvalidEvent(
                "body_id and body_key must not be empty".into(),
            ));
        }
        if body.role.as_str().is_empty() {
            return Err(HistoryError::InvalidEvent(
                "body role must not be empty".into(),
            ));
        }
        if !body_ids.insert(body.body_id.as_str()) || !body_keys.insert(body.body_key.as_str()) {
            return Err(HistoryError::InvalidEvent(
                "duplicate body_id or body_key in event".into(),
            ));
        }
        retained_bytes = retained_bytes
            .saturating_add(body.body_id.len())
            .saturating_add(body.body_key.len())
            .saturating_add(body.bytes.len())
            .saturating_add(128);
    }
    Ok(retained_bytes)
}

fn product_envelope(event: &HistoryEvent) -> Result<EventPayloadEnvelope> {
    serde_json::from_str(&event.payload_json)
        .map_err(|error| HistoryError::InvalidEvent(format!("invalid product envelope: {error}")))
}

fn validate_product_envelope(event: &HistoryEvent) -> Result<()> {
    if event.payload_json.len() > HEAD_MAX_BYTES {
        return Err(HistoryError::InvalidEvent(
            "product envelope exceeds its root budget".into(),
        ));
    }
    let envelope = product_envelope(event)?;
    let meta = &envelope.meta;
    if meta.entity_id.is_empty()
        || event.entity_id.as_deref() != Some(meta.entity_id.as_str())
        || meta.tool.as_ref().is_some_and(|tool| {
            tool.call_id.is_empty() || event.call_id.as_deref() != Some(tool.call_id.as_str())
        })
        || envelope.contract.is_empty()
        || envelope.item_type.is_empty()
    {
        return Err(HistoryError::InvalidEvent(
            "product envelope identity differs from its indexes".into(),
        ));
    }
    if event.timeline_role == HistoryTimelineRole::Work && envelope.head.is_none() {
        return Err(HistoryError::InvalidEvent(
            "work event lacks a public head".into(),
        ));
    }
    if let Some(preview) = envelope
        .head
        .as_ref()
        .and_then(|head| head.preview.as_ref())
        && serde_json::to_vec(preview)?.len() > body::EVENT_PREVIEW_MAX_BYTES
    {
        return Err(HistoryError::InvalidEvent(
            "product preview exceeds its byte budget".into(),
        ));
    }
    let data = envelope
        .data_content()
        .map_err(|error| HistoryError::InvalidEvent(error.to_string()))?;
    let stored_data = event.bodies.iter().find(|body| body.body_key == EVENT_DATA);
    match (data, stored_data) {
        (EventData::Ref(reference), Some(body))
            if reference.owner_event_id == event.event_id
                && reference.body_key == EVENT_DATA
                && reference.body_id == body.body_id
                && reference.byte_start == 0
                && reference.byte_length == body.bytes.len() as u64
                && body.role.as_str() == EVENT_DATA
                && body.media_type.as_deref() == Some("application/json") => {}
        (EventData::Inline(_), None) => {}
        _ => {
            return Err(HistoryError::InvalidEvent(
                "invalid product Data reference or reserved key".into(),
            ));
        }
    }
    let mut keys = BTreeSet::new();
    for entry in &envelope.bodies {
        if !valid_manifest_entry(entry)
            || !keys.insert(&entry.key)
            || (envelope.content_catalog.is_some() && body::is_public_manifest_entry(entry))
        {
            return Err(HistoryError::InvalidEvent(
                "invalid or duplicate logical content".into(),
            ));
        }
    }
    let mut links = 0usize;
    let mut public = 0usize;
    for stored in &event.bodies {
        if body::is_named_content_key(&stored.body_key) {
            public += 1;
            if matches!(stored.role.as_str(), EVENT_DATA | body::CONTENT_LINK) {
                return Err(HistoryError::InvalidEvent(
                    "invalid reserved role for user content".into(),
                ));
            }
        } else if stored.body_key != EVENT_DATA
            && stored.body_key != crate::studio::storage::tool_task::BODY_KEY
        {
            if stored.role.as_str() != body::CONTENT_LINK {
                return Err(HistoryError::InvalidEvent(
                    "reserved key requires a logical content link".into(),
                ));
            }
            links += 1;
        }
    }
    if !match envelope.content_catalog {
        None => links == 0,
        Some(ContentCatalog::Bodies) => links == 0 && public > 0,
        Some(ContentCatalog::Links) => links > 0,
    } {
        return Err(HistoryError::InvalidEvent(
            "product content directory layout differs from its declaration".into(),
        ));
    }
    Ok(())
}

pub(super) fn valid_manifest_entry(entry: &super::HistoryBodyManifestEntry) -> bool {
    !entry.key.is_empty()
        && !entry.role.is_empty()
        && (body::is_public_manifest_entry(entry)
            || (entry.key == crate::studio::storage::tool_task::BODY_KEY
                && entry
                    .reference
                    .as_ref()
                    .is_none_or(|reference| reference.body_key == entry.key)))
        && !matches!(entry.role.as_str(), EVENT_DATA | body::CONTENT_LINK)
        && match (&entry.inline_text, &entry.reference) {
            (Some(text), None) => text.len() as u64 == entry.byte_length,
            (None, Some(reference)) => {
                !reference.database_id.is_empty()
                    && !reference.owner_event_id.is_empty()
                    && !reference.body_id.is_empty()
                    && !reference.body_key.is_empty()
                    && reference.byte_start == 0
                    && reference.byte_length == entry.byte_length
            }
            _ => false,
        }
}

pub(super) fn query(query: &HistoryEventsQuery) -> Result<()> {
    match query {
        HistoryEventsQuery::AllEvents | HistoryEventsQuery::TextOriginals => Ok(()),
        HistoryEventsQuery::Entity { entity_id } if !entity_id.is_empty() => Ok(()),
        HistoryEventsQuery::Turn { turn_id } if !turn_id.is_empty() => Ok(()),
        HistoryEventsQuery::Source { .. } => Ok(()),
        HistoryEventsQuery::Call { call_id } if !call_id.is_empty() => Ok(()),
        HistoryEventsQuery::Originals { scope } => {
            if scope
                .parent_id
                .as_ref()
                .is_some_and(|parent| parent.as_str().is_empty())
            {
                return Err(HistoryError::InvalidDemand(
                    "empty parent scope identity".into(),
                ));
            }
            Ok(())
        }
        _ => Err(HistoryError::InvalidDemand(
            "empty history query identity".into(),
        )),
    }
}

pub(super) fn references(event: &HistoryEvent) -> Result<(Vec<String>, Vec<HistoryEventBodyRef>)> {
    let mut events = Vec::new();
    let mut bodies = Vec::new();
    if let Some(scope) = event.row_scope
        && let Ok(head) = decode_business_head_raw(scope, &event.payload_json)
    {
        match head {
            HistoryBusinessRowHead::Turn(head) => {
                if let Some(id) = head.detail_event_id {
                    events.push(id);
                }
            }
            HistoryBusinessRowHead::Source(head) => {
                if let Some(id) = head.detail_event_id {
                    events.push(id);
                }
            }
            HistoryBusinessRowHead::Cost(head) => {
                if let Some(id) = head.detail_event_id {
                    events.push(id);
                }
            }
            HistoryBusinessRowHead::Accounting(head) => {
                if let Some(id) = head.detail_event_id {
                    events.push(id);
                }
            }
        }
    }
    let probe = serde_json::from_str::<PayloadValidationProbe>(&event.payload_json);
    if event.payload_schema == EVENT_SCHEMA
        && let Err(error) = &probe
    {
        return Err(HistoryError::InvalidEvent(format!(
            "invalid product references: {error}"
        )));
    }
    if let Ok(probe) = probe {
        bodies.extend(probe.data_ref);
        for entry in probe.bodies {
            if let Some(reference) = entry.reference {
                bodies.push(reference);
            }
        }
        if let Some(HistoryWaitHead::Deferred { presentation, .. }) =
            probe.meta.and_then(|meta| meta.wait)
        {
            bodies.push(presentation);
        }
    }
    if event.payload_schema == EVENT_SCHEMA {
        for link in event
            .bodies
            .iter()
            .filter(|body| body.role.as_str() == body::CONTENT_LINK)
        {
            if link.media_type.as_deref() != Some("application/json") {
                return Err(HistoryError::InvalidEvent(
                    "logical content link requires JSON media type".into(),
                ));
            }
            let entry = body::decode_catalog_link(&link.bytes, &link.body_key)
                .map_err(|error| HistoryError::InvalidEvent(error.to_string()))?;
            bodies.extend(entry.reference);
        }
    }
    Ok((events, bodies))
}
