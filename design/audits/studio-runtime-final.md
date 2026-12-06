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

## 新增及迁移路径的边界

路径相对于 `code/pl-studio-runtime/src/`。同版计量从原始基线到本阶段确认新增 27 个 Rust 路径及删除 11 个 Rust 路径。还新增三份正式组合提示资产。Git 的重命名识别没有把这些删除标为简单文件重命名，内容拆分与跨 crate 转移按实际消费分别核对。

| 新增路径 | 现役消费与处置 |
| --- | --- |
| `account_usage/minimax.rs` | 保留，由正式账户额度入口分发。属于独立 MiniMax 功能。 |
| `config/current_document/{mod,main,profile}.rs`、`config/document_wire.rs` | 保留，由配置根模块装配当前文档、字段与 Profile 事务。 |
| `config/document_migration/billing.rs` | 保留，由配置迁移边界转换旧计费字段。计量按现有路径规则将此模块计入生产，文档按实际职责标注。 |
| `history/event.rs`、`resource_store/{content,spill}.rs`、`studio/runtime/chat_item/resource_payload.rs` | 保留。可靠历史事件、附件和工具结果读取使用现役资源引用；内容保留及临时溢写服务不同调用。 |
| `history/upgrade/{legacy_bodies,v27_to_v28}.rs`、`studio/runtime/session_draft/migration.rs`、`studio/storage/history_migration.rs` | 保留。历史打开、草稿初始化和储存接纳各自调用迁移入口。共享编排与已声明正常目标仍按工具规则计入生产。 |
| `studio/storage/history_migration/{toml_checkpoint,toml_import}.rs` | 保留在独占旧格式迁移分类。正常读写依靠现行存储；导入从保留的旧原件读入。 |
| `studio/runtime/acp_business/resources/permission_decisions.rs`、`studio/runtime/acp_mcp_catalog.rs`、`studio/thread_factory/{acp_mcp,mcp_index}.rs` | 保留。实际 ACP 业务资源持有原权限决议；工具注册与目录索引跟随已授权 MCP 及其真实代次。 |
| `studio/runtime/session_tools/acp.rs`、`studio/runtime/session_tools/content/acp_history.rs`、`studio/runtime/session_tools/tests.rs` | 保留。Bot 和现役会话工具入口使用同一后端派发；ACP 历史读实际对端内容与宿主可用状态。测试模块由单元测试构建装载。 |
| `studio/runtime/statistics/session_costs.rs`、`studio/storage/calls/{cost_material,dual_costs,usage}.rs` | 保留。统计领域的读和事务写使用提交事实、紧凑作用域汇总以及独立的标准／实际费用语义。 |
| `prompts/{native,acp,delegation}.md` | 保留。代码通过正式 prompt 组合入口嵌入，文档体积独立于 Rust 生产分类。 |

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

| 口径 | 最初 `976654bd9` | 滚动 `9f25623ea` | 阶段 17 起点 `2160b42ff` | 第 17 阶段交付树 | 相对最初 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Runtime src 生产 | 228,112 | 232,299 | 235,096 | 235,040 | +6,928 |
| Runtime src 内嵌测试 | 48,290 | 51,849 | 53,815 | 53,868 | +5,578 |
| Runtime src 外置单元测试 | 55,836 | 60,937 | 63,961 | 63,961 | +8,125 |
| Runtime src 独占旧迁移 | 7,837 | 8,193 | 8,194 | 8,194 | +357 |
| 工作区生产 Rust | 464,643 | 480,050 | 484,209 | 484,164 | +19,521 |
| 工作区内嵌测试 | 77,244 | 83,230 | 85,679 | 85,758 | +8,514 |
| 工作区外置单元测试 | 64,824 | 73,749 | 76,773 | 76,773 | +11,949 |
| 工作区独立测试目标 | 92,187 | 92,594 | 93,168 | 93,219 | +1,032 |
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
| 17 · 工作流与计划（生产实现） | `93da63f9c` | -56 | -56 |
| 17 · 复审夹具修订 | `219f0ad0f` | +0 | +1 |
| 17 · Lua 异步回执恢复 | `eaac16356` | +0 | +10 |

| 归因小计 | Runtime 生产行 | 工作区生产行 |
| --- | ---: | ---: |
| 17 个重构阶段 | −701 | +2,753 |
| 期间独立功能、修复、工程与发布 | +7,629 | +16,768 |
| 从原始基线到交付实现的净变化 | +6,928 | +19,521 |

净增长主要来自新增的可靠性和产品能力。历史 Schema 28 带来统一资源引用和受验证的升级。精确双维计费、可撤回增量及 ACP 补证需要独立存储证据。对端的工具、权限和取消接入亦有独立身份和回执。相应地，生命周期、会话装配、历史和目录的重复实现已经实际退役。源码体积仍超过最初基线，30% 的减量未达到，剩余可证明的本阶段重复集中于上表的命令准备和计划查询。

复审修订增加 51 行独立测试、26 行内嵌测试。工作区生产分类增加的 1 行来自内嵌测试模块相邻的空白行，侧栏夹具步号修正在原行完成。Runtime 的生产行数不变。独立议题 #362、#363、#698、#242 沿各自范围推进。历史分级 #754／#756 的实现与统计已经按实列为独立提交。生成、测试和迁移的增长单独保留。

## 回归矩阵

本次本机日志目录为 `target/manual-gui/issue-736/`。Rust 定向结果绑定 `b14c7420a`，它与 `93da63f9c` 的 Rust 文件一致。归属到旧提交的证据注明原版本和边界。原生 Profile 与独立 SQL 诊断的样本不能互相代替。

| 验收项 | 本版结果、沿用证据及边界 |
| --- | --- |
| ACP、Native、首发、重复／拒绝／未知、重开 | 本版通过 `first_apc_prompt_program_result_survives_runtime_restart`、`first_open_with_lost_reply_is_never_replayed_even_after_restart`、`recover_retires_the_lost_instance_without_replaying_unknown_prompt`（`final-contracts.log`）。真实 Host MCP、Program 完成以及新运行时中的可靠结果原件，全链路使用环回 ACP 对端。Native 及 ACP 实际关闭重开后的 Mode／Plan 状态分别见 `native-history-reopen.log`、`acp-workflow-reopen.log`。 |
| Workflow、Plan、普通问答、取消及重放 | 本版 13 项 ACP 所有者测试通过，含 `workflow_restart_receipt_survives_reopen_without_republishing`、`blocked_state_path_does_not_advance_memory_or_notification`、`caller_cancel_still_commits_persisted_workflow`（`workflow-plan-final.log`）。已发布版本 `04920c797` 的 `ordinary_question_answer_resumes_the_original_program_and_turn`、`cold_recovery_interrupts_a_suspended_plan_without_replaying_its_program` 覆盖 Native 交互与冷恢复。[#787 工作区作业](https://github.com/ZR233/anywork/actions/runs/47690572506) |
| 附件、正式草稿目录、工作树、LSP、远程文件和断连 | 本版 `first_draft_input_uses_the_target_workspace_on_local_and_ssh_projects` 使用隔离 OpenSSH 和实际 helper，验证直接首发的目标工作区并重开（`draft-ssh/result.log`）。`ssh_remote_validation` 的 LSP 专项和完整套件通过（`ssh.log`），含 50 次工作区绑定、共享连接、Git 工作树、LSP 查询、旧代退役、SSH 重连和 1 GiB 校验传输。OpenSSH 服务在本机环回，服务账号与项目均为隔离夹具。 |
| 子智能体、Code Mode 异步回执及可靠终态 | 本版真实 Host Program 首发与冷重开通过。本版 `child_terminal_report_reaches_parent_while_display_fails` 在展示投影失败时仍交付子智能体终态（`additional-contracts.log`）。父子首发、结果原件及 Linux 原生关闭沿 [#787 的桌面与原生作业](https://github.com/ZR233/anywork/actions/runs/47690572506)。 |
| Bots、飞书和权限 | 本版 `session_tools::tests` 九项及 `independent_bot_tools_use_studio_authorization_and_reject_cross_project_access` 通过（`final-contracts.log`）。覆盖原会话续发、停止时的提交资格、审批响应、冷读取和附件只发送一次。#757 的统一工具分派及停止并发送保留原有产品路径。飞书正式服务的发送、去重、附件传输未在本次重新操作。 |
| 配置、账户、凭据与安装 | 本版 `failed_rollback_keeps_pending_and_blocks_other_home_and_old_session_until_recovery`、`protocol_switch_changes_generation_without_reimporting_the_claimed_snapshot` 和 `failed_reconnect_preserves_current_lease_during_same_configuration_preparation` 通过（`additional-contracts.log`）。已发布 `04920c797` 的 Linux 工作区与真实 PackageKit 验证覆盖认证、安装与失败恢复，包括 `required_missing_credential_keeps_explicit_retry`、`pending_preparation_is_joined_on_configuration_reconnect_and_shutdown`。#755 的 Profile 文档与 Host MCP 继承授权，以及 #758 的认证、安装和 Bot 凭据结算留在各自原测试。本版不使用正式用户密钥及系统钥匙串。 |
| 历史可靠交接、分级、旧数据与大正文 | 本版 `current_and_history_2000_item_scale` 实际写入后冷重开，内容、顺序和连接身份一致（`history-scales.log`）。两项 `hundred_thousand_*` 在 `04920c797` 和本版各实际执行。100,000 条事件的分页读取 21 行／578 SQLite VM 步，时间线首屏 1 条 SQL／1,552 VM 步，全表扫描均为 0，正文原件不随摘要加载（`history-index-*-executed.log`）。Schema 27→28 和独立分级原件沿 #783／#756 的现行路径。本版 `schema_21_startup_migrates_legacy_identifiers_and_continues_to_current_schema` 覆盖正式升级入口（`additional-contracts.log`）。 |
| 按源查询、注册竞争、取消后重读、关闭和作用域隔离 | 本版 `synchronous_read_retries_errors_and_keeps_a_commit_made_during_the_read`、`cancelled_read_keeps_the_consumed_signal_and_close_joins_an_admitted_read`、`content_only_changes_do_not_deliver_structure_or_wake_unrelated_metadata` 通过（`final-contracts.log`）。覆盖读中变化、错误保留未读责任、取消后等待在途读以及无关目录元数据无唤醒。本版另跑 `display_only_configuration_notifications_do_not_scan_threads`、`workspace_search_pages_global_pins_and_current_projects_without_projecting_rows` 及 `public_acp_tree_archive_restore_delete_preserves_native_and_remote_data`（`additional-contracts.log`）。跨语言的重连、代次、慢消费、授权、可靠 SSE 终态沿 `04920c797` 的门禁与公开合同（`runtime_conversation_feed`、HTTP 事件、生成检查与 Flutter/Client 作业）。 |
| 费用、Agent/Session 身份、无关更新与事务写入 | 本版 `agent_ledger_commit_only_runs_the_target_thread_projection_at_scale` 四档全部通过，见下表。`writes_without_observers_never_read_the_database` 观察实际 Agent 读事务，100 次有效目标更新各消耗一次已有订阅读取，无关 Agent 的累计内容和修订不变（`observation-read-count.log`）。`committed_batch_writes_once_and_notifies_every_affected_session` 以 SQLite 触发器证明同批每个相关会话写一次，另一会话通知为 0。会话、智能体、Thread 三种身份不同。 |
| Native／ACP 费用、可逆聚合及查询规模 | 本版三项显式忽略的规模探针已手动运行通过，覆盖 10／100／1,000／10,000／100,000 条 Native 或 ACP 账本事实，单会话 1／10／100 个 Agent。完整账本折叠为独立验算。另有 `incremental_agent_costs_match_cold_replay_across_batches_and_rollback` 复验写入失败、回滚和冷重建（`additional-contracts.log`）。普通追加、首次冷写、汇总窄读、覆盖扩展和阻断复选各使用对应读数，见下表。AGY 精确词元、不可计价／覆盖、币种和缓存按 #775／#777 的已合入测试，真实外部 AGY 模型此次未连接。 |
| 导出、Harbor、Current 和崩溃恢复 | 已发布 `04920c797` 的 CLI 套件覆盖冷重开后读取根内联、子会话资源引用及逐字节原件，Rust 事件历史覆盖可靠写入与崩溃后的恢复（`history_fault_fixture_records_the_process_and_program_on_the_original_turn`）；本版 `member_mcp_exit_fence_stops_while_terminal_flush_is_blocked_and_joins_once` 与 `service_panic_replays_original_join_error` 核对阻塞和任务失败（`additional-contracts.log`）。沿用 #753 的标准／实际费用及 Harbor 口径；未重新执行真实计费的 Harbor 任务。 |
| Flutter、FRB、Dart SDK、跨平台与可选目标 | 本版 SDK-only 741 项与六个 Flutter 组件文件的 51 项通过，静态分析无问题（`verify-client.log`、`flutter-contracts.log`、`flutter-analyze.log`）；`cargo check --locked -p pl-studio-runtime --all-targets --features benchmarks,live-tests` 通过（`optional-targets.log`）。FRB 生成一致性、三个 Linux 桌面分片及 Linux 原生退出沿用 [#787 的 `04920c797`](https://github.com/ZR233/anywork/actions/runs/47690572506)。Windows 与 macOS 原生桌面本次未运行。 |
| 启动查询和首次显示 | #787 的四档、空启动／根／子共 120 个同机样本。5000 会话空启动 FRB 启动响应 864,762→58,249 字节，主题租约 13→7。独立计数的 24 个场景两端均为 71 条 SQL、313 返回行、0 变更行。主线 `56e53b536`，候选主样本 `80ea89a0c`，1000 根会话的重复测量候选 `95be54031`；导航及恢复时延有升有降。原始脚本及样本 `issue-771-profile/formal-startup`、`formal-startup-sql`、`restore-phases-1000`。[完整证据](https://github.com/ZR233/anywork/pull/787) |

### 统计和无关作用域

本版将一条账本记录提交给实际读取目标并等待可见更新。四档观察器数包含目标。每档耗时为一次提交到交付的观测，不能当作分位数。

| 历史会话数 | 驻留观察器 | 无关展示／可靠投影增量 | 目标可靠交接增量 | 提交到可见更新 |
| ---: | ---: | ---: | ---: | ---: |
| 10 | 1 | 0 | 0 | 22.73 ms |
| 100 | 10 | 0 | 0 | 7.07 ms |
| 1,000 | 12 | 0 | 0 | 5.89 ms |
| 5,000 | 12 | 0 | 0 | 5.24 ms |

实际 Agent 窄读的 100 次更新测试在另一 Agent 保持订阅的情况下，每次只多一次目标事务，总计没有为无关 Agent 读取。无需求时提交本身为 0 次读。会话费用专项核对了原事务逐作用域的写次数和无关 watch 未触发；这组 SQL 计数仅覆盖实际受测读入口。启用 `benchmarks,live-tests` 执行 `changes_wait_for_the_next_period_and_idle_periods_do_not_publish` 通过。等待健康空闲周期时，统计汇总和性能汇总的实际 SQL 计数、展示物化与通知均为 0（`idle-sql-scopes.log`）。

100,000 条 Native 历史以同一测试夹具分别运行 `04920c797` 的主线同源构建与本版，三轮交替，每轮每档 20 个样本。下表是各轮同一分位数再取中位数，单位为毫秒（`statistics-ab/`）。不同 Agent 数改变每个 Agent 的历史分布。

| Agent 数 | 普通追加 p50 / p95 主线 → 本版 | 主键窄读 p50 / p95 主线 → 本版 |
| ---: | --- | --- |
| 1 | 1.085 / 1.988 → 1.084 / 2.386 | 0.339 / 0.802 → 0.287 / 0.493 |
| 10 | 1.074 / 2.186 → 1.154 / 1.957 | 0.295 / 0.376 → 0.326 / 0.497 |
| 100 | 1.109 / 2.351 → 1.137 / 1.746 | 0.302 / 0.426 → 0.287 / 0.504 |

100,000 条 ACP 事实单轮的普通追加 p50 / p95 为 1.187 / 1.960 毫秒，同额报告为 0.414 / 0.816 毫秒，推进覆盖报告为 1.171 / 1.493 毫秒，三类主键查询为 0.485 / 0.839 毫秒。普通追加、同额报告及重开首写均从历史提示词选择 0 行。首次覆盖选 10 行，其后四档分别读取 80、890、8,990、89,990 条新增覆盖。延迟报告在额外 100,000 条不相交记录下，窄窗口 0／1 返回行耗用至多 22／36 SQLite VM 步。`native-statistics-scales.log`、`acp-statistics-scales.log`、`acp-statistics-vm-work.log` 保留原始输出。

### Linux 原生桌面稳态与资源回收

Linux x86_64、Xvfb、1280 × 720 实际窗口、Flutter Profile 和已构建的 Rust 桥接。使用第 16 阶段保存的四档冻结隔离数据，按第 09／10 阶段同一侧栏造数规则维持 3／12／102／202 个项目。样本启动前复制同一份对应规模原件。应用展开后清除输入焦点，每个稳态场景采集 60 秒 × 3 轮。CPU 以一逻辑核心为 100%，内存取各轮进程 RSS 中位数。滚动另行采集总帧耗时，空闲无帧时不计算分位数。四档样本来自相同生产源，10 会话为 `93da63f9c`，其余使用 `b14c7420a`。记录包括 `profile-expanded-*/`、`profile-b14c-build.sha256` 和 `desktop-evidence.json`。

| 会话数 | 三轮平均 CPU | 三轮 RSS 中位数（MiB） | 稳态帧数 | 滚动帧数与 p50 / p95 | 启动交付项目／会话行与 FRB 字节 |
| ---: | --- | --- | --- | --- | --- |
| 10 | 0 / 0 / 0.017% | 380.3 / 377.5 / 377.8 | 0 / 0 / 0 | 75 帧，2.56 / 3.08 ms | 3 / 10，5,561 |
| 100 | 0 / 0.017 / 0% | 384.4 / 384.9 / 385.2 | 0 / 0 / 0 | 75 帧，4.02 / 6.29 ms | 12 / 50，21,101 |
| 1,000 | 0 / 0 / 0.033% | 401.5 / 401.8 / 391.6 | 0 / 0 / 0 | 75 帧，5.38 / 11.30 ms | 102 / 50，37,782 |
| 5,000 | 0.017 / 0 / 0% | 441.7 / 442.0 / 442.5 | 0 / 0 / 0 | 75 帧，6.83 / 21.64 ms | 202 / 50，58,249 |

四档稳态的每轮 CPU p95 均为 0%，轮首和轮末应用主题均为 7。100、1,000 会话使用同一版本的复测值。原 1,000 会话首次采样与编译重叠，出现明显 RSS 回落，滚动 p95 为 201.34 ms，复测为 11.30 ms，两个结果均保留。#765 的 `00d7d584b` 历史采样已观察到旧费用观察循环，四档平均 CPU 分别为 279.00%、432.67%、517.10%、493.99%，每轮有 1,520–3,113 帧；旧版当时的原始数据快照未作为本次受控前后测量，不能据此计算精确倍数。[#765 原诊断](https://github.com/ZR233/anywork/pull/765)

1,000 会话稀疏搜索实际仅加载一个命中会话；三轮平均 CPU 为 0／0.017／0.017%，RSS 中位数为 395.3／395.7／396.0 MiB，三轮无帧，主题数保持 7（`profile-search-sparse-1000-final/`）。1,000 和 5,000 会话的普通项目列表依次加载 40／60／80／100 行，再通过稳定游标进入 20 行窗口。采样期间会话行与项目目录按不同预算读取。

1,000 会话同一原生进程完成 2 次预热和 100 次交替打开／离开。每次进入真实时间线和所属 Session 的成员观察，离开等待原窗口、命令观察和实时资源回到预热基准。两份已访问会话元数据仍由 Client 复用。测试逐轮核对 Dart 代理、实际传输和 Rust 观察所有者。含预热共计 204 次时间线所有者取得和 204 次退役，成员观察与会话费用主题各取得和释放 102 次。最终退出码为 0，退出时无遗留后代（`profile-lifecycle-1000-final/summary.json` 与生命周期原始记录）。

1,000 会话的归档页实测三个项目窗口分别为 12／12／7 个项目，返回上一页仍为 12 个。初次就绪 121.51 毫秒。归档稳态三轮 CPU 均为 0.017%，RSS 为 391.0／391.8／392.5 MiB，三轮无新帧，主题均为 7。滚动 75 帧耗时 p50／p95 为 3.06／7.98 毫秒（`profile-archived-1000-normalised/`）。初次验收探针因把 UI 的空搜索字符串当成必须为 null 而未开始采样；复测只修探针对空值的比较，项目页、游标、归档身份、行窗口和实际持有资源继续逐项核对。

活跃 Profile 使用原生 Client 的草稿提交入口，创建真实会话并连接隔离环回 SSE 夹具。界面仍使用生产会话和时间线；探针用 Client 命令提交输入，覆盖的是执行和呈现稳态。旧侧栏夹具把用于标签的 1–5 当作请求槽号，服务匹配从 0 开始。旧版在实际接收正确首条提示时返回 400。修订保持标签、内容、节拍和顺序，使用正确槽号。新增真实 HTTP 用例 `sidebar_profile_accepts_all_five_streams_in_order` 在旧主线得到 400，在本版五条均通过（`profile-fixture-before.log`、`profile-fixture-test.log`）。

| 1,000 历史会话下的稳态负载 | 三轮 CPU 平均（p95） | 三轮 RSS 中位数（MiB） | 三轮帧数 | 三轮总帧耗时 p50 / p95 |
| --- | --- | --- | --- | --- |
| 1 条流，选中当前活跃会话 | 15.93%（18%）／14.82%（17%）／17.50%（21%） | 444.6／478.7／305.8 | 3,599／3,600／3,454 | 3.15 / 4.92、3.02 / 5.74、3.23 / 9.70 ms |
| 5 条流，选中最后发起的活跃会话 | 18.70%（21%）／20.38%（21%）／21.33%（23%） | 493.7／562.5／601.4 | 3,602／3,605／3,603 | 3.24 / 5.10、3.00 / 6.15、2.73 / 7.80 ms |

两种负载的轮首、轮末都核对选中会话和活跃流身份，应用主题为 11。夹具分别实际接纳 1／5 条请求、拒绝 0 条。两次原生退出为 0，无须回收后代。RSS 是活跃流窗口内的观测，五流仍在累积正文，单流第三轮出现回落，长时内存趋势不能从三轮外推。观察数据见 `profile-expanded-1000-active{1,5}-verified/` 和 `active-{1,5}-1000-verified-status.json`。原生显示测量由 `b14c7420a` 的相同生产源构建，配套提供方夹具使用 `219f0ad0f` 的步号修复。

#### 同输入桌面稳态对照

基线为 #765 之前的 `00d7d584beb4303d2cfa2ef5e464454ca9985309`，候选为 `8ea8e5e10469d9a9d4a015f5857b830128227e75`。在同一台 Linux x86_64 主机上，使用相同 Xvfb 软件绘制环境、1280 × 720 实际窗口、Flutter Profile、各自原生 Rust 桥接和同一探针。每档从同一个已校验的目录快照复制出两份隔离输入，使用相同项目、会话、归档、置顶与配置数据。两版均可读取 Studio SQLite 格式 27 和初始为空的调用账本格式 2，候选在隔离副本中按原路径迁移账本。共同快照包含侧栏所需的目录和状态，历史会话的详细正文未纳入这组采样。原件哈希在测后保持一致，见 `desktop-ab/common-manifest.json`（SHA-256 `1137ab440f9b0242433d728d36b8ad2f7c4a48716857eeb4538bb0f6e30f5def`）。

每组展开同一项目并清除焦点，稳态每轮预留 3 秒，按相同脚本采集 60 秒，共三轮。四档交替先运行基线或候选。滚动按实际可见列表的滚动范围执行两段各 420 毫秒的线性动画，先向下移动至动作开始时的最大偏移，再回到顶部，另留 1.2 秒收集后续帧。旧版一次挂载更多记录，候选使用有界窗口并在滚动中可能扩展范围，两端实际像素距离随布局变化。活跃场景从同一份 1,000 会话目录开始，用相同的提示文本、顺序和环回 SSE 夹具，分别新建 1 个或 5 个真实会话，每轮均核对运行中的会话身份与选中的活跃轮次。每个版本在单流和五流场景分别接纳 1 条和 5 条请求，均无拒绝。

CPU 以一个逻辑核心为 100%，p95 取进程每秒样本。RSS 为每轮中位数，括号内为三个采样窗口的最高每秒 RSS。帧数后括号为 Flutter 总帧耗时 p50／p95，单位毫秒。无帧的稳态轮次省略分位数。租约列按 Client 原生主题注册表的引用数求和，另列实际持有会话费用主题数。原生资源的跨层取得与释放由上文独立的 100 次开关验收覆盖。

| 会话数／负载 | 版本 | 三轮平均 CPU（%） | 三轮 CPU p95（%） | 三轮 RSS（MiB） | 三轮稳态帧数（p50／p95） | 滚动帧数（p50／p95） | 三轮 Client 租约 | 三轮费用主题 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 10 | 基线 | 47.99／49.58／52.57 | 52／50／62 | 392.9／400.2／410.5（416.0） | 3,602（2.01／3.35）、3,601（1.67／2.25）、3,606（1.72／2.32） | 122（1.89／3.00） | 20／20／20 | 6／6／6 |
| 10 | 候选 | 0.00／0.02／0.02 | 0／0／0 | 380.4／377.7／372.0（384.0） | 0、0、0 | 75（2.57／3.75） | 7／7／7 | 0／0／0 |
| 100 | 基线 | 84.72／88.72／93.70 | 98／97／107 | 425.9／434.2／438.0（446.6） | 3,598（2.64／4.05）、3,603（2.38／3.23）、3,602（2.59／3.79） | 128（4.09／7.08） | 48／48／48 | 34／34／34 |
| 100 | 候选 | 0.00／0.02／0.00 | 0／0／0 | 393.0／391.7／391.8（393.0） | 0、0、0 | 75（3.41／4.51） | 7／7／7 | 0／0／0 |
| 1,000 | 基线 | 88.87／88.83／86.50 | 98／99／93 | 498.1／506.5／509.3（520.5） | 3,601（4.05／5.67）、3,598（4.11／6.07）、3,599（3.85／5.29） | 123（5.42／11.61） | 60／60／60 | 46／46／46 |
| 1,000 | 候选 | 0.00／0.02／0.00 | 0／0／0 | 407.1／400.7／401.1（407.1） | 0、0、0 | 75（5.89／11.21） | 7／7／7 | 0／0／0 |
| 5,000 | 基线 | 108.12／120.22／121.80 | 134／134／134 | 602.9／613.5／617.8（626.0） | 3,597（3.12／4.96）、3,601（2.66／3.80）、3,604（2.67／3.82） | 120（3.60／18.65） | 60／60／60 | 46／46／46 |
| 5,000 | 候选 | 0.02／0.00／0.00 | 0／0／0 | 467.8／467.6／467.9（467.9） | 0、0、0 | 75（7.23／20.28） | 7／7／7 | 0／0／0 |
| 1,000／1 条流 | 基线 | 141.52／150.32／151.42 | 156／162／166 | 561.5／644.6／670.3（696.9） | 3,607（8.25／12.14）、3,596（7.82／11.32）、3,603（7.97／12.22） | 125（9.46／18.20） | 63／63／63 | 46／46／46 |
| 1,000／1 条流 | 候选 | 16.38／17.66／18.71 | 20／19／20 | 464.5／530.8／569.6（598.5） | 3,605（3.18／5.30）、3,600（3.22／7.09）、3,600（3.23／9.14） | 129（3.77／12.55） | 11／11／11 | 1／1／1 |
| 1,000／5 条流 | 基线 | 122.41／127.43／147.92 | 135／139／172 | 600.8／675.8／707.4（736.6） | 3,599（8.84／13.40）、3,601（9.33／14.50）、3,604（8.30／13.11） | 130（8.79／16.11） | 63／63／63 | 46／46／46 |
| 1,000／5 条流 | 候选 | 19.45／20.37／21.63 | 22／21／23 | 517.1／590.2／629.7（661.2） | 3,600（3.27／6.04）、3,607（3.27／8.14）、3,600（3.29／10.11） | 130（3.83／13.42） | 11／11／11 | 1／1／1 |

候选四档空闲三轮均为零帧，平均 CPU 最高 0.017%，总租约保持 7，费用主题为 0。基线空闲约 60 帧／秒，并保留 6、34、46、46 个会话费用主题。滚动 p95 在 100 和 1,000 会话下降，在 10 和 5,000 会话分别由 3.00 升至 3.75 毫秒、由 18.65 升至 20.28 毫秒。5,000 会话表中使用两版复测值，首次基线采样与宿主另一项编译重叠，三轮 RSS 为 596.7／598.7／429.0 MiB，原始两版读数保留于 `steady-5000-*`。

两种活跃负载的稳态帧率均约 60 帧／秒。相同流量下，候选的 CPU、每轮 RSS 中位数与稳态帧耗时 p95 均低于基线。三轮仍处于正文累积期间。所有正式与复测进程均退出为 0，未遗留后代。10 会话与五流的旧版在采样结束、关闭作用域期间记录了侧栏费用观察器的 `ClientResourceClosed`。原始记录、应用和桥接产物哈希、每轮采样及主题明细见 `desktop-ab/{steady-*,active-one-*,active-five-*}/` 和 `desktop-ab/desktop-evidence.json`。

独立 SQL 诊断沿用各组输入和滚动，对 Studio 目录数据库的常规与只读连接、调用账本的常规读写连接开启 SQLx 的语句日志。每组单独采一个 10 秒稳态窗口及后续滚动，数据库日志与上表 CPU、RSS 和帧耗时采样分开。记录完成的 SQLx 执行事件数和实际返回行数。进入稳态前的记录用于验证采集确实生效，涵盖初始化及目录展开。两版该阶段分别有 7 和 12 个执行事件包含多条语句，按一次执行记录计。

| 会话数／负载 | 进入稳态前 基线 → 候选 | 10 秒稳态 基线 → 候选 | 滚动 基线 → 候选 |
| --- | --- | --- | --- |
| 10 | 120／237 → 140／242 | 0／0 → 0／0 | 0／0 → 0／0 |
| 100 | 203／320 → 223／325 | 0／0 → 0／0 | 0／0 → 0／0 |
| 1,000 | 1,034／1,151 → 1,054／1,156 | 0／0 → 0／0 | 0／0 → 0／0 |
| 5,000 | 4,726／4,843 → 4,746／4,848 | 0／0 → 0／0 | 0／0 → 0／0 |
| 1,000／1 条流 | 1,069／1,169 → 1,094／1,175 | 1／0 → 1／0 | 0／0 → 0／0 |
| 1,000／5 条流 | 1,209／1,241 → 1,250／1,251 | 1／0 → 1／0 | 0／0 → 0／0 |

两版四档空闲以及全部滚动窗口均无上述连接的查询。单流和五流的稳态窗口内，每版均仅执行一次 `studio_objects` 对象元数据 `SELECT`，返回零行。写操作按语句类型判定，SQLite 的 `rows_affected` 可能保留同一连接上一次写入的行数。该诊断覆盖列出的连接，历史正文与其他独立数据库未纳入计数。原始时间标记、日志和汇总见 `desktop-ab/sql-*/` 与 `desktop-ab/sql-summary.json`。

### CI 中工作树子智能体回归

[第一轮 Linux Rust 作业](https://github.com/ZR233/anywork/actions/runs/47694692027/job/146225136154) 中，父智能体的第二次发送 `eval-send-2` 在 Program 终态为失败，子对端没有收到第二条指令。公开可靠 History 诊断确认 Lua 在调用前发现冻结工具绑定缺少 `send_message`，见 `worktree-diag/diag-{38,39}.log`。生产契约允许成员先发布，其后的工具目录由原刷新器安装，测试原本假定收到子智能体完成报告时目录已经安装。

候选让测试夹具在子智能体第一次真实报告释放之前，通过原生 `discover_tools` 确认 `send_message` 和 `evaluate_agent` 实际可用。测试继续断言第二次真实发送的目标和非零接纳序号、子会话两个不同的已完成轮次、较短第二轮的递增修订，以及最终评价写入第二轮。未改生产代码、目录行为或测试超时。

使用 [同一 CI Linux 镜像](https://github.com/ZR233/anywork/actions/runs/47694692027) 的固定摘要 `66d218257d5e636bf46dc0b6fa92515a86a52712aa987437ddcbf561df2193eb`，四核容器中分别运行旧主线 `2160b42ff` 和候选 Rust 源。旧主线定向 20/20 通过，同组 9/10，通过分组复现同一发送失败。另有宿主前序同源构建的并发定向 18/20 通过，两次失败均为同一 Program。候选同镜像定向 20/20，同组 10/10，候选使用默认测试参数。旧主线取证时将诊断看门狗设为 20 秒，提前保存失败信息。记录见 `worktree-repro/{baseline-group,candidate-group,container-baseline-runs,container-candidate-runs}.log`。


### CI 中 Lua 冷读暂停

[审计更新后的 Linux Rust 作业](https://github.com/ZR233/anywork/actions/runs/47708612801/job/146269038927) 在 `durable_process_handoff_releases_each_entry_and_preserves_original_cold_pages` 的 `attempt-cold-read:0` 耗尽 10 秒预算。当前主线 `2160b42ff` 在固定 CI 镜像中定向 6 次出现 3 次同样的超时，整组其余 140 项通过。一笔失败样本里，前七个 PID 的操作约在百毫秒内推进，停顿发生在第七个 PID 的 `proc.close`。诊断捕获线程已向 Lua 发回成功校验结果，恰逢指令钩子例行让出，下一次恢复进入等待且没有后续唤醒。另一次失败停在同一 PID 附近的校验回复，现场记录同样出现指令钩子。冷 History 文件读取已返回，之后的单文件描述符故障注入尚未开始。

候选保留独立 Lua VM、原指令检查频率、可取消性和超时预算。正常指令检查继续执行，取消、截止或指令预算耗尽时才让外层结束 Program。修复未改冷读用例的九个 PID、双流分页、空流 EOF、越界游标、单文件描述符故障隔离和授权撤回断言。Linux 宿主定向 100/100，同一固定 CI 镜像定向 30/30，整组 `pl-tool --test integration` 为 141 项通过、3 项按既有条件忽略，`pl-tool-lua` 为 40 项通过。证据见 `desktop-ab/lua-hook-proof*.log`、`lua-ci-main-group-with-helper.log`、`lua-ci-candidate-group-with-helper.log` 和 `lua-ci-candidate-tool.log`。

同输入桌面采样仍归属报告中的候选提交 `8ea8e5e10`。四档空闲和两档活跃脚本的环回输入均使用文本输出，未调用 Lua Program。Lua 暂停修复使用上述独立工具回归验证。
