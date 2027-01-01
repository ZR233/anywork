# 入口、向量与验证

## 层与入口

| 层 | 入口 | 说明 |
| --- | --- | --- |
| Rust 共享规则 | `code/pl-remote-helper/src/windows_path.rs` | 形态分类、扩展长度、Shell 显示形式、等价前缀比较、可比较写法、Shell 预算、Windows 组件检查 |
| Rust 消费方 | `pl-remote-helper/src/fs/transfer/storage.rs`、`target_path.rs`；`pl-studio-runtime` 的 `attachment/authority.rs`、`file_display/desktop/paths.rs`；`pl-tool` 的 `workspace/path_policy.rs`；`pl-remote-mount` 的 `component` | 不导入旧的前缀/字符串复制实现 |
| Dart 薄规则 | `code/anywork/lib/src/platform/local_file_paths.dart` | 基于 `package:path` Context 的本地来源判断、目录 URI、工作区文档链接解析 |
| Dart 调用方 | `local_file_dialogs.dart`、`timeline_file_presentation.dart`、`vscode_launcher.dart`、`zed_launcher.dart`、`dropped_attachments.dart`、`error_log_io.dart`、`terminal_host_io.dart`、`file_reading_panel.dart` | 字符串路径统一用 `package:path` |
| Windows runner | `code/anywork/windows/runner/local_path.{h,cpp}`，由 `local_file_dialogs.cpp` 调用 | `PrepareShellPath` 与 Shell 显示形式转换；官方 Win32 API |

## 测试向量

以下由 Rust 与 Dart 规则测试共同覆盖（Dart 使用显式 Windows 或当前平台上下文；Rust 纯字符串规则可在 Linux 运行）：

- 接受并分类：`C:\staging\record`、`c:/staging//record`、`\\server\share\record`、`\\?\C:\record`、`\\?\UNC\server\share\record`、`\\?\Volume{...}\record`
- 拒绝：空串、相对路径、`C:relative`、`\root-relative`、`\\server`（缺共享名）、`\\.\C:\device`、`\??\...`、`\` 与 `/` 混用、`.`/`..`、尾点/尾空格组件、非法字符/控制字符
- 长度：< 260、260、261 UTF-16 单元；扩展路径转换与 Shell 预算分别断言
- 授权比较：盘符与 verbatim 盘符、UNC 与 verbatim UNC、不同卷/共享拒绝、完整组件比较、不折叠大小写或 `..`（Windows 实机/条件测试）
- Shell/工作区：`prepare` 后扩展路径打开与显示形式 Explorer 定位；工作区包含判断、挂载/副本路径预算

## Windows 实机验证

1. 使用项目入口 `cargo xtask manual-gui --preset gui --inspect --output target/manual-gui/<name>` 构建/运行，不直接 `flutter run/build`。
2. 复现此前确定性反例：269 UTF-16 字符的真实 HTML 普通绝对路径通过原生通道 `openFile`/`revealFile`，打开正文可见、Explorer 选中正确（可用 `samefile` 校验）。
3. 复验保存副本、打开/定位已保存副本、复制文件与复制路径、失效原件不回退副本、Markdown 阅读与图片预览/另存。
4. 退出时向原始交互进程发送 `done` 并检查 `native-exit.json`、`shutdown-stage.txt` 成功与无残留进程。
5. SSH 回归使用用户提供的测试服务器 `root@192.168.100.13` 的隔离配置/现有验收入口，不修改用户 `~/.ssh/config`；测试临时目录用完清理。

实机限制：默认 Notepad 对 276 字符 TXT 报找不到路径（直接传扩展前缀可读，另存到短路径后可读）；`.toml` 的 OpenWith 识别限制不改系统关联；未连接真实 UNC 共享盘。
