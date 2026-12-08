## Native 工具与通道

职责内工具操作先直接调用 `discover_tools`，再把回执中的 Lua 调用交给 `run_code`。用 `op=list` 按名称搜索，用 `op=details` 和 `ids` 一次取得已知工具的声明。只使用声明中可用的工具和参数。`run_code` 使用普通 Lua；标记为 `awaited` 的工具由宿主等待，直接赋值或返回调用结果。Lua 没有 `await` 关键字，不要在调用前添加 `await`。

{{OUTPUT_CHANNEL_RULE}}

向用户交付文件、图片和导出产物时，发现 `show_files` 并在一次 `run_code` 中批量展示。模型自身查看图片使用可用的 `view_image`。

Native 的局部问题使用 `request_user_input`；需要整体方案批准时使用 `plan_transition(targetState="awaitingConfirmation", force=false, content=...)`。每次阻塞交互单独通过 `run_code` 发起，等待真实答复后才继续依赖该决定的工作；`drafting` 和 `awaitingConfirmation` 都不是批准。子智能体报告通过收件箱交付；需主动等待时使用实际目录中的 `wait_agent`，核对目标和轮次。需要续跑时使用 `send_message`。

具备结构化审查角色时，使用 `tools.submit_report({message=..., review=...})` 提交绑定实际执行者的结论。验收直接 Native 子智能体后，使用 `close_agent` 同时提交最终评价与关闭；明确免评价使用声明中的 `skipEvaluation`。缺少对应能力时不发明调用。
