# agy 远程生产会话验收输入

本入口复用 `acp_agy_conversation_test.dart`、`ProductionStudioHarness` 和
`test-project --suite desktop --case acp_agy_conversation`，不是另一套运行时。
agy、ACP 协议进程与 Host MCP 都在运行 Studio 的宿主上；仅业务工作区通过普通 SSH
机制访问 Linux 目标。不向目标安装 agy/MCP，不复制登录态，不建立反向隧道。

## 场景与证明范围

远程场景要求真实 `session/new`、真实 `configOptions` 及其中一项可选配置变更，
随后通过正式 `anywork_` 工具通知、原始工具／协作回执和独立进程／SSH 文件回读
验证行为；模型回复或工具标题不能单独证明远端执行。
没有 live 开关或缺少输入时失败，不使用测试内 `skip` 报绿；普通 full 集的
显式供应商用例选择仍由 xtask 的 opt-in 机制负责。

一轮远程场景在**同一真实 ACP session**中通过三个真实 UI 用户 prompt 执行，
marker 分别为同一运行前缀加 `A`、`B`、`C`。每阶段独立有界 **240 秒**，不把
单个 prompt 的期限累加放宽；外层 16 分钟仅容纳三个阶段、准备与关闭。

| 阶段 | 业务与严格完成点 |
| --- | --- |
| A | 文件／位置挑战、STDIN/EOF、长命令取消；要求原任务终态与独立文件／进程回读，再取得 root 新 run 的成功终态 |
| B | 同账号 ACP child、通过 `anywork_wait` 观测子报告与关闭 child、独立 child 挑战回读；不重做 A，不启动关闭测试任务 |
| C | 读取 Program 的运行时定时事件后结束外部提示，保留远端进程继续运行，再由测试关闭成员并核对回收 |

每阶段先记录前一 completionSequence/run，再观察本次真实受理的 `activeRun`，
仅接受相同新 run 且 completionSequence 严格增加的成功完成；上一阶段的 idle 或
lastCompleted 不能充当新阶段完成。同一 session/target 身份与最终 assistant marker 都须
匹配；阶段用户原文在 UI 草稿及 Client 实际提交时的临时消息上逐字核对，不能用前一阶段
消息代替。正式 user_message_chunk 会接管临时显示，也可能回显宿主指令等协议输入，
不假定其拼接文本等于 UI 草稿；独立记录正式显示的分块类型、长度、摘要与差异位置，
不导出宿主指令正文，不从回显猜测本次实际发送内容。各阶段只用自己的新 tool call 集
验证，再最终重验全阶段来源。

完整场景保留以下必要断言。

- 远程文件读取／写入与小命令的位置回读；
- 阻塞输入的长命令、一次性 STDIN 与 EOF、精确任务 ID 的 wait／终态读取；
- 第二个长命令取消、原始 cancelled payload 与独立所属进程退出核对；
- 真实 ACP 协作子任务、通过 `anywork_wait` 观测到的
  `generation/run/completionSequence` 身份与子成员关闭回执；
- 在第三个远程进程树仍运行时关闭 ACP，然后核对公开关闭回执、harness shutdown、
  本机所属进程退出与远端进程树退出。干净 shutdown 不单独代证远程退出。

`agy-live-report.json` 只有在所有场景断言完成后才写入场景通过结论。
Native 混合方向回归是独立证明，不由本 ACP 场景外推，也不因此引入额外真实供应商。
没有真实运行时只能报告准备或静态检查结果，不能宣称实际行为通过。

## 运行前条件

1. 使用完成必要统一生成和环境准备的同次源码。实际调用使用项目
   xtask 入口，它负责当前源码的 bridge、宿主 Host MCP 和目标架构 helper 资产；
   不手工复制 bridge 或使用其他工作树的构件。
2. 宿主已有登录成功的官方 agy。保持原 `HOME`，不要传 `--login`、
   `--dangerously-skip-permissions` 或通过远端 agy 绕过宿主模型。
3. 有一个**已存在**的 SSH Host 别名。现有生产 `openRemoteProject` 只接受已配置
   别名；测试只读 `listSshServers`，不会调用 `saveSshServer` 或写 `~/.ssh/config`。
   此场景要求别名解析为显式 `user@host`、端口 22。直接 `ssh user@host` 成功
   不表示产品已经具有相应别名；缺失时明确失败，不自动创建配置。
4. 先以 `BatchMode=yes`、`StrictHostKeyChecking=yes`、有界连接期限对该目标预检。
   信任或凭据不足就停止，不猜密码、不修改 known_hosts、不降低校验。
5. 准备目标上仅归本次验收的临时 Git 项目。路径必须是 `pwd -P`
   给出的绝对规范路径，末级目录形如 `anywork-agy-*`，不要使用已有用户项目。
   夹具只含合成数据：
   - `README.md`：逐字为 `Disposable ACP live acceptance workspace. No private data.`
     并以一个 LF 结束；
   - `input-token.txt`：每次新生成的 64 位小写十六进制随机 token，末尾可带 LF；
   - 已初始化的 `.git`；
   - 尚不存在 `result.txt`、`command-cwd.txt`、`command-system.txt`、
     `child-result.txt`、`stdin.proc`、`cancel.proc`、`shutdown.proc`；
   - 支持 Linux `/proc`，提供 sh、cat、sleep、pwd、uname、git。
   token 是合成挑战，不是凭据；不要在提示词中提供它。不得预先创建期望输出。
6. 本机本 Thread 的 scratch 下准备一个新 sandbox 和空 `studio-home`，
   artifacts 下准备本次证据目录。`studio-home` 不得有旧 data/config/acp，
   不要通过删除历史目录使其变“空”。不要改 `HOME` 或复制账号凭据。

## 显式输入和标准入口

以下是 shell 参数示意，所有占位值都必须替换为本次事实：

```bash
export ANYWORK_AGY_LIVE=1
export ANYWORK_AGY_SANDBOX='<本Thread scratch下新sandbox的绝对路径>'
export ANYWORK_HOME="$ANYWORK_AGY_SANDBOX/studio-home"
export ANYWORK_AGY_ARTIFACTS='<本Thread artifacts下本次证据目录的绝对路径>'
export ANYWORK_AGY_COMMAND='<宿主官方agy可执行文件的绝对路径>'
export ANYWORK_AGY_ARGS='["acp"]'
export ANYWORK_AGY_SSH_ALIAS='<已有SSH Host别名>'
export ANYWORK_AGY_SSH_TARGET='<明确授权的user@host>'
export ANYWORK_AGY_PROJECT='<目标上新建独占anywork-agy-*项目的规范绝对路径>'
export RUST_LOG='warn,pl_studio_runtime::acp_host_call_evidence=trace'
unset ANYWORK_LOG_LEVEL

cargo xtask test-project --suite desktop --case acp_agy_conversation \
  --output "$ANYWORK_AGY_ARTIFACTS/test-project-report"
```

`--output` 的目录须尚不存在。`--case`、`--suite`、`--output`、`--list` 当前在
`xtask/src/cli/mod.rs` 中定义；该用例已由测试发现机制选取，不新增选择器。
不要运行 `manual-gui --ssh-target` 来代替：该选项仍只属于 `tool-scroll`。
使用系统 Xvfb 时显式让 GTK 使用 X11，即使宿主终端未设置
`WAYLAND_DISPLAY`，GTK 仍可能发现宿主的默认 Wayland socket。
按构建技能将 `TMPDIR` 指向本 Thread scratch 中准备好的目录，并运行：

```bash
GDK_BACKEND=x11 xvfb-run --auto-servernum --server-args="-screen 0 1600x1200x24" \
  cargo xtask test-project --suite desktop --case acp_agy_conversation \
  --output "$ANYWORK_AGY_ARTIFACTS/test-project-report"
```

不能占用 1420 端口。

本场景需要 Linux 宿主和明确的本机 agy 命令，用 `/proc` 观察原位进程身份；
不接受 `ANYWORK_AGY_MANAGED=1`。托管安装的原本地文本分支保留，必须沿原
隔离安装准备，不能把开关当作已验证登录的证明。原本地文本场景继续使用
`ANYWORK_AGY_PROJECT=$ANYWORK_AGY_SANDBOX/project`，且不设置两个 SSH 环境变量。
本地场景会切换到 Git worktree，须先在该隔离项目中提交内容为
`Disposable ACP live acceptance workspace. No private data.`（带末尾换行）的 `README.md`。

要验证受管服务在 Studio 重启后续聊，使用同一个本地桌面 case，保留上述合成项目、
独占的 `ANYWORK_HOME` 和其中经过校验的受管安装。设置 `ANYWORK_AGY_MANAGED=1`，
用 `ANYWORK_AGY_RESTART_PHASE=seed` 完成首轮，核对 Studio 和所属进程已经退出。
再设置 `ANYWORK_AGY_RESTART_PHASE=continue` 重启。两轮分别指定全新的
`ANYWORK_AGY_ARTIFACTS` 和 `--output` 目录，第二轮会从产品目录读取原会话并由
原发送入口续聊。Linux 可另设 `ANYWORK_AGY_RESTART_EXE` 指向隔离安装内的受管
可执行文件，验证该实例的进程退出后再按发送可恢复。报告分别记录真实会话身份、
发送结果、故障注入覆盖情况和待核对的退出证据。

本机设置 `ANYWORK_AGY_STATISTICS_ONLY=1` 可只执行一轮真实请求。受管服务使用
`ANYWORK_AGY_MANAGED=1` 和隔离目录中的已验证安装，验收要求底栏显示实测速度，且与设置中的
AGY 日志记录一致。CLI 模式可设置 `ANYWORK_AGY_REQUIRE_MEASUREMENT=1`
启用同样的实测要求。若已经独立核对同一配置所报告的模型标识，可用
`ANYWORK_AGY_EXPECT_REPORTED_MODEL` 指定预期值，额外检查实际报告字段和设置历史行。
该变量只用于断言，模型仍由 ACP 会话配置决定。

AGY 实测按**每次生成**入账：设置历史的每条新样本单位为 `acpGeneration`，不再携带
提示词内部调用次数（`callCount` 为空），旧版按提示词保存的样本保留原单位与已核实的
内部调用次数。智能体快照的 `lastCompleted` 必须保留最近完成轮次，并显示该轮最新确认的
生成速率。底栏独立读取 `latestAcpGeneration`，无实测时显示未知。同一 Agent 的生成行身份稳定、配置模型
身份稳定，账本实测词元与缓存读写（读取与写入之和不超过输入总量）逐行核对，AGY 行
不报告发送模型。调用记录由统计页的真实分段按钮进入（英文界面下按钮文案键为
`statisticsTabHistory`）；成本是默认分区，统计页滚动视图在任一分区都存在，因此只有
本次生成行真正渲染才算就绪。

可选的典型工具场景：设置 `ANYWORK_AGY_MULTI_GENERATION=1` 时，首轮统计核对完成后会在
同一真实会话再发一条提示，使用文件工具读取隔离项目的 `README.md` 和 `notes.txt`。
测试前在临时项目根目录提交这两个示例文件。先在会话页核对工具轮次仍在运行且底栏速度
与新生成的实测输出词元数和耗时一致，再打开统计页观察后续生成记录，最后返回会话页
核对最新速度。未设置该变量时不发送额外提示。

## 独立证据与失败收束

### 无 prompt 的原会话加载采证

正式工具结果在最终显示中缺失时，先停止新增模型请求。仅在明确授权下，复用同一个
官方桌面 case 和 `ProductionStudioHarness`，设置 `ANYWORK_AGY_LOAD_THREAD` 与
`ANYWORK_AGY_LOAD_SESSION`，对所指定的本次独占隔离 home 中原 thread 调用公开
`openAcpConversation(threadId, resume: false)`。这条分支只执行官方 SDK `session/load`，
不创建账号、项目或替代会话，不发送 prompt，不使用 New/Resume 兜底，不复制认证。

该分支的 sandbox/home 必须仍为原本次独占目录；允许真实产品加载所需的正常状态写回，
不手工修改目录事实、closed 标志或数据库。输出必须进入全新的 artifacts 和 `--output`
目录，旧报告、截图、资源和其他失败现场不覆盖。身份、加载能力、错误／gap、逐次观察到
的正式工具形状和来源另存；新实例的 replay 不能倒填成原 live 通过。

加载无能力、原引用不可恢复、认证／权限失败或未重放所需内容时，保存原错误并停止，
不扩大到其他用户会话。任何原会话主动运行迹象均失败并关闭。成功或失败均显式关闭成员
和 harness、等待所属进程收束；无 prompt 的控制请求也不是无资源副作用的文件读取。

需要分辨类型解码前的实际通知时，先用受控 peer 核验既有 SDK／rmcp 日志，再另行授权
仅在本次独占进程启用对应 `RUST_LOG` target，不能对日常 Studio 全局打开载荷日志。
SDK 的 env/header 擦除不等于通用凭据过滤；rmcp 的请求／结果日志可能含完整业务内容。
保留滚动日志及实际退出／排空事实，只有脱敏白名单投影可以对外发布。日志缺失不能补零。
Host MCP 返回、日志中生成响应、传输发送、代理消费和 ACP 显示分别是不同边界；日志
不是对端 ACK，MCP request id、宿主 call id 和 ACP toolCallId 也不能合成同一种身份。

每个阶段在发送前和 ACP 终态后，使用 Agent Info 保存 Host MCP 传输方式、工具数和入口计数。
业务状态由共享 Owner 投影。报告以原 Program ID 关联终态读取或运行时定时事件，
并用独立 SSH 回读核实文件与进程。定向 TRACE 的 v3 记录可辅助定位传输边界，
只包含白名单化参数、任务身份与状态、事件数、结果块类型和长度。原始请求及结果正文由 MCP 交付。

### 新会话业务场景

- Studio 通过公开 Client 打开带 SSH 身份的项目，使用真实生产控件创建会话、
  变更配置和发送提示。隔离 Studio home 中的 ACP 子角色绑定同一 AGY 账号。
- 阶段 A 通过 `anywork_run_code` 提交两个 Program。第一个用 `tools.exec`
  处理合成文件、工作目录和系统类型，通过 `proc.write` 和 `proc.close` 交付一次
  STDIN 与 EOF。第二个保留实际运行中的进程，用 `anywork_wait` 取得定时事件，
  用 `anywork_task` 请求取消并读取原终态。独立 SSH 校验文件、输入、EOF 和进程退出。
- 阶段 B 先用 `tools.spawn_agent` 创建并派发子成员，通过 `anywork_wait`
  统一事件流观测子成员完成报告，再调用 `tools.close_agent` 取得关闭回执，并等待子成员写入
  独立合成证据。阶段 C 留下运行中的 Program，由验收框架关闭成员并检查进程回收。
- 首个 prompt 前捕获本机 GUI 所属 agy／MCP／传输后代的 PID/starttime/exe，
  随阶段及正式工具状态事件增量记录，包含非主线程所生后代；已记录原进程即使
  reparent 也须以 PID/starttime 匹配后才能继续追踪。只读原所属树，不扫全系统命令行。
  阶段 C 留下一个仍运行的远端 shell/sleep 任务。
  检查公开 `closeMember` 的 localComplete、sdkFinished、宿主错误和未完成标志，
  记录能力相关的远端协议关闭诊断；不把对端关闭 ACK 当作宿主资源释放的前提。
  再执行原 harness 关闭，独立确认所有已记录本机后代与远端任务身份均已退出。
  HTTP Host MCP 是宿主内服务，没有额外进程；其释放由公开 localComplete／
  driverError 关闭契约覆盖，不把缺少独立 MCP PID 当作进程退出证明。
- 每阶段记录受理的 ACP run、完成序号、正式工具调用和共享 Owner 的 Program
  ID 与状态。公开证据不导出任意命令、原输出、认证请求头或凭据。截图只属于本轮真实运行，
  远端进程退出由独立的 PID 与启动时间回读确认。
- 工具名只接受正式 name 字段。保留原始名称和 toolCallId，对本次已证实的
  `mcp_anywork_anywork_*` 仅去掉一次 `mcp_anywork_`，与原始 `anywork_*` 对应；
  不任意剥前缀，不从 title 或模型正文推断，不把其他服务的同名工具算作 Host MCP。
- 成功与失败均在同一 finally 路径显式 await closeMember 回执，再独立 await 原
  harness shutdown，并用同一组增量身份核对进程退出。只结束测试等待不算业务回收；
  原阶段错误优先保留，诊断与清理错误另记，不能用清理成功抹去阶段失败。
- 意外权限请求明确失败，不自动授权；失败后由已有 harness 执行产品关闭并保留
  证据。权限交互本身须沿真实生产 UI 验证，不能使用 blanket approval 或测试专用生产接口。
- 保存整个本次隔离 sandbox、远程临时项目路径和证据。测试不递归删除任何远程目录；
  后续只在核实归属与所有进程停止后，按明确授权清理本次资源。

无真实运行时只能报告“准备完成／未运行”，不能报告供应商、协作、关闭或完整验收通过。
