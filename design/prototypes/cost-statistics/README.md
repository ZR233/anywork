# 费用、统计三分页与账号零跳动刷新交互设计稿

[打开原型](index.html)。直接用浏览器打开，无构建、CDN 或原生依赖。
本页沿用 糊来帮（`anywork`）暹罗浅色主题调色板，仅使用原生 HTML、CSS 与 JavaScript；所有数字与记录均为合成设计样例，不连接真实会话或账户，也不作为原生验收证据。完整设计背景与分步实施方案见 [费用与统计重构方案](../../concepts/cost-statistics-layout.md)，生产界面规范见 [桌面界面规范](../../19-studio-ui.md)。

## 设计重点

- **会话顶栏纯文字定宽按钮**：去掉边框与常驻底色，保持与「智能体切换」「打开工作区」一致的纯文字按钮风格；直接展示标准费用金额（如 `$9.42 + ¥2.00`、`—`、`0.00`），使用等宽数字与按币种数量分档的固定槽宽（`48 / 72 / 132–184 logical px`），确保实时增长不引起布局闪烁。
- **不体现部分覆盖噪声**：顶栏、双维 KPI 卡与条形图行均不显示「部分」「覆盖不完整」或警告标记；精确的计价记录比（`API 尝试` / `ACP 提示`）收纳在极客按需开关（`行内覆盖率` / `计价覆盖`）与可折叠诊断抽屉中。
- **会话详情子智能体条形图**：顶部「标准费用 / 实际费用」双卡联动驱动下方分组条形图，默认按 **智能体** 展示（主智能体与 `↳` 子智能体分级着色），并支持切换 **用途 / 账号 / 模型**；不同币种严格独立成组，绝不跨币种相加。
- **统计页语义三分页**：拆分为 **「费用」|「性能」|「调用记录」** 三个独立页签。生产界面费用默认「今天」（本地零点至当前）；本历史原型只演示 7 天 / 30 天 / 全部的合成数据、5 维条形图/按日竖向柱状图及默认折叠的 `未计价` 网格区。性能与调用记录分别展示和筛选最近 3,000 条有效样本，支持从模型行跳至调用记录，不受费用周期控制。
- **账号与费用零跳动刷新**：消除向垂直 `Column` 流式插入 `LinearProgressIndicator` 与提示行造成的位移，改为用量圆角容器内顶边 `2px` 叠层细进度条（0px 占位）+ 已有内容微降透明度，刷新按钮固定宽度并在内旋转图标。

## 视图与可复现 URL 参数

使用 `?view=<id>&width=<desktop|narrow>&embed=1` 可直接定位单一视图并隐藏外围设计工作台导航：

| 参数 | 说明 |
| --- | --- |
| `?view=all` | 同时展示全部 4 个重构视图（默认） |
| `?view=header&embed=1` | 01 · 会话顶栏纯文字定宽金额与实时增长模拟 |
| `?view=dialog&embed=1` | 02 · 会话费用详情弹层（双维 KPI + 子智能体条形图 + 极客抽屉） |
| `?view=stats&embed=1` | 03 · 统计页语义三分页（费用 / 性能 / 调用记录） |
| `?view=accounts&embed=1` | 04 · 账号用量刷新零跳动加载态（新旧方案实时位移对照） |
| `&width=narrow` | 切换 360–390px 窄屏响应式布局验证 |

设计说明中的尺寸是复现样例，生产组件继续使用 Flutter 官方 [TextButton](https://api.flutter.dev/flutter/material/TextButton-class.html)、[ConstrainedBox](https://api.flutter.dev/flutter/widgets/ConstrainedBox-class.html)、[SegmentedButton](https://api.flutter.dev/flutter/material/SegmentedButton-class.html)、[Stack](https://api.flutter.dev/flutter/widgets/Stack-class.html) + [AnimatedOpacity](https://api.flutter.dev/flutter/widgets/AnimatedOpacity-class.html)、[LinearProgressIndicator](https://api.flutter.dev/flutter/material/LinearProgressIndicator-class.html) 与 [Widget Previewer](https://docs.flutter.dev/tools/widget-previewer) 实现，不引入新的第三方图表或布局库。
