# Studio Runtime 最终审计

对应 [第 17 阶段 #736](https://github.com/ZR233/anywork/issues/736) 与 [总议题 #726](https://github.com/ZR233/anywork/issues/726)。原始基线为 `976654bd9`，滚动基线为 `9f25623ea`，最后一阶段从合入 #787 的 `2160b42ff` 开始。GitHub 上阶段 01–16 均已关闭，合入提交见下方计量。逐文件的既有证据保留在[源码台账](studio-runtime-files.tsv)。#751 对当时的 392 个待确认项核对的是代表符号，本次继续追踪实际替换路径和现役调用者。

## 最后一阶段的调用链与处置

| 领域 | 核对出的调用链与负责方 | 处置及保证 |
| --- | --- | --- |
| ACP 工作流 | Host MCP → `AcpWorkflowPlanOwner` 的查询、推进、重新开始 → `PersistedAcpWorkflow::machine` 读取冻结的 Mode 和当前状态。两个写命令 → `mutate_workflow` → 原 `commit_record` → 确认文件替换 → 通知观察者。Native 工具仍从 `WorkflowMachine` 回到 Core 线程扩展提交。 | 三处冻结图装配合为一处，两条命令共用待决交互检查、状态比较和写入准备。命令各自传递调用身份、参数散列、修订及各自错误。重放、拒绝或无状态变化使用原只返回结果分支。 |
| Plan | Native 与 ACP 的现有 `PlanHost` 都运行 `pl-tool-plan`。ACP 的 `current`、`next`、`history` 共用 `confirmed_plan` 结算先前未确认的写入并读同一已确认记录。 | 删除 ACP 三处重复读取。Native 保存已校验的原始工具入参散列并使用 Core 扩展；ACP 从类型化参数生成散列并使用宿主持久化。两组操作回执各有来源。批准、撤回及主动规划继续由原 Plan 与交互所有者处理。 |
| 上下文、指令及模式 | `context_preparation/instructions.rs` 恢复 Native 已冻结指令；`mode_workflow.rs` 固定本轮 Mode 与工作流；`skill_catalog` 解析当前工作区及系统技能。ACP 由 `reconcile_run_for_turn` 组成对端宿主上下文。 | 保留。恢复指令的冻结来源和按作用域发现现役技能用于不同阶段。已冻结工作流状态与对端协议上下文归各自入口装配。核对了指令、Mode 与配置所有者，未确认同一事实被重复解析。 |
| Composer 与首条输入 | `AttachmentStaging` 管理上传槽、操作身份及取消；`sources` 一次准备每槽 `PreparedSource`，保留文件租约、文件版本、媒体事实及预览。Native 与 ACP 草稿入口分别绑定执行目标和提交回执，交给原发布跟踪器。 | 保留原件、模型可用版本、远程可达位置及预览。版本前后校验保护原件保留和提交之间的文件变更；这些读取不能按内容相似合并。主机文件、远程快照、已授权上传和可靠保留原件仍按实际来源处理。 |
| 导出与诊断 | CLI／Harbor → `RunExporter` → 成员登记、可靠交接、最终切点 → 有界队列与独立写入任务 → V4 结果、清单和内容寻址附件。Agent 退役报告提交量；关闭编排持有原任务完成对象和等待期限。 | 保留。History 查询向产品提供分页内容；导出依赖完整的可靠交接、成员终态、金额和原始字节。关闭超时留下原任务以供再次等待。归档、删除、实例锁和写入结算仍使用原生命周期所有者。 |
| ACP 工作流初始化 | `load_or_init` 在发布 owner 之前调用 `persist_workflow` 保存首次冻结文档；公开工具命令进入已发布 owner 的 `commit_record`。 | 保留。初始化写入发生在消费者尚未获得所有者时。命令事务需要候选记录、交互栅栏、未确认替换与观察通知。 |
| 外部边界 | 工作区与工具调用仍沿 `pl-tool`、远程 helper 与 `pl-lsp`；公共 HTTP/SSE、FRB、Dart SDK 与演示应用继续消费各自适配。 | 本阶段的实现改动位于现有 ACP 私有业务模块。没有新增格式、入口或第三方依赖。 |

## 实际退役的路径

| 起点路径或旧状态 | 当前负责方与验收边界 |
| --- | --- |
| `programmatic.rs`、注册入口已缺失的旧宿主工具夹具 | #738 移除无法进入生产或测试目标的实现，现役模型装配仍由 `ThreadModel` 与 `pl-model` 提供。旧格式专用测试写出移到测试编译分类。 |
| `chat/{history,read,session,tail}.rs` | #749／#751 后，实时入口为 `ConversationFeed`，固定切点和正文窗口由 `HistoryReader` 提供。测试保留顺序、稳定身份、跨组、可靠追加、故障和冷读；迁移专属表示仍有真实导入方。 |
| `history/body.rs`、`timeline/public_tool_history.rs` | #783 的 Schema 28 历史事件与资源引用持有原件。时间线成员、工具详细内容、预览及正文读取来自现役 History／资源存储。旧原件通过 27→28 的迁移读入。 |
| `studio/thread_factory/acp_lsp.rs` 与 ACP 单独工作区 LSP 装配 | #751 后语言服务按实际执行器代次与规范根共享；#785 的宿主 MCP 复用原有已准备工作区，第 16 阶段补齐第一次 ACP 命令的真实 Program 入口。 |
| `studio/runtime/model_refresh.rs` 及设置提交后的重复刷新分支 | #755／#774 后由权威配置提交与模型目录源推进水位，观察端按需重读。Profile 文件事务、凭据写入与 MCP 继承授权各有实际身份。 |
| 全局逐会话费用展示副本、Agent 历史折叠、会话逐成员重算 | #772／#775 后按 SessionId 和 (SessionId, AgentId) 读原事务内的紧凑汇总。完整账本保留原事实，冷读不做重算。全局复杂分析读取持久化来源。 |
| `studio/runtime/statistics/global_projection/cache.rs`、线程局部恢复调度和非目标会话唤醒 | #779 后线程首帧与更新读取实际源及作用域版本。存储统计已提交版本、执行代次和当前 gauge 都有独立语义。 |
| 工具目录订阅产品快照、无消费者后台低频快照 | #776／#781 后由实际工作区、MCP、Skills、配置和低频业务所有者直接提供观察或查询。当前操作和任务完成保留真实回执。 |
| `studio/product_event_bus/snapshots.rs`、桌面全量启动聚合和混合广播 | #787 后桌面一次只取壳层启动所需数据。目录和成员按实际需求开启观察，兼容 HTTP 的完整快照通过显式查询组装。 |
| ACP 工作流和计划操作准备 | 本阶段没有移动生产职责或增加所有者。变更集中在同一个 ACP 业务模块。 |

## 运行时数据交互审计

| 领域 | 权威读写、失效信号与生命周期 | 对外消费者和回归证据 |
| --- | --- | --- |
| 配置、账号、模型目录 | TOML 所有者负责提交并推进文档版本。账号认证、安装和凭据分别保留业务结果。模型目录观察真实配置和能力源；退役由订阅所有者和已开始的任务返回结果。 | Settings 与模型选择器走同源首帧、更新和重新连接。#755、#758、#774 核对重复发布、失败恢复及局部刷新。 |
| 会话与成员目录 | 各作用域成员事实由持久化目录拥有；bootstrap 读有界目录，活动区域按会话订阅成员。归档、恢复和删除从同一目录推进。 | Flutter、HTTP 和 Client 的目录适配。#765、#781、#787 核对目录游标、首次选择、成员租约和无关更新隔离。 |
| 工作区、工具目录和技能 | 实际资源代次、MCP 目录版本、权限和已冻结工作区归属驱动能力查询。工作区与服务器关闭由原连接和资源回收者等待。 | Native 工具、ACP Host MCP、工具页及 LSP。#751、#776、#785 和 #787 核对授权、重连、关闭和首次调用。 |
| 统计与会话开销 | CallsWriter 同事务提交原事实和每个受影响作用域的聚合，提交后通知持有需求的会话。实时速率和上下文来自同一执行代次。费用详情、顶部实际挂载与线程选择分开管理。 | Rust、HTTP、FRB、Dart 和 GUI。#772、#775、#779 验证单一作用域、独立账本核对、同批一次结算和终态只计一次。 |
| 当前执行、进度和可靠历史 | Native 执行事实由 `any-agent` 持有，ACP 对端更新由 `pl-acp` 持有。展示失效可以合并，真实完成事件携带可靠顺序和确认。已提交历史按固定切面读取，读者不激活线程。 | Timeline、CLI、Bots、HTTP/SSE。#749、#751、#756、#779、#783 核对重放、慢消费、分页、内容窗口和持久化。 |
| 持久化及低频状态 | 当前 owner 提供窄查询及作用域失效，关闭时退役真实查询和观察租约。写入确认、操作结果未知与实例锁使用原完成对象。 | Settings、认证、工作区、原生退出及兼容 HTTP。#745、#758、#781 验证超时后再次观察、来源切换和关闭。 |

涉及配置、统计、目录、历史及桌面表现的既有证据按对应合入提交引用。环回模拟模型能够观察真实产品内部的传输、线程状态和持久化。外部服务兼容性需要对应提供方的运行证据。

## 统一源码计量

同一版 [`cargo xtask runtime-source-baseline`](../../xtask/runtime-source-baseline.md) 读取固定 Git blob。以下是物理行。正常 Cargo 目标的测试、独占旧迁移及生成物分别计量。工具按声明的目标与功能开关做静态并集，实际可达性还需要接口引用、编译和运行证据。

| 口径 | 最初 `976654bd9` | 滚动 `9f25623ea` | 阶段 17 起点 `2160b42ff` | 交付实现 `93da63f9c` | 相对最初 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Runtime src 生产 | 228,112 | 232,299 | 235,096 | 235,040 | +6,928 |
| Runtime src 内嵌测试 | 48,290 | 51,849 | 53,815 | 53,868 | +5,578 |
| Runtime src 外置单元测试 | 55,836 | 60,937 | 63,961 | 63,961 | +8,125 |
| Runtime src 独占旧迁移 | 7,837 | 8,193 | 8,194 | 8,194 | +357 |
| 工作区生产 Rust | 464,643 | 480,050 | 484,209 | 484,153 | +19,510 |
| 工作区内嵌测试 | 77,244 | 83,230 | 85,679 | 85,732 | +8,488 |
| 工作区外置单元测试 | 64,824 | 73,749 | 76,773 | 76,773 | +11,949 |
| 工作区独立测试目标 | 92,187 | 92,594 | 93,168 | 93,168 | +981 |
| 工作区 Rust benchmark | 363 | 364 | 364 | 364 | +1 |
| 工作区旧格式迁移 | 7,837 | 8,193 | 8,194 | 8,194 | +357 |
| 工作区生成 Rust | 67,103 | 70,955 | 70,805 | 70,805 | +3,702 |
| 全仓 Dart／Rust 等生成物 | 321,151 | 336,511 | 336,477 | 336,477 | +15,326 |

下表的增减以各合入提交的直接主线父提交为准。独立功能、修复与发布逐提交列出，避免把它们归到相邻阶段。移动到其他 crate 的代码仍占工作区生产行，不能记作全局删除。

| 阶段／独立提交 | 主线提交 | Runtime 生产增减 | 工作区生产增减 |
| --- | --- | ---: | ---: |
| [#723 feat(studio): 接入 MiniMax API 和 M Plan](https://github.com/ZR233/anywork/pull/723) | `eef231488` | +272 | +1,896 |
| [#721 chore(studio): release 6.74.0](https://github.com/ZR233/anywork/pull/721) | `ab1263177` | +0 | +0 |
| 01 · [#738](https://github.com/ZR233/anywork/pull/738) | `7f5de37ce` | -574 | +1,110 |
| [#739 test(ci): 稳定会话流与 ACP CLI 回归测试](https://github.com/ZR233/anywork/pull/739) | `d5685a4a0` | +0 | +0 |
| 02 · [#742](https://github.com/ZR233/anywork/pull/742) | `310ce7326` | -260 | -247 |
| [#741 fix(statistics): 显示自托管 AGY 的模型汇总和调用记录](https://github.com/ZR233/anywork/pull/741) | `655ac8ae8` | +27 | +29 |
| [#744 fix(studio): 在首发和删除时交接活动草稿](https://github.com/ZR233/anywork/pull/744) | `5feff6293` | +275 | +275 |
| 03 · [#745](https://github.com/ZR233/anywork/pull/745) | `87f3b8595` | -140 | -61 |
| 04 · [#746](https://github.com/ZR233/anywork/pull/746) | `d0e6f2cba` | -140 | -140 |
| [#740 chore(studio): release 6.75.0](https://github.com/ZR233/anywork/pull/740) | `eea0b21b7` | +0 | +0 |
| 05 · [#749](https://github.com/ZR233/anywork/pull/749) | `dcf6948dd` | -190 | -190 |
| [#752 feat(lua): 支持 run_code 具名原始参数、可空投影与子工具独立回执](https://github.com/ZR233/anywork/pull/752) | `89c7c2a42` | +34 | +1,296 |
| [#748 refactor(plan): 自主规划与按需用户确认](https://github.com/ZR233/anywork/pull/748) | `d144eaddd` | +1 | +34 |
| 06 · [#751](https://github.com/ZR233/anywork/pull/751) | `fcf0b488f` | -1,124 | -933 |
| [#753 refactor(billing)!: 统一标准费用与实际费用双维计费，重构模型费率、统计账本及 GUI 布局](https://github.com/ZR233/anywork/pull/753) | `4a2705cb6` | +1,868 | +6,732 |
| [#757 feat(studio): 统一飞书会话工具对 ACP 的运行时分发并支持 ACP 执行中停止并发送](https://github.com/ZR233/anywork/pull/757) | `3e7c62dfa` | +1,761 | +2,360 |
| 07 · [#755](https://github.com/ZR233/anywork/pull/755) | `e49b6566f` | +79 | +79 |
| [#750 chore(studio): release 6.76.0](https://github.com/ZR233/anywork/pull/750) | `afbb5c35c` | +0 | +0 |
| 08 · [#758](https://github.com/ZR233/anywork/pull/758) | `e96da0b81` | -24 | -24 |
| [#756 perf(timeline)!: 按需读取历史时间线成员详情](https://github.com/ZR233/anywork/pull/756) | `e988e63e3` | +1,951 | +2,337 |
| [#760 fix(tools)!: 统一工具契约并在关闭子代理时记录评价](https://github.com/ZR233/anywork/pull/760) | `c1945547e` | +28 | +283 |
| [#763 test(history): 按公开字段检查附件并等待问答截图稳定](https://github.com/ZR233/anywork/pull/763) | `d67458a38` | +0 | +0 |
| [#764 test(tools): 按工具参数声明验证补丁调用格式](https://github.com/ZR233/anywork/pull/764) | `00d7d584b` | +0 | +0 |
| 09 · [#761](https://github.com/ZR233/anywork/pull/761) | `1fe70343c` | -26 | -26 |
| [#765 refactor(studio): 精简会话导航、上下文和费用呈现](https://github.com/ZR233/anywork/pull/765) | `9f25623ea` | +369 | +597 |
| 10 · [#772](https://github.com/ZR233/anywork/pull/772) | `9313e0809` | +300 | +357 |
| 12 · [#774](https://github.com/ZR233/anywork/pull/774) | `c4009a449` | +46 | +46 |
| 11 · [#775](https://github.com/ZR233/anywork/pull/775) | `355073715` | +1,220 | +2,404 |
| [#759 chore(studio): release 6.77.0](https://github.com/ZR233/anywork/pull/759) | `61f5b9410` | +0 | +0 |
| 13 · [#776](https://github.com/ZR233/anywork/pull/776) | `cab190569` | -633 | -447 |
| [#777 fix(statistics): 补全 AGY ACP 调用词元统计](https://github.com/ZR233/anywork/pull/777) | `b525e03f7` | +107 | +130 |
| 14 · [#779](https://github.com/ZR233/anywork/pull/779) | `f186f1ba1` | +452 | +462 |
| [#782 build(cargo): 统一开发构建的调试信息配置](https://github.com/ZR233/anywork/pull/782) | `408f71803` | +0 | +0 |
| [#780 feat(studio): 费用直出金额、统计三分页与账号零跳动刷新](https://github.com/ZR233/anywork/pull/780) | `14eeaa25e` | +0 | +0 |
| 15 · [#781](https://github.com/ZR233/anywork/pull/781) | `689d0b8e8` | +267 | +268 |
| [#783 refactor(studio)!: 统一历史事件为 Schema 28 与资源引用存储](https://github.com/ZR233/anywork/pull/783) | `caba7f94d` | -352 | -491 |
| [#784 fix(agent-runtime): unify native and acp prompts and tune delegation](https://github.com/ZR233/anywork/pull/784) | `e8d15ab53` | +11 | +11 |
| [#778 chore(studio): release 6.78.0](https://github.com/ZR233/anywork/pull/778) | `98535591f` | +0 | +0 |
| [#786 fix(studio): 修复锁定工作树阻塞会话永久删除](https://github.com/ZR233/anywork/pull/786) | `fb90aa061` | +68 | +68 |
| [#789 fix(studio): 对齐 Native 工具卡片与实际回执](https://github.com/ZR233/anywork/pull/789) | `6f566d036` | +0 | +0 |
| [#785 feat(studio): 为 ACP 会话复用宿主 MCP 与程序工具能力](https://github.com/ZR233/anywork/pull/785) | `56e53b536` | +1,209 | +1,211 |
| 16 · [#787](https://github.com/ZR233/anywork/pull/787) | `2160b42ff` | +102 | +140 |
| 17 · 工作流与计划 | `93da63f9c` | -56 | -56 |

净增长主要来自新增的可靠性和产品能力。历史 Schema 28 带来统一资源引用和受验证的升级。精确双维计费、可撤回增量及 ACP 补证需要独立存储证据。对端的工具、权限和取消接入亦有独立身份和回执。相应地，生命周期、会话装配、历史和目录的重复实现已经实际退役。源码体积仍超过最初基线，30% 的减量未达到，剩余可证明的本阶段重复集中于上表的命令准备和计划查询。

独立议题 #362、#363、#698、#242 沿各自范围推进。历史分级 #754／#756 的实现与统计已经按实列为独立提交。生成、测试和迁移的增长单独保留。
