//! One-shot test barrier for a selected Thread at an I/O boundary.
use std::sync::Mutex;
use tokio::sync::oneshot;

#[derive(Default)]
pub(crate) struct IoPause(Mutex<Option<Pause>>);

struct Pause {
    thread_id: String,
    entered: oneshot::Sender<()>,
    release: oneshot::Receiver<()>,
}

impl IoPause {
    pub(crate) fn arm(&self, thread_id: &str) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered, waiting) = oneshot::channel();
        let (release, released) = oneshot::channel();
        assert!(
            self.0
                .lock()
                .unwrap()
                .replace(Pause {
                    thread_id: thread_id.to_owned(),
                    entered,
                    release: released,
                })
                .is_none()
        );
        (waiting, release)
    }

    pub(crate) async fn reach(&self, thread_id: &str) {
        let pause = {
            let mut armed = self.0.lock().unwrap();
            if armed
                .as_ref()
                .is_some_and(|gate| gate.thread_id == thread_id)
            {
                armed.take()
            } else {
                None
            }
        };
        if let Some(pause) = pause {
            let _ = pause.entered.send(());
            let _ = pause.release.await;
        }
    }
}
