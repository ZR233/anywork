# `acp_wait_live` 真实验收入口

Issue #837 §5 要求的 opt-in 验收入口。独立 integration target，不进入默认测试运行，
只用公开 Studio API（`open_project` / `open_acp_session` / `prompt_acp_session` /
`observe` / `close_acp_session` / `shutdown_runtime`）。

## 运行

外部 ACP 对端通过 stdio 调用宿主时，需要让 Studio 找到与本次源码一致的 `pl-studio-mcp`。
以下命令假设使用默认 Cargo 构建目录；如设置了 `CARGO_TARGET_DIR`，请替换 `PATH` 中的路径。

```sh
cargo build --locked -p pl-studio-mcp
PATH="$PWD/target/debug:$PATH" \
ANYWORK_ACP_LIVE_TEST=1 \
ANYWORK_ACP_LIVE_HOME=/path/to/isolated-home \
ANYWORK_ACP_LIVE_ACCOUNT_ID=<configured-account-id> \
cargo test --locked -p pl-studio-runtime --test acp_wait_live -- --ignored --nocapture
```

没有账号、没有 opt-in 或客户端未安装时，测试写出一份 `skipped` 报告并说明原因，
不会把跳过写成通过。

## 环境变量

| 变量 | 默认 | 含义 |
| --- | --- | --- |
| `ANYWORK_ACP_LIVE_TEST` | 无 | 必须为 `1` 才运行 |
| `ANYWORK_ACP_LIVE_HOME` | 无 | 隔离的 Studio home；不得指向日常 home |
| `ANYWORK_ACP_LIVE_ACCOUNT_ID` | 无 | 隔离 home 中已配置的 ACP 账号 |
| `ANYWORK_ACP_LIVE_BACKEND` | `live` | `live` 用真实账号；`fixture` 用本目录的确定性 peer |
| `ANYWORK_ACP_LIVE_VARIANT` | `candidate` | `baseline` 或 `candidate`；只是报告标签，不改流程 |
| `ANYWORK_ACP_LIVE_REPEATS` | `3` | 每个场景的重复次数（L4 固定 1 次） |
| `ANYWORK_ACP_LIVE_BUDGET_MINUTES` | `45` | 账户 / variant 的运行预算 |
| `ANYWORK_ACP_LIVE_SCENARIO_DEADLINE_MINUTES` | `12` | 单场景 wall deadline |
| `ANYWORK_ACP_LIVE_SCENARIOS` | `L1,L2,L3,L4,L5` | 逗号分隔的场景 id；`L2-PROBE` 与 `L4-CANCEL` 需显式点名 |
| `ANYWORK_ACP_LIVE_ARTIFACTS` | `<home>/acp-live-artifacts` | JSONL 与 Markdown 报告目录 |
| `ANYWORK_ACP_LIVE_FIXTURE_SCALE` | `1.0` | 仅 fixture 后端：缩放合成等待时长 |
| `ANYWORK_ACP_LIVE_BASELINE_SHA` | 无 | 基线提交号，写入报告 |
| `ANYWORK_ACP_LIVE_MODEL` | 无 | 配置的模型名，与实际值分开记录 |
| `ANYWORK_ACP_LIVE_BACKEND_VERSION` | 无 | 操作者从实际客户端核对的版本（只记录，不改变行为） |
| `ANYWORK_ACP_LIVE_DEBUG` | 无 | 打印观察到的 trace 记录与事件 |

## 版本适配按 schema，不按标签

`ANYWORK_ACP_LIVE_VARIANT` 只是报告标签。协议选择来自**产品实际提供的 schema**：

- 产品侧：读取运行时已有的 Host MCP 定向 trace
  （`pl_studio_runtime::acp_host_call_evidence` / `acp_host_catalog_evidence`），
  从服务目录里判断 `run_code` 是否提供 `mode`、`wait` 是否提供 `until` /
  `taskIds` / `runRefs` / `mode=park`。
- 客户端侧：`fixture` 后端的 peer 在 `tools/list` 后自行判断同一组能力，
  有 `mode` 就用 `auto` / `detach`，有 `until` 就用 `all`，有 `park` 才走 park。
  `python3 acp_live_peer.py --self-check` 用合成的 v3 / v4 schema 证明这条选择链。

基线（当前 v3 schema）因此明确记为：L1/L2 走默认 `run_code` + `wait`/`task`，
L3 串行等待，L4 与 L4-CANCEL 为 `unsupported`。候选 schema 合入后同一入口会自动
改走 `auto` / `detach` / `all` / `park`，无需改测试代码。

## 场景

| id | 内容 | 断言 |
| --- | --- | --- |
| `L1` | 快速链式任务 | `result.txt` 内容严格等于 `42`，答复报告该值 |
| `L2` | 中长任务（75s） | `marker.txt` 内容严格等于 `ACPLIVE-L2-MARKER` |
| `L2-PROBE` | 330s 探针（需显式点名） | `probe-marker.txt` 内容严格等于 `ACPLIVE-L2-PROBE-MARKER` |
| `L3` | 五个并行子运行 | 五个 `child-<i>.txt` 内容严格相等，答复报告全部标记 |
| `L4` | 显式 park（不模拟客户端硬超时） | 必须出现真实 `HostPromptStarted` 与第二次完成；标记文件在续跑前不存在、续跑后严格相等；初答复不得含标记 |
| `L4-CANCEL` | 取消 park 后不得复活 | 成功 Stop 后释放子成员，等其冻结报告，再观察完整 30 秒；整个期间没有新 host prompt 或第二次完成 |
| `L3-PROGRAM` | 五个 Program 的 all 协议（需显式点名） | 与真实子运行场景分开，验证五个 task ID 和原始结果 |
| `L4-HARD-TIMEOUT` | 客户端真实观察超时（需显式点名） | 客户端提前断开后用原 Program ID 读到终态 |
| `L5` | 子成员失败提前获知 | `failure.txt` 内容严格等于 `ACPLIVE-L5-FAILURE` |

文件匹配是严格相等，不是包含匹配。

## 报告

每个 run 写一行 JSONL，另出一份 Markdown 汇总：variant 标签、基线 / 候选 SHA、
后端、模型（配置值）、场景、repeat、prompt 数、完成数、续跑 prompt 数、Host MCP
调用数（`run_code` / `wait` / `task` / `discover`）、空 wait 数、观察超时数、
cursor ACK 数、等待策略（`all` / `park` / `plain`）、运行模式（`auto` / `detach` /
`default`）、wall 毫秒、断言结果与状态码、退出原因、清理结论、Host MCP evidence
版本与它提供的 schema 能力。

匿名 JSONL 只保存计数、schema 事实与状态码：答复正文、工具原始响应、文件内容和
错误全文都不写入报告，失败细节只打到操作者控制台。

真实模型 Step 数没有可信证据时保持 `null`，不把 MCP 调用数折算成 Step。

## 已知边界

- 本 harness 对 `acp_wait_fact` v1 仅做有限身份判定：根据根 agent 的真实受理事实放行屏障，
  并检查报告、park 与续跑身份；缺失或不匹配保持 `unknown`，不会视为通过。
  生产事实尚未提供时，L3/L4/L4-CANCEL 无法完成验收。
- `fixture` 使用真实子成员与确定性 ACP peer；不代表真实模型的工具遵循。
- Host MCP 证据汇总仍由现有 reducer 负责，不能把本地 fixture 标记当作生产证据。

### 证据与预算边界

- `allWaitSettled` 是 opt-in 宿主事实，仅投影实际 `conditionMet` 的成功子运行与冻结报告身份；
  L3 的 fixture/live 均将它与受理、报告发布一一核对，不从 peer 日志推断。
- V3 无运行时身份时，仅对该场景新捕获的同一 caller 使用 V3 fallback；V4 按根实例和实际 SDK run 过滤。
- `L4-HARD-TIMEOUT` 的 `client_timeout_count` 来自独立 fixture 客户端对实际观察超时的记录，不代表供应商超时。
- account 总预算从 driver 启动前开始，截断每轮场景和 park 阶段；不足完整取消观察窗不记通过。
  超时后的资源收束仍需执行，故清理本身可延续至预算之后。
- fixture 根从精确 `read_agent_session(target, reportRef)` 的冻结报告提取子 marker；只有 child 读取 seed。

基线与候选使用同名 `acp-live-fixture-child-profile`，场景根提示不拼接进程号。
对照验收应分别使用两套隔离 Studio home，且明确记录实际客户端版本。
