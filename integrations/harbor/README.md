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
  --cost-stop-usd 20 --wall-budget-sec 18000
```

### 直连参数模式与独立测 Codex

开发阶段若仅做 **B 组固定模型** 或 **A/B（Codex vs Anywork）同模型对照**，可直接使用直连参数（底层映射到 `anywk exec --no-user-config`），无需手工编写 `base-config.toml`：

```sh
# 1. 同次配对对比 Codex (A) 与 Anywork (B)（使用统一环境变量密钥与可选自定义地址）
export OPENAI_API_KEY=...
uv run --project integrations/harbor anywk-bench prepare \
  --binary target/harbor-linux/x86_64-unknown-linux-gnu/release/anywk \
  --direct --provider openai-compatible --base-url https://api.openai.com/v1 \
  --api-key-env OPENAI_API_KEY --api responses \
  --suite dev --task-manifest integrations/harbor/manifests/dev.json \
  --model openai/gpt-5.4 --effort high \
  --variants A B --baseline-version 0.172.0 \
  --cost-stop-usd 20 --cost-stop-basis reference \
  --output target/harbor/direct-plan

# 2. 仅测 Codex 新/旧版本趋势（不要求提供 Anywork 二进制；支持复用 ~/.codex/auth.json）
uv run --project integrations/harbor anywk-bench prepare \
  --suite dev --task-manifest integrations/harbor/manifests/dev.json \
  --model openai/gpt-5.4 --effort high \
  --variants A --baseline-version 0.172.0 \
  --codex-auth-file ~/.codex/auth.json \
  --cost-stop-usd 20 --cost-stop-basis reference \
  --output target/harbor/codex-only-plan
```

可叠加重复 `--task-id <id>` 快速只跑指定任务子集（报告将标记 `taskSelection: "subset"`，不可冒充官方完整成绩）。直连模式与 `--base-config` / `--account` 互斥，且不支持需要多模型候选池的 `C` / `D` 组；`plan.json` 仅保存环境变量名，绝不写入明文密钥。

#### Tokio 多模块 Rust 任务的 Codex 与 Anywk 配对

[Tokio 选题和配对结果](../../benchmarks/harbor/experiments/20261213-tokio-ab/README.md) · [此前的 Axum 对照](../../benchmarks/harbor/experiments/20261213-axum-ab/README.md) · [Axum 能力提示实验](../../benchmarks/harbor/experiments/20261213-capability-notices/README.md)

该题要求解决跨模块的 Rust 类型约束问题。SWE-bench 公开的 12 份完整多语言评测中，Tokio-4384 有 0 份通过，Axum-1730 有 4 份通过。Harbor 单独修订过该题的验证脚本。项目锁定修订后的提交，切换前在独立容器运行原始代码和官方参考解，分别得到 0 和 1。本次两组均通过，历史通过数只用于筛选。

在环境中配置 `DEEPSEEK_API_KEY`，冻结 Harbor 官方 `swebench_multilingual@1.0` 中的 `tokio-rs__tokio-4384`。A、B 组使用相同的任务副本、资源、推理强度和 1800 秒时限。Codex 使用 Responses，anywk 使用 DeepSeek 原生路由和 `mode.auto`。统一参考费用采用 [DeepSeek 峰时单价](https://api-docs.deepseek.com/quick_start/pricing)，与实际账单可能不同。

```sh
uv run --project integrations/harbor anywk-bench prepare \
  --binary target/release/anywk \
  --direct --provider deepseek --base-url https://api.deepseek.com/v1 \
  --api-key-env DEEPSEEK_API_KEY --model openai/deepseek-flash --effort high \
  --suite dev --task-manifest integrations/harbor/manifests/dev.json \
  --task-id tokio-rs__tokio-4384 --attempts 1 \
  --variants A B --baseline-version 0.172.0 \
  --pricing-file benchmarks/harbor/pricing/reference-rates.json \
  --cost-stop-usd 5 --cost-stop-basis reference --output target/harbor/deepseek-plan
uv run --project integrations/harbor anywk-bench run \
  --plan target/harbor/deepseek-plan/plan.json --output target/harbor/deepseek-run
uv run --project integrations/harbor anywk-bench-summary \
  --input target/harbor/deepseek-run --output target/harbor/deepseek-summary
```

比较时给两组配置相同的 Rust 工具链和依赖。预取 Cargo 依赖后，解题阶段只开放模型服务，验证阶段再恢复验证器所需网络。官方题面包含上游链接，联网下载现成补丁的运行不可用于对比。原版任务镜像并不保证带有 rust-analyzer。若提供额外组件、网络隔离或预构建镜像，请在报告注明实测环境。`prepare` 负责冻结任务输入，执行阶段的网络策略由运行环境提供。

### 子智能体对照

S 组与 B 组共用固定模型、任务、工具和二进制。S 额外向宿主传入 `--no-subagents`，回放时要求仅有一个根线程。在上面命令中将 `--variants A B --baseline-version 0.172.0` 改为 `--variants S B` 即可跳过 Codex。可选的 `--max-inferences N` 和 `--max-output-tokens N` 对同一计划的所有原生组生效。二者均约束后续请求。

开发集统一在冻结任务副本中声明实际的 1800 秒执行时限。对照历史成绩时需同时核对任务摘要、原始时间提示和运行预算。手动提前终止的探索实验应单独列出，不计入完整轮次的交付率。

原始工具事件按调用身份合并，后台移交不计作新调用或失败。单次记录的 `collaboration.threads` 提供角色、用量、显式等待和命令执行等分项，嵌套调用与模型直调分开统计。各项时长可能重叠，不能相加作为总耗时。按调用线程分别计算 `agent_once` 时长，`sumAgentOnceMs` 为逐次累加，`activeAgentOnceMs` 为至少一次调用进行中的总时长，`parallelAgentOnceMs` 为同时至少两次调用进行中的总时长。三者都包含派发与回收，不能等同于父线程等待时间或模型同时生成的时间。未调用、缺失时间或时间逆序时保留空值。

### 发布历史报告与 GitHub Pages 图表

运行结束后，可执行 `anywk-bench-publish` 从运行目录生成脱敏单次报告 JSON（遵循 `benchmarks/harbor/schema/history-report.v1.schema.json`，包含 Anywork Harness 诊断指标与基于 `benchmarks/harbor/pricing/reference-rates.json` 折算的统一参考费用）：

```sh
uv run --project integrations/harbor anywk-bench-publish \
  --input target/harbor/deepseek-run \
  --note "Tokio 多模块 Rust 单题 · DeepSeek Flash high · Codex 与 Anywk 各一次"
```

默认输出到 `benchmarks/harbor/reports/<YYYY>/<timestamp>-<suite>-<variants>-<id>.json`（一运行一文件，无合并冲突，自动拒绝包含本机路径或凭据的字段）。提交该文件到 `main` 后，GitHub Pages 工作流会自动运行 `python3 site/build.py --out target/pages` 聚合并更新 `/benchmarks/` 可视化页面。

版本号必须选实际包含 CLI 的已发布版本，上例的版本号不是发布承诺。凭据变量必须由所选原生账号的 `bearer_token_env` 声明，只保存变量名。A 组外部执行框架还需其官方支持的凭据变量；模型必须确实相同。基线单费用保留在 `baselineReportedCostUsd`，不按当前目录重新计价。其类别未经证明时 Standard/Actual 均未知，不进入主费用指标，也会触发未知费用停止投放。

原生输入要求 `schema_version=36`、API 账号、`catalog.source="explicit"` 及冻结的模型能力/连接/上下文/价格；显式模型使用 `base.slug` 标识与 `extra` 绑定，拒绝旧平铺 `model_id`。拒绝内联凭据和凭据头。账号实际计费使用 `billing_policy`：省略保持自动推断；`{ kind = "unknown" }` 为显式覆盖；订阅必须指定 `overage`（`included`、`unknown` 或带 `value` 的 `metered`），不能由订阅认证推断免费。渲染器原样保留这些区别，不写回推断结果。渲染器关闭 MCP、网络搜索和自动技能学习。B 将两种 mode 和已有角色路由统一到同一账号/模型/effort，并检查实际全树账单；C/D 使用相同自动委派配置和候选池。关闭隐式用户技能，显式外部技能用重复 `--skill-dir` 冻结上传；不接受未冻结的 `skills.external_dirs`。

`dev` 通过 [开发清单](manifests/dev.json) 从 `swebench_multilingual@1.0` 选择 Tokio 单题，默认每组一次、智能体超时 1800 秒。按清单校验任务 ID 和数据集 Git 提交，注册表结果变化时拒绝继续。`--attempts` 可覆盖重复次数。历史报告保留原数据集标识，看板按数据集和完整测例集合分开展示，默认选中最新测例。

完整基准继续使用 `terminal-bench/terminal-bench@4.0.0`，通过 `--suite full --task-manifest integrations/harbor/manifests/full.json` 选择，默认每任务五次，保留官方任务资源和超时；不得将修改过的任务或开发子集称为官方完整成绩。完整基准需自行提供能长时运行的 Linux Docker 宿主，不安排 GitHub 工作流、定时任务或自动付费执行。

四组为 A 外部成熟执行框架固定模型、B Anywork 全角色固定模型、C 自动选模冷启动、D 同配置与同一开发历史种子。D 必须提供具有真实提交的二进制构建声明及 `--history-seed`。需要相同比较约束时，不单独改变某组模型、effort、工具、技能或任务资源。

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
