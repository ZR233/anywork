use super::*;
use tokio::sync::oneshot;

#[derive(Clone, Copy)]
pub enum AttachmentWriteFault {
    BeforeReplace,
    AfterReplace { fail_restore: bool },
}

struct Pause {
    thread_id: String,
    entered: oneshot::Sender<()>,
    release: oneshot::Receiver<()>,
}

#[derive(Default)]
pub(super) struct WriteControls {
    pause: Mutex<Option<Pause>>,
    fault: Mutex<Option<(String, AttachmentWriteFault)>>,
}

impl AttachmentCatalogStore {
    pub fn pause_write_for_test(
        &self,
        thread_id: &str,
    ) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered, waiting) = oneshot::channel();
        let (release, released) = oneshot::channel();
        let previous = self.gates.writes.pause.lock().unwrap().replace(Pause {
            thread_id: thread_id.into(),
            entered,
            release: released,
        });
        assert!(
            previous.is_none(),
            "attachment publication pause already armed"
        );
        (waiting, release)
    }

    pub fn fail_write_for_test(&self, thread_id: &str, fault: AttachmentWriteFault) {
        let previous = self
            .gates
            .writes
            .fault
            .lock()
            .unwrap()
            .replace((thread_id.into(), fault));
        assert!(
            previous.is_none(),
            "attachment publication fault already armed"
        );
    }
}

impl WriteControls {
    pub(super) async fn reach(&self, thread_id: &str) {
        let pending = {
            let mut pause = self.pause.lock().unwrap();
            if pause
                .as_ref()
                .is_some_and(|pause| pause.thread_id == thread_id)
            {
                pause.take()
            } else {
                None
            }
        };
        if let Some(Pause {
            entered, release, ..
        }) = pending
        {
            let _ = entered.send(());
            let _ = release.await;
        }
    }

    pub(super) fn take_fault(&self, thread_id: &str) -> Option<AttachmentWriteFault> {
        let mut slot = self.fault.lock().unwrap();
        let (owner, fault) = slot.as_ref()?;
        if owner != thread_id {
            return None;
        }
        let fault = *fault;
        *slot = match fault {
            AttachmentWriteFault::AfterReplace { fail_restore: true } => {
                Some((thread_id.into(), AttachmentWriteFault::BeforeReplace))
            }
            _ => None,
        };
        Some(fault)
    }
}
