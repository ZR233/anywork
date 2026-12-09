# `acp_wait_live` 真实验收入口

Issue #837 §5 要求的 opt-in 验收入口。独立 integration target，不进入默认测试运行，
只用公开 Studio API（`open_project` / `open_acp_session` / `prompt_acp_session` /
`observe` / `close_acp_session` / `shutdown_runtime`）。

## 运行

```sh
ANYWORK_ACP_LIVE_TEST=1 \
ANYWORK_ACP_LIVE_HOME=/path/to/isolated-home \
ANYWORK_ACP_LIVE_ACCOUNT_ID=<configured-account-id> \
cargo test -p pl-studio-runtime --test acp_wait_live -- --ignored --nocapture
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
| `ANYWORK_ACP_LIVE_SCENARIOS` | `L1,L2,L3,L5` | 逗号分隔的场景 id |
| `ANYWORK_ACP_LIVE_ARTIFACTS` | `<home>/acp-live-artifacts` | JSONL 与 Markdown 报告目录 |
| `ANYWORK_ACP_LIVE_FIXTURE_SCALE` | `1.0` | 仅 fixture 后端：缩放合成等待时长 |
| `ANYWORK_ACP_LIVE_BASELINE_SHA` | 无 | 基线提交号，写入报告 |
| `ANYWORK_ACP_LIVE_MODEL` | 无 | 配置的模型名，与实际值分开记录 |

## 场景

`L1` 快速链式任务、`L2` 中长任务（75s）、`L3` 五个并行子运行、`L4` 传输硬超时与
显式 park、`L5` 子成员失败提前获知。提示词文本固定，baseline 与 candidate 完全一致。

## 报告

每个 run 写一行 JSONL，另出一份 Markdown 汇总：variant、基线 / 候选 SHA、后端、
模型（配置值）、场景、repeat、prompt 数、Host MCP 调用数（`run_code` / `wait` /
`task` / `discover`）、空 wait 数、观察超时数、周期事件数、续跑 prompt 数、派发与
终态去重计数、wall 毫秒、断言结果、退出原因与清理结论。

真实模型 Step 数没有可信证据时保持 `null`，不把 MCP 调用数折算成 Step。

## 已知边界

- 公开 API 不提供真实后端的 Host MCP 分组调用计数，`wait` / `task` / `discover`
  在 live 模式下记为 `unknown`，只有 `run_code` 可从 Host 工具投影得到。
- `fixture` 后端的子运行产物由确定性 peer 直接写入，它验证的是报告格式、断言与
  清理路径，不是真实模型行为；真实行为必须用授权账号跑 `live` 后端。
- `fixture` 后端不改现行协议 fixture（`tests/support/acp_business_peer.py`）的契约，
  它的 peer 是本目录独立的 `acp_live_peer.py`。
