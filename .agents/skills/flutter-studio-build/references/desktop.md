# 桌面运行与平台约束

- CI 的 Linux 前端作业为避免引入 Cargo/FRB，可在 `code/anywork` 直接运行官方 Flutter/Dart 静态检查和无 bridge 测试，在 `code/anywork_client` 执行 SDK-only Client 检查；依赖安装使用 `--enforce-lockfile`，不绕过 Client/UI 边界或另行生成源码。该例外不放宽原生 GUI 构建入口。
- Linux CI（包括前端）统一消费同次解析、校验的项目 Docker 构建镜像。系统开发依赖在 `docker/linux/Dockerfile` 维护并由镜像 smoke 验证，消费作业不执行 `apt-get` 补装；与本次源码绑定的 helper 仍在作业内构建。

### 官方 Flutter / Dart 技能与快速迭代

- 通用 Flutter / Dart 技能从用户级 `~/.agents/skills/` 发现，官方来源为 `flutter/agent-plugins` 和 `dart-lang/skills`；项目不复制或维护这些技能。缺少时读取对应官方文档，安装或更新按用户授权进行。本仓库技能只补充项目架构、构建和验收约定。
- 组件预览、布局诊断、响应式布局和测试编写需要通用方法时分别查官方 `flutter-add-widget-preview`、`flutter-fix-layout-issues`、`flutter-build-responsive-layout`、`flutter-add-widget-test`、`flutter-add-integration-test`；Dart 通用任务按已发现的 `dart-*` 技能选择。跨层所有权仍由 `flutter-frb-rust-design` 约束。
- 上游技能中的 CLI 示例映射到本项目入口：应用命令使用 `cargo flutter` / `cargo dart`，纯 Client 使用 `verify-client`，生成使用 `generate-gui`，原生启动使用 `run-gui`，桌面测试使用 `test-project`。保留 Riverpod、typed GoRouter、Client/FRB 和既有生成模型；通用示例不要求换状态库、手改锁文件或绑定、增加依赖、开启实验语法或全仓应用自动修复。
- 人工实验按 `flutter-studio-build` 的[无头实验指南](experiments.md)选择入口。纯界面优先 `cargo xtask preview-gui --headless --no-devtools`，**不编译 Rust bridge**；预览仅扫描独立预览包，不复制 UI、不手改 SDK 或缓存 manifest。可重复断言用 `test/ui`，真实路由、保存或原生资源用隔离应用。
- Dart MCP 可连接预览或原生 debug 实例。stdio 直接使用 SDK 的 `dart mcp-server`，不用会向 stdout 打印日志的 Cargo 包装；不使用 MCP `launch_app` 绕过 xtask。复用当前载体的热更新，检查实际画面和错误。宿主与容器不要同时改写同一 checkout 的 Pub/生成缓存，切换前结束原运行或使用独立 checkout。

### 桌面 GUI

- GUI 构建和运行必须从仓库根目录通过 xtask（按当前 OS 选择目标平台：Windows / Linux / macOS）：

  ```powershell
  cargo xtask run-gui [--capture] [--inspect]
  cargo xtask run-gui --release
  cargo xtask build-gui [--debug] [--no-clean] [--check-generated]
  cargo xtask test-project --suite desktop|native [--set smoke|full]
  ```

- `build-gui` 基于已提交的 `Cargo.lock` 与 `code/anywork/pubspec.lock` 确定性构建。它允许同步缺失的远程包，但 Flutter 使用 `pub get --enforce-lockfile`，Cargo 使用 `--locked`，不会更新 lockfile 或重新解析版本；`cargo xtask`、`cargo flutter` 和 `cargo dart` 包装命令本身也使用 `--locked`。开发依赖升级遵循根 AGENTS.md 的“Rust 依赖维护”；构建入口不隐式更新依赖。
- `build-gui` 默认构建 release 并收集到 `dist/anywork-release`；`--debug` 同时选择 Flutter 与 Rust bridge 的 debug 配置，只保留 Flutter 原始 build 输出，用于日常平台编译检查，不作为发布输入。RC 与稳定发布继续使用默认 release 构建。
- CI 可直接执行同次源码预编译并已核验摘要、平台/环境与编译工作区身份的 xtask，继续使用其原生构建、生成与测试子命令；缺失或身份错误必须失败，不以重新编译或旧缓存掩盖交接失败。普通本地命令仍使用上述 Cargo 入口。
- Windows 稳定发布先用 `cargo xtask build-gui` 生成 bundle，再用 `release-gui stage --version <x.y.z> --bundle <路径>` 显式打包已校验的预构建输入；`stage` 不再隐式编译。CI 下游直接执行同次构建归档且已核验身份的发布工具，不重新编译工具。仅重跑失败或指定的下游作业可复用该次 run 的构件；完整重跑与过期构件不属于断点续跑保证，见 [发布与更新](../../../../design/23-release-update.md#231-版本与发布流)。

- 不支持直接执行 `flutter build windows|linux|macos` 或 `flutter run -d windows|linux|macos`，也不新增 PowerShell GUI wrapper。
- `run-gui --release` 直接启动已有 `dist/anywork-release` 原生程序，不执行构建或依赖解析；缺失时提示先执行 `build-gui`。它与 `--capture`、`--inspect`、`--profile` 互斥，并沿用平台进程树管理。
- macOS 使用完整 Xcode 与 Flutter 官方 Swift Package Manager 集成，构建当前宿主架构的 `.app`；Rust bridge 由 xtask 预构建后放入 `Contents/Frameworks/`，SSH helper 放入 `Contents/Resources/data/remote-helper/`。构建收集保留 framework 符号链接，`run-gui --release` 启动 `dist/anywork-release/anywork.app/Contents/MacOS/anywork`。本地使用 ad-hoc 签名，不包含 Developer ID、公证或稳定发布授权。
- Linux 原生 GUI 需要 Clang/C++ 标准库、CMake、Ninja、pkg-config 与 GTK 3 开发文件，由项目 Docker 镜像提供。宿主原生运行时，xtask 仍须用当前 PATH 和真实最小 GTK/C++ 工程预检，缺失时透传实际命令与原始错误；不得写死编译器版本、系统库路径或注入机器专用 include/library 环境。Rust 桥以 `libpl_studio_bridge.so` 预构建并经 `ANYWORK_BRIDGE_LIBRARY` 环境变量注入 CMake，与 Windows 的 DLL 契约一致。
- `cargo xtask test-project --suite desktop` 复用 bridge/helper 构建与进程树管理，运行官方桌面 `integration_test`；与 demo、capture、profile/native-launch 和 release 模式互斥。测试用 `WidgetTester` 操作真实生产组件。`wait_events` 的隔离 provider 由 `manual-gui --preset wait-events` 持有；`conversation_read_work` 的关闭 SQLite 预置由 `--preset conversation-read-work` 持有。`test-project` 在对应环境变量未齐时调用这些 preset。
- `cargo xtask test-project --suite native` 在一次真实关闭后核对原生退出码与所属进程无残留；准备入口是 `tool/native_shutdown_main.dart`，不编排界面、持久化核对或多阶段故障注入。
- 人工截图使用 Widget Previewer/成熟浏览器工具或原生官方 Dart MCP；自定义内容捕获只保留自动化及原生测量的内部职责，不作为平行人工入口。
- 原生 MCP 观察使用独立 debug Driver 入口；隔离模拟环境用 `cargo xtask manual-gui --preset gui --inspect`，复用已有 native launcher 和真实退出报告，不改变正式入口或 `integration_test` binding。Linux 无桌面时由系统 `xvfb-run` 提供显示，不需要伪终端；管道 stdin 的 `done` 请求退出后须等待并校验真实退出与后代回收，不重复录入 UI 动作。验收载体不提供 resident 热重载；确需跨层开发热重载才用普通 `run-gui --inspect`，其工具退出码不能代证产品正常退出。
- UI 自动化在 `code/anywork` 执行 `flutter test --no-pub test/ui`，不加 `-d`，不准备 Rust/bridge。
- 无显示环境的 widget 测试仍会运行依赖包的官方 native-assets hooks。当前 `cnativeapi` 在 Linux 需要 C++ 编译器、pkg-config 以及 GTK 3 / X11 / Xi 开发文件；缺少时按 hook 原始错误补齐宿主依赖，不禁用 hooks 或用额外 UI 实现代替。
- `cargo xtask manual-gui` 启动隔离的原生 Studio 和本地模拟供应商，持有环境、请求及日志供观察；场景参数是 `--preset`，截图和操作遵循统一实验指南。真实供应商观察须有具体授权，读取已有配置，不修改凭据。
  此命令仅按需编译并调用独立的 `pl-studio-acceptance`，参数由验收工具解析；普通 xtask、
  Flutter/Dart 包装命令不链接该工具及其 Studio/数据库依赖。全 workspace 检查仍覆盖验收工具。
- 本地原生验收默认使用当前受支持宿主平台，报告中明确平台与覆盖范围，不把单平台结果外推为跨平台通过；跨平台任务按实际影响说明其他平台的验证结果或缺口。
- 纯界面调试使用官方 Widget Previewer（`code/anywork_previews`），业务验证使用隔离真实产品（`manual-gui` / `test-project`）；人工结论独立记录，默认为待评审。
- `test-project` 与 `manual-gui` 在正常完成、失败或取消后都必须等待并回收所属 Flutter、GUI 及其子进程，不得残留；Windows 使用 Job Object 管理进程树，Linux 使用项目的进程树生命周期机制；macOS 使用现有 `process-wrap` 的 Unix 进程组管理，正常退出报告若发现必须由 harness 强制回收的残留组则明确失败，不将其报告为应用已自行收束。显式阻塞隔离层并触发应用强制退出的故障场景按统一执行器契约记录后代及裁判介入，不把该阶段的裁判回收列为产品保证。
- AI 运行时观察优先通过官方 Dart/Flutter MCP / Inspector 操作 Flutter 层，重复功能验证使用 `WidgetTester` / `integration_test`。Windows、Linux 共用这些接口；Linux 没有显示服务时用 Xvfb 提供原生启动环境，Windows 原生验证仍需可运行桌面应用的会话。平台窗口、IME、托盘等边界按需使用真实键盘/指针或系统工具；不把 Flutter 层截图外推为系统行为验证。专用工具可覆盖时不使用 Computer Use。截图来源与覆盖边界见 [测试与人工验收](../../../../design/24-testing.md#2413-时间线呈现与官方集成测试)。
