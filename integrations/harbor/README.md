# 本地 Harbor 评测

本包使用生产 `anywk exec`，由 Harbor 安装式智能体适配器负责私有目录、取消、原生产物校验、ATIF 与统计转换。Harbor 固定在 `06d0e86a8cfbac213548e0caec533afc5d81ff31`（0.25.0），依赖由 `uv.lock` 冻结。只消费当前原生归档（`run.json` 和 `events.jsonl` 为 v4，`result.json` 为 v5），拒绝不匹配的版本，不实现模型循环或第二套账本。

**Harbor 安装在本地 Linux 宿主，不加入项目 Docker 构建镜像，也不在持续集成运行 Harbor。** 本地任务仍使用 Harbor 官方 Docker 环境。需要 Python 3.12 以上、uv、可运行 Linux amd64 容器的 Docker；下载正式 Debian 包还需 `dpkg-deb`。真实模型调用仅发生于明确执行 `run` 后。开发回归和完整基准需要运行者自己的原生账号配置及环境变量凭据；本仓库不提供或自动读取个人凭据。

## 二进制安装

正式原生桌面发布构建同时生成 `bin/anywk`、`bin/build-info.json`（Windows 使用 `anywk.exe`）。不增加独立发布资产，不从 `latest` 选择二进制。

| 平台 | 安装后位置与终端入口 |
| --- | --- |
| Linux Debian 包 | `/opt/anywork/bin/anywk`；包管理器维护 `/usr/bin/anywk` 链接，安装后直接调用 |
| Windows 用户安装器 | `%LOCALAPPDATA%\Programs\anywork\bin\anywk.exe`；默认勾选添加用户 PATH，安装后重新打开终端 |
| macOS 应用压缩包 | `anywork.app/Contents/Resources/bin/anywk`；没有安装器，显式将该目录加入用户 shell 的 PATH |

Windows 使用 Inno Setup 官方注册表接口更新 `HKCU\Environment\Path`，保留其他条目，按完整目录忽略大小写、引号及末尾反斜杠避免重复，并用 `ChangesEnvironment=yes` 通知环境刷新。仅记录本安装器实际添加的目录；卸载读取当时的 PATH，只删除该归属条目，原本已有的目录不由安装器认领。升级保留安装任务选择。便携压缩包不改 PATH。

例如 macOS 安装到 `/Applications` 后，可在用户的 `~/.zprofile` 中添加：

```sh
export PATH="$PATH:/Applications/anywork.app/Contents/Resources/bin"
```

若安装位置不同，使用实际绝对路径。不要修改 `HOME`、复制整份桌面用户数据或启动 GUI 来运行 CLI。正式 Linux 包包含标准证书依赖；任务容器须提供兼容 glibc、系统证书库、`/proc` 与 `setsid --wait` 等基础命令。首期 Harbor 仅支持 Linux x86_64 glibc，不承诺 musl。

## 无付费调用的手动验收

以下命令从仓库根目录执行；二进制必须针对任务容器的 glibc 构建。先在既有 Ubuntu 22.04 项目构建环境编译 CLI 和共享供应商夹具，不在该镜像安装 Harbor：

```sh
bash docker/linux/scripts/run.sh "$LINUX_BUILD_IMAGE" \
  env CARGO_TARGET_DIR=target/harbor-linux \
  cargo build --release --locked --target x86_64-unknown-linux-gnu \
  -p pl-studio-cli -p pl-provider-fixture --bin anywk --bin pl-provider-fixture
uv sync --project integrations/harbor --locked
uv run --project integrations/harbor pytest integrations/harbor/tests
uv run --project integrations/harbor ruff check integrations/harbor
uv run --project integrations/harbor python3 -m anywork_harbor.smoke \
  --binary target/harbor-linux/x86_64-unknown-linux-gnu/release/anywk \
  --fixture target/harbor-linux/x86_64-unknown-linux-gnu/release/pl-provider-fixture \
  --output target/harbor/manual-file
uv run --project integrations/harbor python3 -m anywork_harbor.smoke --case cancel \
  --binary target/harbor-linux/x86_64-unknown-linux-gnu/release/anywk \
  --fixture target/harbor-linux/x86_64-unknown-linux-gnu/release/pl-provider-fixture \
  --output target/harbor/manual-cancel
```

每次使用新输出目录。正常场景要求真实文件修改、验证器奖励 1、清洁关闭、完整原生轨迹及官方 ATIF 验证；取消场景要求保留 Harbor 超时异常、控制命令成功、无已知残留进程，且验证器开始后文件大小不再变化。取消不是正常完成。共享夹具只监听任务容器回环地址，任何模型请求都由严格脚本核对；合成任务的 Dockerfile 不包含 Harbor、Rust 或 Flutter。

## 冻结计划、执行与报告

先以无付费的 smoke 运行完整命令链：

```sh
uv run --project integrations/harbor anywk-bench prepare \
  --binary target/harbor-linux/x86_64-unknown-linux-gnu/release/anywk \
  --fixture-binary target/harbor-linux/x86_64-unknown-linux-gnu/release/pl-provider-fixture \
  --base-config integrations/harbor/profiles/fixture.toml \
  --suite smoke --task-manifest integrations/harbor/manifests/smoke.json \
  --account fixture --model vendor/harbor-fixture --skip-model-parsing \
  --cost-stop-usd 1 --output target/harbor/plan
uv run --project integrations/harbor anywk-bench run \
  --plan target/harbor/plan/plan.json --output target/harbor/run --cost-stop-usd 1
uv run --project integrations/harbor anywk-bench-summary \
  --input target/harbor/run --output target/harbor/report
```

`prepare` 不调用任务模型，但会解析官方数据集、下载固定发布包或准备 Docker 镜像。可用 `--release <固定 x.y.z>` 替代 `--binary`：仅下载该版本的 `anywork-<版本>-linux-x86_64.deb`，核对 sidecar，提取 `bin/anywk` 及构建身份。旧发布包没有 CLI 时直接失败。也可提供本地 `--build-info`；没有声明时明确记录未知提交和环境，不能冒充正式发布比较。

Docker 镜像通过 Docker 官方解析器固定到仓库摘要；只改写冻结的任务副本。含未解析镜像构建参数或缺少单 Dockerfile 的任务会明确拒绝，需运行者先提供显式镜像输入，不能静默跟随浮动标签。

计划保存任务配置/内容摘要、二进制版本/提交/摘要、Harbor 提交/锁文件摘要、适配器源码摘要、原生配置与能力/候选目录/价格摘要、技能副本、种子身份、实验组/重复/顺序、资源/超时、奖励键/阈值及费用停止阈值。执行前重核冻结输入；修改输入须生成新计划。`--skip-model-parsing` 使带斜杠的 Anywork 模型标识原样传递；不传时按 Harbor 官方 provider/model 解析。

真实开发回归示例（配置路径和模型替换为已准备的数据，不使用 fixture 配置）：

```sh
uv run --project integrations/harbor anywk-bench prepare \
  --release 6.42.0 --base-config /evaluation/base-config.toml \
  --suite dev --task-manifest integrations/harbor/manifests/dev.json \
  --account benchmark --model openai/model-id --baseline-version <固定版本> \
  --variants A B C --env-name OPENAI_API_KEY \
  --cost-stop-usd 20 --output /evaluation/dev-plan
uv run --project integrations/harbor anywk-bench run \
  --plan /evaluation/dev-plan/plan.json --output /evaluation/dev-run \
  --cost-stop-usd 20
```

`--cost-stop-usd` 在每个 trial 启动前检查累计费用，单次运行可能超过阈值。可选的 `--wall-budget-sec` 限制本次调度的总时间，剩余时间不足以覆盖下一次 trial 的全部时限时停止投放。Kubernetes 单次需预留 40,140 秒，包含环境构建 1,800 秒、解题 36,000 秒、验题 1,800 秒和准备清理 540 秒。多组比较还需计入前面已用的时间。

### 直连参数模式与独立测 Codex

开发阶段若仅做 **S/B 单模型对照** 或 **A/B（Codex vs Anywork）同模型对照**，可直接使用直连参数（底层映射到 `anywk exec --no-user-config`），无需手工编写 `base-config.toml`：

```sh
# 1. 同次配对对比 Codex (A) 与 Anywork (B)（使用统一环境变量密钥与可选自定义地址）
export OPENAI_API_KEY=...
uv run --project integrations/harbor anywk-bench prepare \
  --binary target/harbor-linux/x86_64-unknown-linux-gnu/release/anywk \
  --direct --provider openai-compatible --base-url https://api.openai.com/v1 \
  --api-key-env OPENAI_API_KEY --api responses \
  --suite dev --task-manifest integrations/harbor/manifests/dev.json \
  --model openai/gpt-5.4 --effort low \
  --variants A B --baseline-version 0.177.4 \
  --cost-stop-usd 20 --cost-stop-basis reference \
  --output target/harbor/direct-plan

# 2. 仅测 Codex 新/旧版本趋势（不要求提供 Anywork 二进制；支持复用 ~/.codex/auth.json）
uv run --project integrations/harbor anywk-bench prepare \
  --suite dev --task-manifest integrations/harbor/manifests/dev.json \
  --model openai/gpt-5.4 --effort low \
  --variants A --baseline-version 0.177.4 \
  --codex-auth-file ~/.codex/auth.json \
  --cost-stop-usd 20 --cost-stop-basis reference \
  --output target/harbor/codex-only-plan
```

可叠加重复 `--task-id <id>` 快速只跑指定任务子集（报告将标记 `taskSelection: "subset"`，不可冒充官方完整成绩）。直连模式与 `--base-config` / `--account` 互斥，且不支持需要多模型候选池的 `C` / `D` 组；`plan.json` 仅保存环境变量名，绝不写入明文密钥。

#### PostHog Rust 服务的 Codex 与 Anywk 配对

[Senior SWE-Bench v2026.06.2](https://hub.harborframework.com/datasets/snorkel-ai/senior-swe-bench-v2026.06/v2026.06.2) 要求新增 Kafka 消费服务，处理乱序、重放、坏记录和数据库背压，并接入现有工作区与开发工具。官方题包使用 4 核、8 GiB 内存、20 GiB 存储。构建与验题分别限时 1800 秒，解题限时 7200 秒。两组共用 Rust 工具链、rust-analyzer 与 rust-src。项目配置指向嵌套的 `rust/Cargo.toml`，不改题面，配置文件不进入答题补丁。

配置解题用的 `DEEPSEEK_API_KEY`。验题还需独立配置 Senior SWE-Bench 支持的裁判凭据（默认 Anthropic，可用官方 `SSB_OVERRIDE_*` 切换）。只给验证器的变量不通过 `--env-name` 传给解题模型。运行需要支持 Harbor 分阶段网络策略的 Linux Docker 环境。

```sh
uv run --project integrations/harbor anywk-bench prepare \
  --binary target/release/anywk \
  --direct --provider deepseek --base-url https://api.deepseek.com/v1 \
  --api-key-env DEEPSEEK_API_KEY --model openai/deepseek-flash --effort low \
  --suite dev --task-manifest integrations/harbor/manifests/dev.json \
  --task-id snorkel-ai/posthog-feat-personhog-writer-add \
  --reward-key reward --attempts 1 \
  --variants A B --baseline-version 0.177.4 \
  --pricing-file benchmarks/harbor/pricing/reference-rates.json \
  --cost-stop-usd 5 --cost-stop-basis reference --output target/harbor/deepseek-plan
uv run --project integrations/harbor anywk-bench run \
  --plan target/harbor/deepseek-plan/plan.json --output target/harbor/deepseek-run
uv run --project integrations/harbor anywk-bench-summary \
  --input target/harbor/deepseek-run --output target/harbor/deepseek-summary
```

报告以官方 `reward` 为主指标，区分编译检查、行为验证和裁判分项。验证器未给出有效奖励时不作为零分。

### 开发集 S/B 对照

[开发清单](manifests/dev.json)逐题冻结数据集版本与 SHA-256。默认每题 S/B 各一次，主模型推理强度 `low`。保留题面、资源和验题器，解题与验题分别计时。以下超时均以秒计。

| 任务 | 数据集 | 解题 / 验题 | 语言服务入口 |
| --- | --- | ---: | --- |
| `snorkel-ai/posthog-feat-personhog-writer-add` | Senior SWE-Bench v2026.06.2 | 7200 / 1800 | `/repo/posthog/rust/Cargo.toml` |
| `abundant/kubernetes-rust-rewrite` | SWE-Marathon 修订 2 | 36000 / 1800 | `/app/Cargo.toml` |

Kubernetes Rust 重写在 `/app` 的 10 个 crate 中实现 API 服务、调度器和控制器等组件，使用 4 CPU、16 GiB 内存。适合观察多人共用构建目录时的重复检查、等待和整合成本。最终成绩由原题验题器给出。预算不足而未调度的样本不计为验题失败。历史 Wasm SIMD 成绩仍按原题展示。

S 额外传入 `--no-subagents` 并核对只有一个根线程。B 可自行选择直接实现、只读探索、并行实施或审查。两者使用相同的主模型、技能和工具环境，题面没有分工提示。可选的 `--max-inferences N` 和 `--max-output-tokens N` 对所有原生组的后续请求生效。

使用第 40 版配置，以精确型号为键逐项声明 `manual = true`、模型能力、可用推理档位和计价，凭据通过账号环境变量提供。设置 `[delegation]` 下的 `mode = "automatic"` 后，开发集 B 可从该目录选择子模型。直连只有单一候选。以下示例需要实际存在的账号、可用模型和环境变量，省略 `--task-id` 即选两题。

```sh
uv run --project integrations/harbor anywk-bench prepare \
  --binary target/release/anywk --base-config /evaluation/base-config.toml \
  --suite dev --task-manifest integrations/harbor/manifests/dev.json \
  --account astra --model openai/gpt-6.3-astra --effort low \
  --env-name OPENAI_API_KEY --env-name DEEPSEEK_API_KEY \
  --variants S B --cost-stop-usd 5 --output /evaluation/sb
```

自动选模时，`prepare` 和 `anywk-render-profile` 按完整型号从项目参考价表或指定的 `--pricing-file` 读取比较价。在冻结副本中，`reference_usd_per_mtok` 与模型的 `base`、`extra` 同级。参考单价仅供模型比较，账号私有费率不会转入这个字段。简介优先用 `base.description`，缺失时依次查选用表和项目表中同一型号的可选 `summary`。即使无价也可提供简介。自动选模不剥离供应商前缀，不猜版本或用项目表填补定制表缺价。

计划内保留参考表副本与摘要。以项目默认表为例，Astra 6.3 使用标准短上下文、30 分钟缓存写入的参考价。固定比较价不追踪长上下文、时段和缓存保留期变化。需要不同口径时通过 `--pricing-file` 指定，重建计划后执行。

`prepare` 只冻结计划。按上面的 `run` 与摘要命令执行。无可靠价格时费用保留未知，批量执行会暂停后续投放。提前中止的探索实验单列。按题比较原始奖励、解题时长和全树用量，同时检查 `collaboration.threads` 的主线程峰值输入、非辅助调用路由、提示前缀代次及 LSP 工具调用。工具成功不保证语义结果非空，多个线程存在也不能证明并行写入。

### 验证效率

`dev` 的 `report.md` 逐题显示验证效率，`summary.json` 中各原生 trial 通过 `collaboration.validation` 保留计数。无原生轨迹的组显示为 —。只统计可观察到的行为，不能据此推断全部子进程、实际耗时或测试成功。

| 字段 | 计数口径 |
| --- | --- |
| `checkCalls`、`buildCalls`、`testCalls` | 每次 exec 的终态回执按类别各计至多一次，排除拒绝执行和后台移交。失败尝试也计入。 |
| `repeatedBuildCalls` | 同一工作区、记录的工作目录和相同构建参数再次出现的调用。 |
| `buildLockWaitCalls` | 可识别的验证命令输出中出现 Cargo 文件锁等待提示的调用。 |
| `reviewReports`、`needsChangesReports` | reviewer 成功提交的结构化审查报告数，其中要求返修的报告数。后者不保证已返修。 |
| `sharedCheckingExecutors`、`sharedExecutorCheckCalls` | 发起检查的不同共享执行者线程数及其检查调用总数。多人检查需要回看委派范围和时间，不能据此认定并发。 |
| `sharedExecutorTestCalls` | 共享目录 executor 发起测试的调用，包含临时项目，排除独立工作树和 reviewer。 |
| `rootRepeatedReviewerCalls` | 主代理在 reviewer 结束后以相同工作区、记录目录和参数再次发起验证的调用。没有足够时间证据的调用不计入。 |

识别常见的直接 Cargo、pytest、Go、Dart、Flutter、.NET 和 JavaScript 包管理器命令，以及常见的 `nice -n N` 和 `env NAME=value` 前缀。统计不执行脚本，不能展开别名、变量或任意 shell 逻辑。命令中临时切换的目录、环境、重定向和源码变化可能影响结果；重复次数只用于定位需要核查的记录。输出截断或间接调用可能漏计。报告不输出命令正文。

原始工具事件按调用身份合并，后台移交不计作新调用或失败。单次记录的 `collaboration.threads` 提供角色、用量、显式等待和命令执行等分项，嵌套调用与模型直调分开统计。各项时长可能重叠，不能相加作为总耗时。`parallelExecutorExecMs` 只统计至少两个不同执行者的命令同时在途的时长，不含主线程，可能包含编译锁等待。

执行者可能同时生成代码，仅在落盘时短暂调用命令。`estimatedParallelExecutorResponseMs` 估算至少两个不同执行者同时等待模型响应的总时长，用非辅助请求的 `billingContext.startedAt`（整秒）与 `responseMillis` 求交叠，三方以上同时活跃只计一次。短请求存在取整误差。缺时间或无样本时返回空值。命令和模型请求的重叠均不能证明交付了独立功能，仍需核实实际产物。线程 `firstInputTokens` 和 `firstCachedInputTokens` 取最早的非辅助请求，可检查新线程启动开销。

按调用线程分别计算 `agent_once` 时长，`sumAgentOnceMs` 为逐次累加，`activeAgentOnceMs` 为至少一次调用进行中的总时长，`parallelAgentOnceMs` 为同时至少两次调用进行中的总时长。三者都包含派发与回收，不能等同于父线程等待时间或模型同时生成的时间。未调用、缺失时间或时间逆序时保留空值。

### 发布历史报告与 GitHub Pages 图表

运行结束后，可执行 `anywk-bench-publish` 从运行目录生成脱敏单次报告 JSON（遵循 `benchmarks/harbor/schema/history-report.v1.schema.json`，包含 Anywork Harness 诊断指标与基于 `benchmarks/harbor/pricing/reference-rates.json` 折算的统一参考费用）：

```sh
uv run --project integrations/harbor anywk-bench-publish \
  --input target/harbor/deepseek-run \
  --note "PostHog Rust 服务 · DeepSeek Flash low · Codex 与 Anywk 各一次"
```

默认输出到 `benchmarks/harbor/reports/<YYYY>/<timestamp>-<suite>-<variants>-<id>.json`（一运行一文件，无合并冲突，自动拒绝包含本机路径或凭据的字段）。提交该文件到 `main` 后，GitHub Pages 工作流会自动运行 `python3 site/build.py --out target/pages` 聚合并更新 `/benchmarks/` 可视化页面。

页面只读取当前 v1 历史报告。报告按套件、数据集、测例集合、主模型、推理强度、尝试数和通过阈值分组。首次对照可用 `--variants A S B --baseline-version 0.177.4`，后续单独发布 `--variants S B` 或单组即可。每组只连接自己的实测点，版本号相同的不同运行也会保留。最近实测按组显示日期，只有同轮共同有效的任务才计算配对奖励差。

本地构建先在 Python 虚拟环境中执行 `python3 -m pip install -r site/requirements.txt`，再执行 `python3 site/build.py --out target/pages`。可用 Node.js 22.7 及以上执行 `node --test site/benchmarks/history.test.mjs` 检查缺测、分组和未知值。

版本号必须选实际包含 CLI 的已发布版本，上例的版本号不是发布承诺。凭据变量必须由所选原生账号的 `bearer_token_env` 声明，只保存变量名。A 组外部执行框架还需其官方支持的凭据变量；模型必须确实相同。基线单费用保留在 `baselineReportedCostUsd`，不按当前目录重新计价。其类别未经证明时 Standard/Actual 均未知，不进入主费用指标，也会触发未知费用停止投放。

原生输入要求 `schema_version=40`、API 账号和冻结的显式目录。以 `catalog.models` 的键标识型号，每个条目声明 `manual = true` 和固定的能力、连接、上下文与价格，省略 `catalog.bundled`。拒绝旧平铺 `model_id`。拒绝内联凭据和凭据头。账号实际计费使用 `billing_policy`：省略保持自动推断；`{ kind = "unknown" }` 为显式覆盖；订阅必须指定 `overage`（`included`、`unknown` 或带 `value` 的 `metered`），不能由订阅认证推断免费。渲染器原样保留这些区别，不写回推断结果。渲染器关闭 MCP、网络搜索和自动技能学习。开发集配置指定 `delegation.mode = "automatic"` 时，B 保留自动选模和偏好，S 关闭委派。固定模型 B 统一路由并检查全树账单。C/D 使用相同自动委派配置和候选池。关闭隐式用户技能，显式外部技能用重复 `--skill-dir` 冻结上传；不接受未冻结的 `skills.external_dirs`。

在开发集复测按量账号时，在每个测试账号内设置 `billing_policy = { kind = "metered", tariff = { kind = "unknown" } }`（实际费率未知时）。平衡模式设置 `delegation.preference = "balanced"`。首次 `list_delegation_models` 返回 `accounts`，按账号核对 `billingKind = "metered"`、`billingPolicyExplicit = true` 以及组内 `models` 的参考单价。参考费用按冻结价表计算，不代表实际扣费。

开发集和完整基准各自固定版本，任务筛选使用完整的组织与任务名。指定 `--task-id` 只下载和执行所选任务，计划仍核对整份清单。

完整基准继续使用 `terminal-bench/terminal-bench@4.0.0`，通过 `--suite full --task-manifest integrations/harbor/manifests/full.json` 选择，默认每任务五次，保留官方任务资源和超时；不得将修改过的任务或开发子集称为官方完整成绩。完整基准需自行提供能长时运行的 Linux Docker 宿主，不安排 GitHub 工作流、定时任务或自动付费执行。

完整基准四组为 A 外部成熟执行框架固定模型、B Anywork 全角色固定模型、C 自动选模冷启动、D 同配置与同一开发历史种子。D 必须提供具有真实提交的二进制构建声明及 `--history-seed`。需要相同比较约束时，不单独改变某组模型、effort、工具、技能或任务资源。

每次只运行一个单 trial Harbor job：并发 1、独立 attempt 1、错误重试 0。执行前原子记录 started，结束写 terminal。重复执行同一 `run` 命令只继续未调度 slot，不覆盖已完成样本；started 无可信终态改记 interrupted/未知成本，停止自动投放，需人工核对旧任务。当前不提供自动补跑，补跑须用新计划保留原结果。费用阈值是完成后停止下一次投放的阈值，最后一次可能超额，不是模型账单硬上限。未知费用、清理失败或成功产物验证失败会停止后续投放。墙钟预算包含环境构建、安装、智能体、验证器与清理余量。

## 冻结历史

只从专用开发/合成任务产生的、已关闭的同版本原生 home 冻结，不使用任意日常用户目录：

```sh
uv run --project integrations/harbor anywk-freeze-history-seed \
  --studio-home /evaluation/development-home --artifacts /evaluation/development-export \
  --development-manifest /evaluation/development-tasks.json \
  --output /evaluation/history-seed
```

源运行须有 Clean/Drained 最终结果、可核对的配置摘要与构建提交。冻结期间持续持有原生排他锁，只复制 `data/`，不复制配置、环境、凭据或业务工作区。在独立副本使用 SQLite 官方 backup API 合并写前日志，源目录保持不变，再以不可变只读模式检查当前布局/数据库版本、SQLite 一致性/外键、归属清单、活动会话、机器人、未完成关闭/工作树租约及迁移恢复。源开发清单使用 `{"suite":"development","tasks":[{"id":"专用开发任务"}]}`；种子开发任务与待评测任务不得重叠。

每 trial 启动前核对种子版本、候选账号/模型目录与文件摘要，再独立复制到新的私有 home，单独上传本次原生配置。种子不回写，冷组不上传历史。旧业务路径缺失保持原生局部诊断，不重写历史路径。新运行只导出本次成员，旧历史不计本次费用。

## 结果口径与错误边界

`summary.json`、`trials.csv`、`report.md` 保留全部已调度尝试及复现计划。有效 reward 平均分只以可信有效样本为分母；成功交付率以全部已调度尝试为分母。验证器奖励决定任务通过，不以 CLI 退出 0 替代。未知用量和费用保持 null，已知小计不是完整账单或必然下界；费用包含失败与取消，存在未知值时总费用和成功一次的完整费用保持未知，无成功样本时费用不适用。

### 双维费用与精度

- Harbor/ATIF 的 `cost_usd`、`total_cost_usd`、`AgentContext.cost_usd`、模型级费用，以及报告 `costUsd`、`costPerSuccess` 和 `--cost-stop-usd` 全部明确映射 **Standard**。Actual 不相加、不作为 Standard 的回退；报告独立输出 `actualCostUsd`、`actualCostComplete`、`knownActualCostUsd`。
- `summary.json` 当前为 `schemaVersion = 2`。逐次报告和聚合的 `costs.standard` / `costs.actual` 保存分币种 `amounts`、覆盖 `coverage` 和完整性 `completeness`；逐次 `nativeSummary` 原样保留 v4 的 `incomplete`、`knownCalls`、`zeroCalls`、`unknownCalls`、`estimatedCosts`、`confirmedCosts`、`cacheSavings`。`estimatedCosts` 只在每个维度内有效，不是旧单费用别名。冻结 `billingContext` 保留在轨迹原账单与按用途调用明细，标准费率与实际政策不重算。
- 费用只从 v4 `usage.costs` 和调用 `accounting.costs` 消费。金额按 `Decimal` 精确汇总，JSON/CSV 使用无指数、无冗余尾零的规范字符串；不按 token 计价、不换汇、不跨币种合并。成功一次费用为报告均值，循环小数最多 50 位有效数字。
- 多币种仍分别上报已知金额，但包含非 USD 时完整 USD 指标为 null。Unknown、缺维度、空记录为 null；仅显式零记录可为 `"0"`，即使没有币种。两维完整性独立，不能用整体 `costComplete=false` 隐去已经完整的另一维；整体值另存 `exportCostComplete`。
- 固定 Harbor 0.25.0/ATIF 的费用字段类型强制为 number，因此仅在最终 API 赋值边界转为 float，不对其累加；精确双维字符串始终保留在 `metadata.costs`、轨迹 `extra` 和原生账单内。超出 number 范围或下溢到零时 API 指标为 null，精确报告不受影响。
- fixture 模型没有可信的官方标准费率，模板 `billing_policy.kind="noCharge"` 只证明 Actual=0，不能证明 Standard=0。因此合成 smoke 的 Standard 未知会停止后续自动投放；不为凑预算指标伪造官方价格。

有多个奖励键时在任务清单声明 `rewardKeys` 并显式传 `--reward-key`；未声明而运行时才发现多个键时，该样本记为歧义无效，不能静默挑选。

报告逐次保留完整性、异常、清理、原生 byModel、按 purpose/auxiliary 分组的调用及原始计量、缓存/推理词元、各阶段时间。输入包含缓存、输出可能包含推理词元，不能把这些子项再次相加。成功有效样本延迟使用线性插值 P50/P95，报告 n，超时单列截尾。先按 task 汇总重复，再以固定 seed=20261113 做 10,000 次 task 级配对 bootstrap；披露缺失配对，少于十个独立任务不作稳定性结论。A/B 和 B/C/D 分开解释。

适配器在 `run()` 返回前验证版本、身份、真实退出码、关闭、事件序号/哈希、成员 History 水位、完成事件/typed Head 身份、NDJSON 内容 manifest、每个原件与正文分块的路径/长度/摘要、账单去重与 ATIF。非零退出的完整产物也执行同样的验证。单独记录任务执行、产物验证、关闭状态与奖励有效性：退出 12 为 `AnywkArtifactError`；退出 13 且完整产物通过校验为 `AnywkShutdownError`，仍评分、不自动重试、不认可奖励，另保留候选源码与可用轨迹。退出 13 但没有有效完整产物仍归为产物错误。供应商分类读取 `executionError.turnFailure`，不匹配标准错误文本；完整轨迹缺少 token/价格不是基础设施错误。post-run 只填上下文，晚发现的损坏写入诊断并在报告标无效，不伪称 Harbor 已追溯改判。外层取消以随机运行标识、PID/starttime 与 session 归属回收，控制命令最多等待五秒，不按进程名清理。边界失败保留原始证据。

本地合成验收只证明接入与统计契约，不证明真实模型质量提升，也不证明 Windows/macOS 原生执行或完整官方基准成绩。
