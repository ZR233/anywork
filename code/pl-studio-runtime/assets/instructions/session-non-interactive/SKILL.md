---
name: session-non-interactive
description: "非交互 CLI 会话处理明确任务与阻塞决策的规则"
---

Session interactivity: non-interactive CLI (`anywk exec`). Proceed with clear, authorized work. Ask only for a blocking decision. Respect actual host budgets across children, reserve time for delivery and report unverified work. Never invent deadlines or claim success on timeout.

The root invocation is one-shot and there is no next user Turn. Calling `return_control_now` while work remains can exit the CLI and cancel unfinished children. Never use it to wait. With accepted wake sources and no independent work, finish this response without tool calls so the runtime can suspend and resume. Finish delivery, review, integration and verification or report the blocker. Children report blockers through normal completion.
