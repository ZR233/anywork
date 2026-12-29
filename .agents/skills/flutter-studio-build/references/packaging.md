## 原生崩溃取证

遇到原生信号退出、跨动态库回溯或只有退出码而没有故障栈时，按
[原生崩溃取证边界](native-crash-evidence.md) 保留真实进程、原始日志与调试证据；
不绕过 xtask、不改全局调试权限，也不把诊断阶段或首次信号停止当作根因。

## 构建产物

Flutter 原始 release 输出位于：

- Windows：`code/anywork/build/windows/x64/runner/Release/`
- Linux：`code/anywork/build/linux/x64/release/bundle/`
- macOS：`code/anywork/build/macos/Build/Products/Release/anywork.app`

`cargo xtask build-gui` 完成后再把可发布文件收集到 `dist/anywork-release/`。Windows/macOS PR 编译使用这一默认 Release/AOT 路线并保留 bundle 与工程工具检查点，不发布；Rust 测试与依赖 VM service 的 GUI 测试继续使用开发配置。讨论故障时明确区分
Flutter 原始输出与 xtask 最终收集目录。

稳定发布及 RC 使用独立 runner 并行执行 `cargo xtask build-gui --without-anywk` 和
`cargo xtask build-anywk --output <目录>`。GUI runner 编译 bridge 并将其装入 Flutter App，分别归档
应用与发布工具。打包 runner 核对构件 ID、生产者摘要及工具编译工作区，直接用已核验的发布工具执行
`assemble-gui --bundle <应用目录> --anywk <CLI 目录> --source-sha <提交>`，再调用
`release-gui stage --version <x.y.z> --bundle <应用目录>`。Linux 的 CLI 编译和装配使用同一个已核验的
构建镜像。打包只消费预构建输入，缺失或身份校验失败会终止。普通本地 `cargo xtask build-gui` 直接生成完整应用。
不收集独立符号包，不为重复身份创建自述清单；`finalize` 已执行完整自检，同一作业不重复
核验未改变的资产，跨作业和正式发布前的安全校验仍保留。构件过期或完整重跑不属于断点续跑保证；
后置失败优先仅重跑失败/指定作业。阶段、权限与安全验证边界见
[发布与更新](../../../../design/23-release-update.md#231-版本与发布流)。

Windows 发布目录只收集运行所需的 `anywork.exe`、Flutter/bridge/插件 DLL、
应用目录部署的 VC++ Release 运行库及完整 `data/`，不收集 PDB、导入库或编译中间物。
`data/app.so` 是 Windows Dart AOT 产物，不可当作 Linux 文件删除。Linux 发布目录包含对应可执行文件、Flutter 库、
`libpl_studio_bridge.so` 与数据目录。两平台 `data/remote-helper/` 均包含两个架构的
`pl-remote-helper.zst` 和 `pl-remote-helper.metadata.json`，应随安装包一并交付。

## macOS

macOS 使用完整 Xcode 和 Flutter 官方 Swift Package Manager 集成；现有插件无需 CocoaPods。
xtask 将 Flutter/Xcode 的架构与 Cargo 当前宿主对齐（Apple Silicon 为 `arm64`），不直接使用
可能返回 `arm64e` 的 `NATIVE_ARCH_ACTUAL`。Rust bridge 放入 `.app/Contents/Frameworks/`，
helper 压缩资源放入 `.app/Contents/Resources/data/remote-helper/`。SSH helper 仍为两个 Linux
musl 目标，可复用现有 Zig/cargo-zigbuild 或 `PURE_REMOTE_HELPER_PREBUILT_DIR` 入口。

最终收集目录为 `dist/anywork-release/anywork.app`，必须保留 framework 版本符号链接；
`run-gui --release` 直接启动包内 `Contents/MacOS/anywork`。本地与 CI 使用 ad-hoc 签名，
不启用 App Sandbox，不包含 Developer ID、公证或应用内更新。稳定版与 RC 共享 `macos-15`
Apple Silicon 构建、预构建打包作业；`release-gui stage` 通过 Apple `ditto` 生成完整 `.app` ZIP
及 SHA-256。装入已签名的 `anywk` 后重新签署外层 `.app`，打包核验完整签名；`verify` 再解包核对版本、arm64 架构、资源和签名。编译检查点以 tar 保留
framework 符号链接与执行权限，跨作业仍按构件 ID、生产者摘要与工具工作区验证，不回退编译。
关闭窗口与 `Cmd+Q` 复用标准退出协调器和共享原生期限。原生测试与人工验收使用 `process-wrap` 进程组回收；
macOS 没有 Linux subreaper，主动脱离进程组的子进程不在该机制覆盖内，不能外推 Linux 回收结论。

## 入口的证明范围

构建、生成检查、Client 测试、Widget Previewer、内容捕获和原生人工操作各有不同的观察边界，
可按实际风险选用，不构成固定先后顺序或每次 GUI 修改的必跑清单。
`verify-gui` 不接受 `--integration`；其成功不等同于实际业务交互通过。

Linux 缺少编译器、CMake、Ninja、pkg-config 或 GTK 3 开发文件时，保留 xtask 返回的真实预检命令
和原始错误，不注入机器专用 include/library 路径。
