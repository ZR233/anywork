use any_agent::context::{AgentMessageKind, ContextContent, ContextSnapshot, ContextSource};
use serde_json::Value;

pub fn program_receipts(context: &ContextSnapshot) -> Vec<(&str, Value)> {
    context
        .records
        .iter()
        .filter_map(|record| match &record.source {
            ContextSource::ToolResult { call_id, tool_id } if tool_id == "run_code" => {
                let [ContextContent::Text { text }] = record.content.as_slice() else {
                    panic!("expected one submission receipt: {record:?}");
                };
                let receipt: Value = serde_json::from_str(text).unwrap();
                if receipt.get("id").is_some() {
                    assert!(record.tool_data.is_absent());
                }
                Some((call_id.as_str(), receipt))
            }
            _ => None,
        })
        .collect()
}

#[derive(Debug)]
pub struct ProgramReport<'a> {
    pub source_id: &'a str,
    pub event: Value,
    pub content: &'a [ContextContent],
}

pub fn program_reports(context: &ContextSnapshot) -> Vec<ProgramReport<'_>> {
    context
        .records
        .iter()
        .filter_map(|record| {
            let ContextSource::AgentMessage {
                source_id,
                purpose: AgentMessageKind::Report,
            } = &record.source
            else {
                return None;
            };
            let Some((ContextContent::Text { text }, content)) = record.content.split_first()
            else {
                return None;
            };
            let event: Value = serde_json::from_str(text).ok()?;
            (event["event"] == "task_completed" && event["kind"] == "program").then_some(
                ProgramReport {
                    source_id,
                    event,
                    content,
                },
            )
        })
        .collect()
}
