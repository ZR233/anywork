use super::*;
use futures::FutureExt;
use tracing_subscriber::prelude::*;

#[derive(Clone, Default)]
pub(super) struct PublicationWork {
    pub(super) compared: Arc<Mutex<Vec<u64>>>,
    materialized: Arc<Mutex<Vec<u64>>>,
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for PublicationWork {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        struct WorkFields<'a>(&'a PublicationWork);
        impl tracing::field::Visit for WorkFields<'_> {
            fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
                match field.name() {
                    "compared" => self.0.compared.lock().unwrap().push(value),
                    "materialized_agents" => self.0.materialized.lock().unwrap().push(value),
                    _ => {}
                }
            }
            fn record_debug(&mut self, _: &tracing::field::Field, _: &dyn std::fmt::Debug) {}
        }
        event.record(&mut WorkFields(self));
    }
}

fn patch_summary(
    events: &StudioDirectoryState,
    token: &NativeAgentObservation,
    revision: u64,
    title: &str,
    time: i64,
) -> Result<()> {
    events
        .patch_thread_runtime(
            Some(token),
            ThreadStatus::Idle,
            time,
            &any_agent::thread::ThreadSnapshot {
                observation_revision: revision,
                ..Default::default()
            },
            Some(Some(title.into())),
        )?
        .expect("current observation");
    Ok(())
}

#[tokio::test]
async fn session_agent_changes_only_wake_the_affected_session() -> Result<()> {
    let a_id = pl_protocol::SessionId::new("a:1/范围")?;
    let b_id = pl_protocol::SessionId::new("b")?;
    let root = row(a_id.as_str(), "p1", 1);
    let mut child = row("child", "p1", 2);
    child.session_id.clone_from(&root.session_id);
    child.parent_agent_id = Some(root.agent_id.clone());
    let (_temp, events) = fixture(vec![root, child, row(b_id.as_str(), "p1", 3)], vec![]).await?;
    let mut a = events.subscribe_session_agents(&a_id);
    let mut b = events.subscribe_session_agents(&b_id);
    let initial = events
        .read_session_agents(&a_id, None)
        .expect("session baseline");
    assert_eq!(initial.directory.state.value().unwrap().agents.len(), 2);
    let token = events.begin_native_observation("child").unwrap();
    patch_summary(&events, &token, 1, "updated member", 4)?;
    assert!(a.changed().now_or_never().unwrap().is_ok());
    assert!(b.changed().now_or_never().is_none());

    let updated = events
        .read_session_agents(&a_id, Some(initial.directory.state.revision()))
        .expect("a newer session cut");
    let members = &updated.directory.state.value().unwrap().agents;
    assert!(
        members
            .iter()
            .all(|agent| agent.session_id == a_id.as_str())
    );
    assert_eq!(
        members
            .iter()
            .find(|agent| agent.thread_id == "child")
            .unwrap()
            .summary
            .as_deref(),
        Some("updated member")
    );
    assert!(
        events
            .read_session_agents(&a_id, Some(updated.directory.state.revision()))
            .is_none()
    );
    events.writer.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn owner_signal_publishes_without_materializing_the_directory() -> Result<()> {
    let (_temp, events) = fixture(vec![], vec![]).await?;
    let rows = (0..64)
        .map(|n| row(&format!("row-{n:05}"), "p1", n))
        .collect::<Vec<_>>();
    *events.thread_index.lock().unwrap() = super::index::memory_index(&rows);
    let mut signal = events.subscribe_agent_directory();
    let before = events.read_agent_directory().await;
    let token = events.begin_native_observation("row-00000").unwrap();
    let work = PublicationWork::default();
    capture(&work, || {
        // 模拟并行用例先在没有订阅器的线程上触发同一比较点。
        std::thread::scope(|scope| {
            scope.spawn(|| {
                events.begin_native_observation("row-00001").unwrap();
            });
        });
        patch_summary(&events, &token, 1, "first", 0)?;
        patch_summary(&events, &token, 2, "second", 0)?;
        patch_summary(&events, &token, 2, "second", 0)
    })?;
    assert_eq!(*work.compared.lock().unwrap(), [1, 1, 1]);
    assert!(
        work.materialized.lock().unwrap().is_empty(),
        "wake-only consumers must not materialize the directory"
    );
    assert!(signal.changed().now_or_never().unwrap().is_ok());
    assert!(
        signal.changed().now_or_never().is_none(),
        "the duplicate patch must not produce another wake"
    );
    let after = events.read_agent_directory().await;
    assert_eq!(after.state.revision(), before.state.revision() + 2);
    assert_eq!(after.state.value().unwrap().agents.len(), 64);
    assert_eq!(
        after.state.value().unwrap().agents[0].summary.as_deref(),
        Some("second")
    );
    assert_eq!(before.state.value().unwrap().agents[0].summary, None);
    events.writer.shutdown().await?;
    Ok(())
}

pub(super) fn capture(
    work: &PublicationWork,
    operation: impl FnOnce() -> Result<()>,
) -> Result<()> {
    // tracing-core 的单订阅器快路径按首次触发线程缓存兴趣。保留独立的空
    // dispatcher，让注册时同时考虑本测试的订阅器，不改其他线程的默认值。
    let _unsubscribed = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    tracing::subscriber::with_default(tracing_subscriber::registry().with(work.clone()), operation)
}
