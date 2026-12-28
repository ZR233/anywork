//! Bridges outbound Native model invocation outcomes into [`AccountUsageRuntime`].

mod rules;
#[cfg(test)]
mod tests;

use std::future::Future;
use std::pin::Pin;

use pl_model::protocol::ProtocolId;
use pl_model::runtime::{ModelInvocationGuard, ModelRequestObserver};
use pl_protocol::{ProviderFailure, ProviderFailureKind};

use crate::AccountQuotaRestriction;
use crate::studio::runtime::AccountUsageRuntime;

/// Departure identity snapshot bound alongside a Native [`pl_model::runtime::ModelRuntime`].
#[derive(Clone)]
pub(crate) struct NativeQuotaObservation {
    pub(crate) account_usage: AccountUsageRuntime,
    pub(crate) query_revision: u64,
}

/// Captures account, protocol, model and configuration identity at bind time so
/// late outcomes never attribute to a rotated key, changed route or wrong provider.
pub(crate) struct AccountUsageObserver {
    account_usage: AccountUsageRuntime,
    protocol_id: ProtocolId,
    account_id: String,
    model_id: String,
    query_revision: u64,
}

impl AccountUsageObserver {
    pub(crate) fn new(
        observation: NativeQuotaObservation,
        protocol_id: ProtocolId,
        account_id: String,
        model_id: String,
    ) -> Self {
        Self {
            account_usage: observation.account_usage,
            protocol_id,
            account_id,
            model_id,
            query_revision: observation.query_revision,
        }
    }
}

impl ModelRequestObserver for AccountUsageObserver {
    fn begin(&self) -> Option<Box<dyn ModelInvocationGuard>> {
        let observed_revision = self
            .account_usage
            .quota_observation_revision(&self.account_id, self.query_revision)?;
        Some(Box::new(AccountUsageInvocationGuard {
            account_usage: self.account_usage.clone(),
            protocol_id: self.protocol_id.clone(),
            account_id: self.account_id.clone(),
            model_id: self.model_id.clone(),
            query_revision: self.query_revision,
            observed_revision,
        }))
    }
}

struct AccountUsageInvocationGuard {
    account_usage: AccountUsageRuntime,
    protocol_id: ProtocolId,
    account_id: String,
    model_id: String,
    query_revision: u64,
    observed_revision: u64,
}

impl ModelInvocationGuard for AccountUsageInvocationGuard {
    fn record_failure<'a>(
        &'a self,
        failure: &'a ProviderFailure,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            let Some(restriction) =
                classify_quota_restriction(self.protocol_id.as_str(), &self.model_id, failure)
            else {
                return;
            };
            if let Err(error) = self
                .account_usage
                .record_model_outcome(
                    &self.account_id,
                    self.query_revision,
                    self.observed_revision,
                    &self.model_id,
                    Some(restriction),
                )
                .await
            {
                tracing::warn!(
                    account_id = %self.account_id,
                    protocol_id = self.protocol_id.as_str(),
                    model_id = %self.model_id,
                    %error,
                    "failed to record Native model quota restriction"
                );
            }
        })
    }

    fn record_success(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            if let Err(error) = self
                .account_usage
                .record_model_outcome(
                    &self.account_id,
                    self.query_revision,
                    self.observed_revision,
                    &self.model_id,
                    None,
                )
                .await
            {
                tracing::warn!(
                    account_id = %self.account_id,
                    protocol_id = self.protocol_id.as_str(),
                    model_id = %self.model_id,
                    %error,
                    "failed to clear pending Native model quota verification"
                );
            }
        })
    }
}

/// Maps an already-classified [`ProviderFailureKind::Quota`] into a restriction using
/// the originating `protocol_id` and structured failure fields only; prose is never inspected.
pub(crate) fn classify_quota_restriction(
    protocol_id: &str,
    model_id: &str,
    failure: &ProviderFailure,
) -> Option<AccountQuotaRestriction> {
    if failure.kind != ProviderFailureKind::Quota {
        return None;
    }
    let (reason, account_wide) = rules::classify_reason_and_scope(protocol_id, failure);
    Some(AccountQuotaRestriction {
        reason,
        model_id: (!account_wide).then(|| model_id.to_owned()),
        next_check_at: rules::trusted_next_check_at(protocol_id, failure),
        pending_verification: false,
    })
}
