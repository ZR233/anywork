use std::{
    future::{Future, pending},
    panic::panic_any,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    task::{Context, Poll},
    time::Duration,
};

use futures::{
    FutureExt, poll,
    task::{ArcWake, waker},
};
use pl_lifecycle::{Instant, TaskCompletion};
use tokio::{
    sync::{Notify, oneshot},
    time::timeout,
};

const WATCHDOG: Duration = Duration::from_secs(5);

async fn bounded<T>(future: impl Future<Output = T>) -> T {
    timeout(WATCHDOG, future)
        .await
        .expect("operation did not finish")
}

#[derive(Debug, PartialEq, Eq)]
struct BusinessFailure(&'static str);

#[tokio::test]
async fn abandoned_and_timed_out_waiters_leave_the_typed_result_for_others() {
    let (published, publication) = oneshot::channel();
    let (release, gate) = oneshot::channel();
    let completion = TaskCompletion::from_join_handle(tokio::spawn(async move {
        let outcome = Err::<(), _>(BusinessFailure("original error"));
        published.send(()).unwrap();
        gate.await.unwrap();
        outcome
    }));
    bounded(publication).await.unwrap();

    let mut abandoned = Box::pin(completion.join());
    assert!(poll!(&mut abandoned).is_pending());
    drop(abandoned);

    assert!(
        bounded(completion.join_until(Instant::now() - Duration::from_secs(1)))
            .await
            .is_none()
    );
    assert!(!completion.is_finished());
    assert!(completion.try_join().is_none());

    let mut first = Box::pin(completion.join());
    let mut second = Box::pin(completion.join());
    assert!(poll!(&mut first).is_pending());
    assert!(poll!(&mut second).is_pending());
    release.send(()).unwrap();

    let (first, second) = bounded(async { tokio::join!(first, second) }).await;
    let first = first.unwrap();
    let second = second.unwrap();
    let late = completion.try_join().unwrap().unwrap();
    assert_eq!(first.as_ref(), &Err(BusinessFailure("original error")));
    assert!(Arc::ptr_eq(&first, &second));
    assert!(Arc::ptr_eq(&first, &late));
}

#[derive(Default)]
struct JoinWake(Notify);

impl ArcWake for JoinWake {
    fn wake_by_ref(signal: &Arc<Self>) {
        signal.0.notify_one();
    }
}

#[tokio::test]
async fn dropping_one_registered_join_waiter_does_not_lose_the_other_wake() {
    let (started, running) = oneshot::channel();
    let (release, gate) = oneshot::channel();
    let completion = TaskCompletion::from_join_handle(tokio::spawn(async move {
        started.send(()).unwrap();
        gate.await.unwrap();
        Err::<(), _>(BusinessFailure("retained after wake"))
    }));
    bounded(running).await.unwrap();

    let survivor_wake = Arc::new(JoinWake::default());
    let survivor_waker = waker(Arc::clone(&survivor_wake));
    let abandoned_waker = waker(Arc::new(JoinWake::default()));
    assert!(!survivor_waker.will_wake(&abandoned_waker));
    let mut survivor = Box::pin(completion.join());
    let mut abandoned = Box::pin(completion.join());
    assert!(
        survivor
            .as_mut()
            .poll(&mut Context::from_waker(&survivor_waker))
            .is_pending()
    );
    assert!(
        abandoned
            .as_mut()
            .poll(&mut Context::from_waker(&abandoned_waker))
            .is_pending()
    );
    // Drop the most recently polled waiter; keeping only its waker would
    // strand the older waiter once the task returns.
    drop(abandoned);
    assert!(!completion.is_finished());
    assert!(survivor_wake.0.notified().now_or_never().is_none());
    release.send(()).unwrap();

    // Do not re-poll the survivor until its own waker has fired.
    timeout(WATCHDOG, survivor_wake.0.notified())
        .await
        .expect("the surviving waiter's waker did not fire");
    let Poll::Ready(result) = survivor
        .as_mut()
        .poll(&mut Context::from_waker(&survivor_waker))
    else {
        panic!("the surviving waiter did not observe the completed task");
    };
    let result = result.unwrap();
    let late = bounded(completion.join()).await.unwrap();
    assert_eq!(
        result.as_ref(),
        &Err(BusinessFailure("retained after wake"))
    );
    assert!(Arc::ptr_eq(&result, &late));
}

#[tokio::test]
async fn ready_join_wins_even_with_an_elapsed_deadline() {
    let deadline = Instant::now() - Duration::from_secs(1);
    let (returning, about_to_return) = oneshot::channel();
    let completion = TaskCompletion::from_join_handle(tokio::spawn(async move {
        returning.send(()).unwrap();
        42
    }));
    // On this current-thread runtime the task finishes its final poll before
    // the receiver can resume. No completion waiter has polled the join yet.
    bounded(about_to_return).await.unwrap();
    assert!(completion.is_finished());

    let result = bounded(completion.join_until(deadline)).await.unwrap();
    assert_eq!(*result.unwrap(), 42);
}

#[tokio::test]
async fn try_join_can_observe_a_cold_result_with_an_awaiting_observer() {
    let (release, gate) = oneshot::channel();
    let (returning, about_to_return) = oneshot::channel();
    let completion = Arc::new(TaskCompletion::from_join_handle(tokio::spawn(async move {
        gate.await.unwrap();
        returning.send(()).unwrap();
        42
    })));
    let mut waiter = Box::pin(completion.join());
    assert!(poll!(&mut waiter).is_pending());
    release.send(()).unwrap();
    bounded(about_to_return).await.unwrap();
    assert!(completion.is_finished());

    // The suspended waiter is still registered when a different thread
    // collects the terminal value. Its next poll must replay that value.
    let try_completion = Arc::clone(&completion);
    let immediate = bounded(tokio::task::spawn_blocking(move || {
        try_completion.try_join()
    }))
    .await
    .unwrap()
    .expect("finished result should be immediately observable")
    .unwrap();
    let joined = bounded(waiter).await.unwrap();
    assert_eq!(*immediate, 42);
    assert!(Arc::ptr_eq(&joined, &immediate));
}

#[tokio::test]
async fn panic_replays_the_original_join_error_and_payload() {
    let task = tokio::spawn(async { panic_any("original panic payload") });
    let id = task.id();
    let completion = TaskCompletion::from_join_handle(task);

    let first = bounded(completion.join()).await.unwrap_err();
    let late = completion.try_join().unwrap().unwrap_err();
    assert!(first.is_panic());
    assert_eq!(first.id(), id);
    assert!(Arc::ptr_eq(&first, &late));

    drop(late);
    drop(completion);
    let payload = Arc::try_unwrap(first).unwrap().into_panic();
    assert_eq!(
        *payload.downcast::<&str>().unwrap(),
        "original panic payload"
    );
}

struct BlockingDrop {
    entered: Option<oneshot::Sender<()>>,
    release: mpsc::Receiver<()>,
    finished: Arc<AtomicBool>,
}

impl Drop for BlockingDrop {
    fn drop(&mut self) {
        let _ = self.entered.take().unwrap().send(());
        if self.release.recv_timeout(WATCHDOG).is_ok() {
            self.finished.store(true, Ordering::Release);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn abort_is_a_request_and_join_observes_the_task_after_its_destructor() {
    let (started, running) = oneshot::channel();
    let (entered, dropping) = oneshot::channel();
    let (release, gate) = mpsc::channel();
    let finished = Arc::new(AtomicBool::new(false));
    let guard = BlockingDrop {
        entered: Some(entered),
        release: gate,
        finished: Arc::clone(&finished),
    };
    let task = tokio::spawn(async move {
        let _guard = guard;
        started.send(()).unwrap();
        pending::<()>().await;
    });
    let id = task.id();
    let completion = TaskCompletion::from_join_handle(task);
    bounded(running).await.unwrap();

    completion.abort();
    bounded(dropping).await.unwrap();
    let mut waiter = Box::pin(completion.join());
    assert!(!completion.is_finished());
    assert!(completion.try_join().is_none());
    assert!(poll!(&mut waiter).is_pending());
    release.send(()).unwrap();

    let error = bounded(waiter).await.unwrap_err();
    assert!(finished.load(Ordering::Acquire));
    assert!(completion.is_finished());
    assert!(error.is_cancelled());
    assert_eq!(error.id(), id);
    assert!(Arc::ptr_eq(
        &error,
        &completion.try_join().unwrap().unwrap_err()
    ));
}

#[tokio::test]
async fn dropping_the_completion_does_not_abort_the_task() {
    let (started, running) = oneshot::channel();
    let (release, gate) = oneshot::channel();
    let (publish, result) = oneshot::channel();
    let completion = TaskCompletion::from_join_handle(tokio::spawn(async move {
        started.send(()).unwrap();
        gate.await.unwrap();
        publish.send(42).unwrap();
    }));
    bounded(running).await.unwrap();
    drop(completion);
    release.send(()).unwrap();
    assert_eq!(bounded(result).await.unwrap(), 42);
}
