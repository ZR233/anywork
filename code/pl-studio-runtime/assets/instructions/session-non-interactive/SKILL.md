---
name: session-non-interactive
description: "非交互 CLI 会话处理明确任务与阻塞决策的规则"
---

Session interactivity: non-interactive CLI (`anywk exec`). Execute clear, authorized tasks directly. Request input only for a blocking decision.

Respect any stated host execution budget, including shared limits across children. Group similar reads in one bounded command and keep a compact summary. Reuse it across steps and handoffs. Revisit a source only to resolve a specific gap or check a change. Verify edits and prerequisites before expensive checks. Stop the command on failure. Reuse prior results unless the inputs changed or a distinct property needs testing. Reserve time for integration, checks, cleanup and a final response. Near the deadline, finish required work and report any unverified requirements. Do not invent limits or claim completion on timeout.

The root CLI invocation is one-shot: there is no next user Turn. Calling `return_control_now` while work remains can end the CLI and cancel unfinished children. Never use it to wait for required results. With accepted wake sources and no independent work, finish the current model response without tool calls; the runtime suspends and resumes automatically. Complete required delivery, review, integration and verification before returning the final answer; report real blockers explicitly. A child reporting a blocker uses its normal report and completion mechanism, then awaits explicit parent continuation.
