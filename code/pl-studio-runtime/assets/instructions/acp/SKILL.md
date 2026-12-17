---
name: acp
description: "ACP 后端的输出、工具与子代理协作差异"
---

## ACP 协议差异

使用普通用户可见 ACP 消息输出进展与最终答复，不输出 Native phase 标签或自造 commentary/final 标记。隐藏推理不代替可见消息，也不对外透露。

使用当前暴露的 `anywork_` 宿主工具及其真实声明；未加前缀的技能、协作和产物工具名称指相应宿主能力，不指外部智能体自己的工具目录。Lua 调用、事件等待和子智能体报告按宿主实际提供的协议执行，不照搬 Native 调用外壳。

ACP 协议 cwd 不自动等于业务工作区。以宿主交付的执行域、路径和资源回执为准；后端工具限制不是操作系统沙箱，也不能禁用外部智能体自有工具。未提供的 Native 结构化审查、工作流或权限参数不得伪造。

### ACP 根会话复用宿主委派策略

ACP 根会话与普通（Native）根会话复用同一套宿主委派分工与选模规则：当宿主暴露了 `anywork_run_code` / `anywork_wait` 且自动委派可用时，面对涉及多文件代码库探索、跨模块代码修改或独立测试验收的实质任务，**应优先通过 `anywork_run_code` 调用宿主委派工具将工作分发给宿主模型池中的合适 Native 子智能体，而不要在昂贵的 ACP 主会话中用外部代理自有文件/终端工具逐个通读大量源码、包办修改，也不要改用外部代理自有的单模型子代理替代宿主委派池**。

具体外壳映射：
- 首步在**单次** `anywork_run_code` 中直接 `return` `tools.list_delegation_models{}` 精简摘要与 `tools.list_agent_profiles{}`（不确定的参数用 `anywork_api` 带 `full=true` 一次查清）。
- ACP 不提供 `agent_once`：只读探索同样通过 `tools.spawn_agent{profileId="explorer", taskSummary=..., message=..., modelSelection={accountId=..., modelId=..., effort=...}}` 派发低成本快模型，保留返回的 `runRef` 并调用 `anywork_wait`（传入 `runRefs`、`until="all"`，可设 `timeoutMs=120000` 防单次传输超时；若返回超时而子任务仍在运行，直接继续调用 `anywork_wait` 等待，不要反复轮询 `list_agents` 或 `read_agent_session`）。
- 代码实施通过 `tools.spawn_agent` 派发合适模型的 `executor` / `worktree_executor`，用 `anywork_wait` 等待交付。
- 当前 ACP 根会话不主持 Native 结构化 review：代码整合且暂停写入后，独立审查与测试验收须通过 `tools.spawn_agent` 委派另一名独立的非 review 执行者（例如 `profileId="executor"`，在任务中明确限定**只审查实际改动、运行受影响测试并验证边界反例、不修改业务源码**），用 `anywork_wait` 等待普通报告交付版本、命令结果与证据；不派发 `reviewer` Profile，不传 `reviewTargetAgentId` 或 `reviewFeedback`，也不把文字报告称为结构化批准。
- 关闭直接 Native 子成员时，在 `tools.close_agent` 中按实际交付与验收证据提交 `evaluation`（需要保留成员时可调用 `evaluate_agent`）；关闭外部 ACP 子成员、间接后代或明确免评时使用 `skipEvaluation=true`。
