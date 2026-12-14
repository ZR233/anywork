//! Restart resumes only saved explicit child-close jobs, without model/workspace activation.
use super::{SessionRuntime, agent_close::CloseMember, owner::StudioSessionOwner};
use anyhow::{Context, Result, ensure};
use pl_tool::collaboration::thread::WorkspaceRelease;
use std::collections::BTreeMap;

impl SessionRuntime {
    pub(crate) async fn resume_agent_closes(&self) -> Result<()> {
        let services = self
            .0
            .state()
            .host
            .agent_services
            .clone()
            .context("child close services are unavailable")?;
        let mut roots = BTreeMap::<String, Vec<(usize, CloseMember)>>::new();
        for pending in services.store.agent_closes().await? {
            if pending.execution_closed && pending.worktree_cleanup.is_terminal() {
                continue;
            }
            let identity = services.product.identity(&pending.agent_id)?;
            if &identity.session_id != self.id() {
                continue;
            }
            let depth = services
                .product
                .authorize(&pending.root_id, &pending.agent_id)?
                .len();
            let member = if matches!(
                services
                    .factory
                    .directory_member(&pending.agent_id)?
                    .agent
                    .backend,
                crate::AgentBackend::Acp { .. }
            ) {
                CloseMember::Acp(pending.agent_id)
            } else {
                CloseMember::Native(Box::new(services.product.record(&pending.agent_id)?))
            };
            roots
                .entry(pending.root_id)
                .or_default()
                .push((depth, member));
        }
        let mut failures = Vec::new();
        for (root, mut targets) in roots {
            targets.sort_by(|left, right| {
                right
                    .0
                    .cmp(&left.0)
                    .then_with(|| left.1.id().cmp(right.1.id()))
            });
            let admission = self.clone();
            let owner = self.clone();
            let recovery = services.clone();
            if let Err(error) = self
                .review_dispatcher()
                .run(
                    root,
                    "resume-close".into(),
                    move || {
                        ensure!(
                            !admission.0.state().session.close.closing,
                            "child close owner is closing"
                        );
                        Ok(())
                    },
                    // The operation owner retains this potentially large recovery state.
                    // Keep its callers' admission/wait futures small without adding a task
                    // or changing who joins work after a caller stops observing it.
                    Box::pin(async move { recovery.resume_child_close_tree(owner, targets).await }),
                )
                .await
            {
                failures.push(format!("{error:#}"));
            }
        }
        ensure!(
            failures.is_empty(),
            "child close recovery incomplete: {}",
            failures.join("; ")
        );
        Ok(())
    }
}

impl StudioSessionOwner {
    /// Restart resumes only saved explicit close jobs; the join/cleanup progress is the same one
    /// an explicit close runs after freezing its intents.
    async fn resume_child_close_tree(
        &self,
        owner: SessionRuntime,
        targets: Vec<(usize, CloseMember)>,
    ) -> Result<()> {
        let ids = targets
            .iter()
            .map(|(depth, thread)| (*depth, thread.id().to_owned()))
            .collect::<Vec<_>>();
        let _seals = owner
            .seal_agent_close(&ids, WorkspaceRelease::Preserve)
            .await?;
        let mut failures = Vec::new();
        let mut ordered = Vec::with_capacity(targets.len());
        for (_, member) in targets {
            if let CloseMember::Acp(id) = &member
                && let Err(error) = self.factory.resume_acp_child_close(id).await
            {
                failures.push(format!("{id}: {error:#}"));
                continue;
            }
            ordered.push(member);
        }
        failures.extend(self.join_closed_children(&owner, &ordered).await);
        ensure!(failures.is_empty(), "{}", failures.join("; "));
        Ok(())
    }
}
