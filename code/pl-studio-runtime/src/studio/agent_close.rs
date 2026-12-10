//! Durable, monotonic child execution closure; owner shutdown alone never writes this record.
use anyhow::Result;

pub(crate) use pl_studio_session::agent_close::{EXTENSION, encode, is_explicitly_closed};

pub(crate) fn state_error(error: &anyhow::Error) -> crate::StateError {
    // The original typed transport error remains the internal cause. Serializing its entire
    // source chain would bypass the worktree boundary's safe SSH/Git diagnostic vocabulary.
    let message = match error
        .chain()
        .find_map(|cause| cause.downcast_ref::<crate::agent::worktree::WorktreeError>())
    {
        Some(worktree @ crate::agent::worktree::WorktreeError::InvalidResource(_)) => {
            worktree.to_string()
        }
        Some(worktree) => worktree.safe_diagnostic(),
        None => format!("{error:#}"),
    };
    crate::StateError {
        code: "agentCloseIncomplete".into(),
        message: message.chars().take(2048).collect(),
        retryable: true,
    }
}

pub(crate) use pl_studio_session::native_report::terminal_report_id;

/// The Session has sealed the child's admission. Pause the existing queue before saving
/// the durable close marker, leaving already admitted execution to the normal close path.
pub(crate) async fn commit(thread: &any_agent::thread::AgentHost) -> Result<()> {
    thread.drain_execution().await?;
    if !is_explicitly_closed(&thread.snapshot())? {
        thread
            .mutate_extensions(vec![
                any_agent::thread::extensions::ExtensionMutation::Put {
                    id: EXTENSION.into(),
                    expected_revision: None,
                    payload: encode()?,
                },
            ])
            .await?;
    }
    thread.flush().await?;
    Ok(())
}

/// Cold projections expose resumability, not the previous process owner's resource lifecycle.
pub(in crate::studio) fn directory_status(
    status: crate::ThreadStatus,
    explicit: bool,
) -> crate::ThreadStatus {
    use crate::ThreadStatus;
    if explicit {
        match status {
            ThreadStatus::Closed | ThreadStatus::CloseFailed => status,
            _ => ThreadStatus::Closing,
        }
    } else if matches!(
        status,
        ThreadStatus::Closed | ThreadStatus::Closing | ThreadStatus::CloseFailed
    ) {
        ThreadStatus::Idle
    } else {
        status
    }
}
