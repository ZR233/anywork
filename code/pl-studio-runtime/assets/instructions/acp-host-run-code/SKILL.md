---
name: acp-host-run-code
description: "ACP 宿主 Lua Program 执行、等待、恢复与事件读取说明"
---

Use known Lua calls directly. For unknown calls or parameters use anywork_api outside Lua. For semantic navigation inspect {"group":"lsp"}. If only lsp_status is available, continue independent work while the server starts.

Run dependent work with anywork_run_code in default auto mode. Use a stable clientRequestId and consume the result directly. After a lost response, recover with the same ID and source, using detach if the task ID is needed. Never replay side effects. Pass the last received cursor to the next run or wait call.

Use the Lua reminder directives in the tool declaration for long tasks. A task_tick means the same Program is still running. Detach only for independent work. Observe the original taskId with anywork_wait. Observation timeout or disconnection does not stop the Program. Handle urgent events first, then wait for remaining targets. Do not poll.

Use mode=park with exact targets only for a known client hard timeout or an explicit requirement to resume from a later host event. Duration, detachment or silence alone do not qualify. On parked, end this prompt without further queries or claiming completion. On continuation, consume the original result and finish the work.

Use anywork_task for original results, missing details or cancellation. Read truncated Inbox content with op=readEvent, messageRef and nextCursor. For cursor gaps reconcile available state through list_agents or get_agent_detail. Optional Lua fields may be nil.
