mod auxiliary_identity;
mod http_lifecycle;
mod model_content_available;
mod model_live_progress;
mod protocol_wire;
mod websocket_recovery;

use pl_provider_fixture::{Protocol, Reply, RequestMatch, Step};
use serde_json::{Value, json};

fn program_completion_step(protocol: Protocol, output: &str, step: usize, reply: Reply) -> Step {
    // A continuation can omit the call itself. Check the whole header and its
    // association with the call's running receipt in the trace, independent of key order.
    let suffix = if protocol == Protocol::Chat {
        format!("}}\n{output}")
    } else {
        "}".into()
    };
    Step {
        protocol,
        request: RequestMatch::PromptIdentity {
            prefix: r#"{"event":"task_completed","id":"task:"#.into(),
            suffix,
            step,
        },
        reply,
        optional: false,
    }
}

fn assert_program_completion(body: &Value, call_id: &str, output: &str) {
    let items = body
        .get("input")
        .or_else(|| body.get("messages"))
        .and_then(Value::as_array)
        .expect("provider request has a conversation");
    let receipts: Vec<_> = items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            if item["type"] == "function_call_output" && item["call_id"] == call_id {
                Some((index, &item["output"]))
            } else if item["role"] == "tool" && item["tool_call_id"] == call_id {
                Some((index, &item["content"]))
            } else {
                None
            }
        })
        .collect();
    let [(index, receipt)] = receipts.as_slice() else {
        panic!("expected exactly one running receipt for {call_id}: {items:?}");
    };
    let receipt: Value =
        serde_json::from_str(&pl_provider_fixture::responses_output_text(receipt).unwrap())
            .unwrap();
    let task_id = receipt["id"].as_str().expect("receipt has a task identity");
    assert!(
        task_id.starts_with("task:") && task_id.ends_with(&format!(":{call_id}")),
        "receipt identity {task_id} must belong to {call_id}"
    );
    assert_eq!(receipt, json!({"id": task_id, "status": "running"}));

    let reports: Vec<_> = items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            if item["role"] != "user" {
                return None;
            }
            let text = pl_provider_fixture::responses_output_text(&item["content"])?;
            let (header, content) = text.split_once('\n').unwrap_or((&text, ""));
            let header: Value = serde_json::from_str(header).ok()?;
            (header["event"] == "task_completed" && header["id"] == task_id)
                .then(|| (index, header, content.to_owned()))
        })
        .collect();
    let [(report_index, header, content)] = reports.as_slice() else {
        panic!("expected exactly one completion for {task_id}: {items:?}");
    };
    assert!(report_index > index, "completion must follow its receipt");
    assert_eq!(
        *header,
        json!({
            "event": "task_completed", "id": task_id, "kind": "program",
            "status": "succeeded", "resultRef": task_id, "preview": output,
        })
    );
    assert_eq!(content, output);
}
