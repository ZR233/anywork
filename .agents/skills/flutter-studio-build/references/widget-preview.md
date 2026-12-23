# 项目组件预览入口

## 启动与定位画面

通用写法见 `flutter-add-widget-preview`。载体选择、MCP 连接与收尾见[无头实验指南](experiments.md)。
从仓库根目录按需选择，不需要 X11/Xvfb：

```bash
cargo xtask preview-gui --headless --no-devtools
# 查看当前 SDK 支持的参数，不准备依赖或缓存：
cargo xtask preview-gui --help -v
# 只做启动准备和官方发现，不启动浏览器（官方参数，原样透传）：
cargo xtask preview-gui --no-launch-previewer
# 已准备依赖时，可用下面两行替代第一个命令，不要同时启动两份：
cd code/anywork_previews
flutter widget-preview start --headless --no-devtools
```

1. 保留同次启动的完整输出。等 `Done loading previews` 和真实首帧，确认 `code/anywork_previews/.widget_preview`
   是本次运行的 scaffold。若 DTD 已连接却没有应用，取日志 `Debug service listening on` 的 VM 地址
   用 Dart MCP 直连，检查组件树、运行时错误和已注册的重载服务。
2. 若 Driver 未启用，不向预览注入扩展。从本次 Flutter 启动的 **Chrome 主进程** 读取
   `--remote-debugging-port`（Linux 可用 `pstree -pT <启动PID>` 和 `ps -p <Chrome进程号> -o args=`）。
   通过 Playwright Python 的 `chromium.connect_over_cdp("http://127.0.0.1:<端口>")` 附着已有页面，
   不启动第二个浏览器，不重开预览网址，不对外暴露端口。此操作在运行 Chrome 的机器上进行。
3. 在 `Search previews` 搜索预览名称或分组，例如 `Settings · Statistics`。需要语义定位时先启用
   Flutter Web 无障碍入口；输入框可能同时存在编辑层和语义层，限定当前语义控件。若语义层拦截点击，
   核对画面和目标实际边界后用浏览器指针操作。等目标内容出现再截图，确认字体、整张卡片与操作后状态。
4. 保持同一进程修改 Dart 界面，先看预览自动更新；若应用依赖包改动未被发现且已注册 `reloadSources`，
   对已确认的预览应用调用 `hot_reload`。核对画面变化、原选中项和运行时错误。不要把浏览器刷新、
   单卡重启或 `--web-server` 模式的页面更新当成保留状态的热重载。

**复现一组有状态的检查**：搜索 `History filters · Short`，确认预览卡为 420×520、1.5 倍字号。
点下一页，确认 `2 / 3` 和第 51–100 条；滚回页头。在本次需要验证的界面修改后，检查同一张卡片
既显示了新布局又保留当前页，再翻至最后一页。用 `历史筛选 · 短窗` 检查中文及三个筛选框的显示文本。
搜索切换同类预览时可能复用组件状态；若要核对初始值，单独重置卡片，和保留状态的检查分开记录。

## 项目适配与故障定位

- `@Preview` 入口和合成数据位于 `code/anywork_previews/lib/`，只引用应用的生产组件、主题与本地化。
  这是独立 Pub 根，避免每次源码修改都对应用、测试和生成文件进行全量预览扫描；不通过增加
  Flutter 的查询超时或排除应用分析来掩盖扫描耗时。应用仅用 dev dependency 复用预览测试素材。
- 入口先以 `pub get --enforce-lockfile` 准备预览包，再将该包的有效 `dependency_overrides`
  写入其官方 `.widget_preview/pubspec_overrides.yaml`，本地包路径转为绝对路径。
  预览包的 `pubspec_overrides.yaml` 遵循 Pub 的字段替换语义。Pub 不继承依赖包的 overrides，
  因此预览包显式声明应用所需的本地 `cross_cache` 和 `diffutil_dart` 版本；不要手改缓存 manifest。
- 已有 scaffold 启动前由官方 Pub 刷新其依赖解析，使覆盖变化实际进入 `package_config.json`；
  只写 YAML 不代表已切换依赖。此步骤保留预览构建缓存，解析失败原样返回。
- Linux Chrome 报 `Socket path too long` / `SingletonSocket` 时先检查 `TMPDIR`。不要把原生 Xvfb
  的长临时路径套给浏览器；让 Flutter/Chrome 自行使用系统默认短临时路径创建套接字。自己的日志、
  截图仍按会话目录存放。若依赖已就绪，可直接在预览包重启，无需删除缓存。
- 首次失败留下不完整 scaffold 时，在停止所属服务后
  使用 `cargo flutter widget-preview clean ../anywork_previews`，再运行同一入口；不修改 SDK 或 manifest 哈希。
- 更新依赖或清理 scaffold 后重新准备一次。`--packages` 不能替代 scaffold 自己的 package config。
- 为启动和首帧渲染设置有界预算，以本次可响应页面和实际组件为就绪证据。长驻命令在编译失败后
  仍可能存活，进程存在或编译器有 CPU 活动不能代证编译继续推进；没有页面时检查同次完整
  stdout/stderr，必要时先安全收束以取得终态日志，不延长等待或重复启动掩盖原始编译错误。
- 出现 DTD 断连或 live updates 暂停警告时，先区分 daemon 连接与预览清单查询是否超时，
  不把警告文案直接当作进程已死。保留原 stdout/stderr；没有时间戳的双流不能倒推出先后因果。
  按当前 SDK 官方诊断参数有界取证，日志放本会话 scratch，不默认切换 legacy、延长超时或反复清缓存。
- 官方工具会编译全部已发现入口，搜索筛选不能隔离原生依赖。生成输入变化先走 `generate-gui`。
- 同一组件在应用根与预览依赖包中使用图片时，核对两种入口的实际资源键。应用根的
  `assets/...` 与依赖包的 `packages/<包名>/assets/...` 不自动等价；需要统一包资源键时，
  可按 Flutter 官方规则把资源放在 `lib/` 下并在 pubspec 声明 `packages/<包名>/...`。
  Widget 测试会尝试去掉自身包名前缀后再次加载，单看 SVG 解码成功可能漏掉正式应用的缺图。
  此类回归同时用 `AssetManifest.loadFromAssetBundle` 核对组件请求的完整键确实在清单中，
  再验证实际加载；预览截图只覆盖作为依赖包运行的场景。
- 核对复合控件的完整外观时，挂载生产装配层或完整公开组件，包含选择器、工具栏和主操作等实际子树。
  未提供可选插槽的裸 View 只能证明局部外观，不能用其截图判定生产控件消失或宣称整体一致。
  重构前后对照固定相同配置、草稿、可用状态、视口、主题和字号，再比较布局与画面。
- 不为一次截图增加环境变量、字体加载脚本或专用测试入口；现有布局/交互回归继续通过
  `test/ui` 的正式装配执行。需要图片回归时使用官方 golden matcher，而不是另造 PNG 落盘协议。
- 浏览器可通过 `CHROME_EXECUTABLE` 指定真实安装路径。不要为改尺寸手改 SDK 或 scaffold。
- 嵌套 `MaterialApp` 设置了产品 `ThemeData`，不代表外层所有局部 `InheritedTheme` 已被隔离。
  例如预览壳的 `ListTileTheme` 可使亮色产品文字落在暗色活动行背景上；复用项目已有 host，
  在内层 builder 用 `ListTileTheme(data: Theme.of(context).listTileTheme)` 恢复本层主题归属。
  先核对真实画面与主题来源，不硬编码颜色、切换预览主题或裁掉异常来“修图”；必要回归可注入
  冲突祖先主题，验证组件实际使用内层主题，而非仅断言存在一份 `ThemeData`。
- 不假设预览支持 `flutter run` 的 `r`、`R`、`q`。断开附着的浏览器和 MCP 连接，使用终端
  `Ctrl+C` 或向已核实归属的 Flutter 进程发送 `SIGINT` 并等待，不直接杀浏览器。
