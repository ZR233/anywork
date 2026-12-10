use super::*;

use std::future::Future;
use std::task::{Context, Poll, Wake, Waker};

#[derive(Clone, Copy, Debug)]
enum HotMutation {
    Runtime,
    UserMessage,
    Delta,
    Observed,
}

/// 测试私有唤醒探针：记录一次目录窗口唤醒**送达瞬间**的 index 锁状态。
///
/// `pl_bus::notify` 在调用线程内同步抵达 `watch::Sender::send_replace`，
/// Tokio 在 `notify_rx.notify_waiters()` 中直接调用已登记的 waker；因此回调
/// 与发布者同线程、同临界区运行。回调只做一次非阻塞 `try_lock` 并把结果记入
/// 预分配原子量：不读总线、不重入 owner、不阻塞、不跨 await 持锁。
struct DispatchProbe {
    index: std::sync::Arc<std::sync::Mutex<ThreadDirectoryIndex>>,
    wakes: std::sync::atomic::AtomicUsize,
    /// 唤醒送达时 owner 仍持有 index 锁。
    held: std::sync::atomic::AtomicUsize,
    /// 唤醒送达时 index 锁已空闲（发布被移出临界区的症状）。
    free: std::sync::atomic::AtomicUsize,
    /// 唤醒送达时 index 锁已中毒。
    poisoned: std::sync::atomic::AtomicUsize,
}

impl DispatchProbe {
    fn new(index: std::sync::Arc<std::sync::Mutex<ThreadDirectoryIndex>>) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            index,
            wakes: std::sync::atomic::AtomicUsize::new(0),
            held: std::sync::atomic::AtomicUsize::new(0),
            free: std::sync::atomic::AtomicUsize::new(0),
            poisoned: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    fn reset(&self) {
        use std::sync::atomic::Ordering::Release;
        for counter in [&self.wakes, &self.held, &self.free, &self.poisoned] {
            counter.store(0, Release);
        }
    }

    fn record(&self) {
        use std::sync::atomic::Ordering::AcqRel;
        self.wakes.fetch_add(1, AcqRel);
        match self.index.try_lock() {
            Err(std::sync::TryLockError::WouldBlock) => {
                self.held.fetch_add(1, AcqRel);
            }
            Err(std::sync::TryLockError::Poisoned(_)) => {
                self.poisoned.fetch_add(1, AcqRel);
            }
            Ok(_guard) => {
                self.free.fetch_add(1, AcqRel);
            }
        }
    }

    /// 每次唤醒都必须在 owner 仍持有 index 锁时送达。
    fn assert_dispatched_under_index(&self, mutation: HotMutation) -> Result<()> {
        use std::sync::atomic::Ordering::Acquire;
        let (wakes, held, free, poisoned) = (
            self.wakes.load(Acquire),
            self.held.load(Acquire),
            self.free.load(Acquire),
            self.poisoned.load(Acquire),
        );
        anyhow::ensure!(
            wakes > 0,
            "{mutation:?} did not deliver a directory window wake to the standby registration"
        );
        anyhow::ensure!(
            held == wakes && free == 0 && poisoned == 0,
            "{mutation:?} dispatched a directory window wake outside the index lock \
             (wakes={wakes}, held={held}, free={free}, poisoned={poisoned})"
        );
        Ok(())
    }
}

impl Wake for DispatchProbe {
    fn wake(self: std::sync::Arc<Self>) {
        self.record();
    }

    fn wake_by_ref(self: &std::sync::Arc<Self>) {
        self.record();
    }
}

fn poll_with_probe<F: Future>(
    future: std::pin::Pin<&mut F>,
    probe: &std::sync::Arc<DispatchProbe>,
) -> Poll<F::Output> {
    let waker = Waker::from(probe.clone());
    let mut context = Context::from_waker(&waker);
    future.poll(&mut context)
}

async fn assert_serial_publication(mutation: HotMutation) -> Result<()> {
    let first = row("first", "p1", 1);
    let second = row("second", "p1", 2);
    let (_temp, events) = fixture(
        vec![first.clone(), second],
        vec![project("p1", "Project", "/workspace/project")],
    )
    .await?;
    let baseline_revision = query(&events, &ThreadDirectoryQuery::default(), None, 10)?
        .stamp
        .revision;
    let mut agents = events.subscribe_agent_directory();
    let worker_events = events.clone();
    let runtime = tokio::runtime::Handle::current();
    let first_frame = tokio::task::spawn_blocking(move || -> Result<_> {
        std::thread::scope(|scope| -> Result<_> {
            let probe = DispatchProbe::new(worker_events.thread_index.clone());
            let mut standby = worker_events.subscribe_thread_window();
            // 先登记待命订阅：此后才有写线程，注册期间没有并发干扰。
            let mut first_wait = Box::pin(standby.changed());
            anyhow::ensure!(
                poll_with_probe(first_wait.as_mut(), &probe).is_pending(),
                "standby window registration must be pending before the first writer runs"
            );
            let first_writer = scope.spawn(|| -> Result<()> {
                let _runtime = runtime.enter();
                match mutation {
                    HotMutation::Runtime => {
                        worker_events.patch_thread_runtime(
                            worker_events.begin_native_observation("first").as_ref(),
                            pl_studio_protocol::ThreadStatus::Running,
                            10,
                            &any_agent::thread::ThreadSnapshot::default(),
                            None,
                        )?;
                    }
                    HotMutation::UserMessage => {
                        worker_events.record_user_message("first", 10);
                    }
                    HotMutation::Delta => {
                        let mut first = first;
                        first.title = "New first title".into();
                        worker_events.publish_thread_delta(vec![first], Vec::new(), Vec::new());
                    }
                    HotMutation::Observed => {
                        runtime.block_on(worker_events.commit_observed_thread_mode(
                            &first.thread_id,
                            pl_studio_protocol::ThreadModeId::new("mode.custom").unwrap(),
                            10,
                        ))?;
                    }
                }
                Ok(())
            });
            // 回调在 writer 返回之前已经运行：发布与修订推进同属一个临界区。
            first_writer.join().unwrap().unwrap();
            probe.assert_dispatched_under_index(mutation)?;
            drop(first_wait);
            let mut first_delivered = Box::pin(standby.changed());
            anyhow::ensure!(
                matches!(
                    poll_with_probe(first_delivered.as_mut(), &probe),
                    Poll::Ready(Ok(()))
                ),
                "first directory window wake was lost"
            );
            drop(first_delivered);
            let first_frame = query(&worker_events, &ThreadDirectoryQuery::default(), None, 10)?;
            anyhow::ensure!(
                first_frame.stamp.revision == baseline_revision + 1,
                "first query did not observe exactly the first serialized publication"
            );

            probe.reset();
            let mut second_wait = Box::pin(standby.changed());
            anyhow::ensure!(
                poll_with_probe(second_wait.as_mut(), &probe).is_pending(),
                "second standby registration must be pending before the second writer runs"
            );
            let runtime = &runtime;
            let worker_events = &worker_events;
            let second_writer = scope.spawn(move || {
                let _runtime = runtime.enter();
                worker_events.record_user_message("second", 20);
            });
            second_writer.join().unwrap();
            probe.assert_dispatched_under_index(mutation)?;
            drop(second_wait);
            let mut second_delivered = Box::pin(standby.changed());
            anyhow::ensure!(
                matches!(
                    poll_with_probe(second_delivered.as_mut(), &probe),
                    Poll::Ready(Ok(()))
                ),
                "second directory window wake was lost"
            );
            Ok(first_frame)
        })
    })
    .await??;
    assert_eq!(
        futures::poll!(Box::pin(agents.changed())).is_ready(),
        !matches!(mutation, HotMutation::UserMessage),
    );
    assert_eq!(first_frame.rows.len(), 2);
    let first_row = first_frame
        .rows
        .iter()
        .find(|row| row.thread_id == "first")
        .unwrap();
    match mutation {
        HotMutation::Runtime => assert!(matches!(
            &first_row.backend,
            pl_studio_protocol::AgentBackend::Native {
                status: pl_studio_protocol::ThreadStatus::Running,
                ..
            }
        )),
        HotMutation::UserMessage => assert_eq!(first_row.last_user_message_at, Some(10)),
        HotMutation::Delta => assert_eq!(first_row.title, "New first title"),
        HotMutation::Observed => assert_eq!(
            first_row.mode.as_ref(),
            Some(&pl_studio_protocol::ThreadModeId::new("mode.custom").unwrap())
        ),
    }
    let frame = query(&events, &ThreadDirectoryQuery::default(), None, 10)?;
    assert_eq!(frame.stamp.revision, baseline_revision + 2);
    assert_eq!(
        frame
            .rows
            .iter()
            .find(|row| row.thread_id == "second")
            .unwrap()
            .last_user_message_at,
        Some(20)
    );
    events.writer.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn runtime_patch_is_one_hot_watermark_and_dispatch_scope() -> Result<()> {
    assert_serial_publication(HotMutation::Runtime).await
}

#[tokio::test]
async fn user_message_is_one_hot_watermark_and_dispatch_scope() -> Result<()> {
    assert_serial_publication(HotMutation::UserMessage).await
}

#[tokio::test]
async fn directory_delta_is_one_hot_watermark_and_dispatch_scope() -> Result<()> {
    assert_serial_publication(HotMutation::Delta).await
}

#[tokio::test]
async fn observed_commit_is_one_hot_watermark_and_dispatch_scope() -> Result<()> {
    assert_serial_publication(HotMutation::Observed).await
}

#[tokio::test]
async fn repeated_or_older_user_message_watermarks_do_not_publish_or_regress() -> Result<()> {
    let (_temp, events) = fixture(vec![row("root", "p1", 1)], vec![]).await?;
    let mut changes = events.subscribe_thread_metadata("root");
    let baseline = events.read_thread_metadata("root", "test")?;
    events.record_user_message("root", 10);
    assert!(matches!(
        futures::poll!(Box::pin(changes.changed())),
        std::task::Poll::Ready(Ok(()))
    ));
    let first = events.read_thread_metadata("root", "test")?;
    assert_eq!(first.row.as_ref().unwrap().last_user_message_at, Some(10));
    assert_eq!(first.stamp.revision, baseline.stamp.revision + 1);
    for accepted_at in [10, 9, 1] {
        events.record_user_message("root", accepted_at);
        assert!(futures::poll!(Box::pin(changes.changed())).is_pending());
        let frame = events.read_thread_metadata("root", "test")?;
        assert_eq!(frame.stamp.revision, first.stamp.revision);
        assert_eq!(frame.row.unwrap().last_user_message_at, Some(10));
    }
    events.writer.shutdown().await?;
    assert_eq!(
        events
            .store
            .catalog()
            .get_session("root")
            .unwrap()
            .last_user_message_at,
        Some(10)
    );
    Ok(())
}
