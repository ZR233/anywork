# Studio Runtime 重构台账

第 01 阶段（[#727](https://github.com/ZR233/anywork/issues/727)，总约束 [#726](https://github.com/ZR233/anywork/issues/726)）的原始审查输入是 `976654bd9a5c862b944ab5a1d0b90b5df4abb541`。交付对照基于最新同步的主线 `ab12631770f13d890fcadbb1c67aac212113a4fc`；期间 #723 新增 MiniMax，不能把它的增长归给本 PR。这是审查记录，不另行定义产品契约。下面的路径和符号用于追踪所有权；后续阶段应先核对提交版本，再用同一口径更新实际删减、迁移和待查事项。

## 正常入口与所有权

以下 Runtime 路径相对于 `code/pl-studio-runtime/src/`。Studio 负责产品准入、目录、装配与资源归属；它不接管 `any-agent` 的 Native 执行事实，也不接管 `pl-acp` 对端的 ACP 会话事实。参与路径中的重试、读取、投影、持久化和发布可能服务不同契约，不能仅凭同名方法合并。

| 场景 | 实际入口 → 责任边界 | 必须保留的区别 |
| --- | --- | --- |
| 启动 | 桌面 FRB `api/studio/runtime.rs` → `initialize_with_lease`；HTTP `pl-studio-server/src/lib.rs` → `initialize`；`pl-studio-cli/src/lib.rs`／`acp.rs` → `initialize_with_observer`／`initialize_acp_cli`。汇入 `studio/runtime/lifecycle/initialization.rs` 与 `builder.rs`。 | 宿主参数、租约和真正 Ready 是不同事实；取消后未交付的 Runtime 仍负责清理。读目录不先激活所有 Agent。 |
| 创建、首条输入和恢复 | `session_draft/start.rs` 的 `submit_session_draft` 和 `start/direct.rs` 的直接入口 → 首次提交记录 → `studio/thread_factory`／ACP 业务装配；已保存 Native 执行走 `lifecycle/thread_activation.rs` 和 `studio/session_runtime`。 | 区分输入已接纳、目录已发布与启动结果未决；已冻结身份、配置和租约不能在重试中换一套。冷历史查询不走执行激活。 |
| Prompt／工具 | `prompt_runner/submit.rs` → 工作区资源和 `thread_factory` → Native `any-agent` 持有输入和 Model Step；`agent_host` 与 `thread_assembler` 提供产品工具上下文；ACP 业务经现有连接向 peer 发送。 | 模型与工具的真实执行、工具许可、产品投影分层；配置或工作区换代不把旧工具任务当成已结束。 |
| 历史与实时 | `conversation_feed_api.rs` → `thread_observation`／`studio/thread_projection`；`studio/conversation_store.rs` 管理 Current 生命周期，`studio/storage` 交付 Current writer 与可靠 History 追加，`history`／`chat`／`timeline` 承接读取和呈现。 | 实时 Native 投影从内存产生；`HistoryReader` 在固定 cut 按需取页和正文。客户端应用稳定增量，不自行读库、不重建权威事实。 |
| 子 Agent | Studio 子成员控制 → `thread_factory` 装配成员，`studio/delegation.rs` 解析分发，保存 Profile 与工作区收据；`studio/history_delivery.rs` 记录可靠报告原件；`studio/agent_close.rs` 记录显式关闭。 | 父子关系在成员目录中，报告正文由可靠历史保存；关闭、工具退出、工作树回收和保存确认不可互相代替。 |
| 工作区／工具资源 | Studio `thread_service`／`ssh.rs` → 工作区归属、`studio/worktree` 租约和实际使用权 → `pl-tool`／`pl-remote-helper`；LSP 与工具目录使用 `pl-lsp`／`pl-tool` 的能力。 | 路径相同不能替代端点、准入和真实占用证据。取消、封口、最终清理分开，传输发布归 helper。 |
| 配置与认证 | `settings_api` 及 `config` → TOML owner；ChatGPT/OAuth 经 `chatgpt_auth.rs` → `pl-model-auth`；ACP 认证、探测和安装由 Studio 管理资源，协议握手与事实归 `pl-acp`。 | 当前配置提交、凭据安全存放、冻结会话选择和运行中认证操作不是同一份记录。旧格式只在定义的迁移入口出现。 |
| Bots | `bots_api.rs` → `connectors::manager` 和 Feishu 连接器 → 已绑定会话的输入／消息输出；`studio/bot_owner.rs` 读取冻结归属。 | Bot 配置/连接状态、可信对话、业务输入接纳与同一会话的 Native/ACP 后端分别拥有。 |
| 统计 | `runtime/statistics/mod.rs` 的 `query_agent_statistics`、`open_agent_statistics_feed` 等 → `StatisticsService` → `CallsStore` 和 `pl-studio-statistics`。 | 保留按 Agent 的唯一计量服务，Native/ACP 来源保真；全局模型表现投影与会话 History 不共享写入事实。 |
| 导出 | CLI `RunExporter::start` → `runtime/run_export` 的 worker/reader 在有界 cut 读取 canonical 原件及独立结果与用量，按 V3 输出。 | 导出不为补齐正文而激活会话，不重新写入历史或取代 Current。 |
| 宿主退出、归档、删除 | `shutdown_runtime[_for_exit]` → `lifecycle/shutdown`；`archive_thread`／`delete_thread` → `thread_service` 的保存检查、资源封口、工作树清理和目录发布。 | 宿主退出保留会话；归档保留 Current、History 与可靠资源；删除有独立准入。记录部分失败并从原责任边界重试。 |

直接 Rust 消费者包括 `pl-studio-cli`、`pl-studio-server`、`pl-studio-bridge`（`code/anywork/rust`）与 `pl-studio-acceptance`。本阶段沿 HTTP/FRB 的手写连接及生成边界核对改动，不根据“仓库内无调用”移除可能被仓库外使用的 Rust 公共路径。Dart Client 消费服务端/FRB 产品投影，不是 Runtime 私有存储方法的调用者。

## 审查覆盖

[逐路径台账](studio-runtime-files.tsv) 的历史分母为 Git 基线中的 `code/pl-studio-runtime/src/**/*.rs`（包括目录根文件），共 822：运行时入口与装配 306、存储和呈现 226、配置/协议及外围 239、Studio 组合与资源所有权 51。所属组用于分派和对账，不等同于单文件的全部调用关系。其他源码目标、资源与生成文件的计量由统计命令独立报告。交付主线有 823 条源码路径；本表保留删除前的路径。MiniMax 变更中 8 个已有文件和 1 个新增文件另标主线补查。台账有 95 条链路核对、728 条声明或模块挂载核对；392 条待确认不进入清理量。

逐路径记录按实际证据注明“声明核对”或“链路核对”。核对声明和所属模块不等价于逐函数排除调用、编译到该 target 或实际运行。语义保留表示记录的职责有消费者或独立契约，不代表文件内没有待删代码；迁移专用表示只在显式迁移入口使用，不能因此视作死代码。有不确定性时留在台账，不归入净删减。

## 本阶段处理与后续检查点

| 处置 | 符号或边界 | 证据及不变量 |
| --- | --- | --- |
| 可直接删，已删除 | `programmatic.rs`、`hosted_tool` 及未注册 fixture | 基线模块树、`#[path]`、Cargo targets、显式包含和 build script 没有加载入口；助手只被孤立文件内的测试引用。现役模型装配仍由 `pl_model::runtime::from_route` 与 `ThreadModel` 处理。整文件物理减 76 行、2,852 字节；不计为生产分类减少。 |
| 可直接删，已删除 | `studio/storage/legacy_checkpoint/mod.rs` 的 `ThreadCheckpoint::supports_schema`、`CheckpointBodyReference::byte_len()` | 前者只有定义和不再准确的文档引用，实际由 `StateStore` 分流、`decode_history_upgrade` 读取各版本；后者没有该类型调用者，长度字段及摘要校验不变，同名的宿主资源引用是另一类型。两个方法均不从 crate 公开根导出；没有正常调用方需要迁移。 |
| 移出生产编译、保留测试 | 同模块的 `externalize_bodies` 和专用写出类型、常量与辅助 | 只被旧格式导入 fixture 使用；保留 fixture 生成与读入故障断言，把原写出算法收进 `cfg(test)`，而不是声明为物理删除。生产迁移仍走原解码 → 路径解析 → 完整性校验 → 正文恢复链路。 |
| 迁移专用、保留 | 冻结 v24/旧 checkpoint、配置 wire、工作树租约与冻结身份的版本转换 | 仍被启动存储维护和历史升级入口调用；不要因为退出现行 reader 就移除迁移。第 02 阶段应复用已记录的真实迁移边界。 |
| 同类候选、先保留 | `chat/{history,session,tail}.rs` 的读取/跟随抽象、`ConversationFeed::open_static` | 工作区内部分使用者仅见测试；Rust 路径公开，不能断言没有仓库外消费。不要顺带删除同目录现役身份、正文和预算类型。第 05 阶段需先核对公开消费和替代关系。 |
| 待确认、先保留 | 活动投影的 `AdmittedActivity` 生产占位；`TimelineDataLayer::load_initial_page` 的 `_is_working_live` 入参 | 占位没有现役构造点，但对照测试覆盖了另一个输入路径；须先核实其行为信号。未使用入参也须核对公开 API 和尾部工作组跨重启语义，不能用删测试证明无行为。 |
| 不同语义、保留 | `StudioRuntime::resume_agent_closes` 与 `SessionRuntime` 的关闭恢复；HTTP 保存历史查询与 Flutter 单 Feed | 前者是组合入口与实际成员关闭责任，不是两次关闭；后者的独立读 API 与产品实时观察属于不同消费者。 |

本阶段没有放宽断言、移除产品回归、改变对外协议或更新数据版本；未进入第 02–10 阶段。

## 对照设计文档

- [02](../02-crates.md)：核对逆向依赖与适配消费者。现有职责边界保留；本阶段仅退役私有存储方法，不改 crate 依赖方向。
- [14](../14-runtime-host.md)：改正输入准入的全局锁描述和现役 History 格式指向；`resume_agent_closes` 保留。
- [15](../15-session-storage.md)、[17](../17-studio-storage.md)：区分唯一 History 写入所有者与两类输入，对话可靠批次和 SSH 边界事件的失败语义不同。旧 checkpoint 读取留在升级边界；正文内联预算引用唯一约定。
- [18](../18-studio-state.md)：启动聚合交付模型目录而非全局模型统计；FRB 观察元数据和 HTTP 独立快照有所区别。冷态路由、运行态和状态字段的实际来源与部分文档目标仍有差距，不在本 PR 改写其目标或运行行为。
- [25](../25-frontend-state.md)、[26](../26-timeline-content.md)：区分 Flutter 单 Feed 和独立 HTTP 历史查询，标明可靠写入与瞬态总线。现役 Native 主时间线首屏和续读从已提交的 SQLite 原件派生；实时状态栏读内存快照。部分项目指引把主时间线实时路径描述为只消费内存事件，这不能用来判断 SQLite 路径已废弃。后续 [#731](https://github.com/ZR233/anywork/issues/731) 应先确认目标并用首屏、分页、实时与压力证据核验，不在本 PR 切换事实源。
- [28](../28-acp.md)：Native History 和 ACP 对端事实不互相替代；保留 Studio 持有的工具、工作流与计划记录。同步账号可先保存、启动时核验安装资格及文档 CAS 的实际边界；不改 Settings 观察修订。不以模拟对端证据外推真实供应商兼容。
