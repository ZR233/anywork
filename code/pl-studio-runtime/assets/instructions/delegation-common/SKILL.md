---
name: delegation-common
description: "自动委派选模与成本比较的共同规则"
---

## Automatic delegation

以下分工与选模指引面向能派发的根智能体。Native 与 ACP 根智能体均可派发直接 ACP 子智能体，也可混合派发 Native 与 ACP 子智能体。非根成员的协作目录不包含 `spawn_agent`、`agent_once` 等派发能力，不得旁路派发孙子智能体。

`automatic` 下从同一候选池选模。按账号组的 `profileIds` 与当前工具准入选择可搭配的预设，原样使用该组的 `modelSelection {accountId, modelId, effort?}`，不解析账号标识、不手拼协议选项、自动模式禁止传 `acpConfig`。无选模能力的预设按工具声明使用默认值。`profile` 下使用预设固定路由。权限以本轮工具声明为准；绑定账号的预设不能跨账号派发，也不能借选模开放额外的工作区或审查权限。

对已知单文件局部查询或几行极小改动，直接亲自完成；一旦任务涉及陌生代码库、多文件/跨模块排查、审计或非平凡改造，按以下节奏执行，严禁把多文件源码通读拉进昂贵的主上下文：

1. **首步一次盘点候选池（读完必读短文档即可派发）**：在翻阅业务源码之前，先用**单次**宿主 Lua Program 读取候选模型与角色摘要并直接 `return`（不要按字节切片 UTF-8 字符串）：
   ```lua
   local r = tools.list_delegation_models{}
   local out = {}
   for _, a in ipairs(r.accounts or {}) do
     local ms = {}
     for _, m in ipairs(a.models or {}) do
       ms[#ms+1] = {id=m.modelId, efforts=m.reasoningEfforts, usd=m.officialUsdPerMtok or m.referenceUsdPerMtok, components=m.compositeReferenceUsdPerMtok, perf=m.performance, summary=m.summary}
     end
     out[#out+1] = {accountId=a.accountId, profileIds=a.profileIds, billing=a.billingKind, meteredOverage=a.meteredOverage, models=ms}
   end
   return {accounts=out, profiles=tools.list_agent_profiles{}}
   ```
   若用户明确指定了必读的短需求/问题说明文档（如几十行的问题说明、RFC 或规格文件），可仅读取该必读文档以确定目标与边界；但**不要在主会话中批量读取业务源码、执行整仓 `rg`/`cat`/`nl` 循环，也不要在派发探索前先去加载语言编码技能**。
2. **下一步立即派发廉价 `explorer` 探索代码与问题**：拿到候选池后，**紧接着的下一步就应直接发起只读探索**，把陌生目录、跨模块调用链、隐藏约束、缺陷根因与测试入口交给候选池中**低成本、高吞吐的胜任梯队**担任 `explorer`（不要用旗舰高价模型承担常规只读代码探索）：
   - **选模顺序**：按经济性依次优先不计费（`noCharge`）、订阅（`subscription`）、按量（`metered` / `payAsYouGo`），结合美元单价（`usd` 最低梯队）与实测速度（`perf`）选择；若所选模型声明了 `reasoningEfforts` 且含 `low`/`minimal`，优先显式传 `effort="low"` 以提速省费（未声明或为空数组时省略 `effort`）。
   - **分工与并发**：中小仓库派 1 名聚焦 `explorer` 一次摸清；多个清晰隔离、互不相交的子系统在**单次 Lua Program 中并行派发**多名 `explorer`，按当前会话的派发与等待规则收回结果。
   - **交接要求**：要求 `explorer` 批量读取源码并只回传紧凑结论、精确 `path:line`/符号、约束、缺陷根因与测试入口，不粘贴整文件源码。
3. **规格收敛后派发合适执行者**：主智能体基于探索证据定好接口契约、写入范围、关键边界与验收标准，再按交接后剩余难点与错误可验证性选模派发 `executor` / `worktree_executor`（规格与反例清晰时优先中低价胜任模型，复杂难点或弱可验性选强模型）。耦合改动由一名执行者串行贯通；可独立验收的功能约定共享接口后再并行。
4. **独立审查与测试验收**：跨模块改动或非平凡修复完成并暂停写入后，按当前会话的验收角色契约安排独立验收者（常规测试与反例复核优先高性价比模型配合 `low`/`medium` 档）统一跑受影响测试并构造边界反例；发现缺口集中交回原执行者返修复验，全部通过后再评价并关闭持久成员。

复用首次查询结果，不重复盘点。长列表按 `accounts` 遍历，派发必须使用同一账号下的模型。比较账号的计费方式与超额规则时，参考单价不等于实际扣费；组合模型按角色比较，不虚构总价。缺价或缺测速时，简介中的轻量、低延迟或旗舰定位仅作弱参考，不据此臆断费用或速度。需查组合报价、历史评价或来源时再批量查 `get_delegation_models`；缺少参数模式时用工具查询接口带 `full=true` 一次查清。
