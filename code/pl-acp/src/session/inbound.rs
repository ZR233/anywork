//! Bounded handoff from the shared SDK's ordered callbacks to one session driver.
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use agent_client_protocol::v1::Responder;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::schema::{RequestPermissionOutcome, RequestPermissionResponse};
use super::{DriverLifetime, Error, PendingStatistics, State, lock};

pub(crate) const CAPACITY: usize = 256;
pub(super) type Work = Box<dyn FnOnce(&mut State) -> Option<PendingStatistics> + Send>;

#[derive(Clone)]
pub(crate) struct Inbox {
    work: mpsc::Sender<Work>,
    overload: CancellationToken,
}

impl Inbox {
    pub(super) fn channel() -> (Self, mpsc::Receiver<Work>) {
        let (work, receiver) = mpsc::channel(CAPACITY);
        (
            Self {
                work,
                overload: CancellationToken::new(),
            },
            receiver,
        )
    }

    pub(crate) fn push(
        &self,
        work: impl FnOnce(&mut State) -> Option<PendingStatistics> + Send + 'static,
    ) {
        if !self.overload.is_cancelled()
            && let Err(mpsc::error::TrySendError::Full(_)) = self.work.try_send(Box::new(work))
        {
            self.overload.cancel();
        }
    }

    pub(crate) fn control(&self, work: impl FnOnce(&mut State) + Send + 'static) {
        self.push(move |state| {
            work(state);
            None
        });
    }

    pub(super) fn is_overloaded(&self) -> bool {
        self.overload.is_cancelled()
    }

    pub(super) async fn overloaded(&self) {
        self.overload.cancelled().await;
    }
}

pub(super) fn overload_error() -> Error {
    dispatch_error("ACP session inbound queue overloaded")
}

pub(super) fn callback_error() -> Error {
    dispatch_error("ACP session callback panicked")
}

fn dispatch_error(message: &'static str) -> Error {
    agent_client_protocol::Error::new(agent_client_protocol::ErrorCode::INTERNAL_ERROR, message)
        .into()
}

/// The driver awaits each job before taking another. Synchronous host hooks
/// must not occupy a Tokio async worker (including a current-thread runtime).
pub(super) async fn apply(lifetime: Arc<DriverLifetime>, work: Work) {
    let worker = lifetime.clone();
    let result = tokio::task::spawn_blocking(move || {
        let pending = {
            let mut owner = lock(&worker.state);
            if owner.finished || owner.dispatch_error.is_some() || owner.inbox.is_overloaded() {
                return;
            }
            // Catch before the guard unwinds. The eligible session is sealed
            // under that same guard; nobody can act on partially applied work.
            match catch_unwind(AssertUnwindSafe(|| work(&mut owner))) {
                Ok(pending) => pending,
                Err(_) => {
                    owner.fail_dispatch(callback_error());
                    return;
                }
            }
        };
        if let Some(pending) = pending
            && catch_unwind(AssertUnwindSafe(|| pending.deliver())).is_err()
        {
            lock(&worker.state).fail_dispatch(callback_error());
        }
    })
    .await;
    if result.is_err() {
        lock(&lifetime.state).fail_dispatch(callback_error());
    }
}

/// Permissions abandoned before or during delivery still receive a protocol
/// Cancelled, not the SDK's dropped-responder internal error.
pub(crate) struct PermissionReply(Option<Responder<RequestPermissionResponse>>);

impl PermissionReply {
    pub(crate) fn new(responder: Responder<RequestPermissionResponse>) -> Self {
        Self(Some(responder))
    }

    pub(super) fn responder(&self) -> &Responder<RequestPermissionResponse> {
        self.0.as_ref().expect("unanswered permission")
    }

    pub(super) fn respond(
        mut self,
        response: RequestPermissionResponse,
    ) -> agent_client_protocol::Result<()> {
        self.0
            .take()
            .expect("unanswered permission")
            .respond(response)
    }
}

impl Drop for PermissionReply {
    fn drop(&mut self) {
        if let Some(responder) = self.0.take() {
            let _ = responder.respond(RequestPermissionResponse::new(
                RequestPermissionOutcome::Cancelled,
            ));
        }
    }
}
