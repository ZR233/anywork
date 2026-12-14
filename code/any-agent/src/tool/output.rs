//! Producer-owned business output and its separately frozen model-facing projection.

use crate::context::{ContextContent, OpaquePayload};
use pl_agent_tool::ToolResult;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

type ProcessOutputHandoff = Box<dyn FnOnce() + Send>;

/// Transient callback shared by copies of the same original delivery.
#[derive(Clone, Default)]
struct PendingProcessOutput(Option<Arc<std::sync::Mutex<Option<ProcessOutputHandoff>>>>);

impl std::fmt::Debug for PendingProcessOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PendingProcessOutput")
    }
}

// The callback is runtime-only and does not participate in delivery identity.
impl PartialEq for PendingProcessOutput {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for PendingProcessOutput {}

/// Trusted framework control, separate from arbitrary result content.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolControl {
    #[default]
    Continue,
    EndTurn,
    AwaitInteraction,
    SkipRemaining(PlanSkipReason),
}

/// Why a dependency barrier prevented the undispatched suffix from starting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanSkipReason {
    InterruptedByInput,
    WaitFailed,
    WaitTimedOut,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum WakePolicy {
    #[default]
    Wake,
    Passive,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WakeTimerRequest {
    pub(crate) delay: std::time::Duration,
    pub(crate) reason: Option<String>,
}

/// Complete tool data and the exact content selected for the original model delivery.
///
/// The Thread supplies call identity and the tool-result role. Neither program values nor
/// content values grant authority to end a Turn, approve work, or rewrite a system instruction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolOutput {
    result: Arc<ToolResult<ContextContent>>,
    #[serde(skip)]
    wake_policy: WakePolicy,
    #[serde(skip)]
    receipt_wake: Option<crate::thread::WakeTicket>,
    #[serde(skip)]
    wake_timer: Option<WakeTimerRequest>,
    #[serde(default)]
    control: ToolControl,
    #[serde(default)]
    extension_mutations: Vec<crate::thread::extensions::ExtensionMutation>,
    #[serde(default)]
    revealed_tools: Vec<String>,
    #[serde(default)]
    interaction: Option<OpaquePayload>,
    #[serde(skip)]
    committed_external_effect: bool,
    #[serde(skip)]
    process_output_handoff: PendingProcessOutput,
}

impl ToolOutput {
    /// Freezes the author's result alongside independent framework control.
    pub fn new(result: ToolResult<ContextContent>) -> Self {
        Self {
            result: Arc::new(result),
            wake_policy: WakePolicy::default(),
            receipt_wake: None,
            wake_timer: None,
            control: ToolControl::Continue,
            extension_mutations: Vec::new(),
            revealed_tools: Vec::new(),
            interaction: None,
            committed_external_effect: false,
            process_output_handoff: PendingProcessOutput::default(),
        }
    }

    /// Allows a successful Program receipt to share the next wake with its
    /// follow-up. This transient scheduling hint is never read from tool data.
    pub fn with_receipt_wake(mut self, ticket: Option<crate::thread::WakeTicket>) -> Self {
        self.receipt_wake = ticket;
        self
    }

    pub fn receipt_wake(&self) -> Option<&crate::thread::WakeTicket> {
        self.receipt_wake.as_ref()
    }

    pub(crate) fn passive(mut self) -> Self {
        self.wake_policy = WakePolicy::Passive;
        self
    }

    pub(crate) fn wake_policy(&self) -> WakePolicy {
        self.wake_policy
    }

    pub(crate) fn with_wake_timer(
        mut self,
        delay: std::time::Duration,
        reason: Option<String>,
    ) -> Self {
        self.wake_timer = Some(WakeTimerRequest { delay, reason });
        self
    }

    pub(crate) fn has_wake_timer(&self) -> bool {
        self.wake_timer.is_some()
    }

    pub(crate) fn wake_timer(&self) -> Option<&WakeTimerRequest> {
        self.wake_timer.as_ref()
    }

    pub fn from_data(value: Value, content: Vec<ContextContent>) -> Self {
        Self::new(ToolResult::from_data(value, content))
    }

    /// Provides one compact JSON text block alongside the original program value.
    pub fn json(value: Value) -> Self {
        let content = ContextContent::Text {
            text: value.to_string().into(),
        };
        Self::from_data(value, vec![content])
    }

    /// Preserves text verbatim as both a JSON string value and a model text block.
    pub fn text(text: String) -> Self {
        let content = ContextContent::Text {
            text: text.as_str().into(),
        };
        Self::from_data(Value::String(text), vec![content])
    }

    /// Requests a host interaction; core assigns its identity and validates registered authority.
    pub fn with_interaction(mut self, payload: OpaquePayload) -> Self {
        self.interaction = Some(payload);
        self.control = ToolControl::AwaitInteraction;
        self
    }

    /// Returns the opaque interaction request material, if supplied.
    pub fn interaction(&self) -> Option<&OpaquePayload> {
        self.interaction.as_ref()
    }

    /// Proposes tool discovery changes, validated against explicit registration authority.
    pub fn with_revealed_tools(mut self, ids: Vec<String>) -> Self {
        self.revealed_tools = ids;
        self
    }

    /// Stable tool identities requested for the next model step.
    pub fn revealed_tools(&self) -> &[String] {
        &self.revealed_tools
    }

    /// Proposes opaque state changes to commit atomically with this result, subject to registration authority.
    pub fn with_extension_mutations(
        mut self,
        mutations: Vec<crate::thread::extensions::ExtensionMutation>,
    ) -> Self {
        self.extension_mutations = mutations;
        self
    }

    /// Returns proposed framework mutations; payload content alone never mutates state.
    pub fn extension_mutations(&self) -> &[crate::thread::extensions::ExtensionMutation] {
        &self.extension_mutations
    }

    /// Requests Turn completion; the Thread validates the frozen registration's control permission.
    pub fn ending_turn(mut self) -> Self {
        self.control = ToolControl::EndTurn;
        self.interaction = None;
        self
    }

    /// Prevents dispatch of the remaining plan. Requires a registered plan wait.
    pub fn skipping_remaining(mut self, reason: PlanSkipReason) -> Self {
        self.control = ToolControl::SkipRemaining(reason);
        self
    }

    /// Returns framework control without inspecting the dynamic business payload.
    pub fn control(&self) -> ToolControl {
        self.control
    }

    pub fn result(&self) -> &ToolResult<ContextContent> {
        &self.result
    }

    /// Reports an external operation whose authoritative success receipt was already obtained.
    /// This does not permit framework controls to survive cancellation.
    pub fn with_committed_external_effect(mut self) -> Self {
        self.committed_external_effect = true;
        self
    }

    pub(crate) fn take_committed_external_effect(&mut self) -> bool {
        std::mem::take(&mut self.committed_external_effect)
            && self.control == ToolControl::Continue
            && self.wake_timer.is_none()
            && self.extension_mutations.is_empty()
            && self.revealed_tools.is_empty()
            && self.interaction.is_none()
    }

    /// Binds physical retirement to the reliable History receipt for this Process delivery.
    pub fn with_process_output_handoff(mut self, handoff: impl FnOnce() + Send + 'static) -> Self {
        self.process_output_handoff = PendingProcessOutput(Some(Arc::new(std::sync::Mutex::new(
            Some(Box::new(handoff)),
        ))));
        self
    }

    pub(crate) fn has_process_output_handoff(&self) -> bool {
        self.process_output_handoff.0.is_some()
    }

    pub(crate) fn acknowledge_process_output(&self) {
        if let Some(pending) = &self.process_output_handoff.0 {
            let handoff = pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(handoff) = handoff {
                handoff();
            }
        }
    }

    pub fn data(&self) -> Option<&Value> {
        self.result.data()
    }

    /// Returns the original model projection, including on history replay.
    pub fn content(&self) -> &[ContextContent] {
        self.result.content()
    }

    pub fn details(&self) -> Option<&Value> {
        self.result.details()
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.result = Arc::new(Arc::unwrap_or_clone(self.result).with_details(details));
        self.process_output_handoff = PendingProcessOutput::default();
        self
    }

    /// Places a bounded boundary notice before author content without changing its value or controls.
    pub(crate) fn with_prepended_content(mut self, content: ContextContent) -> Self {
        let result = Arc::unwrap_or_clone(self.result);
        let details = result.details().cloned();
        let mut contents = Vec::with_capacity(result.content().len() + 1);
        contents.push(content);
        contents.extend_from_slice(result.content());
        let mut result = pl_agent_tool::ToolResult::new(result.tool_data().clone(), contents);
        if let Some(details) = details {
            result = result.with_details(details);
        }
        self.result = Arc::new(result);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::ContextContent;
    use serde_json::json;

    #[test]
    fn prepended_failure_notice_keeps_result_data_and_original_content() {
        let output = ToolOutput::from_data(
            json!({"副作用": "已完成"}),
            vec![ContextContent::Text {
                text: "original output".into(),
            }],
        )
        .with_details(json!({"detail": true}));

        let projected = output.with_prepended_content(ContextContent::Text {
            text: "nested children".into(),
        });

        assert_eq!(projected.data(), Some(&json!({"副作用": "已完成"})));
        assert_eq!(
            projected
                .content()
                .iter()
                .filter_map(|content| match content {
                    ContextContent::Text { text } => Some(text.as_ref()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            ["nested children", "original output"]
        );
        assert_eq!(projected.details(), Some(&json!({"detail": true})));
    }

    #[test]
    fn prepended_child_notice_survives_long_program_output_preview_budget() {
        let id = "task:nested:123e4567-e89b-12d3-a456-426614174000";
        let summary = format!(
            "WARNING: do not blindly replay child operations. id={id} tool_id=write succeeded. \
             Query with task op=get/read before replay."
        );
        let output =
            ToolOutput::text("x".repeat(12_000)).with_prepended_content(ContextContent::Text {
                text: summary.clone().into(),
            });

        let preview = crate::thread::background::output_preview(output.content());

        assert!(preview.starts_with(&summary));
        assert!(preview.contains(id));
        assert!(preview.len() <= 4096);
        assert!(preview.contains("do not blindly replay"));
    }
}
