use serde_json::Value;

use super::{
    event::{
        decode_business_head_raw, decode_product_payload, is_resource_candidate,
        visit_product_resource_slots,
    },
    *,
};

pub(super) fn event(event: &HistoryEvent) -> Result<usize> {
    if event.seq != 0 {
        return Err(HistoryError::InvalidEvent(
            "caller must not assign event sequence".into(),
        ));
    }
    if matches!(
        event.payload_schema.as_str(),
        "anywork.event/1" | "anywork.event/2"
    ) {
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
    let parsed: Value = serde_json::from_str(&event.payload_json).map_err(|error| {
        HistoryError::InvalidEvent(format!("payload_json is not valid JSON: {error}"))
    })?;
    if !parsed.is_object() {
        return Err(HistoryError::InvalidEvent(
            "payload_json must be a JSON object".into(),
        ));
    }
    if ["bodies", "dataRef", "contentCatalog"]
        .iter()
        .any(|key| parsed.get(*key).is_some())
    {
        return Err(HistoryError::InvalidEvent(
            "legacy body fields are not accepted".into(),
        ));
    }
    if event.payload_schema == EVENT_SCHEMA {
        visit_product_resource_slots(&parsed, true, |_, value| validate_resource_ref(value))?;
        validate_product_envelope(event)?;
    } else {
        validate_business_resource_slots(event, &parsed)?;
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

    Ok(event.event_id.len()
        + event.kind.as_str().len()
        + event.payload_schema.len()
        + event.payload_json.len()
        + 256)
}

fn validate_resource_ref(value: &Value) -> Result<()> {
    let reference =
        <pl_studio_storage::resource_store::ResourceReference as serde::Deserialize>::deserialize(
            value,
        )
        .map_err(|error| {
            HistoryError::InvalidEvent(format!("invalid resource reference: {error}"))
        })?;
    reference
        .validate()
        .map_err(|error| HistoryError::InvalidEvent(error.to_string()))?;
    validate_resource_id(reference.id())
}

fn validate_resource_id(id: &str) -> Result<()> {
    pl_studio_storage::resource_store::resource_key(id).map_err(|error| {
        HistoryError::InvalidEvent(format!("invalid resource reference: {error}"))
    })?;
    Ok(())
}

fn validate_business_resource_slots(event: &HistoryEvent, value: &Value) -> Result<()> {
    let slots: &[&str] = match (event.payload_schema.as_str(), &event.kind) {
        ("anywork.business/1", HistoryEventKind::RetainedResourceRecorded) => {
            let id = event.entity_id.as_deref().unwrap_or_default();
            validate_resource_id(id)?;
            &["/resource", "/captureRepair"]
        }
        (
            "anywork.business/1",
            HistoryEventKind::ParentReportRecorded | HistoryEventKind::ReviewDeliveryRecorded,
        ) => &["/deliveryRef"],
        ("anywork.business/1", HistoryEventKind::BackgroundDeliveryRecorded) => {
            &["/canonicalPayload"]
        }
        ("anywork.turn/1", _) => &["/content/turn_detail"],
        ("anywork.source/1", _) => &["/content/payload"],
        _ => &[],
    };
    for slot in slots {
        if let Some(field) = value
            .pointer(slot)
            .filter(|field| is_resource_candidate(field))
        {
            validate_resource_ref(field)?;
        }
    }
    Ok(())
}

fn validate_product_envelope(event: &HistoryEvent) -> Result<()> {
    let envelope = decode_product_payload(&event.payload_json)
        .map_err(|error| HistoryError::InvalidEvent(error.to_string()))?;
    let meta = &envelope.meta;
    if meta.entity_id.is_empty()
        || event.entity_id.as_deref() != Some(meta.entity_id.as_str())
        || meta.tool.as_ref().is_some_and(|tool| {
            tool.call_id.is_empty() || event.call_id.as_deref() != Some(tool.call_id.as_str())
        })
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
    Ok(())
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

pub(super) fn event_references(event: &HistoryEvent) -> Vec<String> {
    let mut events = Vec::new();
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
    events
}
