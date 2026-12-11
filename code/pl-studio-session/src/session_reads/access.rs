//! Shared recovery access rules for a resolved Thread identity.
use pl_studio_protocol::{StudioError, StudioErrorCode, recovery_types::StudioRecoveryIssue};

#[derive(Clone, Copy)]
pub enum ThreadAccess {
    Read,
    Execute,
}

pub fn require_thread_access(
    issues: Vec<StudioRecoveryIssue>,
    thread_id: &str,
    workspace_id: &str,
    access: ThreadAccess,
) -> anyhow::Result<()> {
    use pl_studio_protocol::recovery_types::{
        StudioRecoveryImpact as Impact, StudioRecoveryIssueScope as Scope,
    };
    let issues = issues
        .into_iter()
        .filter(|issue| {
            let applies = match issue.scope {
                Scope::Application => true,
                Scope::Project => false,
                Scope::Thread => {
                    issue.thread_id.as_deref() == Some(thread_id)
                        && (issue.workspace_id.is_none()
                            || workspace_id.is_empty()
                            || issue.workspace_id.as_deref() == Some(workspace_id))
                }
            };
            applies
                && match issue.impact {
                    Impact::Advisory => false,
                    Impact::ExecutionBlocked => matches!(access, ThreadAccess::Execute),
                    Impact::AccessBlocked => true,
                }
        })
        .collect::<Vec<_>>();
    if issues.is_empty() {
        return Ok(());
    }
    Err(StudioError::new(
        StudioErrorCode::Unavailable,
        match access {
            ThreadAccess::Execute => "Thread execution is blocked by recovery",
            ThreadAccess::Read => "Thread access is blocked by recovery",
        },
        true,
    )
    .with_details(serde_json::to_value(issues)?)
    .into())
}
