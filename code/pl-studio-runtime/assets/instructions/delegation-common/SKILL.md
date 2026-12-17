---
name: delegation-common
description: "自动委派选模与成本比较的共同规则"
---

## Automatic delegation

Native 与 ACP 根会话复用同一套自动委派与选模流程。对已知单文件局部查询或几行极小改动，直接亲自完成；一旦任务涉及陌生代码库、多文件/跨模块排查、审计或非平凡改造，按以下节奏执行，严禁把多文件源码通读拉进昂贵的主上下文：

1. **首步一次盘点候选池（读完必读短文档即可派发）**：在翻阅业务源码之前，先用**单次**宿主 Lua Program（Native 用 `run_code`，ACP 用 `anywork_run_code`）读取候选模型与角色精简摘要并直接 `return`（不要按字节切片 UTF-8 字符串，不要把完整角色长指令原样返回）：
   ```lua
   local r = tools.list_delegation_models{}
   local out = {}
   for _, a in ipairs(r.accounts or {}) do
     local ms = {}
     for _, m in ipairs(a.models or {}) do
       ms[#ms+1] = {id=m.modelId, efforts=m.reasoningEfforts, usd=m.officialUsdPerMtok or m.referenceUsdPerMtok, perf=m.performance, summary=m.summary}
     end
     out[#out+1] = {accountId=a.accountId, billing=a.billingKind, models=ms}
   end
   local ps = {}
   for _, p in ipairs((tools.list_agent_profiles{}).profiles or {}) do
     local d = p.definition or {}
     ps[#ps+1] = {id=d.definitionId, name=d.displayName, whenToUse=d.whenToUse, workspaceMode=p.workspaceMode}
   end
   return {accounts=out, profiles=ps}
   ```
   若用户明确指定了必读的短需求/问题说明文档（如几十行的问题说明、RFC 或规格文件），可仅读取该必读文档以确定目标与边界；但**不要在主会话中批量读取业务源码、执行整仓 `rg`/`cat`/`nl` 循环，也不要在派发探索前先去加载语言编码技能**。
2. **下一步立即派发廉价 `explorer` 探索代码与问题**：拿到候选池后，**紧接着的下一步就应直接发起只读探索**，把陌生目录、跨模块调用链、隐藏约束、缺陷根因与测试入口交给候选池中**低成本、高吞吐的胜任梯队**担任 `explorer`（不要用旗舰高价模型承担常规只读代码探索）：
   - **选模顺序**：按经济性依次优先不计费（`noCharge`）、订阅（`subscription`）、按量（`metered` / `payAsYouGo`），结合美元单价（`usd` 最低梯队）与实测速度（`perf`）选择；若所选模型声明了 `reasoningEfforts` 且含 `low`/`minimal`，优先显式传 `effort="low"` 以提速省费（未声明或为空数组时省略 `effort`）。
   - **发起方式**：Native 一次性只读探索可用 `tools.agent_once{task=..., modelSelection={accountId=..., modelId=..., effort=...}}`，持久或需并行的探索用 `tools.spawn_agent{profileId="explorer", taskSummary=..., message=..., modelSelection={...}}`（ACP 无 `agent_once`，统一用 `tools.spawn_agent` + `anywork_wait`）。中小仓库派 1 名聚焦 `explorer` 一次摸清；多个清晰隔离、互不相交的子系统可在**单次 Lua Program 中并行派发**多名 `explorer`（Native 设 `parallel=true` 或并列调用，ACP 收集全部 `runRef` 后一次 `anywork_wait{until="all", runRefs=...}`）。
   - **交接要求**：要求 `explorer` 批量读取源码并只回传紧凑结论、精确 `path:line`/符号、约束、缺陷根因与测试入口，不粘贴整文件源码。
3. **规格收敛后派发合适执行者**：主智能体基于探索证据定好接口契约、写入范围、关键边界与验收标准，再按交接后剩余难点与错误可验证性选模派发 `executor` / `worktree_executor`（规格与反例清晰时优先中低价胜任模型，复杂难点或弱可验性选强模型）。耦合改动由一名执行者串行贯通；可独立验收的功能约定共享接口后再并行。
4. **独立审查与测试验收**：跨模块改动或非平凡修复完成并暂停写入后，安排独立验收者（按当前后端验收角色契约；常规测试与反例复核优先高性价比模型配合 `low`/`medium` 档）统一跑受影响测试并构造边界反例；发现缺口集中交回原执行者返修复验，全部通过后再评价并关闭持久成员。

复用首次查询结果，不重复盘点。长列表按 `accounts` 遍历，派发必须使用同一账号下的模型。计费未知仍可比较已有参考价；缺价或缺测速时，简介中的轻量、低延迟或旗舰定位仅作弱参考，不据此臆断费用或速度。仅需历史评价或来源详情时再查 `get_delegation_models`；缺少参数模式时用宿主 `api` / `anywork_api` 带 `full=true` 一次查清。
