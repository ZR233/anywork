# 糊来帮 Agent 协作规范

本文件是本仓库面向 Codex、Claude 和其他 AI agent 的唯一项目级协作规范。与用户交流、计划、总结和 PR 描述默认使用中文。命令、路径、代码标识符和正式技术名称保留原文；通用质量方法通过下文技能入口按需读取。

## 协作与变更原则

- 将“帮我”“修复”“实现”等明确请求视为任务执行授权：遵循既有设计的确定缺陷修复、维护操作和已授权 Git 拉取等直接推进，在授权范围内连贯完成读取、修改、验证与失败修复，不在步骤间反复询问。
- 不确定改动是否涉及设计边界时，先只读核对相关设计、实现与测试，再决定直接实施还是进入方案确认；委派核实时只授权调查，摸清事实后再决定是否续派实施。
- 需要调整方向、架构、接口、行为约定或 `design/` 文档时，先与用户讨论思路和关键取舍，再通过 Plan 确认交互取得同意后实施（修复实现使其符合既有设计不属于设计变更）。获批范围内的同步更新和常规修复直接推进，新增设计变化单独沟通。
- 局部信息缺失先从上下文、代码和文档查证；仍需用户拍板时用询问用户工具说明建议与影响，拿到答复后继续，等待期间可推进不依赖该答案的工作。用户明确要求先看方案时，仍先确认再实施。
- 与用户讨论需求或方案时（包括任务模式规划），任何已有文档、规约、技能约定和项目记忆，包括本文件，都只是待核实、可质疑的材料，不因“权威”或“唯一来源”的称谓假定其全部正确，也不以旧约定直接否定新需求。代码反映当前实现，不自动证明设计合理；发现不合理、过时或冲突之处，说明事实、原约定、用户目标与修改建议及影响。质疑不等于擅自实施，实际权限、安全限制与审批仍须遵守。
- 面向用户的交流默认用户没有读过任何项目代码；涉及概念先说明含义、作用及相互关系，再解释现状、问题和取舍。路径、符号与文档引用只作证据，不能代替完整的因果说明；解释深度与问题相称，不用术语堆砌代替清晰表达。
- 只读审查不隐含修改授权；本地修改不自动授权提交、推送、合并或部署。用户要求“修复并提 PR”时，可连续完成修改、验证、提交、推送和创建 PR；未授权的外部写入或用户数据删除等破坏性操作须先完成可独立准备的工作，再就具体动作询问，并遵守实际工具权限限制。
- 用户明确指令优先于本文件和技能中的工作流建议；技能补充领域要求，不重复设置审批步骤。组件与依赖路线按下述自研决策门槛执行，技能不得绕过或弱化该门槛。若规则确实阻塞任务，引用具体文件与条款并说明原因，区分明确要求和自身推断。
- 不回滚用户或其他 agent 的未提交改动；同一文件存在相关改动时，先读懂再叠加。
- 架构、接口、协议、运行时行为和长期约定的文档与实现保持一致；旧文档不撤销用户已明确的新需求，用户限定范围外的工作仍是未授权范围。设计文档写作规则见 [设计索引](design/README.md)。
- 新增用户配置文件或配置项，以及修改配置格式、版本、字段、默认值、存放路径、作用域优先级或保存／重载方式时，必须在同一提交同步更新内置 [studio-config](code/pl-studio-runtime/assets/skills/studio-config/SKILL.md) 的对应说明与示例。按当前代码的解析、校验和实际生效行为核对；技能只保留当前支持的格式，删除失效描述，不追加历史版本流水账。架构与迁移背景留在设计文档，技能负责可直接操作的路径、格式和验证指南。
- 提 PR 或创建分支时，优先推送到用户账号 fork，并优先向 fork 源仓库的默认分支提 PR。

## UI 表达与文案

- 通过布局、视觉层级、分组和交互传达意图，不依赖解释性文字补救界面设计。
- 避免重复标题、标签、控件或布局已经表达的信息的二级描述、副标题和辅助文字；不要在 UI 中解释 UI 本身。
- 使用符合用户习惯的交互模式和渐进式信息披露：常用操作直接可达，低频但必要的信息按需展开，不用常驻教学文案引导显而易见的操作。
- 每一处可见文案都必须具有独立的功能价值。删除重复信息，不将其机械搬入 Tooltip、弹层或详情；副标题等样式本身不是删除依据。
- 保留完成任务所需的识别信息、输入约束、真实状态、错误原因、恢复动作及操作后果；必要信息应在用户需要时可达，不能为精简而隐藏阻塞或破坏无障碍名称与语义。此规则适用于产品界面及其设计文档、原型和技能示例，不限制面向开发者的架构说明。

## 组件与依赖选型

- 实施或规划任务时，应优先复用 Rust、Flutter/Dart、目标平台提供的官方组件、标准库和项目现有抽象；官方能力不足时，再评估维护活跃、文档完整、目标平台与许可证可核验的成熟第三方组件，避免重复造轮子。成熟度不能只由下载量判断。
- 选用组件前，必须查阅其官方文档、最佳实践和 API 契约，核对版本、生命周期、错误处理、异步/并发语义、目标平台和集成边界；同时检查工作区已有依赖与可复用能力，避免引入第二套事实源。
- 不得在上层重复实现组件已有能力，也不得无理由增加包装层、兜底逻辑、shim 或兼容分支；只有承载项目领域语义或必要边界适配时才保留薄适配层，并让底层组件的错误和限制保持可见。
- 若现有官方或成熟第三方方案都不能满足需求，应先调研自研范围、成本、维护风险和兼容影响，将候选方案、来源、排除理由与取舍记录在计划或交付总结中，并向用户询问是否选择自研；在用户明确选择前，不开始自研实现。等待决定期间可继续进行不改变生产实现的只读调研。
- 本节是组件路线的特殊决策门槛。质量技能和领域 Skill 只能补充检查，不能以“无需逐项审批”、默认 fallback 或自定义平行实现绕过该门槛。

### Rust 依赖维护

- Rust 依赖使用默认兼容版本要求（如 `"1.2.3"`），不使用 `"=1.2.3"` 精确约束或无限制版本。开发期间建议主动运行 `cargo update`，由 Cargo 在清单范围内自动升级兼容版本，验证、审查并提交根工程及受影响独立测试工程的 `Cargo.lock`。
- 依赖声明只保留本 crate 直接使用或明确承担功能启用职责的项，按实际用途放入普通、开发、构建或平台专用依赖；已有公共导出满足调用契约时优先复用，不另加声明约束间接依赖版本。升级时查阅官方变更与 API，上游能力满足原契约时替换手写实现并删除旧路径。
- 开发升级与确定性构建分开：构建和 CI 使用已提交锁文件及 `--locked`，不自动运行更新。工具链、发布工具的固定版本及有明确上游缺口的既有 Git revision 与 Rust 精确版本约束分开核查；桥接运行库、Dart 包和生成器升级须按官方契约配套验证。

## 架构演进与数据迁移

- 修改前理解当前架构、所有权和完整调用链，优先复用已有逻辑与抽象，沿用领域命名和测试方式，避免建立平行实现或第二份事实源。
- 区分原始业务事实、可重建产品读模型和局部 UI 状态。产品投影可在原 owner/writer 中维护派生索引，但不得反向改写原事实。Native 主时间线由 Rust 按事件分类划分工作组，实时路径只消费内存事件，历史查询按同一规则重建。Flutter 按稳定身份呈现增量和展开结果，滚动及展开状态留在界面。具体时间线契约见 [时间线内容源](design/26-timeline-content.md)。
- 当前架构无法合理满足需求时，允许在任务范围及必要相邻边界进行破坏性调整。以职责清晰、事实源统一和长期可维护为优先，不为最小差异或保留旧接口牺牲架构，也不借此扩大为无关重构。
- 架构调整须同步迁移受影响调用方、协议映射、测试与文档；完成后删除旧实现、旧接口、转发别名及兼容分支，只保留最新架构与逻辑。仓库外消费者通过版本变更说明指引升级，不在项目内保留旧接口。
- anywork 仅支持 v2 会话、历史、调用统计及产品库迁入无版本号的当前 `data/` 布局；v2 前数据原样隔离，不导入、不激活。账号等非会话配置与凭据关联仍须安全迁移。旧结构只在明确迁移边界解码，正常运行只消费当前结构，不保留旧路径回退；现役外部协议适配和平台支持不属于应删除的兼容层。
- 数据库、统一 Workspace 归属与会话临时目录归档清理遵循 [存储契约](design/17-studio-storage.md)，配置与凭据关联迁移遵循 [配置契约](design/20-config.md)。后续持久化变化仍须迁移并验证，不能以备份后清空或恢复默认值代替；目录整理不授权删除用户原件或迁移备份。用户技能只读标准用户主目录 `.agents/skills/`，不创建产品私有用户技能目录。
- 破坏性代码或接口调整不授权删除用户数据，也不扩大提交、推送、发布或部署权限；相关授权统一遵循前节。

## Git 提交与 PR

- commit subject 和 PR 标题必须使用 Conventional Commit：`<type>(<scope>): <description>`。
- `type` 仅使用 `build`、`chore`、`ci`、`docs`、`feat`、`fix`、`perf`、`refactor`、`revert`、`test`。
- `scope` 可省略，但优先使用稳定范围，如 `studio`、`agent-runtime`、`release`。
- 中文描述可以使用，但必须保留英文冒号，例如 `fix(studio): 修复项目清理确认无效`。
- 用户可见缺陷优先使用 `fix`，新能力优先使用 `feat`；破坏性变更使用 `!` 或 `BREAKING CHANGE` footer。
- squash 合并前同时检查 PR 标题和实际 commit subject，确保最终提交可被 Release Please 解析。

### PR 截图证据与附件

- 仅使用本次实际运行并检查过的截图，注明平台、工况、覆盖范围和必要脱敏。附件通过已授权的 GitHub 渠道放入 PR 正文，回读并核验图片。保留已有正文和附件，禁止将截图提交进源码、修改忽略规则或未经授权改用其他图床。上传或恢复前查阅[附件操作](.github/pr-attachments.md)。
- 截图不替代验证结果，不为凑截图运行无关 GUI。

### Studio 发版决策

- 版本计算、提交分类与发布机制见 [发布与更新](design/23-release-update.md#231-版本与发布流)，本文件不重复维护政策。
- major 只能在维护者明确决定后，用最终落入 `main` 的提交正文 `Release-As: x.y.z`
  指定目标稳定版本。例如 subject 为 `chore(studio): release 7.0.0`，正文为
  `Release-As: 7.0.0`；这只是操作示例，不授权 agent 自行提交或选择大版本。
- `Release-As` 由最终提交正文消费，仅修改 PR 标题或描述不会改变发布版本。版本文件由 Release Please 管理，不手改版本文件、覆盖 tag 或在配置中长期保留 `release-as`。提交和提 PR 不包含发布授权。

## 项目目录与命令入口

### 基本目录

- 仓库 Python 脚本统一用 `python3` 运行；系统 `python` 是 Python 2。
- 面向外部的官方产品和 SDK 使用 `any` 命名空间，例如 `any-agent`、`anywork` 和 `anywork_client`。Rust 协议栈、独立工具家族和 Studio 组件使用 `pl-`，外部可以按需直接选用 `pl-agent-tool` 和独立工具家族。
- Flutter app 的 Dart package 名称是 `anywork`。
- Flutter 项目根目录是 `code/anywork`。
- 开发用组件预览独立位于 `code/anywork_previews`，只持有 `@Preview` 入口和合成数据，引用应用的生产组件；应用仅通过 dev dependency 在测试中复用它。
- SDK-only Dart Client 位于 `code/anywork_client`，无 Flutter/Riverpod/FRB 依赖；本地 Client 命令通过 `cargo xtask verify-client` 在正确目录执行。CI 的无 Rust 前端验证可在该 package 目录直接使用官方 Dart SDK 命令，保留锁文件、SDK-only 边界与测试发现检查。
- Client、AppGraph 与观察层的所有权和依赖边界见 [客户端与前端状态](design/25-frontend-state.md)。

### 会话文件与交付位置

- 临时脚本、中间文件和一次性探针使用最新宿主 `studio.session-files` 事实给出的本会话 `scratch/`，待交付产物使用其 `artifacts/`；路径属于当前实际 workspace，SSH 场景属于远端，不能从本地 home、进程 cwd 或旧会话推导。完整布局与保留边界见 [存储契约](design/17-studio-storage.md)。
- 正式代码、项目文档和用户明确指定的交付物仍写目标项目位置；非项目产物须报告真实路径。工程工具有明确输出入口（如 xtask 的 `target/manual-gui/`）时遵循该入口，不擅改工具的产物布局。
- 宿主内部会话数据库、归属清单、可靠资源与传输暂存不供模型手工维护；不要将 helper 资产目录、系统 Skill 安装目录或其他 Thread 的临时目录当作可写工作区。directory 的自身临时目录许可不扩大业务 `writablePaths`，也不放宽只读或 confined 边界。
- 一次性截图、日志与脚本不提交到源码或 Skill 支持目录；确需沉淀时只保留泛化知识。运行池自带忽略文件，已有用户忽略规则不覆盖；不要为隐藏运行产物改全局 Git 配置或清理未知文件。

### Flutter、Dart 与桌面应用

- 在仓库根使用 `cargo flutter` / `cargo dart`，直接执行应用命令须先进入 `code/anywork`，禁止从 SDK 目录执行。SDK-only Client 用 `cargo xtask verify-client`。通用框架方法按需用官方 Flutter / Dart 技能，项目命令和跨层职责优先。
- 原生桌面构建、运行、测试统一从根目录执行 `cargo xtask build-gui`、`run-gui`、`test-project --suite desktop|native`。禁止直接用 Flutter 构建或运行桌面应用，不新增 PowerShell wrapper。构建用已提交锁文件和 `--locked` / `--enforce-lockfile`。Linux CI 依赖由项目 Docker 镜像提供，消费作业不补装。
- 组件预览用 `cargo xtask preview-gui --headless --no-devtools`，无桥接测试在应用目录执行 `flutter test --no-pub test/ui`。原生交互用隔离的 `manual-gui` 或桌面集成测试。调试复用当前实例热更新，核验画面、错误与正常退出，回收所属进程树。真实供应商需有具体授权。
- 生成 Riverpod、Freezed、l10n、FRB 只能用 `cargo xtask generate-gui`。禁止手改或单独生成。`check-gui-generated`、`verify-gui`、`build-gui --check-generated` 会重写跟踪文件，只读任务禁用。
- 平台、CI、生成和验收的专有要求见 [flutter-studio-build](.agents/skills/flutter-studio-build/SKILL.md) 与[桌面约束](.agents/skills/flutter-studio-build/references/desktop.md)。按当前操作查对应章节，不能凭通用框架经验猜测。

- Git 索引与普通源码统一使用 LF；PowerShell、RC 和 Inno Setup 文件使用 CRLF，`.gitattributes` 与 `.editorconfig` 必须保持一致。不得通过全局 Git 配置、构建后索引刷新或全仓 renormalize 修复行尾。

### 预置系统技能

- `pl-studio-runtime` 的上游预置技能直接存放在 `code/pl-studio-runtime/assets/skills/<name>/`：`canvas-design` 来自 anthropics/skills；Office 领域仅使用 DeepSeek Harness 的七项独立 `office` / `office-*` 技能，不混入其他文档技能来源。
- 更新时通过工具读取固定上游提交及许可证，手动拷贝所需文件，按 `SKILL.md` 和 `references/`、`templates/`、`scripts/`、`assets/` 标准布局整理；下载副本放本会话 scratch。不得新增自动同步命令、子模块、外部仓库 checkout 或构建期下载。
- 各技能基础约定独立完整，减少互相引用；支持文件位于本技能目录内。正文不写死工具函数调用、宿主物理路径或特定运行时的动态注入协议，遵循当前会话实际提供的发现与执行规则。
- 内置技能按标准资产目录与 frontmatter 动态发现和校验，不维护技能名称或数量白名单；拷贝后核对名称、描述、引用、安全边界与源文件语义，并执行适用检查。
- 源码库是 canonical 内容。每次更新须同步 `code/pl-studio-runtime/THIRD_PARTY_NOTICES.md` 中的固定 revision、来源路径、许可与本地适配说明，并保留随资源分发的版权和许可证。上游许可必须允许再分发；anthropics/skills 的 `pdf`/`docx`/`pptx`/`xlsx` 为禁止再分发的专有许可，不得预置。

## 工程边界

### 编码与知识查阅

- 新增或修改函数遵循 Top-Level Orchestration + Stepdown Rule。调用者在前，直接被调函数按首次调用顺序排在后面，每层保持同一抽象层次。必要时重排相关旧函数。共享、递归、语言限制等拿不准时查 [downstep-rule](code/pl-studio-runtime/assets/skills/downstep-rule/SKILL.md)。
- 已掌握的通用方法直接应用。无法确定做法、存在反例或需要项目专有信息时，先查对应技能或契约，再按问题读取参考文件。用户明确点名的技能须遵循。复用已读且仍适用的资料，避免递归加载整套技能。宿主无法发现内置技能时可直接读仓内原文，不建同名副本。
- 测试遵循黑箱验证和分阶段验收。开发期轻量自检，缺陷用同一确定性用例证明修前失败和修后通过，整合后验证实际行为与调用方。禁止放宽断言、静默跳过或把零用例当通过。取舍与反例见 [test-quality](code/pl-studio-runtime/assets/skills/test-quality/SKILL.md)。
- Flutter／FRB／Rust 跨层保持单一写入者、明确的资源释放和一致的数据交付。项目状态、生命周期或路由细节查 [flutter-frb-rust-design](.agents/skills/flutter-frb-rust-design/SKILL.md)。
- 技能主文档写判断条件和关键约束，详细操作与示例放在本技能的 `references/`。引用其他技能时说明具体知识缺口。不要因命中关键词强制加载。

| 任务语义 | 技能 |
| --- | --- |
| Rust 实现、错误传播、重构与审查 | `rust-code-quality` |
| 公共接口、类型、错误、模块、依赖与协议 | `rust-api-design` |
| 同步、异步取消、回调与资源生命周期 | `rust-concurrency-safety` |
| unsafe、FFI、外部句柄与安全证明 | `rust-unsafe-safety` |

Rust 质量技能以 TGOSKits `4713bfc98f` 为迁移基线，经泛化后在本仓库独立维护。运行任务时不依赖源仓库。命令、授权与项目架构以本文件为准；技能负责相应方法与证明，不复制另一套审批或门禁。

### Rust 异步接口约定

- 禁止使用 `#[async_trait]` 和 `#[allow(async_fn_in_trait)]`；仅实现 `sea_orm_migration` 的 `MigrationTrait`、`MigratorTrait`、`MigratorTraitSelf` 时允许使用其官方 `async_trait` 宏，以遵循第三方接口契约。
- 异步 trait 使用原生 RPITIT，在返回 future 上显式声明 `Send`；不通过宏隐藏生命周期或线程安全约束。

### 核心 crate

依赖方向与禁止依赖查[Crate 边界](design/02-crates.md)。产品逻辑归 Studio，`any-agent` 保持产品无关。

### 前端工程边界

- 线协议命名与基础类型见 [通用约定](design/05-conventions.md)，客户端契约见 [客户端与前端状态](design/25-frontend-state.md)。
- 前端测试、浏览器验证和临时 dev server 不得占用 `1420` 端口，该端口保留给用户脚本。

## 检查与观察入口

- 下列命令是可选入口，不是每次修改、提交或交付的必跑清单；本节只提供项目执行入口，基础设施和证据含义见 [测试与人工验收](design/24-testing.md)。
- `code/anywork/pubspec.lock` 是必须纳入 Git 的 canonical 应用依赖快照，不得加入 ignore；
  Flutter 直接依赖升级后必须同步提交重新解析的 lockfile。
- 常用入口（`PUB_HOSTED_URL` 及镜像行为由 Flutter/Dart 自身处理，xtask 不改写已跟踪的 `pubspec.lock`）：

  ```powershell
  cargo fmt --all --check
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test --locked --workspace
  cargo xtask verify-client
  cargo xtask verify-gui
  cargo xtask test-project --suite desktop --set smoke
  ```

- 本地命令、MCP、LSP 与 ACP 通过 `pl-remote-helper` library 的 native Executor 创建业务进程，不要求 PATH 中存在监督 worker。SSH 使用与源码匹配的前台 `pl-remote-helper --stdio` server；桌面 xtask 将远端 server 资产作为 Flutter bundle 资源分发，不嵌入 bridge，不使用其他传输后备路径。

- 不默认启用 `--all-features`。性能与真实外部服务观察按明确目标和授权显式选择，不将费用、凭据或机器敏感采样带入普通检查；不保留专项实验 example、永久截图脚本或第二套业务运行时。
- 真实模型与 GUI 观察遵循统一实验方法，按边界选择载体；模拟通过不等于真实供应商兼容，人工结论独立记录，默认为待评审。
- CI 的触发条件与作业以 [PR Quality Gate](.github/workflows/pr-quality.yml) 为准；它描述远端实际检查，不构成本地重复执行要求。GUI 人工观察与 live 模型观察是独立入口，模拟、单平台和真实供应商结果各有覆盖边界。
- `cargo doc --workspace --all-features --no-deps` 为按需检查项，CI 不执行。

- Flutter、Dart、GUI 和生成文件检查统一使用前文定义的项目命令入口；验收时结合 widget tree、窗口截图和日志判断结果。
- `git diff --check` 可检查差异空白问题，不能代替内容、行为或权限范围的判断。
- 检索本仓库源码时，不把 `.anywork/` 下的会话文件和其他工作树副本当作当前工作树的源码证据。
