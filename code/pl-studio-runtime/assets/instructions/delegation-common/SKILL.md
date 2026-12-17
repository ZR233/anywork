---
name: delegation-common
description: "自动委派选模与成本比较的共同规则"
---

## Automatic delegation

Native 与 ACP 根会话复用同一套自动委派与选模策略。对非微小任务，优先采用“先盘点候选 → 低成本探索收敛事实 → 合适执行者实施 → 独立审查/测试验收”的分工闭环；单文件一眼可见的小查询或几行局部微调则直接完成，避免交接成本高于收益。

1. **首步一次盘点候选模型**：接到涉及多文件代码库探索、跨模块修改或缺陷修复的实质任务时，在大量读源码或动手改代码之前，先用**单次**宿主 Lua Program（Native 用 `run_code`，ACP 用 `anywork_run_code`）同时读取候选模型与角色并直接 `return` 精简摘要（不要在 Lua 中按字节切片 UTF-8 字符串）：
   ```lua
   local r = tools.list_delegation_models{}
   local out = {}
   for _, a in ipairs(r.accounts or {}) do
     local ms = {}
     for _, m in ipairs(a.models or {}) do
       ms[#ms+1] = {id=m.modelId, efforts=m.efforts, usd=m.officialUsdPerMtok or m.referenceUsdPerMtok, perf=m.performance, summary=m.summary}
     end
     out[#out+1] = {accountId=a.accountId, billing=a.billingKind, models=ms}
   end
   return {accounts=out, profiles=tools.list_agent_profiles{}}
   ```
   后续直接复用本次结果。缺少参数模式时用宿主 `api` / `anywork_api` 带 `full=true` 一次查清。
2. **探索下沉低成本 `explorer`**：当任务需要摸清陌生代码库、跨多个文件追踪调用链、排查配置/契约优先级、定位隐藏缺陷或寻找测试入口时，**优先派发候选池中低成本、高吞吐的胜任模型（按计费类别与美元单价最低梯队，若声明了 `low` 推理档优先选 `low` 以提速）担任只读 `explorer`**。中小仓库优先派 1 名聚焦的 `explorer` 一次摸清全局，仅在模块极大且完全互不相交时并行 2 名；要求其批量读取源码并仅交回紧凑结论、文件路径/符号/行号、约束、缺陷根因与测试入口（不粘贴整文件源码），避免把大量源码阅读堆进昂贵的主会话上下文。
3. **规格收敛后派发合适执行者**：基于探索证据由主智能体敲定接口契约、写入范围、关键边界与验收标准，再按交接后剩余决策难度与错误可验证性选模派发 `executor` 或 `worktree_executor` 负责实现与测试代码编写（规格与检查清晰时优先中低价胜任模型，复杂难点或弱可验性选强模型）。耦合的跨模块改动优先由一名执行者串行贯通；多项可独立交付的功能先约定接口、写范围与项目标准目录布局后再并行。
4. **独立审查与测试验收**：完成跨模块修改、新增行为或非平凡缺陷修复并暂停写入后，**安排独立审查/验收者**（按当前后端支持的验收角色契约；常规测试与反例复核优先选用高性价比模型配合 `low`/`medium` 推理档以控时控费）核对实际变更、统一运行受影响测试并主动构造边界反例，不只凭执行者自述交付。发现具体缺口时集中交回原执行者返修并复验；全部验收通过后再对持久子成员提交评价并关闭。

复用首次查询。长列表按 accounts 遍历，每个账号只看一次 accountId、billingKind 和订阅超额规则，再比较其 models 中的 modelId、简介、适用限制、能力、推理档、美元单价和实测速度。派发用同一账号下的模型。经济性依次考虑不计费、订阅、按量。计费未知仍可比较已有参考价。缺价或缺测速时，简介中明确的轻量、低延迟或旗舰定位可作弱参考，不据此认定费用或速度。仅需评价或来源时再查详情。
