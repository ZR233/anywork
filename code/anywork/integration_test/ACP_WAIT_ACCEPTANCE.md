# ACP 等待与续跑：原生桌面验收

`acp_wait_l3` 和 `acp_wait_park` 是 opt-in 桌面用例，使用原生 Studio、正式 Host MCP、
隔离项目及 [`acp_wait_live` 的确定性 ACP peer](../../pl-studio-runtime/tests/acp_wait_live_support/acp_live_peer.py)。
子成员通过真实派发链路创建，负责各自的产物；这里不启动真实供应商账号，也不替代
[`acp_wait_live`](../../pl-studio-runtime/tests/acp_wait_live_support/README.md) 的协议、冻结报告和真实供应商验收。

## 准备隔离环境

- `ANYWORK_ACP_DESKTOP_SANDBOX` 指向本次临时目录，`ANYWORK_HOME` 指向其下独立的
  `studio-home`。在其下创建并提交一个最小的 `project/` Git 仓库；不要复用日常 Studio home。
- `ANYWORK_ACP_DESKTOP_PEER` 指向临时目录内的可执行入口。入口将 `ACP_LIVE_FIXTURE_ROOT`
  设为临时目录并用 `python3` 执行上述 peer，使用独立进程 home，不使用真实凭据。
  fixture root 下的 `child-profile` 内容为 `acp-live-fixture-child-profile`。
- `ANYWORK_ACP_DESKTOP_CHILD=1` 时，预置以下两个独立配置文件（将 `command` 换为上述绝对路径）。
  根 ACP account 由测试通过正式配置接口建立。截图从 `ANYWORK_ACP_DESKTOP_ARTIFACTS` 采集。

`studio-home/acp/desktop-acp-wait-child.toml`：

```toml
schema_version = 1
id = "desktop-acp-wait-child"
command = "/absolute/sandbox/peer"
```

`studio-home/agents/acp-live-fixture-child-profile.toml`：

```toml
schema_version = 3
enabled = true
display_name = "ACP wait fixture child"
description = "Isolated deterministic desktop child"
when_to_use = "ACP wait desktop fixture"
workspace_mode = "directory"

[binding]
kind = "acp"
account_id = "desktop-acp-wait-child"
```

## 场景

| `--case` | 环境 | 验证 |
| --- | --- | --- |
| `acp_wait_l3` | `ANYWORK_ACP_DESKTOP_SCENARIO=L3`；`project/.acp-live-marker-1` 至 `-5` 写不同的 `ACPLIVE-L3-CHILD-1` 至 `-5`（无换行）；fixture root 的 `scale` 可写 `0.5` | 根在第一份产物出现而第五份未完成时仍在同一轮等待；顶栏打开右栏列表，显示根与五个真实成员，底栏直接打开当前详情；最终同一轮正常结束，五份产物严格匹配，时间线显示五项汇总。 |
| `acp_wait_park` | `ANYWORK_ACP_DESKTOP_SCENARIO=L4`；`ANYWORK_ACP_DESKTOP_WORKER_OUTPUT=child-done.txt`、`ANYWORK_ACP_DESKTOP_RESULT=summary.txt`、`ANYWORK_ACP_DESKTOP_RELEASE=release-child`；`project/.acp-live-marker-1` 写单个合成 marker（无换行） | 原轮正常结束后面板显示等待和 Stop；释放子成员后恰好多一个原生完成，汇总与子产物严格匹配。 |
| `acp_wait_park` | 同上一行，改 `ANYWORK_ACP_DESKTOP_SCENARIO=L4-CANCEL`、`ANYWORK_ACP_DESKTOP_STOP=1` | 点击正式 Stop，确认撤销等待后才放行子成员；匹配子产物，继续观察完整 30 秒，没有新运行或汇总。 |

每次运行使用新 sandbox。Linux 无桌面环境可通过 `xvfb-run` 启动：

```sh
cargo xtask test-project --suite desktop --case acp_wait_l3 --output <test-report-directory>
cargo xtask test-project --suite desktop --case acp_wait_park --output <test-report-directory>
```

截图只证明可见状态。五份冻结报告与精确引用、一次续跑以及 Stop 后报告保留，
以协议验收的记录为准。上传前检查并移除图中的本机路径或宿主提示词。
