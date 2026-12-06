//! Write-ahead projection of known tool fields into the public event envelope.
use any_agent::{context::ResourceReference, thread::ToolDelivery};
use anyhow::Result;
use serde_json::{Map, Value, json};

use crate::resource_store::{
    EVENT_BYTES, FileResourceStore, LEAF_BYTES, RESOURCE_ID_PREFIX, ResourceContentRef,
    spill_oversized_json_leaves,
};

const PREVIEW_BYTES: usize = 32 * 1024;
const TOOL_DATA_MEDIA_TYPE: &str = "application/json";

pub(crate) fn publish_event_resources(
    resources: &FileResourceStore,
    name: &str,
    payload: &mut Value,
    delivery: Option<&ToolDelivery>,
) -> Result<()> {
    let fields = payload
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("event is not a JSON object"))?;
    // Only this projection may issue this reference. Provider JSON remains nested.
    fields.remove("toolDataRef");
    let output_data = delivery.and_then(|delivery| delivery.output.data());
    let details = delivery
        .filter(|delivery| delivery.tool_id == name)
        .and_then(|delivery| delivery.output.details());
    let artifact_data = fields
        .get("outputArtifacts")
        .and_then(Value::as_array)
        .and_then(|parts| parts.iter().find_map(|part| part.get("toolData")))
        .cloned();
    let output_data = output_data.or(artifact_data.as_ref());
    let arguments = fields
        .get("arguments")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let args = arguments
        .as_deref()
        .and_then(|args| serde_json::from_str::<Value>(args).ok())
        .unwrap_or_default();
    match name {
        "exec" | "exec_command" => {
            if let Some(command) = args["command"].as_str().or_else(|| args.as_str()) {
                fields.insert("command".into(), json!(command));
                fields.remove("arguments");
            }
            fields.entry("command").or_insert(Value::Null);
            let data_fields = fields.get("data").unwrap_or(&Value::Null);
            let execution = &data_fields["execution"];
            let cwd = execution
                .get("resolvedCwd")
                .or_else(|| args.get("cwd"))
                .cloned()
                .unwrap_or(Value::Null);
            let domain = output_data
                .and_then(|value| value.get("domain"))
                .or_else(|| execution.get("domain"))
                .or_else(|| args.get("domain"))
                .cloned()
                .unwrap_or(Value::Null);
            let data = output_data.unwrap_or(&Value::Null);
            let command = details
                .and_then(|details| details.get("command"))
                .unwrap_or(&Value::Null);
            let exit_code = command
                .get("exitCode")
                .or_else(|| data.get("code"))
                .or_else(|| fields.get("exitCode"))
                .or_else(|| data_fields.pointer("/state/output/exitCode"))
                .cloned()
                .unwrap_or(Value::Null);
            fields.insert("cwd".into(), cwd);
            fields.insert("domain".into(), domain);
            fields.insert("exitCode".into(), exit_code);
            fields.insert(
                "signal".into(),
                command.get("signal").unwrap_or(&data["signal"]).clone(),
            );
            fields.insert(
                "timedOut".into(),
                json!(
                    data["status"] == "timed_out"
                        || fields.get("head").and_then(|head| head.get("status"))
                            == Some(&json!("timedOut"))
                ),
            );
            fields.insert("durationMs".into(), data["elapsedMs"].clone());
            for (source, target) in [
                ("stdoutResource", "stdoutRef"),
                ("stderrResource", "stderrRef"),
            ] {
                if let Some(value) = command.get(source).filter(|value| !value.is_null()) {
                    let reference: ResourceReference = serde_json::from_value(value.clone())?;
                    if reference.byte_len() != 0 {
                        fields.insert(
                            target.into(),
                            serde_json::to_value(ResourceContentRef::from(&reference))?,
                        );
                    }
                }
            }
            for key in ["captureStatus", "archiveStatus"] {
                if let Some(value) = command.get(key) {
                    fields.insert(key.into(), value.clone());
                }
            }
            remove_tool_data(fields);
            if let Some(text) = fields.get("result").and_then(Value::as_str) {
                fields.insert(
                    "result".into(),
                    json!(&text[..text.floor_char_boundary(PREVIEW_BYTES)]),
                );
            }
        }
        "apply_patch" => {
            if let Some(arguments) = arguments.as_deref() {
                let patch = args.as_str().unwrap_or(arguments);
                put_ref(
                    fields,
                    "patchRef",
                    patch.as_bytes(),
                    "text/plain",
                    resources,
                )?;
                fields.remove("arguments");
            }
            if let Some(files) = output_data.and_then(|data| data["files"].as_array()) {
                // These are labels, not producer-supplied resource references.
                let files = files
                    .iter()
                    .map(|file| {
                        Value::Object(
                            file.as_object()
                                .into_iter()
                                .flatten()
                                .filter(|(_, value)| !value.is_object() && !value.is_array())
                                .map(|(key, value)| (key.clone(), value.clone()))
                                .collect(),
                        )
                    })
                    .collect();
                fields.insert("files".into(), Value::Array(files));
            } else if !fields.contains_key("files") {
                let files = pl_tool::workspace_file::saved_patch_files(
                    arguments
                        .as_deref()
                        .map(|raw| args.as_str().unwrap_or(raw))
                        .unwrap_or_default(),
                    output_data,
                )?;
                fields.insert("files".into(), Value::Array(files));
            }
            remove_tool_data(fields);
        }
        "run_code" => {
            fields.insert("language".into(), json!("lua"));
            let status = fields
                .get("head")
                .and_then(|head| head.get("status"))
                .cloned()
                .unwrap_or(Value::Null);
            fields.insert("status".into(), status);
            if let Some(arguments) = arguments.as_deref() {
                let code = args.as_str().unwrap_or(arguments);
                put_ref(fields, "codeRef", code.as_bytes(), "text/plain", resources)?;
                fields.remove("arguments");
            }
            if let Some(output) = output_data
                .and_then(|data| data["output"].as_str())
                .or_else(|| fields.get("result").and_then(Value::as_str))
            {
                let output = output.as_bytes().to_vec();
                put_ref(fields, "outputRef", &output, "text/plain", resources)?;
            }
            if let Some(error) = output_data
                .and_then(|data| data.get("error"))
                .and_then(Value::as_str)
            {
                fields.insert("error".into(), json!(error));
            }
            fields.remove("result");
            remove_tool_data(fields);
        }
        "read_session_note"
        | "search_session_note"
        | "write_session_note"
        | "apply_session_note_patch" => {
            fields.insert("path".into(), json!("session-note.md"));
            let data = output_data.unwrap_or(&Value::Null);
            let content = match name {
                "read_session_note" => data["text"]
                    .as_str()
                    .map(|text| (text.as_bytes().to_vec(), "text/plain")),
                "search_session_note" => data["matches"]
                    .as_array()
                    .filter(|items| !items.is_empty())
                    .map(|items| serde_json::to_vec(items).map(|bytes| (bytes, "application/json")))
                    .transpose()?,
                "write_session_note" => args["content"]
                    .as_str()
                    .map(|text| (text.as_bytes().to_vec(), "text/plain")),
                _ => args["patch"]
                    .as_str()
                    .map(|text| (text.as_bytes().to_vec(), "text/plain")),
            };
            if let Some((bytes, mime)) = content {
                put_ref(fields, "contentRef", &bytes, mime, resources)?;
            }
            if let (Some(start), Some(end)) = (data["startLine"].as_u64(), data["endLine"].as_u64())
            {
                fields.insert(
                    "lineRange".into(),
                    json!({"startLine": start, "endLine": end}),
                );
            }
            for key in [
                "totalLines",
                "totalBytes",
                "revision",
                "contentHash",
                "status",
                "count",
                "nextCursor",
                "nextStartLine",
                "query",
            ] {
                if let Some(value) = data.get(key) {
                    fields.insert(key.into(), value.clone());
                }
            }
            if delivery.is_some() || output_data.is_some() {
                fields.remove("arguments");
                fields.remove("result");
                remove_tool_data(fields);
            }
        }
        "show_files" => {
            let receipt = pl_tool::file_display::saved_file_display_receipt(details)?
                .map(serde_json::to_value)
                .transpose()?
                .or_else(|| {
                    fields
                        .get("outputArtifacts")
                        .and_then(Value::as_array)
                        .and_then(|parts| parts.iter().find_map(|part| part.get("fileDisplay")))
                        .cloned()
                });
            if let Some(mut receipt) = receipt {
                normalize_file_display_resources(&mut receipt)?;
                if let Some(files) = receipt.get("files") {
                    fields.insert("files".into(), files.clone());
                }
                if let Some(caption) = receipt.get("caption") {
                    fields.insert("caption".into(), caption.clone());
                }
                fields.remove("outputArtifacts");
            }
        }
        _ => {
            // Open producer data can never issue a reference, even if its shape matches one.
            if let Some(data) = output_data {
                fields.insert("toolData".into(), data.clone());
            }
        }
    }
    // Legacy drafts can carry the value in an artifact wrapper. Keep at most
    // the one canonical value, never let the leaf spiller visit that wrapper.
    if let Some(data) = artifact_data {
        if name == "show_files" && !fields.contains_key("files") {
            fields.entry("toolData").or_insert(data);
        }
        remove_tool_data(fields);
    }
    normalize_output_artifact_resources(fields)?;
    prepare_typed_metadata(fields, resources)?;
    if let Some(data) = fields.get("toolData") {
        let bytes = serde_json::to_vec(data)?;
        let oversized = bytes.len() > LEAF_BYTES
            || (serde_json::to_vec(fields)?.len() > EVENT_BYTES
                && bytes.len() > tool_data_ref_overhead(bytes.len())?);
        if oversized {
            put_ref(
                fields,
                "toolDataRef",
                &bytes,
                TOOL_DATA_MEDIA_TYPE,
                resources,
            )?;
            fields.remove("toolData");
        }
    }
    spill_oversized_json_leaves(payload, resources)?;
    Ok(())
}

fn tool_data_ref_overhead(bytes: usize) -> Result<usize> {
    let encoded = serde_json::to_vec(&ResourceContentRef {
        resource_id: RESOURCE_ID_PREFIX.into(),
        bytes: bytes as u64,
        media_type: TOOL_DATA_MEDIA_TYPE.into(),
    })?;
    // The ID has a fixed-width SHA-256 hex suffix; the replacement key adds "Ref".
    Ok(encoded.len() + 64 + "Ref".len())
}

fn put_ref(
    fields: &mut Map<String, Value>,
    key: &str,
    bytes: &[u8],
    mime: &str,
    resources: &FileResourceStore,
) -> Result<()> {
    if let Some(reference) = resources.store_bytes_if_non_empty(bytes, mime)? {
        fields.insert(key.into(), serde_json::to_value(reference)?);
    }
    Ok(())
}

fn remove_tool_data(fields: &mut Map<String, Value>) {
    if let Some(Value::Array(artifacts)) = fields.get_mut("outputArtifacts") {
        artifacts.retain(|artifact| artifact.get("toolData").is_none());
        if artifacts.is_empty() {
            fields.remove("outputArtifacts");
        }
    }
}

fn normalize_resource(value: &mut Value) -> Result<()> {
    if value["id"]
        .as_str()
        .is_some_and(|id| id.starts_with(crate::resource_store::RESOURCE_ID_PREFIX))
        && value.get("contentDigest").is_some()
        && value.get("byteLen").is_some()
    {
        let resource: ResourceReference = serde_json::from_value(value.clone())?;
        let reference = ResourceContentRef::from(&resource);
        anyhow::ensure!(
            reference.to_resource_reference()? == resource,
            "Studio resource digest differs from its ID"
        );
        *value = serde_json::to_value(reference)?;
    }
    Ok(())
}

fn normalize_file_display_resources(receipt: &mut Value) -> Result<()> {
    if let Some(files) = receipt.get_mut("files").and_then(Value::as_array_mut) {
        for file in files {
            if let Some(reference) = file.get_mut("resource") {
                normalize_resource(reference)?;
            }
        }
    }
    Ok(())
}

fn normalize_output_artifact_resources(fields: &mut Map<String, Value>) -> Result<()> {
    let streams = ["stdoutRef", "stderrRef"].map(|field| fields.get(field).cloned());
    if let Some(parts) = fields
        .get_mut("outputArtifacts")
        .and_then(Value::as_array_mut)
    {
        for part in &mut *parts {
            normalize_resource(part)?;
            if let Some(receipt) = part.get_mut("fileDisplay") {
                normalize_file_display_resources(receipt)?;
            }
        }
        parts.retain(|part| !streams.iter().flatten().any(|stream| stream == part));
        if parts.is_empty() {
            fields.remove("outputArtifacts");
        }
    }
    Ok(())
}

/// Typed heads cannot contain leaf replacement objects at fields declared as scalar strings.
fn prepare_typed_metadata(
    fields: &mut Map<String, Value>,
    resources: &FileResourceStore,
) -> Result<()> {
    if let Some(meta) = fields.get_mut("meta").and_then(Value::as_object_mut) {
        if let Some(wait) = meta.get_mut("wait")
            && wait["kind"] == "inline"
            && serde_json::to_vec(&wait["presentation"])?.len() > 32 * 1024
        {
            use crate::history::{HistoryWaitHead, HistoryWaitIntentHead};
            use crate::{ThreadWaitIntent, ThreadWaitPresentation};
            let presentation: ThreadWaitPresentation =
                serde_json::from_value(wait["presentation"].clone())?;
            let intent = match presentation.intent() {
                ThreadWaitIntent::Events {
                    targets,
                    timeout_ms,
                } => HistoryWaitIntentHead::Events {
                    target_count: targets.len() as u64,
                    timeout_ms: *timeout_ms,
                },
                ThreadWaitIntent::Timer { duration_ms } => HistoryWaitIntentHead::Timer {
                    duration_ms: *duration_ms,
                },
            };
            let reference = resources
                .store_bytes_if_non_empty(&serde_json::to_vec(&presentation)?, "application/json")?
                .ok_or_else(|| anyhow::anyhow!("serialized wait presentation was empty"))?;
            *wait = serde_json::to_value(HistoryWaitHead::Deferred {
                intent,
                state: presentation.state(),
                messages_ready: presentation.messages_ready(),
                presentation: reference,
            })?;
        }
        // The typed recovery head stays decodable; unbounded provider diagnostics are independent
        // from retry counters and have a separate resource when they would participate in spilling.
        if let Some(recovery) = meta.get_mut("modelRecovery").and_then(Value::as_object_mut)
            && let Some(failure) = recovery.get("failure")
            && serde_json::to_vec(failure)?.len() > 512
        {
            let failure = recovery
                .remove("failure")
                .expect("checked provider failure");
            put_ref(
                fields,
                "modelRecoveryFailureRef",
                &serde_json::to_vec(&failure)?,
                "application/json",
                resources,
            )?;
        }
    }
    Ok(())
}
