---
name: acp-delegation
description: "ACP 根智能体通过宿主派发、等待和独立验收"
---

## ACP 宿主委派调用方式

必须用宿主委派池，不用外部智能体自带的单模型子代理替代，也不在主会话用外部文件或终端工具通读多文件源码。按 `anywork_api` 返回的声明在 `anywork_run_code` 中用 `tools.spawn_agent` 派发。自动选模时同次查询候选模型和角色，多个独立子系统可一次派发。

按 `backend` 区分回执。ACP 没有 `model` 或 `messageSequence`。远端关联前失败不留成员，关联后发布失败可能留下可关闭的冷成员。若 `messageAccepted=false`，检查或关闭已保留成员，不静默重建。若已受理，后续观察登记失败也不改变受理事实。首条消息结果未知时不得自动重放。

保留每个 `runRef`，用 `anywork_wait` 的 `until="all"` 等待全部终态。观察超时后继续等原引用，不轮询目录或会话。按 `(runRef, reportRef)` 去重，缺报告时用 `read_agent_session` 查精确引用，不用最近报告顶替。

实施用 `executor` 或 `worktree_executor`。独立验收另派 `executor`，明确限定只审查实际改动、执行相关测试和验证反例，禁止改业务源码。不要派 `reviewer` 或传结构化审查参数，普通报告不代表批准。
