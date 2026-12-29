## 提示词与分发能力调优验证（免重编热测 & 改逻辑编译测）

按改动范围选择对应验证路径，避免无谓重编，同时保证程序逻辑改动走真实新编译二进制验证：

### 路径 A：仅改内置提示词或内置技能（免重编热调优）

确认二进制支持当前指令清单与工具协议。清单版本或加载逻辑改变时走路径 B。仅修改内置提示词（`code/pl-studio-runtime/assets/instructions/`）或内置技能（`code/pl-studio-runtime/assets/skills/`）时，**无需重新编译 `anywk`**。直接复用已编译/已安装的 `anywk` 二进制，配合 `--keep-builtin-resources` 保留隔离目录中的修改，验收通过后再同步回源码：

1. **初始化独立调优目录**（不污染用户默认 `~/.anywork/studio/builtin/`）：
   ```sh
   python3 benchmarks/manual/runner.py init-builtin --dest target/manual-bench/tune-home --from-repo
   ```
   该命令会复用 `~/.anywork` 的非敏感运行配置、`studio/acp-servers` 与 `data/model-catalogs`，并把仓库当前 `assets/{instructions,skills}` 复制到 `target/manual-bench/tune-home/studio/builtin/`。
2. **热改与零暗示分发 Bench A/B 实测**：
   - 直接编辑 `target/manual-bench/tune-home/studio/builtin/{instructions,skills}`；
   - 使用 `benchmarks/manual/runner.py` 搭配 `--source-home target/manual-bench/tune-home --keep-builtin-resources` 运行 `run-suite --suite dispatch`（或单项 `run --case dispatch-*`），Native（`anywk exec`）与 ACP（`anywk exec-acp`）均支持零重编生效，报告会记录有效 `instructions`/`skills` 的 SHA-256 指纹便于对照；
   - 分发 Bench 题面（`benchmarks/manual/cases/dispatch-*/prompt.md`）**不得包含任何委派、角色、选模或停机暗示**。`runner.py` 仅在当次 trial 隔离副本的 `studio/builtin/instructions/` 中注入子角色拦截桩（`[DISPATCH_BENCH_INTERCEPT]`）及非交互根停机确认协议（不影响是否委派的决策），使子代理 0 工具停机并促使主代理立即汇报各子任务的选模理由与委派前文件读取情况；同时用负例（`dispatch-04-direct-context-small-fix`）防止过度委派；
   - 用 `python3 benchmarks/manual/runner.py compare <result-a.json> <result-b.json> ...` 对照基线与调优轮次的主上下文直读次数、输入 token、探索者模型梯队及选模说明。必要时可追加端到端 `oracle` 用例（如 `01-codebase-explore-modify`）抽检真实交付质量。
3. **验收同步与静态回归**：
   - 效果达标后检查差异并同步回仓库源码：
     ```sh
     python3 benchmarks/manual/runner.py diff-builtin --source-home target/manual-bench/tune-home
     python3 benchmarks/manual/runner.py sync-builtin --source-home target/manual-bench/tune-home
     ```
   - 同步后运行 Rust 内置资源与指令单元测试确认前端校验、清单和必需片段未破坏：
     ```sh
     cargo test --locked -p pl-studio-runtime --lib instruction
     cargo test --locked -p pl-studio-runtime --lib builtin_resources
     ```

### 路径 B：修改了 Rust 程序逻辑（编译新版 `anywk` 实测新逻辑）

当改动涉及 Rust 运行时（如 `list_agent_profiles` 投影、工具声明/参数模式、委派路由或生命周期行为）时，编译新版二进制并用其直接跑 Bench 验证新逻辑：
```sh
cargo build --locked -p pl-studio-cli -p pl-studio-mcp --bin anywk --bin pl-studio-mcp
python3 benchmarks/manual/runner.py run-suite \
  --suite dispatch \
  --anywk target/debug/anywk \
  --use-repo-assets \
  --backend native ...
```
`runner.py` 也会按 `target/debug/anywk` → `target/release/anywk` → `PATH` 顺序自动发现并搭配同目录的 `pl-studio-mcp`；如需在已编译新逻辑基础上继续微调提示词，可再切回 `--source-home target/manual-bench/tune-home --keep-builtin-resources` 免重编迭代。
