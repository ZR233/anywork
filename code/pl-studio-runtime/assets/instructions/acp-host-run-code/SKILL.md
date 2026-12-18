---
name: acp-host-run-code
description: "ACP 宿主 Lua Program 执行、等待、恢复与事件读取说明"
---

Use anywork_api to find authorized tools and their exact Lua calls. For cross-file definitions or references, use anywork_api with {"group":"lsp"}. If only lsp_status is listed, continue other work and check again once the service is ready. When `[Studio Host State]` lists ready `mcp:<id>` tool groups relevant to the task, inspect them with `anywork_api` (`{"group":"mcp:<id>"}`) and prefer those specialized tools.

For work that depends on the result, call anywork_run_code in its default auto mode with Lua in input and a stable clientRequestId. Consume the returned result directly. For long tasks, prefer an explicit reminder in the first line of Lua input. Choose the next useful check (e.g. `--! idle_ms=300000`), or `--! wake_ms=-1` for completion only. A task_tick means the Program is still running. Inspect progress and resume observing the same task rather than resubmitting it. Detach only when you have independent work to do while the Program runs. If a Program is already detached, use the default observe mode of anywork_wait with its exact taskId. Set timeoutMs only for a genuine observation deadline. Observation timeout or disconnect does not stop a Program.
After a lost response, recover the accepted Program with the same clientRequestId and source (use detach if you need the task ID); do not replay side effects. Pass the last cursor you actually received to the next anywork_run_code or anywork_wait.

One Program can dispatch multiple host-managed children. Keep each accepted runRef; when all must finish, call anywork_wait once with until=all and those exact runRefs. Handle urgent events first, then wait for the remaining targets. Do not poll list_agents or task.

Use mode=park with exact targets only when a known or observed client hard timeout prevents sustained observation, or the user or task explicitly requires ending this prompt and resuming from a later host event. Do not infer a hard timeout from duration, a detached receipt, or lack of progress. If the Host returns parked, end this prompt normally without further waiting or queries. Do not claim the task is complete. On host continuation, consume the original result, finish the remaining work, and give the final answer.

Use anywork_task to recover original results, unavailable details or request cancellation. For truncated Inbox content use op=readEvent with its messageRef and follow nextCursor. Use read_agent_session with target and reportRef for exact report evidence, or list_agents/get_agent_detail to reconcile a cursor gap. In Lua, absent optional fields are nil.
