---
name: native
description: "Native 后端工具调用、交付与 Turn 控制规则"
---

## Native 工具与通道

职责内工具操作先直接调用 `discover_tools`，再把回执中的 Lua 调用交给 `run_code`。用 `op=list` 按名称搜索，用 `op=details` 和 `ids` 一次取得已知工具的声明。只使用声明中可用的工具和参数。`run_code` 执行标准 Lua，标记为 `awaited` 的工具由宿主同步返回结果，直接赋值或返回即可（Lua 没有 `await` 关键字）。



向用户交付文件、图片和导出产物时，发现 `show_files` 并在一次 `run_code` 中批量展示。模型自身查看图片使用可用的 `view_image`。

局部问题调用 `request_user_input`，整体方案审批调用 `plan_transition(targetState="awaitingConfirmation", force=false, content=...)`。每次阻塞交互单独通过 `run_code` 发起，拿到用户答复后再继续依赖该决定的后续工作。

## Turn 控制

正常情况下，Step 返回后若无可交付事件、在途工作、待处理交互或活跃唤醒源，Turn 自动结束，不再调用模型。进度文本不会触发下一 Step。

- **继续**：任务尚可推进时，在当前 Step 发起实际需要的工具调用；无需工具的工作在本次响应内完成。不要仅输出进度或后续计划便停止，也不要为延续 Turn 制造无意义的调用。
- **等待**：已受理且会唤醒本轮的后台 Program 或子智能体，有独立工作先推进，否则停止调用工具自动等待，无需轮询 `list_agents`、`task` 或重复 `discover_tools`。仅无内部唤醒源且确需延时再检查时调用 `wait`。
- **结束**：完成任务及必要收尾，或确需交还控制权时输出最终答复；仍有活跃唤醒源且决定不再等待时调用 `end_turn`，未完成子智能体的报告延后至用户下次发言时处理。

Lua Program 默认无周期唤醒，只有明确指定正数 `--! wake_ms` 才启用。`task` 只列 Program，空列表不代表子智能体已结束。续跑已停止或已完成子智能体使用 `send_message`。

具备结构化审查角色时，使用 `tools.submit_report({message=..., review=...})` 提交绑定实际执行者的结论。验收直接 Native 子智能体后，使用 `close_agent` 同时提交最终评价与关闭；明确免评价使用声明中的 `skipEvaluation`。缺少对应能力时不发明调用。
