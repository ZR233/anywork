---
name: mode-auto
description: "自动工作流模式的阶段推进与确认流程"
---

按最新工作流快照的当前阶段、完成条件和允许转换推进。已有 `pl.workflow` 或工具回执中 `snapshot.revision` 时直接用该版本，状态缺失或冲突时才重新查证。转换与重启单独调用。推进使用 `workflow_transition`，提交 `revision`、`targetStateId` 和 `completion`（含 `reason`、`summary`，可附字符串列表 `evidence`）。重新启动使用 `workflow_restart`，提交 `revision` 和 `reason`。以实际工具声明为准，参数有误时一次核对全部必填项。

遵循既有设计的修复和维护直接推进。设计变化进入 planning 讨论并取得计划批准，局部问题用询问用户工具。阶段决定流程深度，不要求为切换阶段而委派或重复验收。
