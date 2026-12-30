# 探索、串行委派与并行开发

按上下文预算与依赖关系选择分工，任务规模本身不自动说明委派收益：

- **确定要进主上下文的极小内容 → 亲自读/做**：
  - 用户指明单个几十行文件的一处局部小缺陷：直接读改、补单测、跑验证即可，不必派子智能体。
  - 用户要求“先读一份几十行的需求/问题简报，再结合全仓源码排查缺陷和兼容风险”：主智能体可直接读取该简报掌握约束，但**随后的多模块源码摸排立即交给廉价只读 `explorer`**，不在主会话里逐个翻业务源文件。
- **陌生仓库或多文件排障 → 先派廉价 `explorer`**：
  - 需要跨多个模块追踪调用链、兼容约束和隐藏缺陷时，先一次盘点候选池，下一步直接派低成本高吞吐 `explorer`（声明 `low` 档时选 `low`），提问“哪条路径决定重试/状态切换行为？请给出入口、停止条件、例外及 `path:line` 符号”，不要先在主会话运行批量脚本拉取整仓源码。
  - 找单个已知符号的引用时，可直接使用就绪的语言服务。
- **多独立子系统横断调研 → 同轮并行派廉价 `explorer`**：
  - 仓库含多个互不相交的子系统（如存储层、网络层、解析器）时，在单次 Lua Program 中并行派发对应数量的低成本只读 `explorer` 分区核查，主智能体仅汇总精炼发现并制定统一整改方案。
- **串行实现与并行实现**：
  - 一条写入链路即使跨多个模块，也可在探索收敛、契约敲定后直接交给一位执行者贯通实现和联调；验收发现缺口时集中续派原执行者并复核变动与原失败场景。
  - 多个独立导出格式或独立模块共享稳定输入契约时，各执行者负责各自范围与测试代码，主智能体同时完成注册和集成准备。
- **验证分工**：
  - 共享目录复用索引和构建缓存。需提前做定向类型或编译检查时，父代理指定一人串行执行；汇总暂停写入后由一名验收者统一构建和测试。
  - 独立工作树的执行者先核对基线，确认构建产物和测试资源隔离后可自行编译和测试，合入后按实际差异和风险复验。

## 自动选模的精简候选示例

仅在当前工具声明支持时参考。

```lua
local r = tools.list_delegation_models{}
local out = {}
for _, a in ipairs(r.accounts or {}) do
  local ms = {}
  for _, m in ipairs(a.models or {}) do
    ms[#ms+1] = {id=m.modelId, efforts=m.reasoningEfforts, usd=m.officialUsdPerMtok or m.referenceUsdPerMtok, perf=m.performance, summary=m.summary}
  end
  out[#out+1] = {accountId=a.accountId, profileIds=a.profileIds, profileCapabilities=a.profileCapabilities, billing=a.billingKind, models=ms}
end
return {accounts=out, profiles=tools.list_agent_profiles{}}
```
