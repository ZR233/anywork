//! Close admission and operation serialization; guarded by the session transaction lock.

use super::*;
use pl_studio_session::shutdown::MemberCloseReport;

impl SessionRuntime {
    pub async fn evict_idle(&self, id: &str) -> Result<bool, ThreadAssemblyError> {
        self.0.evict_idle_native(id, || self.close(id)).await
    }

    /// Closes one tree from leaves to root, retaining failures for a later retry.
    ///
    /// # Errors
    /// Propagates resource cleanup or concurrent preparation failures without removing the owner.
    pub(crate) async fn close_tree(
        &self,
        root: &str,
        members: &[crate::studio::store::thread_preparation::PreparationIdentity],
    ) -> Result<(), ThreadAssemblyError> {
        self.close_tree_with_purpose(root, members, ClosePurpose::Preserve)
            .await
    }

    pub(crate) async fn close_tree_for_deletion(
        &self,
        root: &str,
        members: &[crate::studio::store::thread_preparation::PreparationIdentity],
    ) -> Result<(), ThreadAssemblyError> {
        self.close_tree_with_purpose(root, members, ClosePurpose::Delete)
            .await
    }

    pub(crate) fn prepare_deletion(&self, ids: &[String]) {
        for id in ids {
            self.begin_operation_close(id, ClosePurpose::Delete);
            if let Some(thread) = self.observed_thread(id) {
                drop(self.prepare_close_for_purpose(id, &thread, ClosePurpose::Delete));
            }
        }
    }

    pub(crate) async fn close_tree_with_purpose(
        &self,
        root: &str,
        members: &[crate::studio::store::thread_preparation::PreparationIdentity],
        purpose: ClosePurpose,
    ) -> Result<(), ThreadAssemblyError> {
        let root_operation = self.agent_operation(root).await;
        let mut targets = self
            .0
            .state()
            .session
            .members
            .close_targets(root, members)?;
        if purpose == ClosePurpose::Delete {
            for (_, id) in &targets {
                self.begin_operation_close(id, purpose);
            }
        }
        let ids = targets
            .iter()
            .filter(|(_, id)| id != root)
            .map(|(_, id)| id.clone())
            .collect::<Vec<_>>();
        let _child_seals = self.seal_agent_operations(&ids).await;
        let _root_seal = self.seal_agent_operation(root);
        drop(root_operation);
        targets.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1)));
        // Broadcast cancellation to the entire tree before the first dependent wait.
        // Each close below awaits the same retained cleanup barrier.
        let owners = {
            let mut state = self.0.state();
            targets
                .iter()
                .filter_map(|(_, id)| {
                    state.session.members.entries.get_mut(id).and_then(|entry| {
                        let native = entry.native_mut().ok()?;
                        Some({
                            native.ready = false;
                            (id.clone(), native.thread.clone())
                        })
                    })
                })
                .collect::<Vec<_>>()
        };
        for (id, owner) in owners {
            self.begin_operation_close(&id, purpose);
            drop(self.prepare_close_for_purpose(&id, &owner, purpose));
        }
        // A deletion scope can contain cold intermediate members. Freeze only dependency
        // positions here; their identities do not become executable or storage owners.
        let dependencies = self
            .0
            .state()
            .session
            .members
            .close_dependencies(root, &targets, members, purpose)?;
        let mut failures = pl_studio_session::shutdown::close_subtree(
            self,
            root.to_owned(),
            purpose,
            Some(&dependencies),
            AcpCloseWait::Bounded,
        )
        .await
        .into_iter()
        .flat_map(|report| {
            let id = report.thread_id;
            report
                .errors
                .into_iter()
                .map(move |error| (id.clone(), error))
        });
        match failures.next() {
            None => {
                if purpose == ClosePurpose::Delete {
                    // All frozen identities, including cold intermediates, passed through the
                    // operation seals and real collaboration joins above. Check every registry
                    // owner before acknowledging a durable private preparation.
                    let services = {
                        let state = self.0.state();
                        for member in members {
                            let id = &member.thread_id;
                            if state.session.members.entries.contains_key(id)
                                || state.session.is_admitted(id)
                            {
                                return Err(ThreadAssemblyError::Preparing(id.clone()));
                            }
                        }
                        state.host.agent_services.clone()
                    };
                    if let Some(services) = services {
                        for member in members {
                            let record = services
                                .store
                                .thread_preparation_for_deletion(&member.thread_id)
                                .await
                                .map_err(|source| ThreadAssemblyError::Resource {
                                    operation: "read deletion preparation",
                                    source: source.into(),
                                })?;
                            if let Some(record) = record {
                                if record.identity != *member {
                                    return Err(ThreadAssemblyError::Identity(
                                        member.thread_id.clone(),
                                    ));
                                }
                                if !record.published && !record.deletion_stopped {
                                    services
                                        .store
                                        .confirm_preparation_stop_for_deletion(&member.thread_id)
                                        .await
                                        .map_err(|source| ThreadAssemblyError::Resource {
                                            operation: "acknowledge drained deletion preparation",
                                            source: source.into(),
                                        })?;
                                }
                            }
                        }
                    }
                }
                Ok(())
            }
            Some((id, first)) => Err(ThreadAssemblyError::SubtreeClose {
                id,
                first: Box::new(first),
                others: failures.collect(),
            }),
        }
    }

    /// Closes an owner, including failed unpublished assembly, while retaining failed closes for retry.
    ///
    /// # Errors
    /// Returns in-progress assembly or the actual Thread shutdown failure.
    pub async fn close(&self, id: &str) -> Result<(), ThreadAssemblyError> {
        self.close_for_purpose(id, ClosePurpose::Preserve, AcpCloseWait::Bounded)
            .await
    }

    pub(crate) async fn close_for_purpose(
        &self,
        id: &str,
        purpose: ClosePurpose,
        wait: AcpCloseWait,
    ) -> Result<(), ThreadAssemblyError> {
        let mut report = self.close_facts(id, false);
        let outcome = self
            .close_for_purpose_report(id, purpose, wait, &mut report)
            .await;
        scoped_close_result(id, outcome, report.errors)
    }

    async fn close_for_purpose_report(
        &self,
        id: &str,
        purpose: ClosePurpose,
        wait: AcpCloseWait,
        report: &mut MemberCloseReport,
    ) -> Result<(), ThreadAssemblyError> {
        let purpose = self.operation_close_purpose(id, purpose);
        let _seal = self.seal_agent_operation(id);
        self.begin_operation_close(id, purpose);
        if let Some((_, thread)) = self.admit_thread_close(id)? {
            drop(self.prepare_close_for_purpose(id, &thread, purpose));
        }
        let operation = self.agent_operation(id).await;
        self.close_with_permit_report(id, operation, purpose, wait, report)
            .await
    }

    /// The caller retains this identity's operation permit, including cold close restoration.
    pub(crate) async fn close_with_permit(
        &self,
        id: &str,
        operation: tokio::sync::OwnedMutexGuard<()>,
    ) -> Result<(), ThreadAssemblyError> {
        self.close_with_permit_for_purpose(
            id,
            operation,
            ClosePurpose::Preserve,
            AcpCloseWait::Bounded,
        )
        .await
    }

    pub(crate) async fn close_with_permit_for_purpose(
        &self,
        id: &str,
        operation: tokio::sync::OwnedMutexGuard<()>,
        purpose: ClosePurpose,
        wait: AcpCloseWait,
    ) -> Result<(), ThreadAssemblyError> {
        let mut report = self.close_facts(id, false);
        let outcome = self
            .close_with_permit_report(id, operation, purpose, wait, &mut report)
            .await;
        scoped_close_result(id, outcome, report.errors)
    }

    async fn close_with_permit_report(
        &self,
        id: &str,
        operation: tokio::sync::OwnedMutexGuard<()>,
        purpose: ClosePurpose,
        wait: AcpCloseWait,
        report: &mut MemberCloseReport,
    ) -> Result<(), ThreadAssemblyError> {
        let purpose = self.operation_close_purpose(id, purpose);
        let _seal = self.seal_agent_operation(id);
        // Signal the actual owner before a retained collaboration producer can
        // wait for its projection. close_thread awaits the original cleanup.
        if let Some((_, thread)) = self.admit_thread_close(id)? {
            drop(self.prepare_close_for_purpose(id, &thread, purpose));
        }
        let acp = self
            .0
            .state()
            .session
            .members
            .entries
            .get(id)
            .is_some_and(|entry| matches!(entry.runtime, crate::session::AgentRuntime::Acp(_)));
        drop(operation);
        if !acp && purpose == ClosePurpose::Preserve {
            self.retry_failed_review_deliveries(id)
                .await
                .map_err(|source| ThreadAssemblyError::Resource {
                    operation: "recover failed terminal review producer",
                    source: source.into(),
                })?;
        }
        self.join_root_operations(id)
            .await
            .map_err(|source| ThreadAssemblyError::Resource {
                operation: "join root collaboration operations",
                source: source.into(),
            })?;
        let operation = self.agent_operation(id).await;
        self.close_thread_report(id, operation, purpose, wait, report)
            .await?;
        self.release_all_child_wake_leases(id);
        self.discard_unpublished_child(id).await
    }

    /// Reject invalid targets before revoking delivery; a failed admitted close
    /// keeps this owner unavailable for new work until the original close retries.
    pub(crate) fn admit_thread_close(
        &self,
        id: &str,
    ) -> Result<Option<(Arc<()>, AgentHost)>, ThreadAssemblyError> {
        let mut state = self.0.state();
        if let Some(preparation) = state.session.activation.preparation(id) {
            preparation.cancellation.cancel();
        }
        if let Some(entry) = state.session.members.entries.get(id)
            && let crate::session::AgentRuntime::Acp(acp) = &entry.runtime
        {
            acp.cancel();
        }
        if state.session.activation.is_preparing_child(id) {
            return Err(ThreadAssemblyError::Preparing(id.into()));
        }
        Self::close_entry(&mut state, id)
    }

    // Internal cleanup already owns its reservation and operation permit. Only
    // external admission cancels or rejects the target's own preparation.
    pub(crate) fn close_entry(
        state: &mut State,
        id: &str,
    ) -> Result<Option<(Arc<()>, AgentHost)>, ThreadAssemblyError> {
        if state
            .session
            .activation
            .preparation(id)
            .is_some_and(|preparation| preparation.settlement.is_none())
        {
            return Err(ThreadAssemblyError::Preparing(id.into()));
        }
        if let Some((child, _)) = state
            .session
            .unpublished_children()
            .find(|(_, child)| child.parent == id)
        {
            return Err(ThreadAssemblyError::Preparing(child.clone()));
        }
        if let Some((child, _)) = state
            .session
            .members
            .entries
            .iter()
            .find(|(_, entry)| state.session.members.membership_parent(entry) == Some(id))
        {
            return Err(ThreadAssemblyError::Descendant(child.clone()));
        }
        if let Some((child, _)) = state
            .session
            .activation
            .preparations()
            .find(|(_, preparation)| preparation.parent_id.as_deref() == Some(id))
        {
            return Err(ThreadAssemblyError::Preparing(child.clone()));
        }
        Ok(state.session.members.unpublish_native(id))
    }

    pub(crate) async fn cancel_and_drain_child_preparations(
        &self,
        id: &str,
    ) -> Result<(), ThreadAssemblyError> {
        loop {
            let changed = self.0.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let preparing = {
                let mut state = self.0.state();
                if let Some(entry) = state.session.members.entries.get_mut(id) {
                    match &mut entry.runtime {
                        crate::session::AgentRuntime::Native(native) => native.ready = false,
                        crate::session::AgentRuntime::Acp(acp) => acp.cancel(),
                    }
                }
                state
                    .session
                    .activation
                    .preparing_children()
                    .filter(|(_, child)| child.parent == id)
                    .map(|(_, child)| child.cancellation.clone())
                    .collect::<Vec<_>>()
            };
            if preparing.is_empty() {
                break;
            }
            for cancellation in preparing {
                cancellation.cancel();
            }
            changed.await;
        }
        {
            let state = self.0.state();
            if let Some((child, _)) = state
                .session
                .activation
                .preparing_children()
                .find(|(_, preparing)| preparing.parent == id)
            {
                return Err(ThreadAssemblyError::Preparing(child.clone()));
            }
        }
        Ok(())
    }

    pub(crate) async fn close_native_core(
        &self,
        id: &str,
        thread: &AgentHost,
        purpose: ClosePurpose,
    ) -> Result<(), ThreadAssemblyError> {
        if purpose == ClosePurpose::Delete {
            let binding = self.retained_close_storage_binding(id);
            match close_storage::wait_with_confirmed_current(
                binding.as_deref(),
                thread,
                thread.close_for_deletion(),
            )
            .await?
            {
                Ok(()) => {}
                Err(ThreadError::Closed)
                    if thread.snapshot().lifecycle == ThreadLifecycle::Closed => {}
                Err(error) => return Err(error.into()),
            }
        } else if self.close_storage_binding(id)?.is_some() {
            self.close_storage_core(id).await?;
        } else {
            match thread.close().await {
                Ok(()) => {}
                Err(ThreadError::Closed)
                    if thread.snapshot().lifecycle == ThreadLifecycle::Closed =>
                {
                    thread.flush().await?;
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    /// Join producers without holding the gate they may need for storage repair, then
    /// revalidate the original Native owner under the reacquired identity permit.
    /// Absence is not a replacement: retained resources still need their retirement.
    async fn rejoin_native_close_operation(
        &self,
        id: &str,
        operation: tokio::sync::OwnedMutexGuard<()>,
        incarnation: &Arc<()>,
        context: &'static str,
    ) -> Result<(tokio::sync::OwnedMutexGuard<()>, bool), ThreadAssemblyError> {
        drop(operation);
        self.join_root_operations(id)
            .await
            .map_err(|source| ThreadAssemblyError::Resource {
                operation: context,
                source: source.into(),
            })?;
        let operation = self.agent_operation(id).await;
        let replaced = self
            .0
            .state()
            .session
            .members
            .entries
            .get(id)
            .is_some_and(|entry| {
                entry
                    .native()
                    .is_ok_and(|native| !Arc::ptr_eq(&native.incarnation, incarnation))
            });
        Ok((operation, replaced))
    }

    pub(crate) async fn close_thread_for_purpose(
        &self,
        id: &str,
        operation: tokio::sync::OwnedMutexGuard<()>,
        purpose: ClosePurpose,
        wait: AcpCloseWait,
    ) -> Result<(), ThreadAssemblyError> {
        let mut report = self.close_facts(id, false);
        let outcome = self
            .close_thread_report(id, operation, purpose, wait, &mut report)
            .await;
        scoped_close_result(id, outcome, report.errors)
    }

    async fn close_thread_report(
        &self,
        id: &str,
        operation: tokio::sync::OwnedMutexGuard<()>,
        purpose: ClosePurpose,
        wait: AcpCloseWait,
        report: &mut MemberCloseReport,
    ) -> Result<(), ThreadAssemblyError> {
        let _seal = self.seal_agent_operation(id);
        let acp_member = self
            .0
            .state()
            .session
            .members
            .entries
            .get(id)
            .is_some_and(|entry| matches!(entry.runtime, crate::session::AgentRuntime::Acp(_)));
        let operation = if acp_member {
            drop(operation);
            self.cancel_and_drain_child_preparations(id).await?;
            self.agent_operation(id).await
        } else {
            self.cancel_and_drain_child_preparations(id).await?;
            operation
        };
        let (thread, acp) = {
            let mut state = self.0.state();
            let thread = Self::close_entry(&mut state, id)?;
            let acp =
                state
                    .session
                    .members
                    .entries
                    .get(id)
                    .and_then(|entry| match &entry.runtime {
                        crate::session::AgentRuntime::Acp(acp) => Some(acp.clone()),
                        crate::session::AgentRuntime::Native(_) => None,
                    });
            (thread, acp)
        };
        if let Some(acp) = acp {
            drop(operation);
            let outcome = acp.clone().close_member(purpose, wait).await;
            use crate::session::AcpHostExt;
            use pl_studio_protocol::prelude::ReleaseState;
            let release = acp.host().close_release();
            report.consumers.lsp = release.lsp;
            report.consumers.ssh = [
                release.host_ipc,
                release.program,
                release.upstream_mcp,
                release.workspace,
            ]
            .into_iter()
            .fold(ReleaseState::Released, |left, right| match (left, right) {
                (ReleaseState::Retained, _) | (_, ReleaseState::Retained) => ReleaseState::Retained,
                (ReleaseState::Unknown, _) | (_, ReleaseState::Unknown) => ReleaseState::Unknown,
                _ => ReleaseState::Released,
            });
            report.delivery_stopped = release.write_permissions == ReleaseState::Released;
            report.execution_stopped = report.delivery_stopped
                && release.host_ipc == ReleaseState::Released
                && release.program == ReleaseState::Released;
            outcome?;
            let _operation = self.agent_operation(id).await;
            let mut state = self.0.state();
            state
                .session
                .members
                .finish_acp_retirement(id, acp.as_ref(), false);
            return Ok(());
        }
        let Some((incarnation, thread)) = thread else {
            return Ok(());
        };
        if report.close.resource.epoch != Some(thread.runtime_epoch()) {
            *report = self.close_facts(id, false);
        }
        self.attach_close_storage_for_purpose(id, purpose).await?;
        self.prepare_close_for_purpose(id, &thread, purpose).await?;
        // Pause queued execution and let the admitted execution settle while application CAS is
        // still available. A terminal producer must be able to save its diagnostic before this
        // core/writer is retired; closing the core first would force it to recreate its own source.
        if purpose == ClosePurpose::Preserve && thread.snapshot().lifecycle == ThreadLifecycle::Open
        {
            let binding = self.close_storage_binding(id)?;
            match close_storage::wait_with_confirmed_current(
                binding.as_deref(),
                &thread,
                thread.drain_execution(),
            )
            .await?
            {
                Ok(()) | Err(ThreadError::Closed) => {}
                Err(error) => return Err(error.into()),
            }
        }
        if purpose == ClosePurpose::Preserve && self.0.has_observation() {
            self.synchronize_observation(id).await?;
        }
        let (operation, replaced) = self
            .rejoin_native_close_operation(
                id,
                operation,
                &incarnation,
                "join review producers before core shutdown",
            )
            .await?;
        if replaced {
            *report = self.close_facts(id, false);
            return Box::pin(self.close_thread_report(id, operation, purpose, wait, report)).await;
        }
        self.close_native_core(id, &thread, purpose).await?;
        report.execution_stopped = true;
        report.obligations.through_effect_seq = Some(thread.snapshot().commit_sequence);
        let resources = self.native_resources(&thread)?;
        if purpose == ClosePurpose::Preserve
            && self.0.has_observation()
            && let Err(error) = self.synchronize_observation(id).await
        {
            // No Core can use the tools again. The original observer and any terminal
            // review obligations stay owned for retry, independent of tool release.
            self.0.finish_execution_statistics(id).await;
            if let Err(tool_error) = self
                .close_retired_native_tools(id, &resources, report)
                .await
            {
                report.errors.push(tool_error);
            }
            self.copy_native_write_acknowledgements(&thread, &resources, report);
            return Err(error);
        }
        // Core shutdown can itself publish a terminal. Its producer is registered before the
        // projection ACK. Join outside this gate: storage-only repair may need that same gate.
        let (operation, replaced) = match self
            .rejoin_native_close_operation(
                id,
                operation,
                &incarnation,
                "join terminal review delivery",
            )
            .await
        {
            Ok(value) => value,
            Err(error) => {
                let _operation = self.agent_operation(id).await;
                if self
                    .observed_thread(id)
                    .is_some_and(|current| current.same_instance(&thread))
                {
                    self.0.finish_execution_statistics(id).await;
                    if let Err(tool_error) = self
                        .close_retired_native_tools(id, &resources, report)
                        .await
                    {
                        report.errors.push(tool_error);
                    }
                    self.copy_native_write_acknowledgements(&thread, &resources, report);
                }
                return Err(error);
            }
        };
        if replaced {
            *report = self.close_facts(id, false);
            return Box::pin(self.close_thread_report(id, operation, purpose, wait, report)).await;
        }
        self.finish_native_retirement(id, &thread, &resources, &incarnation, purpose, report)
            .await?;
        let removed = self
            .0
            .state()
            .session
            .members
            .finish_native_retirement(id, &incarnation);
        drop(removed);
        Ok(())
    }

    fn close_facts(&self, id: &str, preparation: bool) -> MemberCloseReport {
        use crate::session::{AgentRuntime, PreparedResources};
        use pl_studio_protocol::prelude::{ShutdownResourceDomain as Domain, ShutdownResourceId};

        let state = self.0.state();
        let entry = state.session.members.entries.get(id);
        let epoch = entry
            .and_then(|entry| entry.native().ok())
            .map(|native| native.thread.runtime_epoch());
        let acp_instance = entry
            .and_then(|entry| match &entry.runtime {
                AgentRuntime::Acp(acp) => Some(acp.instance()),
                AgentRuntime::Native(_) => None,
            })
            .or_else(|| {
                let failed = state.session.activation.failed(id)?;
                match &failed.resources {
                    PreparedResources::Acp(acp) => Some(acp.instance()),
                    PreparedResources::Native(_) => None,
                }
            });
        let resource = ShutdownResourceId {
            domain: if acp_instance.is_some() {
                Domain::Acp
            } else {
                Domain::Thread
            },
            owner_id: self.id().to_string(),
            agent_id: entry
                .map(|entry| entry.identity.agent_id.clone())
                .or_else(|| {
                    state
                        .session
                        .activation
                        .failed(id)
                        .and_then(|failed| failed.identity.as_ref())
                        .or_else(|| {
                            state
                                .session
                                .activation
                                .preparation(id)
                                .and_then(|preparation| preparation.identity.as_ref())
                        })
                        .map(|identity| identity.agent_id.clone())
                }),
            epoch,
            resource_id: Some(match (preparation, acp_instance) {
                (true, Some(instance)) => format!("{id}:preparation:{instance}"),
                (true, None) => format!("{id}:preparation"),
                (false, Some(instance)) => format!("{id}:{instance}"),
                (false, None) => id.to_owned(),
            }),
        };
        MemberCloseReport::new(id.to_owned(), resource, acp_instance)
    }

    /// Seals shared admission, broadcasts cancellation, then closes every independent
    /// forest/branch concurrently while a global final ACK confirms all admitted preparations
    /// actually drained.
    ///
    /// 与旧实现的区别：全局 preparation 等待不再是**前置** barrier——它与独立森林/分支的关闭并发
    /// （`futures::join!`），所以某个 root 的卡住子分支/准备只阻塞它自己之外，独立资源仍立即
    /// close；但本方法**绝不**在还有已准入 `creating`/`preparing_children` 未真实排空时返回成功，
    /// 因此不会让严格关闭误判生产者已停而停止 writer / 关库 / 发布 `Stopped`。父子依赖（子关闭
    /// 确认先于需要它的父关闭）与 owner 保留规则不变：失败累计、entry 保留、可重试。
    ///
    /// Failures retain their entries and can be retried with this method or `close`.
    ///
    /// 会话收束。等待者取消只放弃自己的等待，不取消已启动的共享任务；重复调用加入同一次运行。
    /// 失败留在 Closing，旧任务结束后才允许重试剩余义务。成功后对象进入 Closed，不能 reopen。
    pub(crate) async fn close_session(&self) -> SessionCloseReport {
        self.0.close_session(self.clone()).await
    }
}

impl pl_studio_session::shutdown::ShutdownResources for SessionRuntime {
    fn member_report(&self, id: &str, preparation: bool) -> MemberCloseReport {
        self.close_facts(id, preparation)
    }

    fn cancel_admitted(&self) {
        self.0.broadcast_close_cancellation();
    }

    fn uncovered(&self, covered: &BTreeSet<String>) -> pl_studio_session::shutdown::CloseBatch {
        let state = self.0.state();
        pl_studio_session::shutdown::select_uncovered(
            &state.session.members,
            state
                .session
                .unpublished_children()
                .map(|(id, child)| (id, child.parent.as_str())),
            covered,
        )
    }

    fn child_dependencies(
        &self,
        id: &str,
        frozen: Option<&[String]>,
    ) -> (Vec<String>, Vec<String>) {
        let state = self.0.state();
        let children = frozen.map_or_else(
            || {
                state
                    .session
                    .members
                    .entries
                    .iter()
                    .filter(|(_, entry)| state.session.members.membership_parent(entry) == Some(id))
                    .map(|(child, _)| child.clone())
                    .collect()
            },
            <[String]>::to_vec,
        );
        let unpublished = state
            .session
            .unpublished_children()
            .filter(|(_, child)| child.parent == id)
            .map(|(child, _)| child.clone())
            .collect();
        (children, unpublished)
    }

    async fn drain_member_preparations(&self, id: &str) {
        self.0.await_own_preparations_drained(id).await;
    }

    async fn discard_unpublished(&self, id: &str) -> Result<(), ThreadAssemblyError> {
        self.discard_unpublished_child(id).await
    }

    async fn close_member(
        &self,
        id: &str,
        purpose: ClosePurpose,
        wait: AcpCloseWait,
        report: &mut MemberCloseReport,
    ) -> Result<(), ThreadAssemblyError> {
        self.close_for_purpose_report(id, purpose, wait, report)
            .await
    }

    async fn drain_preparations(&self) {
        self.0.await_all_preparations_drained().await;
    }

    fn failed_preparations(&self) -> Vec<String> {
        self.0
            .state()
            .session
            .activation
            .failures()
            .map(|(id, _)| id.clone())
            .collect()
    }

    async fn settle_failed_preparation(
        &self,
        id: &str,
        wait: AcpCloseWait,
    ) -> Result<(), ThreadAssemblyError> {
        self.close_failed_preparation(id, wait).await
    }

    async fn drain_collaboration(&self) -> Result<(), ThreadAssemblyError> {
        self.close_agent_operations()
            .await
            .map_err(|source| ThreadAssemblyError::Resource {
                operation: "join collaboration operations",
                source: source.into(),
            })
    }
}

fn scoped_close_result(
    id: &str,
    result: Result<(), ThreadAssemblyError>,
    additional: Vec<ThreadAssemblyError>,
) -> Result<(), ThreadAssemblyError> {
    match (result, additional.is_empty()) {
        (result, true) => result,
        (Err(first), false) => Err(ThreadAssemblyError::SubtreeClose {
            id: id.into(),
            first: Box::new(first),
            others: additional
                .into_iter()
                .map(|error| (id.into(), error))
                .collect(),
        }),
        (Ok(()), false) => unreachable!("additional close failures require a primary failure"),
    }
}
