use anyhow::Result;
use pl_core::{
    context::{ContextContent, OpaquePayload},
    thread::input::{InputPurpose, InputRecord, InputState, ThreadInput},
};
use pl_studio_runtime::{
    NativeCallLedgerCoverage, NativeSessionHost, NativeSessionOptions, NativeSessionStart,
};

#[tokio::test]
async fn closes_and_restores_pending_input_through_the_shared_native_host() -> Result<()> {
    let data = tempfile::tempdir()?;
    let host = NativeSessionHost::open(&data.path().join("accounting")).await?;
    let options = NativeSessionOptions {
        thread_id: "native-session".into(),
        root_thread_id: "native-session".into(),
        directory: data.path().join("session"),
        start: NativeSessionStart::CreateOrRestore,
        resources: None,
    };
    let session = host.open_session(options.clone()).await?;
    assert!(!session.restored());
    let receipt = session
        .thread()
        .submit_input(
            ThreadInput {
                id: "pending-1".into(),
                purpose: InputPurpose::Message,
                payload: OpaquePayload::new("consumer.prompt", 1, "{}")?,
                context: vec![ContextContent::Text {
                    text: "durable message".into(),
                }],
            },
            None,
        )
        .await?;
    assert_eq!(receipt.state, InputState::Pending);
    session.flush().await?;
    let history_head = session.history().head().await?;
    assert!(history_head > 0);
    assert_eq!(
        host.flush_call_ledger().await?,
        NativeCallLedgerCoverage::Complete
    );
    session.close().await?;

    let restored = host.open_session(options).await?;
    assert!(restored.restored());
    assert_eq!(restored.history().head().await?, history_head);
    // Current 只保存逻辑身份。旧 owner 的提交序号仍在独立 History 中。
    let expected = InputRecord {
        accepted_sequence: 0,
        ..receipt
    };
    assert_eq!(&*restored.thread().snapshot().inputs, &[expected]);
    restored.close().await?;
    host.close().await?;
    Ok(())
}
