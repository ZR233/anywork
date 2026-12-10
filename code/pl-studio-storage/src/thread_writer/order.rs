pub fn turn_id(id: &str) -> String {
    format!("turn:{}:{id}", id.len())
}

pub fn tool_id(id: &str) -> String {
    format!("tool:{}:{id}", id.len())
}

/// 已实际返回的后台启动收据与该调用最终结果使用不同的稳定身份。
pub fn tool_background_started_id(id: &str) -> String {
    format!("{}:background-started", tool_id(id))
}

/// Resolve one batch's acknowledgement evidence, including Replace for recovery. A missing or
/// ambiguous receipt remains unproven; callers must retain their existing history/error path.
pub fn background_receipts(
    effect: &any_agent::thread::ThreadEffectBatch,
) -> impl Iterator<
    Item = (
        &any_agent::thread::task::TaskRecord,
        Option<&any_agent::context::ContextRecord>,
    ),
> {
    effect.context.iter().flat_map(move |context| {
        let (revision, records) = match context {
            any_agent::thread::journal::ContextChange::Append { revision, records } => (*revision, records.as_ref()),
            any_agent::thread::journal::ContextChange::Replace(snapshot) => (snapshot.revision, snapshot.records.as_ref()),
        };
        effect.tasks.iter().filter_map(move |task| {
            let ack = task.acknowledgement.as_ref()?;
            if ack.context_revision != revision { return None; }
            let mut matches = records.iter().filter(|record| record.id == ack.record_id);
            let receipt = matches.next().filter(|record| {
                matches.next().is_none()
                    && record.turn_id.as_deref() == Some(task.turn_id.as_str())
                    && matches!(&record.source, any_agent::context::ContextSource::ToolResult { call_id, tool_id }
                        if call_id == &task.call_id && tool_id == &task.tool_id)
            });
            Some((task, receipt))
        })
    })
}
