//! Durable, monotonic child execution closure; owner shutdown alone never writes this record.
use any_agent::{context::OpaquePayload, thread::ThreadSnapshot};
use anyhow::{Result, ensure};
use std::num::NonZeroU64;

use any_agent::thread::current::RuntimeEpoch;

pub(crate) const EXTENSION: &str = "studio.agent-close";
const FORMAT: &str = "pl.studio.agent-close";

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

/// Identity of the original terminal effect, never the later close/checkpoint watermark.
pub(crate) fn terminal_report_id(
    child_id: &str,
    epoch: RuntimeEpoch,
    terminal_sequence: NonZeroU64,
) -> String {
    let generation = epoch.to_string();
    let pair = crate::studio::ids::GenerationSequence::new(&generation, terminal_sequence)
        .expect("RuntimeEpoch is a canonical generation token");
    format!(
        "studio.child.v2.{}:{child_id}:{}",
        child_id.len(),
        pair.encode(),
    )
}

/// Exact legacy encoding is accepted only where frozen persisted identities are recovered.
pub(crate) fn legacy_terminal_report_id(child_id: &str, terminal_sequence: NonZeroU64) -> String {
    format!(
        "studio.child.{}:{child_id}:{terminal_sequence}",
        child_id.len()
    )
}

/// Validates the original serialized report identity, accepting its old encoding only for a
/// report that predates the frozen runtime epoch field.
pub(crate) fn terminal_report_matches(
    message: &any_agent::thread::inbox::ThreadMessage,
    child_id: &str,
    terminal_sequence: u64,
) -> bool {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Identity {
        child_id: String,
        commit_sequence: u64,
    }

    let Some(sequence) = NonZeroU64::new(terminal_sequence) else {
        return false;
    };
    let Ok(payload) = serde_json::from_str::<serde_json::Value>(message.payload.content()) else {
        return false;
    };
    let Ok(identity) = serde_json::from_value::<Identity>(payload.clone()) else {
        return false;
    };
    if identity.child_id != child_id || identity.commit_sequence != terminal_sequence {
        return false;
    }
    let expected = match payload.get("runtimeEpoch") {
        Some(value) => {
            let Ok(epoch) = serde_json::from_value::<RuntimeEpoch>(value.clone()) else {
                return false;
            };
            terminal_report_id(child_id, epoch, sequence)
        }
        None => legacy_terminal_report_id(child_id, sequence),
    };
    message.id == expected
}

pub(crate) fn terminal_report_sequence(child_id: &str, report_ref: &str) -> Option<u64> {
    let legacy_prefix = format!("studio.child.{}:{child_id}:", child_id.len());
    if let Some(sequence) = report_ref.strip_prefix(&legacy_prefix) {
        let sequence = sequence.parse::<u64>().ok()?;
        let nonzero = NonZeroU64::new(sequence)?;
        return (legacy_terminal_report_id(child_id, nonzero) == report_ref).then_some(sequence);
    }

    let prefix = format!("studio.child.v2.{}:", child_id.len());
    let rest = report_ref.strip_prefix(&prefix)?;
    let child_bytes = rest.as_bytes().get(..child_id.len())?;
    if std::str::from_utf8(child_bytes).ok()? != child_id {
        return None;
    }
    let rest = rest.get(child_id.len()..)?.strip_prefix(':')?;
    let pair = crate::studio::ids::GenerationSequence::parse(rest)?;
    let epoch = pair.generation().parse::<RuntimeEpoch>().ok()?;
    (terminal_report_id(child_id, epoch, pair.sequence()) == report_ref)
        .then_some(pair.sequence().get())
}

/// Generation included by newly written Native report payloads; absent only in legacy reports.
pub(crate) fn terminal_report_run_id(
    message: &any_agent::thread::inbox::ThreadMessage,
) -> Option<String> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Payload {
        runtime_epoch: Option<RuntimeEpoch>,
    }

    serde_json::from_str::<Payload>(message.payload.content())
        .ok()?
        .runtime_epoch
        .map(|epoch| epoch.to_string())
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ExplicitClose {}

/// Missing records, including old Closed checkpoints, carry no provable explicit-close intent.
/// Unknown formats and malformed records are errors, never an inferred open or closed state.
pub(crate) fn is_explicitly_closed(snapshot: &ThreadSnapshot) -> Result<bool> {
    let Some(record) = snapshot.extensions.get(EXTENSION) else {
        return Ok(false);
    };
    ensure!(
        record.payload.format() == FORMAT && record.payload.version() == 1,
        "unsupported explicit child close encoding"
    );
    serde_json::from_str::<ExplicitClose>(record.payload.content())?;
    Ok(true)
}

pub(crate) fn encode() -> Result<OpaquePayload> {
    Ok(OpaquePayload::new(
        FORMAT,
        1,
        serde_json::to_string(&ExplicitClose {})?,
    )?)
}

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

#[cfg(test)]
mod identity_tests {
    use super::*;
    use any_agent::{
        context::{AgentMessageKind, OpaquePayload},
        thread::inbox::ThreadMessage,
    };

    fn report(child: &str, epoch: Option<RuntimeEpoch>, sequence: u64) -> ThreadMessage {
        let mut identity = serde_json::json!({
            "childId": child,
            "commitSequence": sequence,
        });
        if let Some(epoch) = epoch {
            identity["runtimeEpoch"] = serde_json::json!(epoch.to_string());
        }
        ThreadMessage {
            kind: AgentMessageKind::Report,
            id: match epoch {
                Some(epoch) => terminal_report_id(child, epoch, NonZeroU64::new(sequence).unwrap()),
                None => legacy_terminal_report_id(child, NonZeroU64::new(sequence).unwrap()),
            },
            source_id: format!("studio.child:{child}"),
            payload: OpaquePayload::new("pl.studio.turn-report", 3, identity.to_string()).unwrap(),
            context: Vec::new(),
        }
    }

    #[test]
    fn runtime_generation_disambiguates_terminal_report_and_exact_scope() {
        let first_epoch = RuntimeEpoch::new();
        let second_epoch = RuntimeEpoch::new();
        let first = report("same-child", Some(first_epoch), 7);
        let second = report("same-child", Some(second_epoch), 7);

        assert_ne!(first.id, second.id);
        assert!(terminal_report_matches(&first, "same-child", 7));
        assert!(terminal_report_matches(&second, "same-child", 7));
        assert!(!terminal_report_matches(&first, "other-child", 7));
        assert!(!terminal_report_matches(&first, "same-child", 8));
        assert_eq!(terminal_report_sequence("same-child", &first.id), Some(7));
        assert_eq!(terminal_report_sequence("other-child", &first.id), None);
        assert_eq!(
            terminal_report_sequence("same-child", &first.id.replace(":7", ":07")),
            None
        );
        let delimited_child = report("child:ñ", Some(first_epoch), 7);
        assert_eq!(
            terminal_report_sequence("child:ñ", &delimited_child.id),
            Some(7)
        );
    }

    #[test]
    fn old_report_reference_is_accepted_only_with_its_original_payload_shape() {
        let legacy = report("legacy-child", None, 3);
        assert_eq!(legacy.id, "studio.child.12:legacy-child:3");
        assert!(terminal_report_matches(&legacy, "legacy-child", 3));
        assert_eq!(
            terminal_report_sequence("legacy-child", &legacy.id),
            Some(3)
        );

        let mut changed = legacy.clone();
        let payload = serde_json::json!({
            "childId": "legacy-child",
            "commitSequence": 3,
            "runtimeEpoch": RuntimeEpoch::new().to_string(),
        });
        changed.payload =
            OpaquePayload::new("pl.studio.turn-report", 3, payload.to_string()).unwrap();
        assert!(!terminal_report_matches(&changed, "legacy-child", 3));

        let mut null_generation = legacy;
        let payload = serde_json::json!({
            "childId": "legacy-child",
            "commitSequence": 3,
            "runtimeEpoch": null,
        });
        null_generation.payload =
            OpaquePayload::new("pl.studio.turn-report", 3, payload.to_string()).unwrap();
        assert!(!terminal_report_matches(
            &null_generation,
            "legacy-child",
            3
        ));
    }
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
