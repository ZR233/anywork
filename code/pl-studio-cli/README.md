# anywk 命令行

在 Studio 运行时中执行一个 Native 或 ACP 任务，等待终态和资源关闭后输出最终助手文本。

从仓库根目录构建：

```sh
cargo build --locked -p pl-studio-cli --bin anywk
```

默认使用糊来帮的用户配置、已保存账号与当前工作模式的模型，在当前目录执行任务：

```sh
anywk exec "分析这个项目"
anywk exec --account my-account --model vendor/model --prompt-file ./prompt.txt
```

`--studio-home` 可覆盖配置根，否则依次使用 `ANYWORK_HOME`、平台默认 `.anywork`。`--cwd` 默认当前目录，可以是普通非 Git 目录。所有相对路径以进程启动目录解析；不会改变全局工作目录、HOME 或 USERPROFILE。任务文字与 `--prompt-file` 二选一；`--prompt-file -` 从标准输入读到结束，任务须为非空白 UTF-8。`--mode` 默认 `mode.auto`；省略模型时使用该模式的账号、模型及推理强度。`--model` 可在默认账号内换模；`--account` 必须同时给出 `--model`。`--reasoning-effort` 显式覆盖推理强度，由模型原生能力校验。`--max-model-steps` 只收紧根输入的模型步数，不是整棵任务树的总预算。

同一 Studio home 下，anywk 和桌面端共用同一把运行锁，合计只能有一个运行时；占用时立即失败。不同 home 可独立运行。CLI 不自动连接用户配置中的机器人或启动 ACP 包版本后台检查。

## 调试内置提示词与技能（`--keep-builtin-resources`）

默认启动会将二进制内置的提示词与系统技能完整镜像发布到 `<studio_home>/studio/builtin/{instructions,skills}/`，自动覆盖本地改动。开发调优提示词时，可以先正常启动一次生成资源目录，编辑磁盘上的 `SKILL.md` / `manifest.toml`，再传入 `--keep-builtin-resources` 重启验证，无需重新编译：

```sh
anywk exec --studio-home /tmp/anywork-dev --keep-builtin-resources "测试提示词"
anywk exec-acp --studio-home /tmp/anywork-dev --keep-builtin-resources --account <ACP_ID> "测试提示词"
# 桌面端同样支持（-- 之前的参数生效）：
anywork --keep-builtin-resources
```

`--keep-builtin-resources` 不写盘、不清理也不回退嵌入正文；资源缺失或校验失败时直接启动失败并提示修复或正常启动复原。不带该参数正常启动一次即可还原全部内置资源。

## 临时直连

使用 `--no-user-config` 跳过 Studio 用户配置与凭据，无须创建账号或 `config.toml`：

```sh
anywk exec --no-user-config --provider deepseek --model deepseek-flash "分析这个项目"
anywk exec --no-user-config --base-url https://example.com/v1 \
  --api-key-env MY_API_KEY --model vendor/model --api responses "分析这个项目"
```

`--provider` 使用产品内置账号模板 ID；只给 `--base-url` 时使用 `openai-compatible`。兼容服务必须显式提供地址与模型，可用 `--api chat-completions|responses` 选择线协议；其他供应商沿用模板协议、地址及模型元数据。`--api-key` 与 `--api-key-env` 互斥；未指定时使用模板的凭据环境变量，兼容服务允许无密钥。密钥只在本次运行生效，不保存到用户配置、凭据库或导出。

临时模式使用内置设置，不读取 Studio 用户定义的 MCP、Agent、Mode 与 LSP 默认配置；标准项目和用户技能来源仍由技能参数控制。主任务与默认子任务使用临时模型，运行记录仍归属所选 home，并受同一运行锁保护。配置文件缺失或损坏不影响直连，存储恢复要求仍然有效。

Native 模型请求只提供 `run_code`、`api`、`task`、`wait` 和 `return_control_now`。模型在 Lua 中调用业务工具，受理回执、程序终态和独立进程结果遵循同一 Thread 执行契约。运行时收到有效事件后继续推理。

用户配置模式要求配置事先存在且有效，复用桌面端的系统凭据库、环境变量引用和 ChatGPT 登录态及刷新机制；不发起交互登录。无桌面的 Linux 未提供系统凭据服务时，环境变量账号仍可运行；ChatGPT 等必须读取受保护凭据的账号明确失败。严格启动保留坏配置和恢复现场，不创建默认配置或自动重置。CLI 当前沿用产品的实际 FullAccess 权限。

技能优先级为项目、默认用户、系统、配置 `external_dirs`，最后是重复 `--skill-dir` 的出现顺序。追加参数直接指向只读技能集合根，不再附加 `.agents/skills`，不增加写权限；归一化重复路径保留第一次。`--no-default-user-skills` 只关闭隐式用户来源，仍可显式重新加入同一路径。显式目录缺失、不可读或路径不安全会失败，运行中失效也不会回退。

Harbor 容器内可使用固定挂载路径：

```sh
anywk exec --studio-home /runs/profile --cwd /workspace/task \
  --account benchmark --model vendor/model --prompt-file /runs/prompt.txt \
  --no-default-user-skills --skill-dir /opt/evaluation/skills
```

评测配置使用显式模型目录，并通过已有配置关闭不参与评测的 MCP、自学习及动态目录探测。`--output-dir` 导出运行结果、轨迹及用量归档：`run.json` 和 `events.jsonl` 保持 v4，`result.json` 使用 v5，独立记录任务执行、成员结算、产物与关闭结果。目录必须尚不存在或为空且不是符号链接；格式与完整性边界见下方命令行设计文档。

标准输出仅为最终助手文本，诊断写标准错误。退出码：正常 0，输入/配置/路由 2，等待输入或审批 3，预算耗尽 4，任务失败 10，启动环境/内部错误 11，必需产物缺失或发布失败 12，关闭或全局持久化失败 13，其他取消 14，SIGINT 130，SIGTERM 143。12 优先于 13，两类失败同时发生时各自记录；迟到信号不改变已确认的任务终态。清理预算为 30 秒。Windows 原生监听 Ctrl+C，Unix 原生监听 SIGINT/SIGTERM。

### 原生运行预算和单智能体模式

`anywk exec --no-subagents` 对当前运行禁用子智能体派发，同时保留根智能体的工作区工具。该限制不会写回用户设置。

| 参数 | 范围 |
| --- | --- |
| `--max-model-steps N` | 根输入的模型步数 |
| `--max-inferences N` | 当前运行通过原生模型运行时提交的请求总数，含子线程和重试 |
| `--max-output-tokens N` | 根据已收到的用量回执限制后续请求。在途调用仍可完成，并发时可能超额 |
| `--time-limit SECONDS` | 从启动到执行结束的墙钟上限。到期后仍等待回收和导出 |

达到请求或输出额度后，最后一个合法响应仍可完成任务。若需要继续请求，程序拒绝提交并按预算耗尽退出（正常关闭时退出码 4）。外部 ACP 程序自行发出的请求不在原生用量计数内。

## ACP 会话

使用已有 Studio home 中配置的 ACP 账号 ID；官方代理沿用自己的登录态。以下探测不发送任务，也不执行登录，清洁关闭后只输出服务端实际声明的能力与当前会话配置 JSON：

```sh
anywk acp-options --account my-acp
```

按探测返回的配置 ID 和值 ID 执行任务，不能用显示名替代。配置依参数顺序设置，每次重新读取当前选项并核对回读；后续配置若改变此前明确请求的值，会在发送任务前失败：

```sh
anywk exec-acp --account my-acp \
  --prompt-file ./prompt.txt --config model=SERVER_MODEL_ID \
  --config thought_level=SERVER_VALUE_ID --no-default-user-skills \
  --skill-dir ./evaluation-skills
```

`--prompt-file -` 支持标准输入，路径和技能来源规则与 `exec` 相同。ACP 不接受 `--no-user-config` 或临时供应商参数，也不接受 Native 的 `--model`、`--mode`、`--reasoning-effort`、`--max-model-steps` 或 `--output-dir`。非打包运行要求 PATH 中已有与源码匹配的 `pl-studio-mcp`。业务会话即时答复符合条件的 Host MCP 权限请求。需要用户决议的权限请求、结构化提问或 Plan 确认使非交互执行退出 `3`。观察缺口、断连、失败与非正常停止不会输出成功文本。关闭预算 30 秒，关闭失败返回 13，信号返回 130/143。

完整契约见 [命令行宿主与 Harbor 接入](../../design/29-cli-harbor.md)；所有参数见各命令的 `--help`。

CLI 分别观察 Current 和 History：Current 的真实等待交互状态使非交互任务以退出码 `3` 结束；终态只从 History 的不可变 Turn 原件读取。等待交互不会被改写为历史完成事件，导出结果保留 `blockedOnInput` 的退出原因。
