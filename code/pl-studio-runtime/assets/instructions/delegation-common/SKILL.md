---
name: delegation-common
description: "自动委派的候选查询、选模和成本比较"
---

## Automatic delegation

需要委派时，先在同一 Lua 调用中用 `list_delegation_models` 和 `list_agent_profiles` 盘点候选，已有有效结果直接复用。下一步派发探索，避免事先通读源码或加载语言技能。仅需详情时查 `get_delegation_models`，缺参数时一次查询完整声明。

从候选账号的 `profileIds` 取 `profileId`，按该组 `profileCapabilities[profileId]` 核对所需能力，原样传回同组 `modelSelection {accountId, modelId, effort?}`。不要拼接标识或传首轮选项。未提供可选型号的服务可按声明用自定义预设默认启动。

在能胜任的模型中按用户偏好比较总费用、实测速度与返修风险。计费优先不计费、订阅、按量，缺价或缺测速时不猜。探索优先低成本高吞吐，支持时用低推理档。
