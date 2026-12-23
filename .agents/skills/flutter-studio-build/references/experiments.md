# 无头实验与验证

本指南维护人工实验的启动、观察、截图与回收操作，不将各类入口串成必跑流水线。

## 1. 固定问题与载体

先记录版本、场景、输入、预期变化、实际视口、主题、语言、字号及停止条件。

| 目标 | 入口 | 不覆盖的边界 |
| --- | --- | --- |
| 纯界面调整、局部交互、截图 | `cargo xtask preview-gui --headless --no-devtools` | 不编译 Rust bridge，不创建 Client/AppGraph 或模型服务，不证明业务保存 |
| 确定性布局/交互回归 | 相关 `cargo flutter test --no-pub test/ui/...` | 不证明原生窗口、真实模型及物理进程退出 |
| 完整页面路由、保存重开、跨层资源 | `cargo xtask manual-gui --preset gui --inspect` | 模拟对端不证明真实供应商，Flutter 内容不覆盖系统菜单或 IME |
| 必须在原生调试进程里热重载 Dart | `cargo xtask run-gui --inspect` | 非隔离验收；使用真实配置或服务需明确授权，工具退出码不代证产品退出 |

组件编写、布局诊断、响应式设计与测试分别查 `flutter-add-widget-preview`、`flutter-fix-layout-issues`、
`flutter-build-responsive-layout`、`flutter-add-widget-test` 或 `flutter-add-integration-test`。
项目特有的连接和排障见[组件预览](widget-preview.md)与[原生补充](manual-gui.md)。

## 2. 准备并启动一次

原生实验从仓库根使用对应 xtask 入口；组件预览按[预览入口](widget-preview.md)准备依赖，
随后可以直接使用官方 Flutter CLI。先核对实际命令的帮助。临时文件使用当前执行会话 scratch，
图片和报告使用 artifacts；工具已有明确输出入口时保持其布局。不要使用其他 Thread 的缓存或端口，
不要占用 `1420`，不要修改用户配置、凭据或正在写入的历史库。

纯界面预览无需 X11/Xvfb。只有原生 Linux 没有显示环境时使用系统 `xvfb-run`；
不使用 `script` 或伪终端绕过原生验收的 stdin 检查。预览的终端输入输出原样交给 Flutter，
实际支持的操作以当前 SDK 为准；退出后仍需核对所属进程。启动、构建、编译分别记录，首次构建等待同一任务，
不因长时间无输出重复启动。官方组件已有能力优先复用，不另造显示或截图服务。

## 3. 发现控件再交互

- 读取当前 Dart MCP/浏览器工具的实际能力和参数；注册本次工作区的 package root。
  Dart MCP 的 stdio 直接使用实际 SDK 的 `dart mcp-server`，不用会向 stdout 打印日志的 Cargo 包装。
- 可先用 `dtd` 的 `listDtdUris` 按工作区根、PID 与启动记录筛选本次 daemon，`connect` 后用
  `listConnectedApps` 核实应用。**连上 DTD 不等于连上应用**。预览列表为空或原生验收直接启动时，
  可用 `vm_service` 的 `connect` 附着本次日志给出的 VM Service；有多个应用时显式指定 `appUri`。
  首选日志中的 `ws://…/ws`；若只打印 VM 的 `http://…/<令牌>/`，保留主机、端口和完整路径，
  改用 `ws` 并在末尾接 `ws`。DTD、VM、DevTools 网页及 Chrome 调试端口不能混用。不要连接
  其他会话，不把认证地址写入技能、截图或提交。
- 用 `widget_inspector` 检查当前树、`get_runtime_errors` 读取异常。Inspector 可用不代表有 Driver：
  预览用[已有浏览器](widget-preview.md)，原生用已注册的 Driver。按实际文本、tooltip、类型或 key 定位，
  先滚动入视口，不猜坐标或直接调用 callback。保活页面可能有同名控件，限定当前业务子树再做局部诊断，
  不反复读取或深层递归解码整棵树。
- 明确等待可观察状态，不以固定 sleep、重复点击、停止全部动画或无条件重试补偿未确认的导航。
  预览 callback 只证明局部交互；保存必须在原生产品确认 canonical 结果，必要时保存后重开。

## 4. 迭代与取证

先记录操作前状态，改变一个相关输入，再检查真实画面、交互后状态和运行时错误。
界面改动先复用当前载体；`vm_service` 的 `listRegisteredServices` 可确认是否有 `reloadSources`。
检查预期更改和需要保留的输入是否同时存在，只有 `hot_reload` 成功回执不足以证明改动生效。
初始化变化按 SDK 限制重启；Rust/FRB/原生变化经 xtask 构建并完整重开，热重启不替换已加载动态库。
`manual-gui`、`--native-launch` 和 release 不是 resident 热重载入口。

检查完整页面时，在同一实例从宽窗缩到短窗，再跨过导航切换点并恢复。先选末尾分区或输入合成草稿，
核对当前项、键盘焦点、筛选、滚动和末尾操作；中英文和放大字号需另看。虚拟屏幕、浏览器窗口、
预览卡片和组件真正获得的空间是不同尺寸。只改变浏览器外框不会改变固定大小的 `@Preview`。

使用官方 MCP 或成熟浏览器工具截图，取得图片后必须实际打开，检查字体、裁剪、菜单、空态及溢出。
截图注明预览/原生、平台、实际组件约束、主题字号及覆盖内容；纯界面 PR 可直接使用预览截图，
不额外编译 Rust bridge。截图成功、工具成功或无错误都不是业务通过的充分条件。
临时热更新探针恢复后再次核对，不能留下测试文案或第二份生产状态。

## 5. 结束并报告

- 通用隔离原生实验通过 stdin 发送 `done` 请求正常退出；不再重复录入 UI 动作或隐式抓另一张图。
  EOF 和取消不是完成。等待原启动任务终态，校验 `anywork-native-exit/1` 的真实成功退出及
  后代回收；报告缺失、非零退出或强制回收残留都失败，不能只看 Flutter 工具退出码。
- 预览正常退出或取消也要等待，核对所属 Flutter、分析服务、DTD、浏览器退出。
  浏览器工具只释放自己的连接不等于启动者已回收浏览器；不使用无差别 `pkill`。
- Linux 进程指纹以 PID 与 `/proc/<pid>/stat` 的 starttime 关联原实例，读取前后核对身份。
  `/proc/<pid>/exe` 使用 readlink（Dart 为 `Link.target()`）保留链接原值，不要求其目标能
  canonicalize：memfd 和已解除文件链接的映像仍可正常运行。读取错误须记录为未知或明确的
  采样竞态，不能当作退出；只有原 PID/starttime 确认不存在或已被新身份复用才结束原实例观察。
  只观察本次拥有的进程树，不把旧 PID 对应的新进程当作清理目标。
- 报告实际版本、命令、场景/预期与结果、图片和日志位置、错误、未覆盖项及回收结果。
  分开说明功能通过、视觉核图、持久化、性能和资源关闭，不把工具 exit 0 当成人工批准。
  显示编号和端口可能被后续实例重用，按原启动身份、实际进程及本次显示授权关联回收证据，
  不因相同编号再次出现就终止另一个实例。
- 超时或失败保留原始错误及已取得证据，不通过改预算、减负载或重放有副作用动作掩盖失败。
  可复用经验写回项目技能；一次性截图、日志、URL、数据和临时脚本不进入源码或技能资产。
- PR 图片按根 `AGENTS.md` 上传为附件，回读正文并核对实际图片；本地路径不是交付链接。
