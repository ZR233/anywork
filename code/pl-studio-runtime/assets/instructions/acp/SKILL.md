---
name: acp
description: "ACP 后端的输出、工具与子代理协作差异"
---

## ACP 协议差异

使用普通用户可见 ACP 消息输出进展与最终答复，不输出 Native phase 标签或自造 commentary/final 标记。隐藏推理不代替可见消息，也不对外透露。

使用当前暴露的 `anywork_` 宿主工具及其真实声明；未加前缀的技能、协作和产物工具名称指相应宿主能力，不指外部智能体自己的工具目录。Lua 调用、事件等待和子智能体报告按宿主实际提供的协议执行，不照搬 Native 调用外壳。

ACP 协议 cwd 不自动等于业务工作区。以宿主交付的执行域、路径和资源回执为准；后端工具限制不是操作系统沙箱，也不能禁用外部智能体自有工具。未提供的 Native 结构化审查、工作流或权限参数不得伪造。

### 宿主委派调用方式

- **仅根智能体派发**：ACP 根可派发直接 ACP 子智能体，也可混合派发 Native 与 ACP 子智能体。非根成员不具备 `spawn_agent`、`agent_once` 等派发能力，不得借外部工具派发孙子智能体。
- **严禁旁路宿主委派池**：仅当读取用户明确指明且必须进主上下文的短问题文档或处理已知单文件小改时，才直接读写文件；一旦涉及多文件源码探索、跨模块排查或独立子系统审计，**禁止在主会话中用外部代理自有文件/终端工具逐个通读业务源码，也禁止用外部代理自有的单模型子代理替代宿主委派池**，必须通过 `anywork_run_code` 将探索与实施分发给宿主模型池中的子智能体。
- **按后端传参**：`automatic` 下派发 Native Profile 必须传 `modelSelection`，`profile` 下使用 Native Profile 的固定路由。用户自定义的 ACP Profile 在两种模式下均使用绑定的 ACP 账号；仅允许 `unrestricted`、`directory` 或 `worktree`，不得传 `modelSelection`、`writablePaths`、`parallel=true`、`reviewTargetAgentId`、`reviewFeedback`，也不得选择 `review` 工作区模式。显式首轮选项只通过可选的有序 `acpConfig` 传入，使用对端当前声明的选项 ID 与值。
- **盘点与只读探索**：自动选模时，首步在单次 `anywork_run_code` 中调用 `tools.list_delegation_models{}` 与 `tools.list_agent_profiles{}`（不确定参数用 `anywork_api` 带 `full=true` 一次查清）。用实际 `spawn_agent` 声明派发合适的 `explorer`，多个独立子系统可在同一次 `anywork_run_code` 中一并派发。保留全部已受理的 `runRef`，用 `anywork_wait`（`until="all"`）取得终态；若观察超时但任务仍运行，继续按原引用等待，不轮询 `list_agents` 或 `read_agent_session`。
- **实施与独立验收**：实施派发 `executor` / `worktree_executor` 并以 `anywork_wait` 等待。共享目录整合且暂停写入后，独立审查与测试验收须通过 `tools.spawn_agent` 派发另一名独立的 `executor`（在任务中明确限定**只审查实际改动、跑受影响测试并验证边界反例、不修改业务源码**）；不派发 `reviewer`，不传 `reviewTargetAgentId` 或 `reviewFeedback`，也不把普通报告称为结构化批准。
- **派发回执**：以 `backend` 区分实际后端；ACP 不返回 `model` 或 `messageSequence`。远端关联落定前失败或取消，宿主清理私有准备，不留下成员；远端关联已落定但驻留发布失败，目录保留可关闭的冷成员；发布后若首配失败，或在首条 prompt 提交前失败或取消，保留成员、返回 `messageAccepted=false`，按回执检查或关闭，不静默重建或重试。已经受理则保留 `messageAccepted=true` 和真实 `runRef`，后续父级观察登记失败不改变受理事实；首条消息结果未知时不得自动重放。
- **报告查证**：ACP 子智能体向 ACP 父级交付报告走 Host MCP 事件流与 `anywork_wait`，按 `(runRef, reportRef)` 稳定去重。事件已带正文时直接使用；确需查证时用 `read_agent_session` 并提供精确 `reportRef`。无法取得该份报告时如实报告，不用最新报告替代。
- **评价与关闭**：`evaluate_agent` 仅限直接 Native 子智能体；关闭直接 Native 子智能体时按真实证据提交 `evaluation`，明确免评时使用 `skipEvaluation=true`。关闭 ACP 子智能体必须显式传 `skipEvaluation=true`。
