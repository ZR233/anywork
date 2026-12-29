## 依赖与生成文件

`run-gui --release` 仅运行 `dist/anywork-release` 中已有的当前平台原生程序，不执行构建、生成或依赖解析。缺少程序时先执行 `build-gui`。关闭和取消沿用平台进程树所有权。

`run-gui` 和 `build-gui` 直接调用 Flutter 的依赖命令，由 Flutter 自身负责缓存、锁和错误返回。
`xtask` 不维护工作区锁、不写入依赖指纹，也不改写 `pubspec.lock`；构建使用
`flutter pub get --enforce-lockfile`，其他生成或运行入口透传 Flutter/Dart 的依赖错误。

`test-project` 的 native 套件继承同次调用的 debug 准备租约；相同 Flutter 构建参数只构建一次，
完整程序包独立复制并在每次启动前校验，入口或 capture 不同的程序包互不覆盖。
该准备不供 profile/demo、独立调用或其他 CI 作业消费；失效与损坏直接失败，不能用跳过构建参数替代。
Linux CI 另通过同次 workflow 的受控交接共享验收工具、debug bridge、release 模拟供应商和原生 Host MCP 二进制；逐文件核对 profile、摘要及源码、镜像、工具链、工作区和运行编号，损坏直接失败。它不共享可变构建目录或场景状态。
执行编译的作业管理 Cargo 缓存；默认 CI desktop 分片与 native 作业只恢复同次产物，不恢复或保存 Rust 缓存。同一 job 内的步骤共享本地 `target`，无需额外交接整份目录；没有上游编译产物的独立验证作业保留自身缓存。
具体身份、计时与清理边界见[原生 GUI 观察与隔离](../../../../design/24-testing.md#243-原生-gui-观察与隔离)。

桌面准备身份覆盖整个 checkout 的 HEAD、已跟踪差异及未跟踪源码，不只覆盖所选 case。
从 `test-project` 准备开始到整次命令终态，须协调停止同 checkout 的源码、Git 和生成写入；
其他文件的并行编辑也会使准备失效。收到 `desktop preparation source changed` 时保留原件，
区分用例尚未启动与业务断言失败；先建立稳定源码窗口再显式安排新尝试，不跳过身份校验。
只读调查或各自会话产物准备可以并行，未知邻居 checkout 的进程不自动证明共享缓存争用。

普通运行和构建不执行生成器或可写格式化。Riverpod、Freezed、本地化或 FRB 的生成与一致性检查入口为：

```powershell
cargo xtask generate-gui
cargo xtask check-gui-generated
```

`check-gui-generated`、`verify-gui` 与 `build-gui --check-generated` 比较重新生成前后的 canonical
输出，拒绝生成不稳定或输入未同步；它们不以 Git 暂存或提交状态作为判断依据。生成文件不得手工
修改，也不得绕过 xtask 直接调用单个生成器。

FRB 会在生成前以 `frb_expand` 配置展开手写 Rust API。生成输出不是展开输入，bridge 的手写
模块声明用 `#[cfg(not(frb_expand))]` 排除该生成模块，避免旧绑定或合并冲突阻止重新生成；
不得手工造 stub、选一侧绑定或跳过一致性检查。正常构建不设置此 cfg，仍须完整编译生成模块，
并验证桥接消费者；展开或生成成功不能代替正常构建通过。

共享 checkout 中先等待生成命令完整结束，再启动消费生成物的分析、Client 适配测试或原生构建。
生成器可能先替换输入再重建 Freezed 等产物；此时并发测试看到的缺失 `part` 文件属于不完整
生成窗口，不能据此修改生成物或判断业务失败。`verify-client` 只检查 SDK-only Client；应用适配与 UI 闭包由 `verify-gui` 和 `flutter test --no-pub test/ui` 覆盖。接口返修后重新生成受影响产物，再补失败或受影响的消费者证据。

同一 checkout 的多个 `flutter test` 命令会共享 `code/anywork/build/unit_test_assets`，
必须串行启动；一个命令内的官方测试并发由 Flutter 管理。若出现资源目录删除竞争、shader
写入失败或 SkSL/runtime-stage 不匹配，先核对原始编译日志和锁定 SDK 的 shader compiler，
不要通过关闭 InkSparkle、换渲染器或改主题隐藏。部分 SDK 在首次 shader 编译非零后会去掉
SkSL 重试，写竞争也可能留下无法用于 tester 的缓存。确认这种因果后，等待全部相关测试退出，
保存失败证据，仅移除日志指出的工具生成 shader 输出，再用原入口串行重建；不要清空无关缓存、
手改 SDK 或把每次失败都归因于环境。当前 Material UI 和 Flutter 各自的 shader 资产需分别核对。

## Rust bridge

`pl-studio-bridge` 由 Cargo 预构建；flutter_rust_bridge 负责生成 Dart/Rust 绑定，不负责生成
DLL 或共享库。xtask 从 Cargo profile 目录定位 Windows DLL/PDB 或 Linux `.so`，通过
`ANYWORK_BRIDGE_LIBRARY` 等环境变量交给 CMake staging。CMake 不再启动 Cargo。

原生 GUI 开发构建与验收使用工作区 `Cargo.toml` 的 `[profile.dev]`，普通 `cargo test`
继承这份配置。默认省略 Rust 调试信息，同一构建目录内的开发命令可以复用相容产物。Flutter Inspector
和调试断言仍可使用。需要 Rust 原生断点或变量信息时，可在调用前设置
`CARGO_PROFILE_DEV_DEBUG=2`。使用 Flutter Profile 的性能测量与正式发布仍选用 Rust `release`。

Linux remote helper 不嵌入 bridge：xtask 独立构建、校验并准备两种架构的压缩资源，CMake
随 Flutter bundle 安装到可执行文件旁的 `data/remote-helper/<target>/`。运行时从该目录
按架构加载资源并校验元数据与摘要，不依赖构建环境变量，不回退到 PATH 或源码目录。
排查缺资源时检查完整 bundle，而不是仅复制 bridge 动态库。仅 helper 资源变化不应导致
runtime 重编译或 bridge 重链接；用 Cargo Fresh 状态与 bridge 摘要验证，不单靠构建耗时。

绑定不同步常表现为 Dart 方法缺失、联合类型匹配不完整或 Rust/Dart 类型字段不一致；
生成产物与输入的差异可帮助定位原因。

Rust 模块移动后，同时核对生成文件集合而非只看已有文件内容：旧模块的 Dart 文件可能仍在目录
中引用已删除的绑定。`lib/src/rust/` 只保存 FRB 生成物，不放手写转发或业务默认值；手写 typed 导出入口属于
`infrastructure/frb/`；孤儿产物由统一生成入口清理，不手改生成文件或新增旧 API 转发。分析中的
加载错误消除只说明生成或分析边界恢复，不证明 adapter、布局或交互行为正确。生成失败必须原样
传播，不能将不完整的输出集合判为一致。

```powershell
cargo build -p pl-studio-bridge
cargo xtask verify-gui
```
