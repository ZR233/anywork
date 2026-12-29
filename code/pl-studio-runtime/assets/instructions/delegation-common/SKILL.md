---
name: delegation-common
description: "自动委派选模与成本比较的共同规则"
---

## Automatic delegation

以下分工与选模指引面向能派发的根智能体。Native 与 ACP 根智能体均可派发直接 ACP 子智能体，也可混合派发 Native 与 ACP 子智能体。非根成员的协作目录不包含 `spawn_agent`、`agent_once` 等派发能力，不得旁路派发孙子智能体。

`automatic` 下派发时，从候选账号的 `profileIds` 取 `profileId`，原样传回同组的 `modelSelection {accountId, modelId, effort?}`，禁止传 `acpConfig`。宿主按账号派生的 ACP 入口必须选模；无选模能力的服务可用自定义预设按默认值启动。`profile` 下沿用固定路由，ACP 首轮选项可用 `acpConfig`。派发 ACP 时只允许 `unrestricted`、`directory` 或 `worktree`；禁止 `writablePaths`、`parallel=true`、`reviewTargetAgentId`、`reviewFeedback` 和 `review` 模式。

已知单文件局部问题直接处理。陌生仓库、多文件排查或非平凡改造，先读必要的短需求，再在同一次 Lua 调用中盘点候选模型与角色（`list_delegation_models`、`list_agent_profiles`）。已有有效结果直接复用。下一步按协作分工原则派胜任的低成本只读探索者，避免派发前通读源码或加载语言技能。

按当前偏好、可验证性、计费和实测表现选模。探索优先低成本高吞吐模型，支持时用低推理档。计费优先不计费、订阅、按量。同一调用可并行派发互不依赖的调查，要求只交回结论、证据位置和验证入口。实施前定好共享接口、写入范围和验收反例，整合后独立复核。缺价或缺测速时不猜测，确需详情才查 `get_delegation_models`。
