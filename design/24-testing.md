# 24 - 测试与人工验收

本文维护现有测试基础设施、模拟对端、原生 GUI 验收与证据合同。
常用命令入口见 [AGENTS.md](../AGENTS.md)，CI 实际执行以工作流配置为准。

## PR 质量门禁与 CI 集成流程

`PR Quality Gate` 在 PR、`merge_group` 与主分支推送时触发。普通变更对同一次提交运行对应检查；仅包含版本文件与发行说明更新的纯发布 PR 仅做轻量识别并跳过门禁检查（混合变更或合并队列仍按普通变更执行）。

路径分类按实际受影响模块选择检查范围，混合变更取并集，重命名或复制同时检查来源与目标路径，未知路径或共享构建配置保守执行完整检查：

| 检查范围 | 触发与执行边界 |
| --- | --- |
| 文档与发布配置 | 仅协作说明、技能与设计文档改动时检查文档索引与本地链接；发布配置与脚本改动时检查发布规则与演练 |
| Rust 质量与协议语义 | 在 Linux 容器内执行格式、静态检查与工作区集成验证。主要 crate 将集成用例收拢为 `tests/integration.rs`，CI 测试启用 `/tmp` tmpfs，并行验证多发行版 PackageKit 更新。Windows 与 macOS 分别在各自宿主上对 `any-agent` 的无默认 feature 配置执行 `cargo check`，并对工作区全部 Cargo targets 执行 Clippy。 |
| 前端静态、生成与边界 | 单遍解析检查（`--all`）同步校验 SDK-only 边界与 UI 导入闭包，并执行格式、静态分析及 GUI 生成产物与代码一致性检查，不引入原生窗口依赖 |
| Linux 桌面与原生集成 | 由上游准备作业集中构建验收工具、桥接库、辅助进程与模拟服务，经校验后分发给桌面分片与原生生命周期作业只读消费 |
| Pages 预览 | PR 改动命中对应路径时，由质量门禁构建站点预览。Pages 部署独立调度。 |

同一 PR 的新提交会取消尚未完成的旧运行，包括路径触发的 Pages 预览作业。作业路径条件在工作流启动后判定，撤回相关改动也会触发取消。主分支推送与合并队列对每次运行使用独立标识。

Windows 和 macOS 的静态检查独立于 Linux 构件准备。两平台的完整应用构建与打包由 [RC 和正式发布](23-release-update.md) 承担，原生行为可按场景单独验证。

Windows 更新相关变更在 PR 质量门禁中运行隔离安装场景。测试用 Inno Setup 编译生产安装脚本，安装两份合成版本，验证旧进程存活期间仍保留旧安装，退出后完成替换并按更新模式启动新版。

Linux 的工程工具与 helper 分开准备：`linux-inputs` 只构建并共享同次运行的 xtask，`gui-generated` 在工具就绪后即可执行；`remote-helpers` 恢复该工具并构建两个 Linux musl 架构的 helper，与生成检查并行。桌面与原生集成同时等待工具、helper 和 `linux-test-inputs` 的共享测试输入。各作业继续校验构件的来源及适用环境，最终门禁要求路径计划选中的 helper 作业成功；仅生成相关变更不触发 helper。Rust 与 Flutter不等待 helper。

桌面集成测试通过动态发现与确定性分片执行，各分片无重叠且完整覆盖同一待测集合，不另行维护第二份场景清单。桌面 `smoke` 子集保留基础跨层等待场景；`full` 子集覆盖全部受控桌面集成场景；需要真实外部账号与网络的场景（`acp_real_login`、`chatgpt_real_login`、`acp_agy_conversation`、`session_draft_native_live`）仅在提供对应环境变量与授权条件时显式启用，不依赖运行期跳过伪装通过。
`test-project --list` 与执行只使用 `code/anywork/integration_test` 当前发现的 case；请求不存在的 case 会直接以 `unknown desktop case` 失败，不回退到其他场景或空成功。

新会话草稿的 Rust 测试从公开命令驱动草稿、首次提交和恢复，核对目录及租约、对端的 `session/new` 与 `session/prompt` 次数、同一目录提升和附件内容。客户端与桌面测试覆盖切换项目和服务时保留同一份草稿、冻结操作回执、较新的导航，以及配置选项展示。真实 ACP 验收另外记录账号配置探测、选择工作树时的草稿身份、首次提交后的会话和实际工作目录；真实 Native 验收使用指定账号的 GPT-6 Luna 在隔离项目的工作树发送首次输入，并保存原生界面截图。两种真实验收通过各自的显式环境变量启用，沿用官方登录或已配置的环境引用。

首次输入受理、正常消息交接、冷读分页、停止后继续及正常 LSP 绑定隔离已有桌面自动断言，重复的 Rust 场景由桌面套件承接。Rust 测试保留独有的协议变体、计费、存储迁移与损坏、事务回滚、游标边界、错误传播和并发交错；混合测例只移除重复部分，保留独有判定所需的准备与断言。

`any-agent`、`pl-model-types`、`pl-model` 和 `pl-studio-runtime` 的生产输入（源码、清单与运行时资产）同时选择 Linux 桌面集成，确保替代用例随相关生产改动实际运行。独立 Rust 测试及其专属夹具仍按纯测试范围执行；混合变更取并集，移动与删除保留来源路径的检查职责。该规则复用桌面分片及汇总门禁，原生生命周期和前端静态检查继续按各自输入选择。

Linux CI 的桌面与原生作业在每次独立运行编号下创建隔离输出目录，避免复用旧缓存或旧证据；失败时保留脱敏日志、模拟对端请求记录、场景报告与进程退出诊断。除纯版本发布外，`ci-gate` 汇总全部分片和必需作业状态，只有确认计划允许跳过的非必需作业才不阻塞合入。

## 24.1 现有测试基础设施

桌面与运行时集成入口按跨层边界组织，不同入口的观察结论互不替代：

| 入口 | 环境与观察边界 |
| --- | --- |
| 运行时与协议集成 | 本地回环协议对端、临时数据库与受控工作区，观察会话生命周期、取消、恢复、迁移及故障传播 |
| 桌面端集成（`desktop`） | 完整 Flutter 桌面应用、真实桥接、SDK、持久化与本地模拟供应商，验证端到端跨层功能流程 |
| 原生生命周期（`native`） | 真实原生启动器、桌面进程树与正常/强制退出报告，验证进程回收与清理 |
| 隔离人工验收（`manual-gui`） | 独立数据根与模拟环境，供跨层人工交互、性能采样与故障恢复观察 |

生产契约分别见 [15](./15-session-storage.md)、[17](./17-studio-storage.md)、[25](./25-frontend-state.md) 与 [26](./26-timeline-content.md)。本地或单平台测试通过不外推为其他平台或真实外部供应商兼容。

### 24.1.1 集成与分层边界

桌面集成套件承担 Rust 桥接、持久化存储、真实系统进程或原生窗口协作的跨层流程；纯前端布局、交互与受控传输已有无设备层入口。运行时和协议的组件集成不要求启动桌面应用。

现有桌面场景通过真实状态变化或模拟对端的显式事件闸门推进，失败和取消保留原始首错。

运行时测试使用状态订阅、通道和模拟对端的显式闸门确认阶段，随后触发取消、关闭或迟到结果；超时仅作为失败兜底。纯计时规则使用 Tokio 可控时钟；真实 I/O 通过就绪通知固定阶段，与虚拟时钟并用时约束自动跳时，恢复正常计时后再核对最终资源回收。计时规则、协议连接与资源收束分别保留对应边界的断言。

迁移矩阵在存储准入边界验证输入拒绝、错误类型和原始字节，完整 runtime 保留代表性的备份与重启旅程。夹具通过真实存储 owner 准备所需事实，批量提交准备数据后再开始被测迁移事务；跨迁移窗口和故障回滚用例保留对应样本。隔离 runtime 夹具显式关闭默认用户技能目录扫描，所需额外技能放入各自的临时根目录。

日常 Rust 测试使用有界样本保护流式身份与顺序、Current/History 的独立查询、持久化与冷恢复。索引查询验证候选行数、正文延迟读取及资源释放。大规模数据、吞吐量、延迟和资源测量放在所属 crate 的 `benches/`，通过公开接口手动运行，CI 不执行基准。

#### 本地 Rust 基准

日常测试保留能区分正确与错误的最小输入。分页要跨页，去重要有重复，关闭要覆盖尚未完成的请求。测试只用超时防止挂起，不以吞吐量、墙钟耗时或 RSS 判定功能是否正确。外部设备、账号和系统服务的条件验收仍可使用 `#[ignore]`。

每个基准使用独立的 Cargo target，显式启用 `benchmarks`。从仓库根目录选择一个场景运行，长时间负载单独启动，避免其他任务干扰测量。

```sh
cargo bench --locked -p any-agent --features benchmarks --bench messaging -- inbox
cargo bench --locked -p any-agent --features benchmarks --bench step_batch
cargo bench --locked -p pl-model --features benchmarks --bench model_stream
cargo bench --locked -p pl-tool --features benchmarks --bench session_removal
cargo bench --locked -p pl-studio-session --features benchmarks --bench work_pages
cargo bench --locked -p pl-studio-runtime --features benchmarks --bench conversation_history
cargo bench --locked -p pl-studio-runtime --features benchmarks --bench multi_session -- multi_session_concurrent_throughput
cargo bench --locked -p pl-studio-cli --features benchmarks --bench many_agents
```

- `messaging` 通过 AgentHost 测量消息接收和快照读取。另可选择 `latency`、`pressure`、`memory`、`sustained`。内部锁、队列分配和线程调度不作为公开指标。
- `model_stream` 使用本地供应商发送两万项流，`conversation_history` 检查两千项输出和冷恢复。模拟供应商有意控制输出速率，耗时包含等待。
- `work_pages` 默认构造十万个工作项和 16 MiB 工具结果，测量事件、时间线及工作组分页。可用 `ANYWORK_WORK_SCALE_MEMBERS` 和 `ANYWORK_WORK_SCALE_RESULT_BYTES` 改变输入。SQLite 索引访问和正文延迟加载由小样本回归保护。
- `multi_session` 还可选择 `noisy_neighbor_isolation`、`session_churn_and_subscription_cleanup`、`hot_shutdown_under_multi_session_load`、`observer_fanout_scaling`、`hundred_agents_slow_subscribers_and_burst`、`three_minute_rss_soak`。RSS 观测依赖 Linux 的 `/proc`。
- `many_agents` 经 `anywk` 执行 2,312 次模拟推理并核对导出。统计管线的 Criterion 参数和目录要求见[基准说明](../code/pl-studio-runtime/benches/README.md)。

### 24.1.2 Waiting 集成流程

Waiting 桌面集成场景（`wait_events`）通过隔离主目录与本地回环模拟供应商启动完整桌面应用，只执行一条 `sleep-first` 代表性真实端到端场景：经公开 UI 提交请求，核对正文与历史交付、完整终态和干净关闭。验收同时要求 Flutter Driver 真实退出成功、provider 正常退出、请求零拒绝且 `sleep_first_answered` 边界确实发生；失败日志、错误摘要和所属子进程回收结果保留。

该场景是当前桌面 `smoke` 的核心跨层验证入口，但不覆盖 tool-first、超时、子任务唤醒或主动取消等其他等待分支。

### 24.1.3 时间线呈现与官方集成测试

普通桌面功能集成采用 Flutter 官方 `integration_test`，保留真实桥接、应用状态图、持久化与隔离配置，不通过私有协议注入业务状态或替代用户路径：

- **冷读与持久化查询（`conversation_read_work`）**：从已关闭的预置 SQLite 数据库冷启动加载会话并切换线程，验证按需读取与跨层记录。
- **问答回执与草稿保留（`question_history`）**：覆盖真实提问交互、草稿保留与继续执行，以及把真实回答写入持久化回执并在时间线展开的端到端流程（细节展开交互由前端 UI 测试覆盖）。
- **消息提交与中断续行（`message_submission`）**：覆盖运行中提交排队、屏障推进、权威历史交接以及取消后继续执行；展示截图仅在显式开启 `ANYWORK_PRESENTATION_SCREENSHOTS` 时采集与校图。
- **侧栏项目与会话管理（`sidebar`）**：覆盖项目与会话的增删改查、归档/恢复、后端状态过滤与退出清理结果；纯布局对齐、搜索过滤、二级菜单、对话框取消与侧栏宽度持久化已由 UI/单元测试覆盖。
- **会话语言服务（`thread_lsp_status`）**：在隔离多项目环境中验证语言服务状态往返、重载绑定与关闭后系统进程清理。
- **普通观察关闭（`native_observation_lifecycle`，显式运行）**：不挂载 Shell 的生产 AppGraph 通过真实 FRB 观察工作模式目录。同 key 的原始与投影需求共享一个句柄，部分撤销后仍接收 Rust Owner 更新；最后撤销检查 FRB 的 close 确认与在途 `next` 结束，立即重开后再经产品关闭流程回收。该用例证明实际跨桥返回，不把 Dart 的在途观测解释为 Rust 已停在某个内部等待点；可控的打开／关闭故障和等待交错另由 SDK 与 Rust 测试覆盖。
- **真实供应商 opt-in 集成（`acp_real_login`、`chatgpt_real_login`、`acp_agy_conversation`、`session_draft_native_live`）**：仅在明确提供实时环境与外部账号条件时执行真实登录、连接状态与模型目录检查以及真实 ACP 对话流程，以及 Native 草稿首次发送。本地 AGY CLI 用例打开生产统计页核对同一智能体的调用记录。需要核对私有日志实测时设置 `ANYWORK_AGY_REQUIRE_MEASUREMENT=1`，要求智能体快照保留最近完成轮次并显示该轮最近确认的生成速率，设置历史逐条展示对应的 AGY 实测调用。设置 `ANYWORK_AGY_MULTI_GENERATION=1` 时，在工具轮次内先核对状态栏速度和同一条生成的用量、耗时，再核对设置页中的增量记录和返回会话后的最新速度。设置 `ANYWORK_AGY_STATISTICS_ONLY=1` 可在首轮统计与关闭验证结束后停止，工作区应为临时 Git 仓库根目录。
- **首次发送工况**：`ANYWORK_AGY_DRAFT_ONLY=1` 运行已有登录的本地 agy，验证账号配置、同一草稿身份、发送时创建工作树以及首轮真实回复。Native 用例由 `ANYWORK_DRAFT_NATIVE_LIVE=1` 开启，验证首次发送与回复画面。

Linux 无显示环境先准备独立 D-Bus 会话和临时 Secret Service：用独立的 `XDG_RUNTIME_DIR`、`XDG_DATA_HOME` 和 `XDG_CONFIG_HOME`，空密码启动临时 `gnome-keyring-daemon --foreground --unlock --components=secrets`，以 `gdbus wait --session --timeout 10 org.freedesktop.secrets` 确认就绪，结束后等待并回收守护进程。仅设置 `ANYWORK_HOME` 不隔离系统凭据服务；不要连接操作者的 keyring。随后在该 D-Bus 会话中从仓库根执行（`WORKSPACE_SCRATCH` 为当前会话的临时目录，必须使用全新隔离 home）：

```sh
sandbox=$(mktemp -d "$WORKSPACE_SCRATCH/native-observation.XXXXXX")
ANYWORK_OBSERVATION_SANDBOX="$sandbox" ANYWORK_HOME="$sandbox/studio-home" \
  xvfb-run -a cargo xtask test-project --suite desktop --set full \
    --case native_observation_lifecycle --output "$sandbox/report"
```

History 分级读的扩展性以只存在于测试中的自定义契约证明。覆盖开放式预览及嵌套数据、数组和 null，改变契约版本后继续读第一版事实。复用迁移及工作组夹具验证旧信封的逻辑等价和大 Data 的实际可读范围。2,000 与 50,001 成员以 32 项分页，用 4 KiB 至合法最大值的 Data 比较结果和 SQL 返回行、字节、延迟及峰值。L3 分开度量 1、8、32 MiB 的结构化值及跨事件内容目录，累计查询以真实所读条目/窗口规模增长。通过运行时日志与界面实际布局分别核对三层触发次数，最后在隔离原生环境打开、续跑旧会话并核对 CI。旧 head 成功记录只描述对应版本。

### 24.1.4 官方无头工具与界面设计对齐

人工实验的命令、载体选择和取证操作统一见 [Flutter 实验指南](../.agents/skills/flutter-studio-build/references/experiments.md)。官方 Widget Previewer 通过独立预览包依赖生产组件与合成呈现数据，不启动 Rust bridge 或模型服务；官方 `integration_test` 则在完整桌面应用观察跨层行为。

应用渲染层图像不包含系统窗口装饰或原生菜单。输入法、系统菜单与退出生命周期使用对应平台证据，预览截图不代证持久化或原生行为。

## 24.2 模拟对端与真实模型观察

本地模拟供应商服务（`pl-provider-fixture`）同时支撑自动化集成测试与人工验收：

- 仅监听本地回环地址，默认使用动态端口。[供应商服务](../code/pl-provider-fixture/README.md)通过 `pl-model` 示例读取内置账号、模型及能力声明，校验鉴权、端点和协议，按供应商返回 HTTP、SSE 或 WebSocket 响应。目录和测试共用注册信息，模拟端独立实现网络协议。
- 有序场景按提示词、精确请求或工具回执匹配。错序、未登记请求和协议拒绝会保留在最终报告。主动注入的故障由客户端行为验收，使用[历史回归案例](../code/pl-provider-fixture/fixtures/regressions/README.md)检查告警、重试、最终结果和副作用。
- 自动化与隔离验收始终使用独立主目录与独立 SSH 配置，禁止读取、改写或复制操作者真实账号数据库与运行中凭据。
- ACP 通知投影与宿主 MCP 工具执行分属不同边界：外部协议回报不保证回显完整宿主结果，真实验收分别核对对端调用参数、宿主实际执行记录与产物；调试用的定向诊断日志默认关闭，不参与业务流程。
- 涉及真实模型费用、外部账号或远程写操作时须事先获得明确授权，并在独立会话内完成观察，同时记录实际账号、模型版本、前后目录差异与最终资源回收情况。

## 24.3 原生 GUI 观察与隔离

`test-project` 的 `desktop` 与 `native` 套件在单次执行期间建立独占准备租约，集中构建并校验桥接库、辅助进程与锁定依赖，再分发给各隔离场景进程运行；租约过期、产物摘要或源码状态不匹配时立即失败，不回退为隐式重建。

- **Linux 显示与凭据隔离**：无桌面环境使用 `xvfb-run` 并显式指定 `GDK_BACKEND=x11`，同时为每个隔离目录启动独立 D-Bus 会话与最小化密钥环服务，避免访问操作者真实凭据；结束时按结构化挂载信息精准卸载隔离产生的 FUSE 挂载并校验全部 Daemon 退出。
- **原生启动与关闭验收（`shutdown`）**：应用实际持有 MCP、语言服务与后台子进程，测试记录主进程与子进程身份（PID 及创建时间/进程组），触发正常退出后验证退出码为 0、受管子孙全部退出且无强制回收；强制退出阶段单独区分并记录边界，不伪造自行收束。
- **多阶段隔离验收与升级恢复**：`pl-studio-acceptance` 通过隔离 preset 编排多阶段旅程，支持从一致备份副本启动升级恢复验收（自动隔离账号端点并禁用外部机器人/服务，不改动源数据）。无论阶段成功或失败，已生成的脱敏日志与失败证据都会保留用于排查。
- **跨平台 CI 与构建交接**：Linux 自动集成在预先校验的 Docker 镜像内消费同一 workflow 产出的固定只读构件（`ANYWORK_CI_TEST_INPUTS`）；Windows 与 macOS 侧重静态检查与 Release 应用打包构建，本地运行行为按需在对应宿主显式触发 `test-project` 验证。

## 24.4 呈现诊断与受控账号对端

账号与呈现验证严格区分纯呈现预览与原生持久化边界：

- 官方预览使用真实界面组件、主题、本地化与合成数据检验排版与局部回调，不代表真实凭据或持久化成功。
- 原生账号与呈现验收保持只读观察边界，仅在对应界面状态就绪后读取诊断信息，不序列化原始密钥或凭据内容；剪贴板与快捷键检查通过真实指针/键盘交互并回读系统剪贴板完成。
- 受控模拟对端支持在同一运行周期内按控制指令切换响应清单、注入失败或开启请求闸门，并保持有界状态容量与请求收束，用于验证异步刷新、去重与错误隔离而无需重启进程。

## 24.5 显式统计管线性能基准

原生人工验收使用 `cargo xtask manual-gui --preset statistics --inspect`。连接官方 Dart MCP，在隔离项目中分别发送 `Local statistics fast response` 和 `Local statistics paced response`，核对会话、Agent 和设置页的费用、性能与调用记录。输入 `done` 后等待同一数据目录重新启动，重新连接并核对历史，再输入 `done`。两次正常退出和前后明细计数一致不能替代人工看图；本地模拟响应也不证明真实供应商的计价。

对比单份明细与旧版时，使用相同历史规模，检查局部查询的 `EXPLAIN QUERY PLAN`、写入、热会话、排行和全历史读取；区分进程内采集遗漏与历史缺口。统计写入与读取性能使用 `pl-studio-runtime` 中由 `benchmarks` 特性门控的独立 Criterion 基准，不纳入日常 CI 门禁：

```sh
cargo bench --locked -p pl-studio-runtime --features benchmarks --bench statistics_pipeline -- --save-baseline before
cargo bench --locked -p pl-studio-runtime --features benchmarks --bench statistics_pipeline -- --baseline before
```

对比在同一硬件、文件系统、优化配置与历史规模样本下预热多轮后执行，分别记录耗时分布、置信区间、操作量与 Linux 进程存储 I/O（`/proc/self/io`），严禁将准备阶段或编译耗时混入业务度量；短时间有界诊断单独标注样本约束，不冒充完整尾延迟结论。

采样前确定指标与采集边界：耐久操作吞吐和块设备字节吞吐、受理至完成延迟和队列驻留时间分别计量。缺失观测标为未测，不改名、补零或从其他指标推算；按轮次保留原始样本、源码身份及回退结果，修复后更新受影响证据，不择优覆盖。

## 24.6 其他观察入口与证据范围

- **机器人与外部协议**：本地模拟对端、平台真实授权与实际终端消息渲染分属不同边界，详见 [27](./27-bots.md#279-验收边界)；本地模拟通过不代表真实外部平台兼容。
- **ACP 安装与真实登录**：受控安装与真实官方授权验收边界详见 [28](./28-acp.md#2810-登录验收)；真实登录需在独立数据目录中依次完成授权登录与重启重检，不得复用未声明的个人凭据。
- **ChatGPT 真实登录**：通过显式启用的 `chatgpt_real_login` 在隔离主目录先后执行官方浏览器授权登录与重启后的连接状态、模型目录重检并核对退出与撤销结果，导出截图前对个人隐私信息进行脱敏，并独立确认真实退出与进程回收状态。
- **长会话切换**。真实验收仅使用合成输入。授权后用 `live_model_switch` 的 `luna_flash_luna` 和 `flash_luna_flash` 检查工具等待期间切换。订阅还须启用 `ANYWORK_LIVE_SIWC=1`。单独授权 `ANYWORK_LIVE_LONG_SWITCH=1` 后才能运行 `long_history::checkpoint_to_smaller_window`，按在线阈值生成一次长历史，使用原生检查点并缩小目标测试窗口验证分段摘要。分别限制两端的实际请求次数。抓包可能包含不透明凭据关联数据和正文，只在隔离目录核对字段、条目、大小和用量，禁止上传原件。
- **ChatGPT 订阅传输**：`pl-studio-runtime` 的 `live_siwc_transport` 仅在获授权消耗订阅额度后，以 `live-tests`、`--ignored --test-threads=1 --skip openai_api::`、`ANYWORK_LIVE_SIWC=1`、明确的 `ANYWORK_LIVE_LUNA_ACCOUNT_ID` 和 `ANYWORK_LIVE_LUNA_MODEL_ID=gpt-6-luna` 运行。只使用选定账号和临时模型会话，不改日常连接偏好。用合成对话和无副作用工具核对实际模型、请求模式、发送量、续接及回退次数；建连失败与流读取超时为受控触发，不能算作官方服务故障。不得记录凭据、请求正文或回答。
- **官方 API Key 传输**：与订阅分开授权和运行，同一测试目标用 `--ignored --test-threads=1 openai_api::`。仅在明确启用 `ANYWORK_LIVE_OPENAI_API=1` 后，使用环境中的 `OPENAI_API_KEY` 和固定的 `https://api.openai.com/v1`，不读取自定义网关地址，不把密钥写入配置。用 `gpt-6-luna`、`low` 和有界请求预算核对 WS 首发、增量、工具结果和 HTTP 完整历史，沿用上述脱敏限制。断流与重放等异常用本地回环验证，不用付费请求制造故障。

## 24.7 流式输出的现实规模基准

容量验证区分单条大输出（如参考 128k 词元规模）、多条目累计历史（如 2,000 条中短条目）与成员碎片化工况，使用公开分词口径独立计量文本大小、编码与元数据体积，并在真实 Runtime、桥接与桌面显示边界联合观察，避免将名义模拟速率或局部成功外推为其他工况表现。

## 24.8 Linux 累计两万历史与持续增长观测

`timeline-history-20k` 复用隔离环境与模拟供应商，通过正常对话轮次累计生成 20,000 条独立文本历史记录并确认落盘，冷重启后在同一基准上执行多次进程冷加载、会话切换与分页滚动采样，并在高历史基数下继续并发追加轮次以观测首内容加载耗时（参考 p95 目标 500 ms）、分位数帧耗时与进程存储 I/O，不通过直接写库或关闭持久同步来制造通过。

`manual-gui --preset conversation-read-work --profile-read-samples` 使用同一原生 Profile 场景采集 20 次首开和 20 次切换。重复验证当前实现时，可用 `--profile-read-seed <上次输出目录>` 复制已关闭的合成数据，省去重新执行 400 个输入 Turn；仍由当前 Runtime 公开接口重新核对两个会话各 200 个输入 Turn、20000 条模型文本。采样报告保留数据来源、当前源码与全部原生／Dart／bridge 构件身份，计时口径和 500 ms 门槛不变。工程工具按调用目录定位当前工作区，不使用编译缓存中旧 checkout 的物理路径。

#### 侧栏原生 Profile 取样

准备入口通过生产目录写入路径生成 10、100、1000、5000 或 10000 个会话。每个规模在同一隔离数据根内包含一个大项目、多个小项目、非项目会话、置顶和归档。每生成 250 个会话，下一批开始前正常关闭运行时，等待写入完成，然后在同一数据根重新打开。生成的清单由生产目录查询回读后核对，造数及其关闭不计入启动样本。以下示例在仓库根目录执行，输出目录须尚未存在。

```sh
profile_dir="$PWD/target/manual-gui/sidebar-profile-1000"
profile_xdg="${profile_dir}-xdg"
mkdir -p "$profile_xdg"
printf 'XDG_DOCUMENTS_DIR="%s"\n' "$profile_dir/documents" > "$profile_xdg/user-dirs.dirs"
XDG_CONFIG_HOME="$profile_xdg" cargo xtask manual-gui \
  --preset sidebar-profile-seed --sidebar-profile-sessions 1000 --output "$profile_dir"
```

每次测量复制已关闭的 `studio-home`，保留清单中的项目和非项目工作区位置。修改前后使用同一份清单、同一窗口尺寸、字体、主题、电源模式及采样口径。由官方入口运行真实 Profile 桌面，另一个终端传入启动日志中记录的原生进程 PID。无桌面环境时在相同尺寸的 Xvfb 下运行两版。

```sh
cp -a "$profile_dir/studio-home" "$profile_dir/sample-expanded-home"
ANYWORK_HOME="$profile_dir/sample-expanded-home" XDG_CONFIG_HOME="$profile_xdg" \
  cargo xtask run-gui --native-launch --profile \
  --native-launch-target tool/profile_sidebar_main.dart \
  --native-exit-report "$profile_dir/native-exit.json" > "$profile_dir/gui.log" 2>&1

cargo dart --packages=.dart_tool/package_config.json tool/profile_sidebar_probe.dart \
  "$profile_dir/gui.log" "$profile_dir/inventory.json" "$profile_dir/expanded.json" \
  "$native_pid" 60 3 expanded
```

采样器支持 `folded`、`expanded`、`search`、`search-sparse`、`search-empty` 和 `archived`，每次使用新的运行目录与进程。采样前核对当前查询及分组顺序、当前挂载项目及非项目区的会话窗口、零命中或单命中的实际行数，并等待旧需求退役。搜索和归档还核对全部分组页及上一页。报告保留有序身份、已加载与可见行、主题引用计数、逐秒 CPU 和内存、滚动帧耗时。空闲取样前清除输入框焦点，避免光标动画把渲染成本计入目录空转。采样结束请求产品退出，验收同时检查原生退出报告及所属后代回收。

只测冷启动时使用 `startup` 模式，不执行侧栏操作。空启动不提供恢复参数。恢复取样向原生 Profile 入口提供 `ANYWORK_PROFILE_STARTUP_WORKSPACE` 和 `ANYWORK_PROFILE_STARTUP_THREAD`，并向采样器提供同一个 Thread ID。入口调用客户端已有的启动选择恢复方法。进程内使用同一时钟记录导航控件首次完成布局的帧，以及指定会话已可见且工作区就绪之后目标时间线首次完成布局的帧。外部采样器读取这两个里程碑以及此时的主题引用数、CPU、线程数、内存峰值与进程读取计数。Profile 同时沿用生成器提供的解码逻辑，记录启动响应送达 Dart 时的实际 FRB 字节数和解码后的目录行数。普通产品继续使用 FRB 默认处理器。

`startupPhaseMarks` 使用同一进程时钟记录启动响应解码完成、指定会话元数据首次可从现有订阅借用的帧、会话工作区首次就绪的帧。时间线布局帧沿用 `restoredThreadFrameUs`。没有观察到的阶段保留为空。

同一进程中重复开关会话时，在采样命令末尾改用 `lifecycle 100`。探针先分别打开两个可见会话，确认每次离开后只新增 Client 持有的会话元数据镜像。随后交替打开和离开这两个会话 100 次。每轮在真实侧栏选中后等工作区、时间线和成员订阅就绪，再返回新会话页并核对可见时间线、命令观察者、主题与所有 Client 生命周期资源回到预热后的基线。单次进程退出仍由原生报告核对。

为 `expanded` 模式再传入 `100`，可在静态取样后连续执行滚动、搜索和清除、折叠和展开、切换会话、悬浮详情打开和离开。每轮回到同一项目，并等待已挂载与可见行、目录窗口、主题引用、命令观察数和 Client 资源回到起点，并记录进程内存与 Dart 堆。悬浮以实际行元数据中的会话 ID 核对费用主题。相邻的 `.lifecycle.ndjson` 记录资源标识、所有者作用域、真实所有者与代理的注册、获取、请求释放及完成或失败。探针使用正式 Widget 树与 Client 所有权，采集器只在专用 Profile 入口启用。

活动智能体单独采样。用同一版造数工具准备隔离数据，再启动 `cargo run --locked -p pl-provider-fixture -- --scenario sidebar-profile-load --bind-port 19332 --ready-file <就绪文件> --status-file <请求状态文件>`。原生进程设置 `ANYWORK_SIDEBAR_PROFILE_TOKEN=fixture`，采样参数使用 `60 3 expanded 0 1` 或 `60 3 expanded 0 5`，各用新进程和干净的数据副本。探针从实际会话输入框发出请求，并在每轮前后核对同一批会话的运行状态和身份。另起进程用 `RUST_LOG=warn,studio_directory_profile=trace,pl_studio_runtime::studio::directory_state::thread_directory=trace` 记录目录通知扇出、读取、去重后的交付、访问项目数、扫描根会话数、实际投影行数和目录锁的等待与持有时间。日志取样独立于稳定期 CPU 和帧测量。

## 24.9 按需打开、交付与保存的证据口径

Current 与 History 分别验收。Current 通过唯一 State assembler 交付小状态、准确集合计数、有界分页与正文引用，owner 替换后旧引用失效；保存错误不依赖 History 的提交或回执。History 按固定 cut 读取原始事件、不可变正文及 Work/Single 分组，验证 pending 与落盘前缀合并、提交与回收交错、边界正文冻结及关闭取消。冷读不激活执行、不初始化工具，也不触发任一保存通路。

迁移使用非空旧库，核对备份、数据库身份、事件顺序、正文原字节与完整 Current；已有合法 `current.json` 不重写，未知或无效格式保留原件并报错。新接口的集成测试只通过公开生产接口验证；不能经公开接口成立的旧测例直接移除，不为测试增加条件编译接口。内部不变量由所属源码的单元测试按需覆盖。

全链路时间线集成验收聚焦冷打开、按需分页读取、折叠与展开、媒体/文件延迟交付、后台交接、Current 独立保存与 History 事务性落盘：

- 首内容呈现须在目标会话实际完成布局后计时，严禁将占位渲染或内部数据到达当作界面就绪；在参考环境下以冷打开与常规切换首内容布局 p95 不超过 500 ms 作为基准参照。
- 性能与工作量采样按初始化、主时间线读取、成员按需加载及正文读取分别独立计量，验证大工作组不引发全量成员预读，且不增加额外生产统计负载。
- 失败、欠采样或受环境干扰的场景如实标记为缺口，不使用静态睡眠或降低负载尺度掩盖真实问题。

## 24.14 本地 Harbor 手动验收

`integrations/harbor` 仅作本地 Linux 手动集成与基准验证使用，不接入 PR CI 或容器镜像构建。维护者在隔离宿主机上通过固定依赖运行协议与任务验证，确保产出文件由被测 CLI 真实生成、超时取消后无残留进程或写入；持续集成仅通过工作区打包校验 `bin/anywk` 产物的可用性，不自动运行真实付费模型基准。
