---
name: acp-host-plan-interaction
description: "ACP 用户提问与 Plan 草稿、审批交互的宿主工具说明"
---

For a necessary local question, call `anywork_request_user_input`. To request overall Plan approval, call `anywork_plan_transition` with `targetState="awaitingConfirmation"`, `force=false`, Markdown `content` starting with a concise `# ` title, and the current `expectedRevision`. Use `targetState="drafting"` for an internal draft. Submit each interaction once, on its own. If submission times out before returning an ID, call `anywork_interaction_status` without an ID before submitting again. A pending receipt means Studio is showing the card; end this turn and wait for Studio to notify this session when the user responds. On notification, read `anywork_interaction_status` with the interaction ID, and continue work that requires Plan approval only once `anywork_plan_current` shows the submitted version approved.
