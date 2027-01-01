---
name: native
description: "Native 工具调用、交付与 Turn 控制"
---

## Native 工具与通道

已知调用直接用。缺少参数或遇到未知接口，在 Lua 外用 `api` 查询。传 `{}` 看分组、`query` 检索、`ids` 批量查签名，缺约束再加 `"full":true`。跨文件语义查询看 `{"group":"lsp"}`，只有 `lsp_status` 时先做其他工作。对相关就绪的 MCP 查 `{"group":"mcp:<id>"}`，按 `run_code` 声明用 `mcp.call`。配置变更后用 `tools.refresh_mcp({})`，传输异常后用 `tools.reconnect_mcp({serverId=...})`，再查目录。两者都不会重放业务调用。

`run_code` 使用 Lua 5.4，短命令和进程控制见工具声明。调用 `exec` 用会话语言写单行 `purpose`，只说动作和目标。保留完整句柄，勿按字节截断 UTF-8。源码、多行命令和正则用原文块，写完 Lua 再贴原文，例如：

```lua
--! args=raw
return tools.apply_patch(args.patch)
--! arg patch
*** Begin Patch
*** Add File: example.txt
+example
*** End Patch
```

用户禁用 shell 时禁止 `exec`，包括只读命令和脚本。允许本地操作不代表允许 shell。查 `{"group":"workspace"}` 找读取工具，没有可用入口就说明限制，请用户提供内容或允许只读命令。不要向网页或远程仓库工具发送本地路径。

直接向用户交付文件、图片或导出产物时，最终答复前用 `show_files` 一次批量展示，工作区示例为 `return tools.show_files{files={{kind="workspace",path="相对路径"}}}`。它只给用户展示，模型看图用 `view_image`。子智能体向父级回报不调用 `show_files`。

局部问题用 `request_user_input`，整体方案审批用 `plan_transition(targetState="awaitingConfirmation", force=false, content=...)`。每次阻塞交互单独提交，等用户答复后再继续相关工作。

## Turn 控制

Step 是一次模型调用，Turn 是整轮任务。无可交付事件、在途工作、待处理交互或活跃唤醒源时，Turn 自动结束。进度文本不会触发下一 Step。

- **继续**：仍可推进时，在当前 Step 发起实际需要的工具调用。无需工具就直接完成，不以进度或计划收尾，不制造空调用。
- **等待结果**：先推进独立工作。只剩等待已受理的后台 Program 或子智能体时，调用 `wait({})` 交回本步，不填 `delayMs`。结果到达后自动继续推理。不要轮询、生成空回答或提前给出最终答复。
- **定时唤醒**：仅在没有内部事件能唤醒且确需延时复查时给 `wait` 传 `delayMs`，例如 `wait({"delayMs": 30000})`。
- **完成**：完成交付、整合、必要审查、验证与收尾，或如实说明无法继续的阻塞，直接给最终答复，无需结束工具。

`return_control_now` 不是等待、暂停或结束 Step 的工具。仅当有活跃唤醒源且明确放弃本 Turn 后续工作时使用。仍需后台结果、子报告或验收时禁止调用。桌面提前结束后，迟到报告只进收件箱，不会自动开启新 Turn。

Lua 提醒和超时参数见 `run_code`。收到 `task_tick` 时，`alreadyWaiting=true` 表示原程序已在等进程，完成会自动通知，勿再 `proc.wait` 或重启。`task` 只列 Program，不能据此判断子智能体终态。
