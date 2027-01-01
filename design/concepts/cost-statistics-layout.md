# 费用展示、统计三分页与账号用量零跳动刷新设计及实施方案

状态：交互概念稿与实施方案已就绪（概念稿见 [费用、统计与账号刷新交互原型](../prototypes/cost-statistics/index.html) 及 [原型说明](../prototypes/cost-statistics/README.md)）；本轮重构已在桌面端实施（会话费用读数与详情、统计三分页、账号零跳动刷新），本稿保留为设计基准与实施记录。

界面规约遵循 [19. 桌面界面规范](../19-studio-ui.md) 与 [仓库协作规范](../../AGENTS.md)：零冗余二级描述、通过布局与层次表达意图、核心信息与极客诊断强弱分离。

---

## 1. 设计背景与现存问题

对照当前桌面端实现，费用、统计与账号用量刷新存在四类结构性体验问题：

1. **会话顶栏费用读数隐晦且易闪烁**：多币种时仅显示 `2 种币种 部分`，无法直接读出金额；伴随实时流式调用，`部分` 与数字宽度变化会挤动左侧智能体切换器和右侧「打开工作区」按钮。
2. **会话费用详情文本堆叠、缺少子智能体消费透视**：直接平铺「标准费用 / 实际费用 / 覆盖不完整 / 两行估算 / API 尝试 / ACP 提示」，核心金额与技术诊断混杂；虽然支持按用途和账号折叠展开，但缺少直观的**各子智能体费用条形图对比**。
3. **统计页「费用」与「性能」混排冲突**：同一页面上端放带周期筛选（`最近 7 天 / 全部时间`）的「费用统计」卡片，下端紧接不受该周期控制的「模型汇总」性能表，造成时间口径误导；费用列表中大量 `0` 计价模型把性能表挤到屏外，且卡片内分页与页面底部分页产生双分页冲突。
4. **用量刷新流式插入进度条导致布局跳动**：账号页和统计面板在刷新时往垂直 `Column` 内动态插入 `LinearProgressIndicator` 与「正在刷新用量...」文本行，多张卡片异步返回时整页反复上下跳动。

---

## 2. 核心界面与交互规范

### 2.1 会话顶栏费用读数（纯文字定宽）

- **并级风格一致**：继续使用无边框、无常驻底色的纯 `TextButton`，与同排「`N` 个智能体」和「打开工作区」保持同一悬停高亮与字号。
- **直接展示金额**：主读数直接呈现标准费用（如 `$9.42 + ¥2.00`、`$1.31 + ¥0.52`、`$4.18`）；超过 2 种币种时保留前 2 种并附加 `+N`；确认为零显示 `0.00`，无记录或未知显示 `—`。
- **不体现部分覆盖标记**：移除 `部分` 文字、琥珀圆点、前缀 `≈` 等局部标记。
- **分档定宽防闪烁**：全部金额启用 `FontFeature.tabularFigures()`，并按币种个数施加分档最小/最大宽度约束（无值/未知最小 `48 logical px`、单币种最小 `72 logical px`、双币种最小 `132 logical px`、上限 `184 logical px`），确保流式增长不抖动邻居控件。
- **悬停速览**：`Tooltip` 内展示标准费用、实际费用与计价记录比。

### 2.2 会话费用详情弹层（双维对照 + 子智能体条形图）

- **双维对比卡（点击联动）**：顶部并列「标准费用」与「实际费用」两张卡片，大字号展示主金额，右上角仅保留去重后的 `估算` / `确认` / `估算+确认` 徽标（修复当前同卡对多币种重复显示多行「估算」的问题），不放置进度条或「部分」标签；点击任意卡片切换下方图表口径。
- **子智能体与多维横向条形图**：
  - 提供分段切换 **`智能体`（默认）| `用途` | `账号` | `模型`**，以及右上角 **`行内覆盖率`** 开关。
  - **严格分币种独立成组**：不同币种绝不在展示层相加；多币种时按币种分组并各自显示币种小计，组内按金额降序排列并独立计算比例条宽度。
  - **`智能体` 分组结构**：主智能体使用主色条并标注 `主` 徽标，子智能体以 `↳` 缩进配合角色徽标（如 `实现`、`探索`、`审查`）与次强调色条呈现，副标签展示任务名与模型名。
  - **渐进式极客明细**：点击任意条形图行原地展开该行的「标准 vs 实际」金额及 `API 尝试` / `ACP 提示` 计价记录数（`账号` 分组同时呈现当前计费策略摘要）。
- **可折叠极客抽屉**：弹层底部提供默认收起的「计价覆盖」抽屉（摘要展示如 `API 607/611 · ACP 0/6`），展开后以双栏矩阵呈现标准/实际两维的 `API 尝试`、`ACP 提示`、估算/确认拆分、ACP 报告区间及账本异常状态。

### 2.3 统计页语义三分页（`费用` | `性能` | `调用记录`）

保持位于「设置 → 统计」下，不膨胀设置左侧主导航，将原有两页签升级为三语义页签：

| 页签 | 核心内容 | 时间与筛选范围 | 分页归属 |
| --- | --- | --- | --- |
| **费用**（默认） | 周期切换（`今天（默认） / 最近 7 天 / 最近 30 天 / 全部`）+ 双维 KPI 卡 + 5 分组（`模型 / 账号 / 用途 / 智能体 / 按日`）+ `计价覆盖` 开关与 `账本诊断` 抽屉 | 统一作用于本页全部费用统计 | 费用分组范围统计与分页 |
| **性能** | 四项摘要（已统计模型、累计样本、总输出词元、平均吞吐）和模型性能汇总；展开后在所属模型下比较推理强度与服务档位 | 全局最近 3,000 条有效样本 | 性能表独立底部分页 |
| **调用记录** | 模型与账号、推理强度、服务档位等筛选和单次调用明细（含 `↳` 模型不匹配高亮） | 从同一全局样本范围筛选 | 调用记录独立底部分页 |

生产布局以[桌面界面规范](../19-studio-ui.md)为准。宽屏沿列比较不同模型及其档位；窄屏按身份、主读数、补充指标、来源与证据分层。验证时应能从展开的子行直接看出它属于哪个模型，也能在连续的调用记录中沿同一位置比较吞吐和总响应。

- **折叠 `未计价` 桶**：在「费用」页的水平条形图排行底部，将所有当前口径金额为空或未知的分组（如截图中的 7 个未计价模型）收纳进默认折叠的 `未计价 · N 项 · M 次调用` 网格区，避免空白条目拉长页面。
- **按日竖向柱状图**：选中 `按日`（`utcDay`）分组时，按币种呈现竖向柱状图与悬停日读数。
- **跨页签联动**：从「性能」页签任意模型行点击「记录」按钮，直接切入「调用记录」并带入该模型筛选条件。

### 2.4 账号与费用零跳动刷新加载态

- **根因**：原实现刷新时在垂直 `Column` 内条件插入 `LinearProgressIndicator` 与底部「正在刷新用量...」文本行，导致列表与每张卡片高度随请求阶段反复变化。
- **零跳动规范**：
  1. **容器内顶边叠层细条**：在圆角用量框（以及「费用统计」卡片）外层使用 `ClipRRect` + `Stack`，加载态时在 `Positioned(top: 0, left: 0, right: 0)` 渲染 `2px` 高度的 `LinearProgressIndicator`，**流式高度占位恒为 `0px`**。
  2. **既有内容保持原位并微降透明度**：已有余额/额度数据时通过 `AnimatedOpacity`（如 `0.62`）表达正在刷新，禁止再在底部插入「正在刷新用量...」文字行；仅在冷启动尚无任何有效数据时保留单行加载占位。
  3. **固定宽度刷新按钮**：列表顶栏「刷新用量」按钮锁定宽度，刷新期间仅在按钮内旋转图标，不在列表顶部额外插入占高进度条。
  4. **测试友好性**：非加载态不挂载处于动画中的 `LinearProgressIndicator`（使用条件挂载或 `Visibility(visible: false)`/`TickerMode(enabled: false)`），防止 `WidgetTester.pumpAndSettle()` 无限等待帧动画。

---

## 3. 既有后端事实源与数据边界

```mermaid
flowchart LR
  subgraph Runtime["Rust (pl-studio-runtime) 现有能力，无需改库"]
    R1["按会话查询明细"] -->|"SessionCostsTopic"| P1["visibleSessionCostsProvider"]
    R2["按 Agent 查询明细"] -->|"queryUsageCosts(groupBy: agent)"| P2["costLedgerProvider"]
    R3["api_call_ledger / acp_cost_reports"] -->|"queryUsageCosts(model/account/purpose/utcDay)"| P2
  end
  subgraph UI["Flutter UI (code/anywork)"]
    P1 --> U1["会话顶栏 CostSummaryReadout"]
    P1 --> U2["会话详情 _SessionCostDetails"]
    P2 --> U2
    A["HeaderView.agents (StudioAgentView)"] -->|"role / parentAgentId / task"| U2
    P2 --> U3["统计页 · 费用"]
    S["StatisticsViewModel"] --> U4["统计页 · 性能 / 调用记录"]
  end
```

- **无需修改 Rust 与 SQLite Schema**：`pl-studio-runtime` 在 [calls/summary.rs](../../code/pl-studio-statistics/src/ledger/calls/summary.rs) 中已实现 `CostScope::Session` + `CostGroupBy::Agent` 预汇总查询，以及按 `model / account / purpose / utcDay` 与任意 UTC 时间窗查询。
- **Dart 侧结构化键补齐**：当前 `CostLedgerGroup` 仅把 `BridgeCostGroupKey_Agent` 格式化为拼接字符串，需在 [cost_ledger.dart](../../code/anywork/lib/src/domain/models/cost_ledger.dart) 为 `CostLedgerGroup` 补充 `AgentKey? agent` 字段并在 FRB 契约映射中直传，以便与 `HeaderView.agents`（`StudioAgentView`）精确匹配主/子智能体身份。

---

## 4. 分步实施方案（供下游实现对照执行）

### 阶段 1：共享计费模型与组件重构

1. **结构化智能体分组键**：
   - 修改 `code/anywork/lib/src/domain/models/cost_ledger.dart`：在 `CostLedgerGroup` 增加 `AgentKey? agent` 字段。
   - 修改 `code/anywork/lib/src/infrastructure/frb/studio_api_contract.dart`：在 `readCostLedger` 中为 `BridgeCostGroupKey_Agent` 填充 `agent: AgentKey(sessionId: agent.sessionId, agentId: agent.agentId)`。
2. **币种排序与紧凑金额拼接**：
   - 修改 `code/anywork/lib/src/shared/billing/cost_format.dart`：新增确定性币种排序（`USD` 优先，其余字母序）和紧凑多币种格式化（最多展示 2 种币种 + `+N`）。
3. **共享组件体系**（`code/anywork/lib/src/shared/billing/cost_overview.dart`）：
   - 重做 `CostSummaryReadout`：直接展示格式化金额，取消 `costCurrencyCount` 与 `costPartialShort` 文案，施加按币种数量分档的 `ConstrainedBox` 与 `tabularFigures`。
   - 抽取共享组件：`CostDualKpiStrip`（标准/实际可切换双卡，去重估算/确认标签）、`CostBreakdownBarList`（分币种横向条形图、行点击展开极客详情、底部折叠 `未计价` 网格）、`CostTelemetryDrawer`（默认折叠的极客覆盖与异常矩阵）。
   - 精简 `CostDetails`（供 `ContextTechnicalSummary`、`_AgentCostDetails`、`AcpCostDetailView`、`_SidebarSessionCostDetails` 复用），去除重复「估算」行和「覆盖不完整」文本。

### 阶段 2：会话顶栏与会话费用详情弹层

1. 修改 `code/anywork/lib/src/features/shell/studio_shell_chrome.dart`：
   - `_SessionCostChip` 维持无边框纯 `TextButton`，悬停 `Tooltip` 展示标准/实际与计价覆盖比例，点击打开重构后的 `_SessionCostDetails(sessionId, agents, workspaceRows)`。
   - `_SessionCostDetails` 使用 `CostDualKpiStrip` + `智能体 / 用途 / 账号 / 模型` 分段切换 + `行内覆盖率` 开关 + `CostBreakdownBarList` + 底部 `CostTelemetryDrawer`。`智能体` 分组将 `costLedgerProvider` 返回的 `AgentKey` 与 `agents` 关联，区分主智能体与 `↳` 子智能体层级。
2. 检查 `code/anywork/lib/src/features/conversation/acp/views/acp_status_bar_view.dart`：确认 ACP 底栏复用新版 `CostSummaryReadout` 与 `CostDetails` 无样式偏差。

### 阶段 3：统计页语义三分页与费用/性能视图

1. 扩展 `code/anywork/lib/src/features/settings/statistics/state/statistics_view_state.dart`：`enum StatisticsSection { costs, summaries, history }`，默认进入 `StatisticsSection.costs`。
2. 调整 `code/anywork/lib/src/features/settings/statistics/view_models/statistics_view_model.dart` 与 `statistics_connector.dart`：
   - 费用使用 `CostPeriod.today` 为默认值，另可选 7 天 / 30 天 / 全部。
   - `costs` 页签仅在可见时按需请求 `costLedgerProvider`，切换周期/分组保留旧快照并用顶边叠层细条表达刷新中；同时解析账号显示名与智能体标题供条形图渲染。
   - 保留从 `summaries`（性能）行一键跳 `history`（调用记录）并带入 `filterKey` 的联动。
3. 重构 `code/anywork/lib/src/features/settings/statistics/views/statistics_view.dart`、`cost_statistics_panel.dart` 与 `statistics_summary_widgets.dart`：
   - 顶部工具栏改为 `费用 | 性能 | 调用记录` 三段 `SegmentedButton`。
   - `费用` 页渲染新版 `CostStatisticsPanel`（含双维 KPI、5 分组、`按日` 竖向柱状图、折叠 `未计价` 桶、`账本诊断` 抽屉及独立范围页脚）。
   - `性能` 页顶部新增 4 格汇总条 + `StatisticsSummarySection` 表格。

### 阶段 4：账号与统计零跳动刷新加载态

1. 修改 `code/anywork/lib/src/features/settings/accounts/views/accounts_list_view.dart`：移除列表上方流式插入的 `LinearProgressIndicator + SizedBox(12)`；固定顶部「刷新用量」按钮宽度并在刷新态旋转图标。
2. 修改 `code/anywork/lib/src/features/settings/accounts/widgets/account_list_item.dart`、`account_usage_view.dart`、`account_usage_metrics.dart` 及 `account_details_view.dart` / `acp_account_panel.dart`：
   - 在用量圆角框采用 `ClipRRect` + `Stack`，刷新态在顶边 `Positioned(top: 0, left: 0, right: 0)` 渲染 `2px` 叠层 `LinearProgressIndicator`，既有内容通过 `AnimatedOpacity` 降透明度。
   - 当卡片已有余额或额度数据时，禁止插入顶部流式进度条与底部「正在刷新用量...」提示行。

### 阶段 5：本地化、预览、文档同步与验证

1. 更新 `code/anywork/lib/l10n/app_zh.arb` 与 `app_en.arb`（补充 `最近 30 天`、`费用`、`性能`、`未计价`、`计价覆盖`、`账本诊断`、`行内覆盖率` 等键，并视清理范围保留或移除废弃词条），运行 `cargo flutter gen-l10n`。
2. 更新 Widget Previews：
   - `code/anywork_previews/lib/src/features/billing/previews/dual_billing_previews.dart`
   - `code/anywork_previews/lib/src/features/settings/statistics/previews/statistics_previews.dart`
   - `code/anywork_previews/lib/src/features/settings/accounts/previews/accounts_previews.dart` / `account_component_previews.dart`
3. 同步更新 `design/19-studio-ui.md` 中“待重构”标记为“已实现”。
4. 更新并补充 Widget 测试（`code/anywork/test/ui/`）：
   - `dual_cost_presentation_test.dart`：验证顶栏直出多币种金额（如 `$1.31 + ¥0.52`）、无「部分/Partial」字样、数字变化时按钮宽度稳定、会话详情子智能体条形图分币种分组、统计页 `未计价` 折叠与 `utcDay` 柱状图。
   - `statistics_effort_breakdown_adapter_test.dart`：适配 `费用 / 性能 / 调用记录` 三分页切换及性能向调用记录跳转。
   - `acp_usage_metrics_test.dart`：新增零跳动回归测试，断言卡片从 `ready` 切入 `loading`（及 ACP `busy: true`）前后，下方卡片 `tester.getTopLeft(...).dy` 偏移严格等于 `0.0`。

### 验收命令

```sh
cargo flutter gen-l10n
cargo flutter analyze
cargo dart format --output=none --set-exit-if-changed lib test tool integration_test
cargo flutter test \
  test/ui/dual_cost_presentation_test.dart \
  test/ui/statistics_effort_breakdown_adapter_test.dart \
  test/ui/acp_usage_metrics_test.dart \
  test/ui/acp_header_workspace_test.dart \
  test/ui/sidebar_incremental_test.dart
cargo xtask preview-gui --headless --no-devtools
```
