//! Projects the admitted thread's runtime facts for model context construction.
use any_agent::thread::context_preparation::ContextPreparationRequest;

use super::compaction::receipt_error;

pub(super) const RESIDENT_SOURCE: &str = "studio.native.tool_sdk.resident";
pub(super) fn resident_fact(
    catalog: &[any_agent::tool::opaque::ProgramCatalogEntry],
) -> Option<any_agent::thread::RuntimeFact> {
    use any_agent::{
        context::ContextContent, thread::RuntimeFact,
        tool::documentation::render_resident_reference,
    };
    render_resident_reference(catalog).map(|text| RuntimeFact {
        source_id: RESIDENT_SOURCE.into(),
        content: vec![ContextContent::Text { text: text.into() }],
    })
}

pub(super) fn is_tool_sdk_source(source: &str) -> bool {
    source.starts_with("studio.native.tool_sdk.")
}

/// Each projection consumes only this Thread's frozen extensions, never a parent's state.
pub(super) fn current_facts(
    request: &ContextPreparationRequest,
    mode: Option<&crate::mode::RegisteredThreadMode>,
    supports_function_calling: bool,
) -> Result<Vec<any_agent::thread::RuntimeFact>, any_agent::model::ModelError> {
    use any_agent::{context::ContextContent, thread::RuntimeFact};
    let mut facts = request
        .current_facts
        .iter()
        .filter(|fact| {
            !matches!(
                fact.source_id.as_str(),
                "studio.plan" | "studio.plan.document" | "studio.workflow" | "studio.workspace"
            ) && !fact.source_id.starts_with("studio.instructions:")
                && !is_tool_sdk_source(&fact.source_id)
        })
        .cloned()
        .map(|fact| (fact.source_id.clone(), fact))
        .collect::<std::collections::BTreeMap<_, _>>();
    if supports_function_calling && let Some(fact) = resident_fact(request.program_catalog()) {
        facts.insert(fact.source_id.clone(), fact);
    }
    let mut put = |source_id: &str, content: String| {
        facts.insert(
            source_id.into(),
            RuntimeFact {
                source_id: source_id.into(),
                content: vec![ContextContent::Text {
                    text: content.into(),
                }],
            },
        );
    };
    if let Some(record) = request.extensions.get(crate::plan_tool::PLAN_EXTENSION) {
        let state = crate::plan_tool::decode_plan_state(&record.payload).map_err(receipt_error)?;
        let section =
            crate::plan_tool::plan_model_context_section(&state).map_err(receipt_error)?;
        let mut metadata: serde_json::Value =
            serde_json::from_str(&section.content).map_err(receipt_error)?;
        if let Some(document) = &state.plan.document {
            put("studio.plan.document", serde_json::to_string(&serde_json::json!({"version":document.revision,"contentHash":document.hash,"markdown":document.content})).map_err(receipt_error)?);
            if let Some(document) = metadata
                .get_mut("document")
                .and_then(serde_json::Value::as_object_mut)
            {
                document.remove("markdown");
            }
        } else {
            put(
                "studio.plan.document",
                "Previous plan document is no longer current.".into(),
            );
        }
        put(
            "studio.plan",
            serde_json::to_string(&metadata).map_err(receipt_error)?,
        );
    }
    if let Some(record) = request
        .extensions
        .get(crate::workflow_tool::WORKFLOW_EXTENSION)
    {
        let state =
            crate::workflow_tool::decode_workflow_state(&record.payload).map_err(receipt_error)?;
        if state.current_run.is_some() {
            let mode = mode.ok_or_else(|| {
                receipt_error(std::io::Error::other(
                    "current workflow Mode snapshot is unavailable",
                ))
            })?;
            let section = crate::workflow_tool::workflow_model_context_section(
                &state,
                mode.workflow_binding(),
            )
            .map_err(receipt_error)?
            .ok_or_else(|| {
                receipt_error(std::io::Error::other(
                    "current workflow state does not match its registered graph",
                ))
            })?;
            put("studio.workflow", section.content);
        }
    }
    if let Some(record) = request.extensions.get("studio.workspace") {
        put(
            "studio.workspace",
            format!("Assigned workspace:\n{}", record.payload.content()),
        );
    }
    if let Some(record) = request
        .extensions
        .get(crate::instruction::INSTRUCTIONS_EXTENSION)
    {
        let snapshot =
            crate::instruction::decode_snapshot(&record.payload).map_err(receipt_error)?;
        for record in snapshot.context_records(&request.model.thread_id) {
            if let any_agent::context::ContextSource::RuntimeFact { source_id } = record.source {
                facts.insert(
                    source_id.clone(),
                    RuntimeFact {
                        source_id,
                        content: record.content,
                    },
                );
            }
        }
    }
    Ok(facts.into_values().collect())
}

/// A project document is an observation of the active working copy. Remove superseded texts
/// from the next model request when the workspace publishes a new snapshot or a tombstone.
pub(super) fn reconcile_project_document(
    request: &mut ContextPreparationRequest,
    compaction_source: &mut any_agent::context::ContextSnapshot,
) -> bool {
    let committed = &request.committed_context.records;
    let update = latest_project_document(committed);
    for records in [
        &mut compaction_source.records,
        &mut request.model.context.records,
    ] {
        let normalized = if records.ptr_eq(committed) {
            update.clone()
        } else {
            latest_project_document(records)
        };
        if let Some(normalized) = normalized {
            *records = normalized;
        }
    }
    if let Some(records) = update {
        request.previous_usage = None;
        request.committed_context.records = records;
        true
    } else {
        false
    }
}

fn latest_project_document(
    records: &any_agent::context::ContextRecords,
) -> Option<any_agent::context::ContextRecords> {
    let is_document = |record: &any_agent::context::ContextRecord| {
        matches!(&record.source, any_agent::context::ContextSource::RuntimeFact { source_id }
            if source_id == crate::instruction::PROJECT_INSTRUCTIONS_SOURCE)
    };
    let mut count = records.iter().filter(|record| is_document(record)).count();
    if count <= 1 {
        return None;
    }
    Some(records.filtered(|record| {
        if !is_document(record) {
            return true;
        }
        count -= 1;
        count == 0
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use any_agent::context::{ContextContent, ContextRecord, ContextSource};

    #[test]
    fn project_replacement_and_deletion_remove_only_superseded_document_facts() {
        let record = |id: &str, source, content| ContextRecord {
            id: id.into(),
            turn_id: None,
            source,
            content,
            tool_calls: Vec::new(),
            tool_data: Default::default(),
        };
        let project = || ContextSource::RuntimeFact {
            source_id: crate::instruction::PROJECT_INSTRUCTIONS_SOURCE.into(),
        };
        for content in [
            vec![ContextContent::Text {
                text: "replacement rules".into(),
            }],
            Vec::new(),
        ] {
            let records = vec![
                record("instruction", ContextSource::Instruction, Vec::new()),
                record(
                    "old-project",
                    project(),
                    vec![ContextContent::Text {
                        text: "obsolete rules".into(),
                    }],
                ),
                record(
                    "user",
                    ContextSource::User,
                    vec![ContextContent::Text {
                        text: "user text mentioning obsolete rules must survive".into(),
                    }],
                ),
                record("latest-project", project(), content),
            ];
            let expected: any_agent::context::ContextRecords =
                [records[0].clone(), records[2].clone(), records[3].clone()].into();
            assert_eq!(
                latest_project_document(&records.into()),
                Some(expected.clone())
            );
            assert!(latest_project_document(&expected).is_none());
        }
    }
}
