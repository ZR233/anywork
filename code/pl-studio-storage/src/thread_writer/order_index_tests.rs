use super::*;
use crate::history_order::{ExecutionMaterialization, ExecutionOrderIndex as RuntimeOrderIndex};
use any_agent::{
    context::{ContextRecord, ContextSource},
    thread::{
        journal::ContextChange,
        task::{LifetimeOwner, TaskAcknowledgement, TaskKind, TaskRecord, TaskStatus},
    },
};

#[test]
fn fresh_background_ack_reserves_identity_without_claiming_completion() -> Result<()> {
    let process = Arc::new(AtomicU64::new(0));
    let index = RuntimeOrderIndex::new(process, 0);
    let call_id = "background-call";
    let task = TaskRecord {
        id: format!("task:{call_id}"),
        kind: TaskKind::Program,
        lifetime_owner: LifetimeOwner::Thread,
        origin_program_id: None,
        process_domain: None,
        wake_interval: None,
        started_at_ms: Some(2),
        finished_at_ms: None,
        parent_call_id: None,
        invocation: None,
        call_id: call_id.into(),
        tool_id: "run_code".into(),
        turn_id: "turn".into(),
        revision: 2,
        status: TaskStatus::Running,
        cancel_requested: false,
        external_epoch: None,
        acknowledgement: Some(TaskAcknowledgement {
            record_id: "receipt".into(),
            context_revision: 4,
        }),
        started_sequence: Some(1),
    };
    let receipt = ContextRecord {
        id: "receipt".into(),
        turn_id: Some("turn".into()),
        source: ContextSource::ToolResult {
            call_id: call_id.into(),
            tool_id: "run_code".into(),
        },
        content: vec![any_agent::context::ContextContent::Text {
            text: "accepted".into(),
        }],
        tool_calls: Vec::new(),
        tool_data: Default::default(),
    };
    let effect = any_agent::thread::ThreadEffectBatch {
        thread_id: "thread".into(),
        sequence: 2,
        committed_at: 2,
        context: Some(ContextChange::Append {
            revision: 4,
            records: Arc::from([receipt]),
        }),
        tasks: Arc::from([task]),
        ..Default::default()
    };
    index.reserve_boundaries_locked(&mut index.lock_state(), effect.sequence, 0, || {
        boundary_ids(&effect)
    })?;
    let background = super::order::tool_background_started_id(call_id);
    assert!(index.assigned(&background).is_some());
    assert!(
        !index.is_sealed(&background),
        "an ACK receipt does not claim a terminal completion"
    );
    Ok(())
}

#[test]
fn execution_index_retires_sources_and_charges_pending_until_real_confirmation() -> Result<()> {
    let process = Arc::new(AtomicU64::new(0));
    let index = RuntimeOrderIndex::new(process.clone(), 0);
    let observed = index.reserve_observed("attempt-one", "observed")?;
    assert_eq!(observed, 1);
    let reserved_bytes = index.retained_bytes();
    assert!(reserved_bytes > "observed".len() as u64);
    assert_eq!(process.load(Ordering::Acquire), reserved_bytes);
    index.retain::<()>(&Default::default(), Vec::new());
    let active_bytes = index.retained_bytes();
    assert!(active_bytes > 0 && active_bytes < reserved_bytes);
    assert_eq!(
        index.assigned("observed"),
        Some(observed),
        "an older checkpoint cannot retire a source the projection has not reached"
    );
    index.finish_source("attempt-one");
    let identities = BTreeMap::from([("observed".to_owned(), 5_u64)]);
    index.retain(&identities, Vec::new());
    assert!(
        index.retained_bytes() > 0 && index.retained_bytes() < active_bytes,
        "retained facts own the identity after source and change keys are released"
    );
    assert_eq!(index.assigned("observed"), Some(observed));
    index.retain::<()>(&Default::default(), vec!["observed".into()]);
    assert_eq!(
        index.retained_bytes(),
        0,
        "unmaterialized retired source needs no save"
    );
    let order = index.reserve_observed("attempt-two", "completed")?;
    assert_eq!(
        order, 2,
        "retiring a source cannot rewind the scalar ceiling"
    );
    let item = ExecutionMaterialization {
        item_id: "completed",
        ordinal: Some(order),
        revision: 9,
        created_at: 10,
        updated_at: 20,
        turn_id: "turn",
        terminal: true,
    };
    index.materialize_execution_batch([item], 7)?;
    index.mark_completion("completed", true);
    index.finish_source("attempt-two");
    index.retain::<()>(&Default::default(), Vec::new());
    assert!(index.pending("completed"));
    assert!(index.is_sealed("completed"));
    assert!(index.is_terminal("completed"));
    index.confirm_saved(6);
    assert!(
        index.retained_bytes() > 0,
        "an earlier save cannot release this pending fact"
    );
    index.confirm_saved(7);
    assert_eq!(index.retained_bytes(), 0);
    Ok(())
}

#[test]
fn execution_index_budget_rejects_without_allocating_or_rewinding() -> Result<()> {
    let process = Arc::new(AtomicU64::new(0));
    let index = RuntimeOrderIndex::new(process.clone(), 0);
    let first = index.allocate("first", None, None)?;
    let second = index.allocate("second", None, None)?;
    assert_eq!((first, second), (1, 2));
    let retained = index.retained_bytes();
    process.store(MAX_HISTORY_PROCESS_BYTES, Ordering::Release);
    let rejected = index.allocate("third", None, None).unwrap_err();
    assert!(
        rejected
            .to_string()
            .contains("process execution identity budget is full")
    );
    assert_eq!(index.retained_bytes(), retained);
    assert_eq!(index.assigned("third"), None);
    process.store(retained, Ordering::Release);
    assert_eq!(index.allocate("third", None, None)?, 3);
    Ok(())
}

#[test]
fn execution_index_materialize_budget_rejection_leaves_no_partial_identity_or_stamp() -> Result<()>
{
    let process = Arc::new(AtomicU64::new(0));
    let index = RuntimeOrderIndex::new(process.clone(), 0);
    let first = index.reserve_observed("attempt", "observed")?;
    assert_eq!(first, 1);
    let retained = index.retained_bytes();
    let large = ExecutionMaterialization {
        item_id: "observed",
        ordinal: Some(first),
        revision: 9,
        created_at: 10,
        updated_at: 20,
        turn_id: "turn",
        terminal: true,
    };
    process.store(MAX_HISTORY_PROCESS_BYTES, Ordering::Release);
    let rejected = index
        .materialize_execution_batch([large], u64::MAX)
        .unwrap_err();
    assert!(
        rejected
            .to_string()
            .contains("process execution identity budget is full")
    );
    assert_eq!(index.retained_bytes(), retained);
    assert_eq!(index.assigned("observed"), Some(first));
    process.store(retained, Ordering::Release);
    Ok(())
}
