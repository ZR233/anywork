use std::sync::Arc;

use pl_acp::session::{Completed, Error, Session};

use super::AcpResources;

#[derive(Default)]
pub(super) struct ReportSlot {
    delivered_sequence: u64,
    writing: bool,
    error: Option<Arc<anyhow::Error>>,
}

impl AcpResources {
    pub(in crate::studio::runtime::acp_business) fn has_parent_report_delivery(&self) -> bool {
        self.report_delivery.get().is_some()
    }

    /// Called with prompt admission held, before touching the SDK command channel.
    /// The SDK transitions atomically from active to `last_completed`, which
    /// cannot be overwritten until the single slot has been acknowledged.
    pub(in crate::studio::runtime::acp_business) fn ensure_report_slot(
        &self,
        session: &Session,
        initial: bool,
    ) -> Result<(), Error> {
        // Composer, wakeups and racing senders must not inherit the caller's private
        // recipient, even if initial configuration failed before there was a run.
        if self.direct_report.is_some() && !initial {
            return Err(Error::Closed);
        }
        if !self.has_parent_report_delivery() {
            return Ok(());
        }
        let (snapshot, ()) = session.snapshot_with(|_| ());
        if snapshot.active_run.is_some() || snapshot.stopping_run.is_some() {
            return Err(Error::Busy);
        }
        if let Some(completed) = snapshot.last_completed {
            let slot = self.report_slot.lock();
            if slot.awaiting_delivery(&completed) {
                // A coalesced hint is all we need: never queue submissions or
                // await a parent that might need the calling member's permit.
                // A callback reentering here must not schedule its own retry.
                if !slot.writing && slot.error.is_some() {
                    self.report_retry.notify_one();
                }
                return Err(Error::Busy);
            }
        }
        Ok(())
    }

    /// A read-only list must never trigger a report retry.
    pub(crate) fn report_pending(&self, completed: &Completed) -> bool {
        self.has_parent_report_delivery() && self.report_slot.lock().awaiting_delivery(completed)
    }

    pub(crate) fn delivery_error(&self) -> Option<String> {
        let error = self.report_slot.lock().error.clone();
        error.as_ref().map(ToString::to_string)
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(in crate::studio::runtime::acp_business) fn parent_report_acknowledged_for_test(
        &self,
        sequence: u64,
    ) -> bool {
        self.report_slot.lock().delivered_sequence >= sequence
    }

    pub(super) async fn settle_reports(
        &self,
        completed: Option<Completed>,
    ) -> Result<(), Arc<anyhow::Error>> {
        if !self.has_parent_report_delivery() {
            return Ok(());
        }
        let completed = completed.or_else(|| {
            // A failed driver join may not supply Exit; its frozen SDK terminal
            // is still readable by the original owner.
            self.session.get()?.snapshot_with(|_| ()).0.last_completed
        });
        match completed {
            Some(completed) => self.deliver_report(completed).await,
            None => Ok(()),
        }
    }

    pub(super) async fn deliver_report(
        &self,
        completed: Completed,
    ) -> Result<(), Arc<anyhow::Error>> {
        let Some(delivery) = self.report_delivery.get() else {
            return Ok(());
        };
        let sequence = completed.completion_sequence;
        {
            let mut slot = self.report_slot.lock();
            if sequence <= slot.delivered_sequence {
                return Ok(());
            }
            // Only the original subscription calls live delivery. Final delivery
            // joins it before retrying, including when it panicked.
            slot.writing = true;
        }
        let result = delivery(completed).await.map_err(Arc::new);
        let mut slot = self.report_slot.lock();
        slot.writing = false;
        slot.error = result.as_ref().err().cloned();
        if result.is_ok() {
            slot.delivered_sequence = sequence;
        }
        result
    }
}

impl ReportSlot {
    fn awaiting_delivery(&self, completed: &Completed) -> bool {
        completed.completion_sequence > self.delivered_sequence
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use pl_acp::session::{Exit, ExitReason, RunId, schema};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    use super::super::super::api::{AcpPrompt, submit_acp_prompt};
    use super::super::AcpReportDelivery;
    use super::super::tests::test_resources;
    use super::*;
    use crate::session::ClosePurpose;
    use crate::{StudioError, StudioErrorCode};

    #[tokio::test]
    async fn parent_report_slot_blocks_prompt_until_the_original_terminal_is_acknowledged() {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let member = test_resources();
            let _observation = member
                .observe(pl_acp::session::OpenRequest {
                    cwd: "/fixture".into(),
                    intent: pl_acp::session::Open::New,
                    cleanup: pl_acp::auth::CleanupBudget::new(std::time::Duration::from_secs(2)),
                    expected_server_version: None,
                    prepare: None,
                    on_text_performance: None,
                    statistics: None,
                })
                .await
                .unwrap();
            let (writer, reader) = tokio::io::duplex(64 * 1024);
            let (mut responses, incoming) = tokio::io::duplex(64 * 1024);
            let (prompt, mut prompts) = tokio::sync::mpsc::channel(2);
            let peer = tokio::spawn(async move {
                let mut requests = BufReader::new(reader).lines();
                let mut prompt_count = 0;
                while let Some(line) = requests.next_line().await.unwrap() {
                    let call: serde_json::Value = serde_json::from_str(&line).unwrap();
                    let result = match call["method"].as_str().unwrap() {
                        "initialize" => serde_json::json!({
                            "protocolVersion": 1,
                            "agentCapabilities": {"sessionCapabilities": {"close": {}}}
                        }),
                        "session/new" => serde_json::json!({"sessionId": "report-slot"}),
                        "session/prompt" => {
                            prompt_count += 1;
                            let (finish, wait) = tokio::sync::oneshot::channel();
                            prompt.send(finish).await.unwrap();
                            wait.await.unwrap();
                            serde_json::json!({"stopReason": "end_turn"})
                        }
                        "session/close" => serde_json::json!({}),
                        method => panic!("unexpected SDK request: {method}"),
                    };
                    let mut reply = serde_json::to_vec(&serde_json::json!({
                        "jsonrpc": "2.0", "id": call["id"], "result": result
                    }))
                    .unwrap();
                    reply.push(b'\n');
                    responses.write_all(&reply).await.unwrap();
                }
                prompt_count
            });
            let (connection, wire) = pl_acp::connection::channel(
                None,
                pl_acp::auth::CleanupBudget::new(std::time::Duration::from_secs(2)),
            );
            let wire = tokio::spawn(wire.run(writer, incoming));
            {
                let mut owned = member.owned.lock().await;
                let connection = connection.clone();
                let driver = owned.driver.take().unwrap();
                owned.join = Some(tokio::spawn(driver.run(connection)));
            }
            let session = member.session().unwrap();
            session.opened().await.unwrap();
            let (attempted, mut attempts) = tokio::sync::mpsc::channel(4);
            let weak = Arc::downgrade(&member);
            let fail_first = Arc::new(std::sync::atomic::AtomicBool::new(true));
            member
                .start_result_delivery(Arc::new(move |done| {
                    let member = weak.upgrade().unwrap();
                    let attempted = attempted.clone();
                    let fail_first = fail_first.clone();
                    Box::pin(async move {
                        // Reenter the actual collaboration admission from the
                        // parent await. The slot must return Busy without waiting
                        // for itself or allowing a recursive prompt.
                        assert!(matches!(
                            member
                                .submit_collaboration_prompt(
                                    vec!["reentrant".into()],
                                    false,
                                    &Default::default()
                                )
                                .await,
                            Err(Error::Busy)
                        ));
                        let fail = fail_first.swap(false, std::sync::atomic::Ordering::Relaxed);
                        // On the current-thread runtime, the owner records the
                        // returned result in this poll before the test wakes.
                        attempted
                            .try_send((done.run, done.completion_sequence, fail))
                            .unwrap();
                        if fail {
                            anyhow::bail!("first parent write rejected");
                        }
                        Ok(())
                    })
                }))
                .await
                .unwrap();
            // On this current-thread runtime, one poll queues the command at
            // the SDK's try_send and waits for its reply before the driver runs.
            let call = tokio_util::sync::CancellationToken::new();
            let queued = member.submit_collaboration_prompt(vec!["cancelled".into()], true, &call);
            tokio::pin!(queued);
            assert!(futures::poll!(&mut queued).is_pending());
            call.cancel();
            assert!(matches!(queued.await, Err(Error::Cancelled)));
            assert!(session.snapshot().await.unwrap().active_run.is_none());

            let first = member
                .submit_collaboration_prompt(vec!["first".into()], true, &Default::default())
                .await
                .unwrap();
            let finish_first = prompts.recv().await.unwrap();
            let replacement = submit_acp_prompt(
                &member,
                AcpPrompt::Replace {
                    content: vec!["do not queue replacement".into()],
                    run: crate::AcpRunId {
                        instance: first.instance,
                        sequence: first.sequence,
                    },
                },
            )
            .await
            .expect_err("active prompt owns the slot");
            assert_eq!(replacement.kind, crate::AcpBusinessFailureKind::Busy);

            finish_first.send(()).unwrap();
            assert_eq!(attempts.recv().await, Some((first, 1, true)));
            assert!(member.delivery_error().is_some());
            assert!(matches!(
                member
                    .submit_collaboration_prompt(
                        vec!["not admitted".into()],
                        false,
                        &Default::default()
                    )
                    .await,
                Err(Error::Busy)
            ));
            assert_eq!(attempts.recv().await, Some((first, 1, false)));
            assert!(member.delivery_error().is_none());

            let second = member
                .submit_collaboration_prompt(
                    vec!["after acknowledgement".into()],
                    false,
                    &Default::default(),
                )
                .await
                .unwrap();
            assert_ne!(first, second);
            prompts.recv().await.unwrap().send(()).unwrap();
            assert_eq!(attempts.recv().await, Some((second, 2, false)));
            session.close().await.unwrap();
            member
                .join_close(ClosePurpose::Preserve)
                .await
                .require_complete()
                .unwrap();
            assert!(
                attempts.try_recv().is_err(),
                "close must not re-deliver acknowledged reports"
            );
            connection.cancel();
            let _ = wire.await.unwrap();
            assert_eq!(
                peer.await.unwrap(),
                2,
                "only originally admitted prompts reached the peer"
            );
        })
        .await
        .expect("single-slot delivery did not settle");
    }

    #[tokio::test]
    async fn parent_report_close_retries_the_same_unacknowledged_terminal() {
        let member = test_resources();
        let terminal = |sequence| Completed {
            run: RunId {
                instance: member.instance,
                sequence,
            },
            completion_sequence: sequence,
            local_stop: None,
            result: Ok(schema::PromptResponse::new(schema::StopReason::EndTurn)),
            summary: format!("terminal {sequence}"),
            truncated: false,
            text_performance: None,
            successful_prompt_window: None,
        };
        let writer_error =
            StudioError::new(StudioErrorCode::Storage, "writer rejected report", true);
        let correlation_id = writer_error.correlation_id.clone();
        let attempts = Arc::new(Mutex::new(Vec::new()));
        let accepted = Arc::new(Mutex::new(Vec::new()));
        let callback: AcpReportDelivery = Arc::new({
            let attempts = attempts.clone();
            let accepted = accepted.clone();
            move |completed| {
                let attempts = attempts.clone();
                let accepted = accepted.clone();
                let writer_error = writer_error.clone();
                Box::pin(async move {
                    let sequence = completed.completion_sequence;
                    let mut attempts = attempts.lock().unwrap();
                    attempts.push(sequence);
                    // First live write and the first close attempt fail for the same
                    // sequence. This is a frozen report, not a fresh prompt.
                    if sequence == 2 && attempts.len() <= 3 {
                        return Err(writer_error.into());
                    }
                    accepted.lock().unwrap().push((sequence, completed.summary));
                    Ok(())
                })
            }
        });
        assert!(member.report_delivery.set(callback).is_ok());

        member.deliver_report(terminal(1)).await.unwrap();
        member.deliver_report(terminal(1)).await.unwrap();
        member.deliver_report(terminal(2)).await.unwrap_err();
        assert!(member.delivery_error().is_some());
        // The single occupied slot leaves this exact terminal in the SDK.
        let last_completed = Some(terminal(2));
        member.owned.lock().await.join = Some(tokio::spawn(async move {
            Exit {
                reason: ExitReason::Closed,
                close_error: None,
                sdk_error: None,
                sdk_finished: true,
                cleanup_timed_out: false,
                unfinished_prompt: None,
                unfinished_controls: false,
                observation_gap: None,
                last_completed,
                auth_methods: Vec::new(),
                server_info: None,
            }
        }));

        let first = member.join_close(ClosePurpose::Preserve).await;
        let failure = first
            .require_complete()
            .expect_err("parent has not written");
        let error = failure.acp_close_error().expect("typed ACP close error");
        assert_eq!(error.code, StudioErrorCode::Storage);
        assert_eq!(error.correlation_id, correlation_id);
        assert!(error.retryable);
        assert_eq!(
            error
                .details
                .as_deref()
                .and_then(|value| value["stage"].as_str()),
            Some("finalResultDelivery")
        );
        assert_eq!(*attempts.lock().unwrap(), [1, 2, 2]);

        member
            .join_close(ClosePurpose::Preserve)
            .await
            .require_complete()
            .unwrap();
        member
            .join_close(ClosePurpose::Preserve)
            .await
            .require_complete()
            .unwrap();
        assert_eq!(*attempts.lock().unwrap(), [1, 2, 2, 2]);
        assert_eq!(
            *accepted.lock().unwrap(),
            [(1, "terminal 1".into()), (2, "terminal 2".into())],
        );
        assert!(member.delivery_error().is_none());
    }
}
