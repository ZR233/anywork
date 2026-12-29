---
name: flutter-studio-build
description: Build anywork desktop, inspect headless Widget Previewer or native GUI with Dart MCP, verify hot reload and screenshots, diagnose release builds or flutter_rust_bridge generation.
metadata:
  category: guides
  platforms: windows, linux, macos
---

# anywork 构建

涉及跨层分工、状态与资源所有权或页面路由不明确时，查阅 `flutter-frb-rust-design`；
本技能只维护项目生成、构建、运行与取证操作。框架语法、预览、布局和 Dart 教程使用
用户级官方 `flutter-*` / `dart-*` 技能；发现与命令映射见根 `AGENTS.md`，不在项目复制上游内容。

## 界面迭代与人工验收

先按[无头实验指南](references/experiments.md)选载体、连接 Dart MCP 和核验结果。看组件用
[Widget Previewer](references/widget-preview.md)，**不编译 Rust bridge**；看完整路由、保存或系统资源用
[隔离原生应用](references/manual-gui.md)。不要为截图另建 UI、入口或操作协议。

## 会话临时文件

一次性诊断脚本与探针优先使用最新 `studio.session-files` 事实给出的本会话执行 `scratch/`，
不要使用宿主内部会话数据库目录、helper 缓存或其他 Thread 的目录。SSH 的事实路径属于远端；
需要本地捕获时在本地工程工具自己的证据目录准备脚本，不把远端路径传给本地 Dart。
xtask 已定义的 `target/manual-gui/` 证据输出仍遵循工具入口，临时截图、日志和 VM URL 不提交。

## 标准入口

原生 GUI 构建和运行从仓库根目录通过 xtask 执行；官方组件预览只借助项目入口准备依赖，
也支持准备后直接使用 Flutter CLI，详见[预览入口](references/widget-preview.md)：

```powershell
cargo xtask run-gui
cargo xtask run-gui --inspect
cargo xtask preview-gui --headless --no-devtools
cargo xtask run-gui --release
cargo xtask test-project --suite desktop
cargo xtask test-project --suite native
cargo xtask build-gui
cargo xtask build-gui --no-clean
cargo xtask build-gui --check-generated
```

当前产品支持 Windows、Linux 与 macOS 桌面工程。不要直接执行 `flutter build windows|linux|macos` 或
`flutter run -d windows|linux|macos`；xtask 负责 Rust bridge 预构建、环境注入、Flutter 调用和进程回收。

普通 xtask 不链接 Studio runtime、模型、数据库或 GUI 验收工具。`cargo xtask manual-gui`
仅在调用时编译并启动独立 `pl-studio-acceptance`，参数由该工具唯一解析；路径与平台进程
支持由轻量 `pl-dev-support` 共享。验收工具使用正常 workspace 构建目录并尊重显式
`CARGO_TARGET_DIR`，不复用 xtask alias 专用的 `target/xtask` 参数。全 workspace 门禁
仍会编译验收工具；GUI 构建显式编译 bridge 也仍会编译 runtime，不应误判为依赖回流。

## 按问题查阅

- [依赖、生成文件及 Rust bridge](references/native-build.md)
- [原生崩溃、构建产物、macOS 及验收边界](references/packaging.md)
- [桌面运行与平台约束](references/desktop.md)
