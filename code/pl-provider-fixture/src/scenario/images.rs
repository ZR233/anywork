use crate::{
    PromptImage, ToolImage, call_tool_name, is_output_for, pending_programs,
    program_terminal_message, responses_output_text, running_task_id, successful_program_output,
    text_part, user_text,
};
use base64::Engine as _;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(crate) fn plan_decision_matches(body: &Value, call_id: &str, revise: bool) -> bool {
    let Some(payload) = successful_program_output(body, call_id)
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
    else {
        return false;
    };
    if !payload["operationId"]
        .as_str()
        .is_some_and(|id| !id.trim().is_empty())
    {
        return false;
    }
    let Some(answers) = payload
        .pointer("/answers/plan_confirmation/answers")
        .and_then(Value::as_array)
    else {
        return false;
    };
    if revise {
        answers.iter().all(Value::is_string)
            && !answers.iter().any(|answer| answer == "Approve")
            && answers
                .iter()
                .any(|answer| answer.as_str().is_some_and(|text| !text.trim().is_empty()))
    } else {
        answers.as_slice() == [json!("Approve")]
    }
}

pub(crate) fn prompt_identity_matches(actual: Option<&str>, prefix: &str, suffix: &str) -> bool {
    actual
        .and_then(|text| text.strip_prefix(prefix))
        .and_then(|text| text.strip_suffix(suffix))
        .is_some_and(|identity| !identity.is_empty())
}

pub(crate) fn prompt_images_match(
    body: &Value,
    text: Option<&str>,
    images: &[PromptImage],
) -> bool {
    if body.get("stream") != Some(&Value::Bool(true))
        || images.is_empty()
        || text.is_some_and(str::is_empty)
    {
        return false;
    }
    let Some(content) = body["input"]
        .as_array()
        .and_then(|items| {
            items.iter().rev().find(|item| {
                item["role"] == "user"
                    && !user_text(item).is_some_and(|text| text.starts_with("[当前宿主事实："))
            })
        })
        .and_then(|item| item["content"].as_array())
    else {
        return false;
    };
    // Count only this input, never images from earlier inputs or tool results.
    // Production retains each filename as its own text part immediately before
    // the image. Match that actual structure, not an invented captionless wire.
    let prefix = usize::from(text.is_some());
    content.len() == images.len() * 2 + prefix
        && text.is_none_or(|text| content[0]["type"] == "input_text" && content[0]["text"] == text)
        && content[prefix..]
            .as_chunks::<2>()
            .0
            .iter()
            .zip(images)
            .all(|(parts, image)| {
                parts[0]["type"] == "input_text"
                    && parts[0]["text"] == format!("Attachment: {}", image.filename)
                    && png_image_matches(&parts[1], &image.png_sha256)
            })
}

pub(crate) fn png_image_matches(part: &Value, digest: &str) -> bool {
    part["type"] == "input_image"
        && part["image_url"]
            .as_str()
            .and_then(|url| url.strip_prefix("data:image/png;base64,"))
            .and_then(|encoded| {
                base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .ok()
            })
            .is_some_and(|bytes| {
                bytes.starts_with(b"\x89PNG\r\n\x1a\n")
                    && hex::encode(Sha256::digest(&bytes)) == digest
            })
}

pub(crate) fn tool_images_match(
    body: &Value,
    images: &[ToolImage],
    outputs: &[(String, String)],
) -> bool {
    tool_images_pending(body, images, outputs).is_some_and(|pending| pending.is_empty())
}

/// A running receipt is not an image result. Immediate media and task-owned
/// completion media both retain their real call and original PNG identity.
pub(crate) fn tool_images_pending(
    body: &Value,
    images: &[ToolImage],
    outputs: &[(String, String)],
) -> Option<Vec<String>> {
    let items = body["input"].as_array()?;
    if images.is_empty() {
        return None;
    }
    let pending_outputs = pending_programs(body, outputs)?;
    let last_user = items.iter().rposition(|item| item["role"] == "user")?;
    let mut last_user_verified = false;
    let mut verified_deliveries = Vec::new();
    for (id, _) in outputs {
        if let Some((delivery, _)) = program_terminal_message(body, id) {
            let index = items.iter().position(|item| std::ptr::eq(item, delivery))?;
            last_user_verified |= index == last_user;
            verified_deliveries.push(index);
        }
    }
    let mut pending = Vec::new();
    let mut previous_result = None;
    let mut previous_media = None;
    let mut immediate_media = Vec::new();
    for image in images {
        let mut results = items
            .iter()
            .enumerate()
            .filter(|(_, item)| is_output_for(item, &image.call_id));
        let (position, result) = results.next()?;
        if results.next().is_some() || previous_result.is_some_and(|before| position <= before) {
            return None;
        }
        previous_result = Some(position);
        let output = responses_output_text(&result["output"])?;
        let selected_receipt = image_receipt_matches(&output, &image.png_sha256);
        if call_tool_name(body, &image.call_id) != Some("run_code")
            && (output.is_empty() || selected_receipt)
        {
            let label = format!(
                "Image from view_image call {}: pl.studio.resource:{}",
                image.call_id, image.png_sha256
            );
            let mut found = None;
            for (message_index, item) in items.iter().enumerate() {
                if item["role"] != "user" {
                    continue;
                }
                let Some(parts) = item["content"].as_array() else {
                    continue;
                };
                for (part_index, pair) in parts.windows(2).enumerate() {
                    if pair[0]["type"] == "input_text" && pair[0]["text"] == label {
                        if found.is_some() || !png_image_matches(&pair[1], &image.png_sha256) {
                            return None;
                        }
                        found = Some((message_index, part_index));
                    }
                }
            }
            let position = found?;
            if position.0 <= previous_result?
                || previous_media.is_some_and(|before| position <= before)
            {
                return None;
            }
            previous_media = Some(position);
            immediate_media.push(position);
        } else {
            let task_id = running_task_id(body, &image.call_id)?;
            let Some((delivery, event)) = program_terminal_message(body, &image.call_id) else {
                pending.push(task_id);
                continue;
            };
            let delivery_index = items.iter().position(|item| std::ptr::eq(item, delivery))?;
            let parts = delivery["content"].as_array()?;
            if delivery_index <= position
                || event.status != "succeeded"
                || parts.len() != 3
                || !text_part(&parts[1])
                    .is_some_and(|text| program_image_receipt_matches(text, &image.png_sha256))
                || !png_image_matches(&parts[2], &image.png_sha256)
            {
                return None;
            }
            last_user_verified |= delivery_index == last_user;
            verified_deliveries.push(delivery_index);
        }
    }
    for &(message_index, part_index) in &immediate_media {
        let expected_pairs = immediate_media
            .iter()
            .filter(|(index, _)| *index == message_index)
            .count();
        if part_index % 2 != 0
            || items[message_index]["content"].as_array()?.len() != expected_pairs * 2
        {
            return None;
        }
        last_user_verified |= message_index == last_user;
        verified_deliveries.push(message_index);
    }
    pending.extend(pending_outputs);
    let last_result = previous_result?;
    if items.iter().enumerate().any(|(index, item)| {
        index > last_result && item["role"] == "user" && !verified_deliveries.contains(&index)
    }) {
        return None;
    }
    // Old media cannot complete this step after an unrelated new input.
    // Before a first delivery, the original input precedes the tool receipts.
    if !last_user_verified && (pending.is_empty() || last_user > last_result) {
        return None;
    }
    Some(pending)
}

pub(crate) fn program_image_receipt_matches(text: &str, digest: &str) -> bool {
    serde_json::from_str::<Value>(text)
        .ok()
        .is_some_and(|receipt| {
            receipt["resource"]["contentDigest"] == format!("sha256:{digest}")
                && receipt["modelWidth"].as_u64().is_some_and(|size| size > 0)
                && receipt["modelHeight"].as_u64().is_some_and(|size| size > 0)
        })
}

pub(crate) fn image_receipt_matches(text: &str, digest: &str) -> bool {
    serde_json::from_str::<Value>(text)
        .ok()
        .is_some_and(|receipt| {
            receipt["original"]["contentDigest"].as_str()
                == Some(format!("sha256:{digest}").as_str())
        })
}
