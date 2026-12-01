use anyhow::Result;
use pl_core::context::ResourceAccess;
use pl_studio_runtime::{
    NativeSessionHost, NativeSessionImport, NativeSessionOptions, NativeSessionStart,
    history::{HistoryBusinessRowHead, HistoryDemand, HistoryTurnState},
};
use serde_json::Value;
use std::sync::Arc;

use pl_core::context::{ResourceReadError, ResourceReader, ResourceReference};
use tokio_util::sync::CancellationToken;

const ID: &str = "00000000-0000-0000-0000-000000000123";
const SHA256: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const CHECKPOINT: &[u8] = include_bytes!("fixtures/native-session-import/checkpoint.json");
const RESOURCE: &[u8] = b"external fixture resource\0\xff";

// 夹具由旧 PL ThreadHandle 和 SQLite writer 写入，再用旧 typed API 导出。
fn effects() -> Vec<Vec<u8>> {
    serde_json::from_slice::<Vec<Value>>(include_bytes!(
        "fixtures/native-session-import/effects.json"
    ))
    .unwrap()
    .into_iter()
    .map(|effect| serde_json::to_vec(&effect).unwrap())
    .collect()
}

#[derive(Debug)]
struct ResourceFixture(&'static [u8]);

impl ResourceReader for ResourceFixture {
    async fn read(
        &self,
        _reference: ResourceReference,
        _cancellation: CancellationToken,
    ) -> Result<Arc<[u8]>, ResourceReadError> {
        Ok(self.0.into())
    }
}

#[tokio::test]
async fn native_session_import_reopens_real_legacy_current_and_history() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("session");
    let effects = effects();
    let job = || NativeSessionImport {
        directory: &path,
        thread_id: ID,
        source_sha256: SHA256,
        checkpoint: CHECKPOINT,
        effects: &effects,
        resources: Some(ResourceAccess::new(ResourceFixture(RESOURCE))),
    };
    let receipt = job().run().await?;
    assert_eq!(
        (
            receipt.effect_count,
            receipt.pending_input_count,
            receipt.resource_count,
            receipt.turn_count
        ),
        (7, 1, 1, 1)
    );
    assert_eq!(receipt.attempts_without_billing, 0);
    assert_eq!(receipt.billing.len(), 1);
    let cost = &receipt.billing[0].accounting.estimated_costs()[0];
    assert_eq!((&*cost.currency, cost.amount), ("USD", 0.0012));
    assert!(job().run().await.is_err());
    assert!(path.join("current.json").is_file());
    assert!(path.join("history.sqlite").is_file());
    let calls = temp.path().join("calls");
    std::fs::create_dir(&calls)?;
    let host = NativeSessionHost::open(&calls).await?;
    let native = host
        .open_session(NativeSessionOptions {
            thread_id: ID.into(),
            root_thread_id: ID.into(),
            directory: path,
            start: NativeSessionStart::Restore,
            resources: Some(ResourceAccess::new(ResourceFixture(RESOURCE))),
        })
        .await?;
    assert!(native.restored());
    let snapshot = native.thread().snapshot();
    assert_eq!(snapshot.inputs[0].input.id, "pending-input");
    assert_eq!(snapshot.context.records.len(), 2);
    let reader = native.history();
    let turns = reader
        .turns_page(None, None, HistoryDemand::default())
        .await?;
    let [turn] = turns.entries.as_slice() else {
        panic!("应当恢复一个可查询的旧 Turn")
    };
    let HistoryBusinessRowHead::Turn(head) = &turn.head else {
        panic!("错误的 Turn head")
    };
    assert_eq!(
        (&*head.turn_id, head.state),
        ("completed-turn", HistoryTurnState::Completed)
    );
    let costs = reader
        .costs_page(None, None, HistoryDemand::default())
        .await?;
    let [cost] = costs.entries.as_slice() else {
        panic!("应当恢复一笔可查询的旧费用")
    };
    let HistoryBusinessRowHead::Cost(head) = &cost.head else {
        panic!("错误的费用 head")
    };
    assert_eq!((&*head.currency, head.cost_total), ("USD", 0.0012));
    native.close().await?;
    host.close().await?;
    Ok(())
}

#[tokio::test]
async fn native_session_import_rejects_wrong_resource_and_effect_order() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("session");
    let input = effects();
    let job = |effects, bytes| NativeSessionImport {
        directory: &path,
        thread_id: ID,
        source_sha256: SHA256,
        checkpoint: CHECKPOINT,
        effects,
        resources: Some(ResourceAccess::new(ResourceFixture(bytes))),
    };
    assert!(job(&input, b"changed").run().await.is_err());
    assert!(!path.exists());
    let mut unordered = input.clone();
    unordered.swap(0, 1);
    assert!(job(&unordered, RESOURCE).run().await.is_err());
    assert!(!path.exists());
    Ok(())
}
