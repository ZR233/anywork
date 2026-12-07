//! Join the original ACP member's resources under its shared cleanup budget.

use std::sync::atomic::Ordering;

use super::{AcpCloseOutcome, AcpResources, HostMcp, Owned};
use crate::thread_assembler::ClosePurpose;

impl AcpResources {
    /// The join is borrowed in place throughout every await. Cancelling a waiter
    /// cannot take it from this owner; Pending keeps worker and usage for retry.
    pub(crate) async fn close(&self) -> AcpCloseOutcome {
        self.close_with_purpose(ClosePurpose::Preserve).await
    }

    pub(crate) async fn close_with_purpose(&self, purpose: ClosePurpose) -> AcpCloseOutcome {
        self.cancel();
        // A replacement releases the member operation gate while waiting for the
        // SDK. Do not retire storage before its attachment publication settles.
        let Ok(_publication) =
            tokio::time::timeout_at(self.cleanup.deadline(), self.composer_publication.lock())
                .await
        else {
            tracing::warn!("ACP Composer publication remains pending during member close");
            let mut outcome = self.outcome().await;
            outcome.local_complete = false;
            outcome
                .driver_error
                .get_or_insert_with(|| "ACP Composer publication remains pending".into());
            return outcome;
        };
        let _gate = self.association_gate.lock().await;
        let mut owned = self.owned.lock().await;
        self.close_unpublished_and_projections(&mut owned).await;
        let mut host_mcp = self.host_mcp.lock().await;
        self.close_host_transport(&mut owned, &mut host_mcp).await;
        self.join_driver_and_reports(&mut owned).await;
        // Closes admission only after every producer settled; a pending producer keeps
        // the execution lease and its facts for the next close.
        let statistics_complete = self.end_statistics(&mut owned).await;
        self.join_interaction_wakeup(&mut owned).await;
        let host_calls_complete = host_mcp.as_ref().is_none_or(HostMcp::protocol_closed);
        let persistence_complete =
            host_calls_complete && self.close_workflow_persistence(&mut owned).await;
        // The catalog installer must be gone before its Program closes: it builds and registers
        // the whole catalog and holds this member's workspace tools. A pending join keeps the
        // handle (and with it the close responsibility) for the next attempt and stops the close
        // here, so nothing below can be reported complete or released early.
        let installer_complete = match host_mcp.as_mut() {
            None => true,
            Some(service) => {
                match service
                    .join_catalog_installer(self.cleanup.deadline())
                    .await
                {
                    Ok(()) => true,
                    Err(error) => {
                        owned.driver_error.get_or_insert_with(|| error.to_string());
                        false
                    }
                }
            }
        };
        let program_complete = installer_complete
            && match host_mcp.as_ref() {
                None => true,
                Some(service) => {
                    match tokio::time::timeout_at(
                        self.cleanup.deadline(),
                        service.close_program(purpose),
                    )
                    .await
                    {
                        Ok(Ok(())) => true,
                        Ok(Err(error)) => {
                            owned.driver_error.get_or_insert_with(|| error.to_string());
                            false
                        }
                        Err(_) => {
                            owned.driver_error.get_or_insert_with(|| {
                                "ACP Program owner shutdown remains pending".into()
                            });
                            false
                        }
                    }
                }
            };
        if program_complete {
            self.start_workspace_close(&owned).await;
        }
        let workspace_complete = program_complete && self.join_workspace_close(&mut owned).await;
        // The member's own MCP owner joins on the same budget. A pending join keeps the owner,
        // its usage lease and its SSH/account references for the next attempt.
        let mcp_complete = self.join_mcp_close(&mut owned).await;
        if workspace_complete && host_calls_complete {
            self.close_host_tools(&mut owned, &mut host_mcp).await;
        }
        let local_complete = owned.join.is_none()
            && owned.association.is_none()
            && owned.activity_join.is_none()
            && owned.title_join.is_none()
            && owned.report_join.is_none()
            && owned.measurement_join.is_none()
            && statistics_complete
            && persistence_complete
            && host_mcp.is_none()
            && workspace_complete
            && mcp_complete;
        if !local_complete {
            tracing::warn!(
                driver_pending = owned.join.is_some(),
                association_pending = owned.association.is_some(),
                projection_pending = owned.activity_join.is_some()
                    || owned.title_join.is_some()
                    || owned.report_join.is_some()
                    || owned.measurement_join.is_some(),
                statistics_complete,
                persistence_complete,
                host_transport_complete = host_calls_complete,
                host_tools_retained = host_mcp.is_some(),
                installer_complete,
                program_complete,
                workspace_complete,
                mcp_complete,
                "ACP member retained resources after its close attempt"
            );
        }
        let closed_account = if local_complete {
            self.mcp_frontend
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            let account = owned.account.take();
            owned.usage = None;
            self.obligations.store(false, Ordering::Release);
            account
        } else {
            None
        };
        let outcome = AcpCloseOutcome {
            exit: owned.exit.clone(),
            local_complete,
            driver_error: owned.driver_error.clone(),
        };
        drop(owned);
        if let Some(account) = closed_account {
            account.notify_member_closed();
        }
        outcome
    }

    /// Ends this execution's statistics admission only once every producer
    /// settled: the driver and the measurement worker joined, and the SDK handed
    /// over the observations it had already claimed outside its lock. Until then
    /// the lease and the facts stay open for the next close instead of rejecting
    /// a late terminal; the wait only depends on SDK tasks, never on this closer.
    async fn end_statistics(&self, owned: &mut Owned) -> bool {
        if owned.statistics_ended || self.statistics().is_none() {
            return true;
        }
        if owned.join.is_some() || owned.measurement_join.is_some() {
            return false;
        }
        if let Some(session) = self.session.get()
            && tokio::time::timeout_at(self.cleanup.deadline(), session.statistics_settled())
                .await
                .is_err()
        {
            owned
                .driver_error
                .get_or_insert_with(|| "ACP statistics delivery is pending".into());
            return false;
        }
        owned.statistics_ended = true;
        if let Some(statistics) = self.statistics() {
            statistics.end_execution();
        }
        true
    }

    async fn close_workflow_persistence(&self, owned: &mut Owned) -> bool {
        // A running wakeup may still need to settle a known unsent attempt.
        // Keep the old owner until both that settlement and any earlier writes drain.
        if owned.interaction_wakeup_join.is_some() {
            return false;
        }
        if owned.workflow_persistence_closed {
            return true;
        }
        let Some(owner) = self.workflow_plan.get() else {
            return true;
        };
        let closing = owned.workflow_persistence_close.get_or_insert_with(|| {
            let owner = owner.clone();
            tokio::spawn(async move { owner.close_persistence().await })
        });
        let Ok(result) = tokio::time::timeout_at(self.cleanup.deadline(), closing).await else {
            owned
                .driver_error
                .get_or_insert_with(|| "ACP workflow persistence shutdown is pending".into());
            return false;
        };
        owned.workflow_persistence_close = None;
        match result
            .map_err(anyhow::Error::from)
            .and_then(|result| result)
        {
            Ok(()) => {
                owned.workflow_persistence_closed = true;
                true
            }
            Err(error) => {
                owned.driver_error.get_or_insert_with(|| {
                    format!("ACP workflow persistence shutdown failed: {error:#}")
                });
                false
            }
        }
    }

    async fn join_interaction_wakeup(&self, owned: &mut Owned) {
        let Some(join) = owned.interaction_wakeup_join.as_mut() else {
            return;
        };
        let Ok(result) = tokio::time::timeout_at(self.cleanup.deadline(), join).await else {
            owned.driver_error.get_or_insert_with(|| {
                self.interaction_wakeup_error
                    .borrow()
                    .clone()
                    .unwrap_or_else(|| "ACP interaction wakeup shutdown is pending".into())
            });
            return;
        };
        owned.interaction_wakeup_join = None;
        if let Err(error) = result
            .map_err(anyhow::Error::from)
            .and_then(|result| result)
        {
            owned
                .driver_error
                .get_or_insert_with(|| format!("ACP interaction wakeup failed: {error}"));
        }
    }

    async fn close_unpublished_and_projections(&self, owned: &mut Owned) {
        // Measurement admission already stopped with the cancellation above; the in-flight
        // read settles within the shared budget, otherwise the estimate simply remains.
        if let Some(join) = owned.measurement_join.as_mut()
            && let Ok(result) = tokio::time::timeout_at(self.cleanup.deadline(), join).await
        {
            owned.measurement_join = None;
            if let Err(error) = result {
                owned.driver_error = Some(format!("ACP measurement worker failed: {error}"));
            }
        }
        if let Some(join) = owned.activity_join.as_mut()
            && let Ok(result) = tokio::time::timeout_at(self.cleanup.deadline(), join).await
        {
            owned.activity_join = None;
            if let Err(error) = result {
                owned.driver_error = Some(format!("ACP activity projection failed: {error}"));
            }
        }
        if let Some(join) = owned.title_join.as_mut()
            && let Ok(result) = tokio::time::timeout_at(self.cleanup.deadline(), join).await
        {
            owned.title_join = None;
            if let Err(error) = result {
                owned.driver_error = Some(format!("ACP title projection failed: {error}"));
            }
        }
        // No driver was launched: dropping it settles SDK opened() waiters.
        drop(owned.driver.take());
    }

    async fn start_workspace_close(&self, owned: &Owned) {
        // Begin independent local cleanup before observing the peer's close. A stalled prompt
        // must not consume the shared budget while commands/LSP and the MCP transport sit idle.
        if !owned.workspace_closed
            && let Some(tools) = self.workspace_tools.get()
        {
            let mut closing = self.workspace_close.lock().await;
            if closing.is_none() {
                let tools = tools.clone();
                *closing = Some(tokio::spawn(async move { tools.close().await }));
            }
        }
    }

    async fn close_host_transport(&self, owned: &mut Owned, host_mcp: &mut Option<HostMcp>) {
        if let Some(service) = host_mcp.as_mut() {
            match tokio::time::timeout_at(self.cleanup.deadline(), service.close()).await {
                Ok(Ok(())) => {
                    if let Some(mcp) = self.mounted_mcp.get() {
                        mcp.injected.store(false, Ordering::Release);
                    }
                }
                Ok(Err(error)) => {
                    owned.driver_error = Some(error.to_string());
                }
                Err(_) => {
                    owned.driver_error = Some("ACP Host MCP shutdown is pending".into());
                }
            }
        }
    }

    async fn join_driver_and_reports(&self, owned: &mut Owned) {
        if owned.join.is_some() {
            // A failed protocol close must not short-circuit physical reclamation.
            if let Some(session) = self.session.get()
                && let Err(error) = session.close().await
                && !matches!(error, pl_acp::session::Error::Closed)
            {
                owned.driver_error.get_or_insert_with(|| error.to_string());
            }
            let deadline = self.cleanup.deadline();
            if let Some(join) = owned.join.as_mut()
                && let Ok(result) = tokio::time::timeout_at(deadline, join).await
            {
                match result {
                    Ok(exit) => owned.exit = Some(exit),
                    Err(error) => owned.driver_error = Some(error.to_string()),
                }
                owned.join = None;
            }
        }
        if owned.join.is_none() {
            self.join_report(&mut owned.report_join).await;
            // The driver's retained Exit is the same source, including its final legal tail.
            if owned.report_join.is_none()
                && let Some(completed) = owned
                    .exit
                    .as_ref()
                    .and_then(|exit| exit.last_completed.clone())
                && completed.completion_sequence > self.delivered_sequence.load(Ordering::Acquire)
                && let Some(delivery) = self.report_delivery.get()
            {
                owned.report_join = Some(tokio::spawn(Self::deliver_report(
                    delivery.clone(),
                    self.delivered_sequence.clone(),
                    self.delivery_error.clone(),
                    completed,
                )));
                self.join_report(&mut owned.report_join).await;
            }
        }
    }

    async fn join_workspace_close(&self, owned: &mut Owned) -> bool {
        if owned.workspace_closed || self.workspace_tools.get().is_none() {
            return true;
        }
        let mut closing = self.workspace_close.lock().await;
        let join = closing.as_mut().expect("workspace cleanup join");
        let result = if join.is_finished() {
            Some(join.await)
        } else {
            tokio::time::timeout_at(self.cleanup.deadline(), join)
                .await
                .ok()
        };
        let Some(result) = result else {
            owned.driver_error = Some("ACP workspace task cleanup is pending".into());
            return false;
        };
        *closing = None;
        match result
            .map_err(anyhow::Error::from)
            .and_then(|result| result)
        {
            Ok(()) => {
                owned.workspace_closed = true;
                true
            }
            Err(error) => {
                owned.driver_error = Some(error.to_string());
                false
            }
        }
    }

    async fn close_host_tools(&self, owned: &mut Owned, host_mcp: &mut Option<HostMcp>) {
        if let Some(service) = host_mcp.as_ref()
            && service.protocol_closed()
        {
            match tokio::time::timeout_at(self.cleanup.deadline(), service.close_tools()).await {
                Ok(Ok(())) => *host_mcp = None,
                Ok(Err(error)) => owned.driver_error = Some(error.to_string()),
                Err(_) => owned.driver_error = Some("ACP Host tool close remains pending".into()),
            }
        }
    }

    /// Joins this member's MCP owner after the shared cancellation already closed admission.
    ///
    /// The owner's own close sequences `runtime.shutdown` before `finish_preparation`, so a
    /// producer waiter can never wait for the worker it is itself awaiting. Nothing here holds
    /// `owned` or `host_mcp` across the wait, so a waiting watcher cannot re-enter those locks.
    async fn join_mcp_close(&self, owned: &mut Owned) -> bool {
        let Some(owner) = self.mcp.current() else {
            return true;
        };
        let Some(factory) = self.mcp_factory.get() else {
            owned
                .driver_error
                .get_or_insert_with(|| "ACP member MCP owner has no closing authority".into());
            return false;
        };
        let result =
            tokio::time::timeout_at(self.cleanup.deadline(), factory.close_mcp_owner(&owner)).await;
        match result {
            Ok(Ok(())) => {
                self.mcp.remove(&owner);
                true
            }
            Ok(Err(error)) => {
                owned
                    .driver_error
                    .get_or_insert_with(|| format!("ACP member MCP shutdown failed: {error:#}"));
                false
            }
            Err(_) => {
                owned
                    .driver_error
                    .get_or_insert_with(|| "ACP member MCP shutdown remains pending".into());
                false
            }
        }
    }
}
