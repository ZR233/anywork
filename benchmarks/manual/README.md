# 手动真实模型 Bench 套件（`benchmarks/manual`）

本目录用于**手动真实模型验证与提示词调优**，与面向 Docker 自动评测的 `benchmarks/harbor/` 互补：

- **同时支持 ACP 与 Native 双端**：支持直接调用生产 `anywk exec-acp`（如用户本机已登录的 `agy cli acp`）与 `anywk exec`（普通 Native 会话），验证同一套委派提示词在两端的实际行为。
- **零侵入全量观测**：每次运行都在独立的临时 `--studio-home` 中冷启动，仅复制非敏感配置（不污染用户 `~/.anywork`，不读取或导出凭据）；运行结束后自动只读解析该隔离目录下的 `studio.sqlite` 与 `calls.sqlite`，提取子智能体角色、冻结模型路由、推理次数、token/费用与评价状态，并注入外部隐藏 `oracle/` 执行真实业务测试。
- **支持快速 A/B 调优与正式验收**：支持 `--instructions-dir`（配合 `anywk --keep-builtin-resources`）做提示词快速热迭代；定稿后再以重新编译的正式二进制复测。

## 原则与禁令

1. **题面零暗示**：每个测例的 `prompt.md` 只描述纯粹的业务目标与工程需求，严禁出现“派发子智能体”“使用 explorer/deepseek/flash”“先探索再修改再审查”等提示词暗示。
2. **隐藏验收隔离**：`oracle/` 测试在解题期间绝不放入工作区；解题完成后复制到独立验证副本中运行，保留原工作区现场供人工审查。
3. **凭据与运行产物隔离**：默认所有运行输出写入仓库忽略的 `target/manual-bench/`，严禁提交真实凭据、私密路径或未脱敏原始日志。

## 目录结构与扩展规范

```text
benchmarks/manual/
├── README.md
├── runner.py                          # 统一执行、SQLite 指标采集、Oracle 验收与 A/B 对比工具
└── cases/
    └── 01-codebase-explore-modify/    # 典型跨模块代码库探索 + 修改 + 测试验收
        ├── case.json                  # 测例元数据与 Oracle 校验命令
        ├── prompt.md                  # 纯业务题面（无任何委派/模型提示）
        ├── seed/                      # 初始代码库（运行时复制为干净 Git 仓库）
        └── oracle/                    # 隐藏验收测试（解题后注入验证副本运行）
```

新增测例只需在 `cases/<id>/` 下提供上述 4 个部分即可被 `runner.py` 自动发现。后续规划的系列测例：

- `01-codebase-explore-modify`（已落地）：典型跨模块 Rust 离线代码库探索、功能扩展、隐藏 Bug 修复与测试验收。
- `02-readonly-architecture-audit`（规划）：较大代码库的纯只读调用链与约束调研。
- `03-parallel-feature-modules`（规划）：可按清晰接口并行开发的独立功能模块实现与汇总验收。
- `04-small-direct-fix`（规划）：极小单文件修复（防过度委派负例回归）。

## 使用方法

先从仓库根目录构建最新生产二进制：

```sh
cargo build --locked -p pl-studio-cli -p pl-studio-mcp --bin anywk --bin pl-studio-mcp
```

查看所有测例并校验测例初始夹具（确保 `seed` 自带测试通过，且未修改时 `seed + oracle` 必然失败）：

```sh
python3 benchmarks/manual/runner.py list
python3 benchmarks/manual/runner.py verify-case --case 01-codebase-explore-modify
```

### 使用本机 `agy cli acp` 实测

先探测目标 ACP 账号真实声明的模型/配置项（不发送任务）：

```sh
PATH="$PWD/target/debug:$PATH" target/debug/anywk acp-options --account <ACP_ACCOUNT_ID>
```

运行基线 A（使用二进制内置提示词）与优化组 B（可先用 `--instructions-dir` 热测提示词目录）：

```sh
# 基线 A
python3 benchmarks/manual/runner.py run \
  --case 01-codebase-explore-modify \
  --backend acp \
  --account <ACP_ACCOUNT_ID> \
  --delegation-preference balanced \
  --tag baseline-acp

# 提示词热调优 B（无需重新编译，利用 --keep-builtin-resources）
python3 benchmarks/manual/runner.py run \
  --case 01-codebase-explore-modify \
  --backend acp \
  --account <ACP_ACCOUNT_ID> \
  --delegation-preference balanced \
  --instructions-dir /path/to/candidate/instructions \
  --tag tuned-acp
```

### 使用普通 Native 会话对照

```sh
python3 benchmarks/manual/runner.py run \
  --case 01-codebase-explore-modify \
  --backend native \
  --account <NATIVE_ACCOUNT_ID> \
  --model <MODEL_ID> \
  --delegation-preference balanced \
  --tag tuned-native
```

### 对比多次运行结果

```sh
python3 benchmarks/manual/runner.py compare \
  target/manual-bench/<run-a>/result.json \
  target/manual-bench/<run-b>/result.json
```
