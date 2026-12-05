use super::super::StudioRuntime;
use super::super::pull_observation::{PullObservation, PullSignal, PullStep};
use super::projection;
use crate::StudioProductTopic;
use crate::studio::product_event_bus::ProductTopicSignal;
use crate::{
    AccountDomainFrame, AccountObservationTarget, ResourceStamp, StudioError, StudioErrorCode,
};
use anyhow::Result;
use std::sync::Arc;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

/// A pull-only latest complete frame. There is no producer task, ACK, timer or unbounded port.
#[derive(Clone)]
pub struct AccountObservation {
    inner: Arc<ObservationInner>,
}

struct ObservationInner {
    runtime: StudioRuntime,
    target: AccountObservationTarget,
    cancellation: CancellationToken,
    next: PullObservation<AccountSignal, AccountMemory>,
}

struct AccountMemory {
    last: Option<ResourceStamp>,
    target_revision: Option<Option<u64>>,
}

enum AccountSignal {
    Topic(ProductTopicSignal),
    Watch(watch::Receiver<()>),
    Configuration(watch::Receiver<u64>),
}

impl AccountSignal {
    async fn changed(&mut self) -> Result<(), watch::error::RecvError> {
        match self {
            Self::Topic(signal) => signal.changed().await,
            Self::Watch(signal) => signal.changed().await,
            Self::Configuration(signal) => signal.changed().await,
        }
    }

    fn mark_current(&mut self) {
        match self {
            Self::Topic(signal) => signal.mark_current(),
            Self::Watch(signal) => {
                signal.borrow_and_update();
            }
            Self::Configuration(signal) => {
                signal.borrow_and_update();
            }
        }
    }
}

impl PullSignal for AccountSignal {
    fn changed(
        &mut self,
    ) -> impl std::future::Future<Output = Result<(), watch::error::RecvError>> + Send {
        AccountSignal::changed(self)
    }

    fn mark_current(&mut self) {
        AccountSignal::mark_current(self);
    }
}

pub(super) fn open(
    runtime: StudioRuntime,
    target: AccountObservationTarget,
) -> Result<AccountObservation> {
    let signal = match &target {
        AccountObservationTarget::ChatGptLogin { .. } => {
            AccountSignal::Watch(runtime.chatgpt_auth.subscribe())
        }
        AccountObservationTarget::Usage => AccountSignal::Watch(runtime.account_usage.subscribe()),
        AccountObservationTarget::Summaries => {
            AccountSignal::Configuration(runtime.config_runtime.subscribe_settings())
        }
        AccountObservationTarget::Detail { identity } => {
            let id = match identity {
                super::AccountIdentity::Native { account_id }
                | super::AccountIdentity::Acp { account_id } => account_id,
            };
            if id.trim().is_empty() {
                return Err(StudioError::invalid_argument("Account identity is required").into());
            }
            AccountSignal::Configuration(runtime.config_runtime.subscribe_settings())
        }
        AccountObservationTarget::Models { account_id } => {
            pl_model::config::AccountId::new(account_id)?;
            AccountSignal::Configuration(runtime.config_runtime.subscribe_model_catalogs())
        }
        AccountObservationTarget::AcpAuth
        | AccountObservationTarget::AcpInstall
        | AccountObservationTarget::AcpLocalDetection => {
            let topic = match &target {
                AccountObservationTarget::AcpAuth => StudioProductTopic::AcpAuth,
                AccountObservationTarget::AcpInstall => StudioProductTopic::AcpInstall,
                _ => StudioProductTopic::AcpLocalDetection,
            };
            AccountSignal::Topic(
                runtime
                    .agent_facility
                    .product_events
                    .subscribe_topic_signal(&topic),
            )
        }
    };
    let cancellation = if matches!(&signal, AccountSignal::Configuration(_)) {
        runtime
            .observations
            .configuration_cancellation()
            .child_token()
    } else {
        CancellationToken::new()
    };
    Ok(AccountObservation {
        inner: Arc::new(ObservationInner {
            runtime,
            target,
            cancellation: cancellation.clone(),
            next: PullObservation::open(
                signal,
                AccountMemory {
                    last: None,
                    target_revision: None,
                },
                cancellation,
            ),
        }),
    })
}

impl AccountObservation {
    /// At most one in-flight call. The consumer reduces this frame before asking for the next.
    /// Dropping a wait cannot lose a frame: watch retains a wake and the next call rereads the owner.
    pub async fn next(&self) -> Result<Option<AccountDomainFrame>> {
        self.inner
            .next
            .next(
                StudioError::new(
                    StudioErrorCode::Busy,
                    "An account next read is already in flight",
                    true,
                ),
                |memory| {
                    let Some((frame, revision)) = projection::read_changed(
                        &self.inner.runtime,
                        &self.inner.target,
                        memory.target_revision,
                        &[&self.inner.cancellation],
                    )?
                    else {
                        return Ok(PullStep::WaitAgain);
                    };
                    let stamp = stamp(&frame);
                    if memory.last.as_ref().is_some_and(|old| old == stamp) {
                        return Ok(PullStep::WaitAgain);
                    }
                    // There is no await between owner read, last-delivered stamp, and returning the frame.
                    memory.last = Some(stamp.clone());
                    memory.target_revision = Some(revision);
                    Ok(PullStep::Deliver(frame))
                },
            )
            .await
    }

    /// Seals admission and wakes an idle next read. It does not cancel any accepted business work.
    pub fn request_close(&self) {
        self.inner.next.request_close();
    }

    /// Waits for the actual next-read lease before releasing its original registered receiver.
    pub async fn close(&self) -> Result<()> {
        self.inner.next.close().await
    }
}

fn stamp(frame: &AccountDomainFrame) -> &ResourceStamp {
    match frame {
        AccountDomainFrame::Summaries { stamp, .. }
        | AccountDomainFrame::ChatGptLogin { stamp, .. }
        | AccountDomainFrame::Detail { stamp, .. }
        | AccountDomainFrame::Models { stamp, .. }
        | AccountDomainFrame::Usage { stamp, .. }
        | AccountDomainFrame::AcpAuth { stamp, .. }
        | AccountDomainFrame::AcpInstall { stamp, .. }
        | AccountDomainFrame::AcpLocalDetection { stamp, .. } => stamp,
    }
}
