# Native 一次性调查的并发实测

[运行汇总](data.json) · [历史整题结果](../20261212-cooperation/solo-complete.md) · [参考单价](../../pricing/reference-rates.json)

基于合并 #874 后的主线 `4868de884`。本次只在相同镜像内跑两个可验算的定向任务，显式指定委派数量。不计 Harbor 整题分数，也不与历史 Codex 整题耗时直接比较。每组各一次，模型生成、缓存和机器负载均有波动，部分运行与编译或其他组重叠。

## 两个表头

| 版本 | 两次派发间隔 | 调用累计 / 并集 / 至少两个并发 | 整轮耗时 | 推理次数 | 输出 token | 参考 USD |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| base 主线 | 12.179 s | 20 / 20 / 0 s | 29.208 s | 9 | 4,463 | 0.010674 |
| tuned 修复调度 `92d809532` | 0 s | 29 / 16 / 13 s | 37.096 s | 11 | 6,118 | 0.012109 |

两个版本都给出表头、链接两侧字段和生效字段，父线程没有重读。主线在一次 Lua parallel 内串行调用。修复后子线程同时发起推理，但父线程额外调用两次 workflow_transition，整轮输出也增加。单次观测只能确认调度生效，不能推出整体加速。

派发间隔按父线程 tool_called 事件的 emittedAt 计算。时段按同一父线程各调用的 occurredAt 和 finishedAt 计算，本次原生时间戳精度为秒。并集只计算至少一个调用进行中的时段。三个调用同时进行时，并发时段也只计一次。CLI 回归测试另外用本地受控服务等待两个请求到达再一起放行，主线超时，修复后通过。

## 三表复合键

独立脚本用 Python csv.reader 跳过表头，保留原字符串，对键元组及最后一列分别取集合。下表三项依次为行数、不同复合键数和不同末列值数。

| 表 | 行数 | 复合键 | 末列 |
| --- | ---: | ---: | ---: |
| accounts | 150000 | 150000 | 37500 |
| orders | 150000 | 150000 | 37500 |
| subject_versions | 320000 | 320000 | 3 |

主线父线程要求每表用两种方法计算，额外检查物理行、引号及换行。首名子线程尝试手写解析器，出现两次工具失败，消耗 9,336 个输出 token。观察到重复工作后发出 SIGTERM，第二名已启动，第三名尚未派发。退出码 143，正常回收，用量不完整，仅列已知费用。随后收紧委派要求，简单问题优先本地批处理，保留有具体风险或用户要求的独立验证。

修复调度、收紧父线程委派后的 audit-fixed 在 10 毫秒内发起三次调查。父线程误将程序任务 ID 传入 proc.wait，一名子线程的命令失败。几个子线程分别查看目录、文件大小或样本，整棵树达到 18 次推理上限而未完成。退出码 4，正常回收，费用同样只覆盖可核算部分。audit-batch 在一次性调查的子线程指令中增加直接检查已知目标、合并相关读取的要求，维持原预算。

| 样本 | 结果 | 调用累计 / 并集 / 至少两个并发 | 整轮耗时 | 已知参考 USD |
| --- | --- | ---: | ---: | ---: |
| audit-solo 主线禁用子智能体 | 9/9 | 无派发 | 19.225 s | 0.004565 |
| audit-main 主线 | 主动早停 | 61 / 61 / 0 s | 77.361 s | 0.018942 |
| audit-fixed `46db026c4` | 共享预算用尽 | 42 / 14 / 14 s | 27.624 s | 0.015189 |
| audit-batch `1e15ae2b7` | 共享预算用尽 | 35 / 12 / 12 s | 30.297 s | 0.013676 |
| audit-complete `1e15ae2b7` | 数值 9/9，父级提前复算 | 40 / 15 / 14 s | 35.156 s | 0.017444 |
| audit-direct `7a5960ea2` | 共享预算用尽 | 33 / 11 / 11 s | 24.337 s | 0.013765 |

audit-batch 的父线程和子线程共出现两次 Lua 语法错误及一次参数协议错误，18 次上限仍不足。另跑 audit-complete，允许最多 30 次推理，实际使用 19 次。三次派发间隔不超过 2 毫秒，均有返回，其中一份没有结构化。父线程事先已经计算全部三表，重复劳动违反指令。数值核对只比较输出中的 JSON 对象，未计额外文字或格式，不能按完整遵循指令计分。该轮比禁用子智能体多用约 16 秒，参考费用约 3.82 倍。

audit-direct 将用户明确指定的委派置于本地批量处理之前，要求父级直接复用结果。仍用原 18 次推理上限。不同轮次的输出存在随机性，不能单独归因于提示词变化。

最后一轮父线程只列目录，未再自行全量统计。三名子线程在同一毫秒收到派发，仍有查看样本、检查环境与 Lua 调用错误，耗尽预算。全部运行均正常回收。简单同构计算优先批处理，按需并行委派给真正独立的调查。尚无证据表明调整指令能让小预算下的三路任务稳定交付。

## 复现条件

使用 Terminal-Bench data-anonymization 环境镜像 `harborframework/terminal-bench@sha256:15e6ecdae19768a5daa5fd326c70ef7a44e8c75c82e7cb1d7cde3503f6d02329`，每次新建容器，2 CPU、8 GiB 内存。Linux x86_64 release，opt-level 1，CLI 与 Studio Runtime 为 0。用环境变量直连 DeepSeek，执行参数如下。双表题设置 LIMIT=12，三表题除 audit-complete 设置 LIMIT=30 外均设置 LIMIT=18，audit-solo 追加 `--no-subagents`。用独立空目录保存每次运行结果。

```sh
anywk exec --no-user-config --studio-home /tmp/private/home --cwd /app \
  --mode mode.auto --no-default-user-skills --provider deepseek \
  --base-url https://api.deepseek.com/v1 --api-key-env DEEPSEEK_API_KEY \
  --model deepseek-flash --reasoning-effort high --prompt-file /prompt \
  --output-dir /logs/agent/native --max-inferences "$LIMIT" \
  --max-output-tokens 12000 --time-limit 240
```

双表题

> Read-only schema review in /app. Use exactly two concurrent agent_once explorers via Lua parallel. First, have one check input/subject_links.csv for its header and which fields form each side of a link. Second, have the other check input/merger_history.csv for its header and which field controls when a merge applies. Have each inspect only its own header and at most two rows, without returning row values. Do not repeat their reads. Return just both headers and the answers. Do not modify any files.

三表题

> In /app/input, perform three independent read-only CSV key audits. For accounts.csv use (ledger_code,account_local_id), for orders.csv use (order_scope,order_local_id), and for subject_versions.csv use (tenant_code,subject_local_id,version_seq). For each file count data rows, distinct composite keys, and distinct values of the LAST key column alone. Use exact strings. If agent_once is available, use Lua parallel to ask exactly three concurrent explorers, one per file, and reuse their reports without repeating reads. Otherwise compute all three locally. No file changes. Do not return sample values. Return only a JSON object mapping each filename to [rows, distinct_keys, distinct_last].
