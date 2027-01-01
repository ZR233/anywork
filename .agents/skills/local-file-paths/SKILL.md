---
name: local-file-paths
description: 处理本地文件打开、定位、另存、复制、目录 URI、路径展示或 Windows 路径问题时使用。提供按用途分层的路径契约、现有工具入口、禁止事项与 Windows 实机验证边界。
---

# 本地文件路径

先判断这段路径在做什么，再决定用什么表示和入口；不要把一种“规范化”应用所有地方。权威契约见 [design/30-local-paths.md](../../../design/30-local-paths.md)，本技能只给工作判断与入口提示。

## 按用途选择

| 路径正在做什么 | 使用的形式与入口 |
| --- | --- |
| 比较、授权、身份判断 | 真实归属执行器/主机的已校验路径；Windows 等价前缀只在比较时归一（Rust `windows_path` 共享 helper）。展示/复制路径不授权 |
| 文件读写（Win32/目标机 I/O） | 需要长路径时由共享规则构造扩展长度形式；不盲加 `\\?\`，拒绝设备路径、相对路径和歧义组件 |
| Shell 打开（系统关联程序） | 保留扩展前缀的路径交给 `ShellExecuteExW` |
| Explorer 定位 | 先转可显示的普通形式再 `SHParseDisplayName`/Shell item；打开与定位形式不能混用 |
| 目录 URI / 外部编辑器 | 官方 `Uri.directory`/`Uri.file` 或 `package:path` Context；本地与 SSH 远端 URI 分开 |
| 展示、复制为文本 | 保留用户可读路径，不写短名或 `\\?\`；打开/定位前重新验证原件 |

## 现有入口

- Rust：`code/pl-remote-helper/src/windows_path.rs`（`typed-path` 解析 + `dunce` 规范化 + 领域薄函数）；已有 `pl-tool`、`pl-studio-runtime`、`pl-studio-storage`、`pl-remote-mount` 路径消费方。
- Dart：`code/anywork/lib/src/platform/local_file_paths.dart`（官方 `package:path` Context + `Uri`/`File` 薄规则）；`local_file_dialogs.dart` 是本地文件通道边界。
- Windows runner：`code/anywork/windows/runner/local_path.{h,cpp}`；`local_file_dialogs.cpp` 只做对话框与 Shell 动作。
- 具体文件映射、测试向量和实机限制见 [入口与验证](references/entries-and-vectors.md)。

## 做改动时

1. 先给路径定用途，选择对应共享入口；不要新增第二份 Windows 前缀/分隔符解析。
2. 检查失败路径：原件失效或无权时显示错误，不改开曾经另存的副本，不伪造路径；不弱化链接/reparse、工作区和授权边界。
3. 不更改系统关联、`LongPathsEnabled`、runner manifest 的 `longPathAware` 或扩展名白名单；这些需要单独设计与确认。
4. 补测试：Rust/Dart 用同一组 Windows 规则向量；Windows runner 行为用真实 Windows 的 `cargo xtask manual-gui` 流程复验并记录证据。不要提交临时探针脚本、截图或宿主路径。
5. 修改规则时同步 `design/30-local-paths.md`、本技能与测试；区分 Win32 I/O、Shell 打开、第三方程序限制和授权判断。

## 已知限制

默认关联程序/第三方程序可能自身不支持长路径（例如 Notepad 对 276 字符 TXT 报路径不存在）；Shell API 返回成功不代表正文可见。真实 UNC 共享盘尚未实机验证，只由规则测试覆盖。SSH/POSIX 目标路径不改用 Windows 规则。
