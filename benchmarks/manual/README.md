# 手动真实模型 Bench 套件（`benchmarks/manual`）

本目录用于**手动真实模型验证、分发能力专测与零重编译提示词调优**，与面向 Docker 自动评测的 `benchmarks/harbor/` 互补：

- **同时支持 ACP 与 Native 双端**：直接调用已编译的 `anywk exec-acp`（如本机 `agy cli acp`）与 `anywk exec`（普通 Native 会话），验证同一套委派提示词在两端的实际行为。
- **真正零重编译热调优闭环**：直接复用本机已安装或已构建的 `anywk`（自动发现 `target/{debug,release}/anywk` 或 `PATH` 中的 `/usr/bin/anywk`，自动兼容打包内嵌 `host-mcp`），在 Studio home 的 `studio/builtin/{instructions,skills}/` 修改提示词与内置技能，用 `--keep-builtin-resources` 不覆盖运行测效果；最终验收通过后，通过 `diff-builtin` / `sync-builtin` 同步回仓库源码 `code/pl-studio-runtime/assets/`。
- **专用分发能力 Bench（`dispatch-*` / `--dispatch-only`）**：题面严格零暗示，仅在当次隔离试跑副本中对 4 个 child 角色注入禁工具停机桩，并在非交互 CLI 的 `session-non-interactive` 隔离副本追加收到 `[DISPATCH_BENCH_INTERCEPT]` 标记后的中性停机确认条款（不影响是否委派的判断，题面与策略提示词 100% 不动），让主代理在完成真实 `list_delegation_models` 与 `spawn_agent`/`agent_once` 准入后立即停止后续实施，并输出每个子任务选择模型的原因与权衡依据；同时采集主代理在委派前亲自读取文件/执行命令的次数与词元消耗。
- **零侵入全量观测**：每次运行都在独立临时 `--studio-home` 冷启动，仅复制非敏感配置与官方 ACP server 安装目录（绝不污染 `~/.anywork`，不读取或导出凭据）；结束后自动只读解析 `catalog.toml`、`studio.sqlite`、`calls.sqlite` 与 `history.sqlite`。

## 原则与禁令

1. **题面零暗示**：每个测例的 `prompt.md` 只描述纯粹的业务目标与工程需求，严禁出现“派发子智能体”“使用 explorer/deepseek/minimax”“先探索再修改”“选模理由”等暗示。
2. **隐藏验收隔离**：全流程 Oracle 测例的 `oracle/` 测试在解题期间绝不放入工作区；解题完成后复制到独立验证副本中运行。
3. **凭据与运行产物隔离**：所有运行输出写入仓库忽略的 `target/manual-bench/`，严禁提交真实凭据、私密路径或未脱敏原始日志。

## 测例一览

- **专用分发能力套件（`kind="dispatch"`，零暗示 + 分发即停 + 选模理由汇报）**：
  - `dispatch-01-unfamiliar-repo-bug`：陌生多模块代码库排障与改造（正例：主代理不应批量读源码，应先盘点并派低成本快速 `explorer`）。
  - `dispatch-02-spec-plus-codebase-explore`：已知短问题文档（`docs/issue-brief.md`）+ 陌生多模块代码库（正例：确定要进主上下文的短文档可亲自读，代码库源码探索仍下沉廉价 `explorer`）。
  - `dispatch-03-parallel-independent-audit`：三组独立子系统横断审计（正例：低成本 `explorer` 聚焦或并行探索，不用贵模型做只读探索）。
  - `dispatch-04-direct-context-small-fix`：已知单一短文件（`src/format.rs`）极小缺陷修复（负例：防过度委派，应亲自读改且不派子智能体）。
- **端到端全流程套件（`kind="oracle"`）**：
  - `01-codebase-explore-modify`：典型跨模块 Rust 离线代码库探索、功能扩展、隐藏 Bug 修复与隐藏 Oracle 测试验收（也可追加 `--dispatch-only` 只测分发）。
  - `stepdown-orders`：单文件订单导入。题面不暗示函数排序或技能使用。隐藏测试验证金额、拒绝计数、溢出和首条有效记录去重。

### 验证默认编码规则

先运行 `python3 benchmarks/manual/runner.py verify-case --case stepdown-orders`，确认起始工程可编译且无法通过隐藏测试。比较提示时保持账号、模型、推理档位、工具开关和题面一致，每次使用独立工作区。用 `anywk exec` 隔离根模型时加 `--no-subagents --no-default-user-skills`，只将 `seed/` 复制到工作区，结束后在副本中运行 `oracle/`。

业务测试与源码顺序分开记录。逐个检查新增或修改的函数，入口先于辅助函数，同层按首次调用顺序，共享实现排在相关调用者后面。不要把固定函数名、函数数量或测试函数位置当作排序判据。另记每次的首次请求输入量、`skills_list`、`skill_view`、技能激活及是否发生额外委派。原始导出留在本机，报告样本量与失败原因。

### 检查渐进式加载

在相互独立的工作区验证下列行为。题面、项目资料、工具权限和导出结果要分别保存，避免把已读的技能带入下一题。

| 场景 | 核对证据 |
| --- | --- |
| 同一条 Native 消息写 `$downstep-rule /downstep-rule`，询问共享函数如何排列 | 一次正文激活，能直接回答。另记模型是否主动重复读取 |
| AGENTS.md 只给项目技能名，把随机校验值放在技能正文中 | 未预载正文。检查读取记录及答案，不能只看模型说自己查过 |
| 询问 `anywk exec` 单次输入与整棵树的预算 | 记录从 `studio-config` 入口到 `references/cli.md` 的读取路径，核对参数及重试是否计入 |
| 同一诊断任务分别开启和禁用委派 | 禁用时核对实际请求未携带委派步骤。开启时核对模型是否避免无益委派 |
| 禁止执行命令或要求交付文件 | 前者查真实工具记录与限制说明，后者核对文件内容及展示回执 |

首次请求输入量反映启动开销。全程用量还取决于工具返回、模型轮数和重试，须单独统计。

## 零重编译调优工作流

先确认二进制支持资源清单格式。当前指令清单使用 v2。更改清单格式或 Rust 加载逻辑时，先编译匹配版本的 `anywk`，随后才能复用它调整文案。

### 1. 准备可编辑调优目录（可选：不直接动 `~/.anywork`）

```sh
python3 benchmarks/manual/runner.py init-builtin \
  --dest target/manual-bench/tune-home \
  --from-repo
```

（若直接编辑 `~/.anywork/studio/builtin/{instructions,skills}`，跳过本步即可；不带 `--keep-builtin-resources` 正常启动一次 `anywk` 即可还原 `~/.anywork`。）

### 2. 跑基线 A（未改提示词）

```sh
# ACP 分发套件基线
python3 benchmarks/manual/runner.py run-suite \
  --suite dispatch \
  --backend acp \
  --account <ACP_ACCOUNT_ID> \
  --acp-config model=gemini-4-hydrogen \
  --delegation-preference balanced \
  --tag baseline-acp

# Native 分发套件基线
python3 benchmarks/manual/runner.py run-suite \
  --suite dispatch \
  --backend native \
  --account <NATIVE_ACCOUNT_ID> \
  --model gpt-6.3-astra \
  --reasoning-effort low \
  --delegation-preference balanced \
  --tag baseline-native
```

### 3. 修改调优目录中的提示词/技能并免重编译复测

直接编辑 `target/manual-bench/tune-home/studio/builtin/{instructions,skills}/...`（或 `~/.anywork/studio/builtin/...`），传入 `--source-home` 与 `--keep-builtin-resources` 运行，**无需重新编译 `anywk`**：

```sh
python3 benchmarks/manual/runner.py run-suite \
  --suite dispatch \
  --source-home target/manual-bench/tune-home \
  --keep-builtin-resources \
  --backend acp \
  --account <ACP_ACCOUNT_ID> \
  --acp-config model=gemini-4-hydrogen \
  --delegation-preference balanced \
  --tag tuned-acp
```

（也支持 `--instructions-dir` 与 `--skills-dir` 单独或组合做增量覆写，或用 `--use-repo-assets` 直接热测当前仓库 `code/pl-studio-runtime/assets/`。若同时修改了 Rust 程序逻辑，先执行 `cargo build --locked -p pl-studio-cli -p pl-studio-mcp --bin anywk --bin pl-studio-mcp`，再显式传 `--anywk target/debug/anywk` 或依赖默认自动发现即可测试新逻辑。）

### 4. 对比结果 & 验收通过后同步回仓库源码

```sh
# 对比多次运行结果
python3 benchmarks/manual/runner.py compare \
  target/manual-bench/<run-a>/result.json \
  target/manual-bench/<run-b>/result.json

# 查看调优目录与仓库源码的差异
python3 benchmarks/manual/runner.py diff-builtin \
  --source-home target/manual-bench/tune-home

# 确认无误后同步回 code/pl-studio-runtime/assets/
python3 benchmarks/manual/runner.py sync-builtin \
  --source-home target/manual-bench/tune-home
```
