---
name: acp
description: "ACP 后端的输出、工具与子代理协作差异"
---

## ACP 协议差异

使用普通用户可见 ACP 消息输出进展与最终答复，不输出 Native phase 标签或自造 commentary/final 标记。隐藏推理不代替可见消息，也不对外透露。

使用当前暴露的 `anywork_` 宿主工具及其真实声明；未加前缀的技能、协作和产物工具名称指相应宿主能力，不指外部智能体自己的工具目录。Lua 调用、事件等待和子智能体报告按宿主实际提供的协议执行，不照搬 Native 调用外壳。

ACP 协议 cwd 不自动等于业务工作区。以宿主交付的执行域、路径和资源回执为准；后端工具限制不是操作系统沙箱，也不能禁用外部智能体自有工具。未提供的 Native 结构化审查、工作流或权限参数不得伪造。

### ACP 根会话复用宿主委派外壳映射

ACP 根会话与 Native 根会话完全复用同一套上下文保护与自动选模策略：
- **严禁旁路宿主模型池**：仅当读取用户明确指明且必须进主上下文的短问题文档或处理已知单文件小改时，才直接读写文件；一旦涉及多文件源码探索、跨模块排查或独立子系统审计，**禁止在昂贵的 ACP 主会话中用外部代理自有文件/终端工具逐个通读源码，也禁止用外部代理自有的单模型子代理替代宿主委派池**，必须通过 `anywork_run_code` 将探索与实施分发给宿主模型池中的合适 Native 子智能体。
- **盘点与只读探索**：首步在单次 `anywork_run_code` 中盘点 `tools.list_delegation_models{}` 与 `tools.list_agent_profiles{}`（不确定参数用 `anywork_api` 带 `full=true` 一次查清）。ACP 不提供 `agent_once`，只读探索统一用 `tools.spawn_agent{profileId="explorer", taskSummary=..., message=..., modelSelection={...}}`（多个独立子系统在同一次 `anywork_run_code` 中一并派发），保留全部 `runRef` 后一次调用 `anywork_wait`（`until="all"`，可设 `timeoutMs=120000`；若超时但子任务仍在运行则继续 `anywork_wait`，不轮询 `list_agents` 或 `read_agent_session`）。
- **实施与独立验收**：实施派发 `executor` / `worktree_executor` 并以 `anywork_wait` 等待。当前 ACP 根会话不主持 Native 结构化 review：整合且暂停写入后，独立审查与测试验收须通过 `tools.spawn_agent` 派发另一名独立的非 review 执行者（如 `profileId="executor"`，明确限定**只审查实际改动、跑受影响测试并验证边界反例、不修改业务源码**）；不派发 `reviewer`，不传 `reviewTargetAgentId` 或 `reviewFeedback`，也不把普通报告称为结构化批准。
- **评价与关闭**：关闭直接 Native 子成员时在 `tools.close_agent` 中按真实证据提交 `evaluation`（保留成员时用 `evaluate_agent`）；关闭外部 ACP 子成员、间接后代或明确免评时传 `skipEvaluation=true`。
