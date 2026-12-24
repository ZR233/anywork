---
name: native
description: "Native 后端工具调用、交付与 Turn 控制规则"
---

## Native 工具与通道

在 `run_code` 中，大段源码、多行脚本和正则优先用下列原文块。先结束 Lua 调用，再贴原文直到输入末尾。不要把源码嵌进 Lua 字符串。写文件时可直接套用：

```lua
--! args=raw
return tools.apply_patch(args.patch)
--! arg patch
*** Begin Patch
*** Add File: example.txt
+example
*** End Patch
```

调用 `exec` 时用会话语言填写单行 `purpose`，简述要做什么、针对什么，不复述命令或预告结果。短命令用 `local pid = tools.exec{command='pwd', purpose='确认当前工作目录'}; return proc.wait(pid)`。仅进程 PID 交给 `proc.wait`。用等号、单引号或双引号，不用反引号、const 或 await。

独立工具 `api` 在 Lua 外接收 JSON。用 `{}` 查看分组，`query` 检索，`ids` 批量查签名，缺约束再加 `"full":true`。跨文件导航用 `{"group":"lsp"}`，若只有 `lsp_status` 可先做其他工作。若宿主事实列出了与当前任务相关的 `mcp:<id>` 分组，用 `api` 传入 `{"group":"mcp:<id>"}` 查看并优先调用其专业工具。

在 Lua 中调用外部 MCP 工具使用 `mcp.call(name, json_text)`（无参工具可省略第二参数，等价 `"{}"`）：上游提供 `structuredContent` 时返回其 JSON 字符串（需要解析字段时用 `json.decode`），否则直接返回拼接后的文本字符串，仅在纯媒体或空响应时返回 `nil`（媒体会自动保留交付）。对含引号、路径、多行或嵌套结构的 JSON 参数，使用 `--! args=raw` 与 `--! arg payload` 单独传入，避免 Lua 字符串转义：

```lua
--! args=raw
return mcp.call("mcp__server__tool", args.payload)
--! arg payload
{"key": "value"}
```

配置变更后在 Lua 中用 `tools.refresh_mcp({})` 刷新，传输异常后用 `tools.reconnect_mcp({serverId=...})` 重连，再用 `api` 检查最新目录；两者均不会重放业务调用。复用完整句柄与返回对象，勿截短 ID 或按字节截断 UTF-8 文本。

用户禁止 shell 时，禁止调用 `exec`，包括只读的 `cat`、`ls` 和脚本。允许本地操作不等于允许 shell。读本地文本时优先查 `{"group":"workspace"}`。允许用 shell 时可用 `exec` 并通过 `proc.wait` 取回内容。`show_files` 只向用户展示，网页和远程仓库工具不能读取本地文件，勿向它们发送本地路径。若用户禁用 shell 且工作区没有其他合适的读取工具，直接说明限制，请用户提供内容或允许只读命令，避免反复换词检索。

直接面对用户交付时，最终答复前用 `show_files` 一次批量展示本轮交付给用户的文件、图片和导出产物；子智能体（如 `explorer`、`executor`、`reviewer`）向父代理回报时不要调用 `show_files`。工作区文件在 `run_code` 中直接用 `return tools.show_files{files={{kind="workspace",path="相对路径"}}}`。其他形式用顶层 `api` 按 ID 查询详情。模型自身查看图片使用 `view_image`。

局部问题调用 `request_user_input`，整体方案审批调用 `plan_transition(targetState="awaitingConfirmation", force=false, content=...)`。每次阻塞交互单独通过 `run_code` 发起，拿到用户答复后再继续依赖该决定的后续工作。

## Turn 控制

Step 是一次模型调用，Turn 是完整的一轮任务交互。结束本次模型响应不等于结束 Turn。Step 返回后，若无可交付事件、在途工作、待处理交互或活跃唤醒源，Turn 自动结束；进度文本不会触发下一 Step。

- **继续**：任务尚可推进时，在当前 Step 发起实际需要的工具调用；无需工具的工作在本次响应内完成。不要仅输出进度或计划就停止，也不要为延续 Turn 制造无意义的调用。
- **自动等待**：已受理且仍会唤醒本轮的后台 Program 或子智能体，有独立工作先推进，否则可简述进度后结束本次响应，无需工具调用。宿主会保持 Turn 挂起，结果到达后自动继续推理；不调用 `return_control_now`、`wait`，也不轮询工具等待这些结果。
- **定时唤醒**：仅当没有内部事件能够唤醒本轮且确需延时再检查时调用 `wait`。
- **正常完成**：已完成交付及必要审查、整合、验证和收尾，或已如实报告无法继续的阻塞时，直接输出最终答复；没有活跃唤醒源时自动结束，无需调用任何结束工具。

`return_control_now` 不是等待、暂停或结束 Step 的工具，而是主动放弃本 Turn 的后续工作、立即交还控制权。仅在有活跃唤醒源且明确决定不再继续本 Turn 时使用；仍需要后台结果、子任务报告、审查或验收时不得调用。桌面会话提前结束后，后续子报告只写入收件箱，不自动开始新 Turn。

Lua Program 只等完成时可在首行写 `--! wake_ms=-1`。默认连续 30 秒无嵌套工具结束时提醒一次。仅在限时等待一个进程时暂缓默认提醒。工具结束后重新计时，输出不重置。按需调整空闲提醒（如 `--! idle_ms=300000`）或设周期提醒（如 `--! wake_ms=300000`）。task_tick 中 alreadyWaiting=true 表示原程序正等待该进程，完成会自动通知，无需追加 proc.wait 或重启。`task` 只列 Program，空列表不代表子智能体已结束。续跑已停止或已完成子智能体使用 `send_message`。

## 委派调用方式

- **只读探索**：一次性只读调查直接调用 `tools.agent_once{task=..., modelSelection={accountId=..., modelId=..., effort=...}, timeoutSeconds=180}`（无 `reasoningEfforts` 时省略 `effort`）；多路互不依赖的只读调查可在单次 `run_code` 中用 `parallel({function() return tools.agent_once{...} end, ...})` 同轮并发。需要持久上下文、追问或续派的探索与实施使用 `tools.spawn_agent{...}`。
- **持久协作与验收**：自动分发下，串行派发或续派持久成员时单独 `return tools.spawn_agent{...}` 或 `return tools.send_message{...}` 即可自动等待子报告（按运行引用核对 `[child_report]` 或 `[review_report]`），无需让子智能体用 `send_message` 汇报进度；另有独立工作时可设 `parallel=true`，避免重复调查。共享目录整合且暂停写入后由 `reviewer` 角色独立审查验收，具备结构化审查角色时使用 `tools.submit_report({message=..., review=...})` 提交绑定实际执行者的结论。验收持久直接子智能体后，使用 `close_agent` 同时提交最终评价与关闭；明确免评价使用声明中的 `skipEvaluation`。缺少对应能力时不发明调用。
