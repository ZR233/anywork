# Anywk 6.92.0 自动委派冷启动

使用主线 `1ef6d0e0d21879ec94f6524880375dab9187bb7c` 的 Linux x86_64 release 构建。Harbor dev 选取与旧基线相同的 Terminal-Bench 4.0.0 合成数据任务 `terminal-bench/data-anonymization`，只运行 C 组一次。没有复跑 Codex。启动时在任务容器补装公共 CA 证书，未改题目、输入或验收器。

## 模型与选择

主线程为 `gpt-6.3-astra medium`，采用 Responses HTTP。委派配置为 automatic、balanced，未指定子线程模型。两个账号合计 14 个候选。OpenAI 在线目录仅提供模型标识和展示元数据，实验统一指定 medium。候选资格不代表已逐个验证服务端调用。

- OpenAI 全部 13 个模型为 `gpt-6.3-astra`、`gpt-6.2-sol`、`gpt-6.2-astra`、`gpt-reserve`、`gpt-6.1-terra`、`gpt-6.1-sol`、`gpt-6-astra`、`gpt-6-sol`、`gpt-6-luna`、`gpt-5.6-sol`、`gpt-5.6-terra`、`gpt-5.6-luna`、`codex-auto-review`。
- DeepSeek 仅包含 `deepseek-flash high`。

## 运行观察

原生事件只注册了主线程。8 次推理均请求 medium，回执模型均为 gpt-6.3-astra。共 125,225 输入、3,967 输出 token。参考价表没有 Astra 单价，费用未知。没有发生子线程选模，因此这一条记录不能用于比较候选模型优劣。

主线程生成脚本后启动本地验证。脚本在查询父节点时使用形如 `ref = parents[ref] = next_ref` 的连式赋值。Python 从左到右给目标赋值，第二个目标使用更新后的 ref，导致父节点指向自己。运行时两次观察到读取位置停在同一偏移量，进程持续消耗 CPU。等待期间没有新模型回合。未人为修改答案或干预进程。Harbor 在 1,800 秒上限发出终止信号，CLI 退出码 143，原生记录完整，关闭状态 clean。

## 验收与修复范围

[脱敏报告](../../reports/2026/20261213005056-dev-c-60cb6123.json)记录了修复前的有效尝试，超时 1 次，得分 0。官方验收器单独运行生成的脚本，达到 3,600 秒限制。8 项检查都在共用的准备阶段报错，无法据此判断各项功能是否正确。

同一 PR 为 Native 和 ACP Host MCP 的程序增加默认静默提醒，让模型有机会检查进度、停止或修正脚本。虚拟时钟回归测试验证了提醒行为。没有重新运行付费基准，尚不能判断模型收到提醒后能否解决本题。
