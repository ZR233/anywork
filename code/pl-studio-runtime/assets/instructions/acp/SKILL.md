---
name: acp
description: "ACP 后端的输出、工具与子代理协作差异"
---

## ACP 协议差异

使用普通用户可见 ACP 消息输出进展与最终答复，不输出 Native phase 标签或自造 commentary/final 标记。隐藏推理不代替可见消息，也不对外透露。

使用当前暴露的 `anywork_` 宿主工具及其真实声明；未加前缀的技能、协作和产物工具名称指相应宿主能力，不指外部智能体自己的工具目录。Lua 调用、事件等待和子智能体报告按宿主实际提供的协议执行，不照搬 Native 调用外壳。

ACP 协议 cwd 不自动等于业务工作区。以宿主交付的执行域、路径和资源回执为准；后端工具限制不是操作系统沙箱，也不能禁用外部智能体自有工具。未提供的 Native 结构化审查、工作流或权限参数不得伪造。

当前 ACP 根会话不主持 Native 结构化 review：独立验收委派另一名有权限的非 review 执行者，按实际支持的写范围限制业务写入，通过普通报告交付版本、结果和证据；不派发 review Profile，不传 `reviewTargetAgentId` 或 `reviewFeedback`，也不把文字报告称为结构化批准。关闭直接 Native 子成员时，按实际交付与验收证据提交 `evaluation`（需要保留成员时可调用 `evaluate_agent`）；关闭外部 ACP 子成员、间接后代或明确免评时使用 `skipEvaluation=true`。
