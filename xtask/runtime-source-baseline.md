# Runtime 源码基线（`schema_version: 1`）

从仓库根目录运行。Git 对象、Rust 工具链和依赖已缓存时可离线运行，不编译待测快照，也不写 Git：

```sh
CARGO_NET_OFFLINE=true cargo xtask runtime-source-baseline --rev 976654bd9a5c862b944ab5a1d0b90b5df4abb541 > baseline.json
CARGO_NET_OFFLINE=true cargo xtask runtime-source-baseline --rev CANDIDATE_SHA > candidate.json
```

不传参数时统计 `HEAD`；`--rev` 接受 Git 提交、tag 或 branch，报告中记录解析出的完整 commit SHA。比较时应使用**同一个版本的计量工具**。从候选 checkout 调用上面两条即可，历史提交不必包含此命令。需比较尚未提交的候选时，用 `--worktree`（不能与 `--rev` 同用）。此模式读取磁盘上的索引跟踪文件及 Git 未忽略的未跟踪文件，不读取暂存的文件内容，也不统计忽略的未跟踪文件；报告给出 `head`、内容 SHA-256、未跟踪和删除路径。请在文件不再变化时取样，并把输出重定向到 checkout 之外或已忽略的会话产物目录，否则输出文件自身可能进入 `--worktree`。工作树 SHA-256 的输入按路径字典序排列，每条是 `u64` 小端路径字节数、UTF-8 路径、`u64` 小端内容字节数、原样内容。

提交模式直接读 `git ls-tree` / `git cat-file --batch` 的 blob，不经换行、LFS、smudge 或 archive 属性转换。`--worktree` 模式如实计量磁盘字节，换行或过滤器转换也会计入差异。两种模式均把捕获到的文件放入临时目录，只在其上执行 `cargo metadata --offline --locked --no-deps --format-version 1`；Cargo 的自动目标发现只看被计量的快照。临时位置遵循 `tempfile` 的默认设置（POSIX 可设置 `TMPDIR`），退出回收。不支持非 UTF-8 路径、符号链接、submodule 或特殊文件，会明确失败。

标准输出是单个 JSON 文档，按路径排序，不包含时间戳或本机绝对路径；Cargo 自身的构建信息位于标准错误。当前口径针对本仓库，不是任意语言/构建系统的依赖和可达性分析器。

## 读数

- `totals.repository`：仓库快照的全部文件，包括非 Rust、资源、二进制、独立测试工程及工程配置。
- `totals.workspace`：根 Cargo workspace 成员目录内的文件（排除较近的非成员 `Cargo.toml` 下的文件），另加根 `Cargo.toml` / `Cargo.lock`。`workspace_rust` 仅其中的 `.rs`。`workspace_members` 列出同一快照的成员、目标、`required_features` 和声明的 feature；`nonmember_manifests` 单列独立工程，包括下游测试 fixture。
- `totals.runtime_package`：`pl-studio-runtime` 成员下的原始文件和分类；`runtime_src_rust` 只取 `code/pl-studio-runtime/src/**/*.rs`。固定基线 `976654bd9a5c862b944ab5a1d0b90b5df4abb541` 的该 Rust 原始子集为 **822 个文件 / 12,947,706 字节**。
- 每条 `files[路径]` 有原始计数、分类计数及依据，显式标记所属 workspace manifest 和 Runtime Rust 口径。AST 子区间按原始字节给出，`start` 包含、`end` 不包含。`reached_from` 列出直接的 Cargo 目标或来源文件，不是完整调用链。

`raw.files` 逐路径按 1 计，包括空文件。`raw.bytes` 是未经转换的全部字节。`raw.loc` 是**物理行**：每个 LF 结束一行，末尾非空且无 LF 时再加一行；CRLF 只计一行，裸 CR 不分行，空文件 0 行；空白行和注释也计入。二进制的 `loc` 同样按字节中的 LF 切段，只为原始总量可复核，不代表二进制有源码行。

`by_class` 的字节互斥，合计必等于原始字节。文件数为接触该类的文件数，同一文件可出现在多类（`mixed_files`）。分类 LOC 为接触该类的物理行数：以非 ASCII 空白的字节判断归属；仅含 ASCII 空白的行，以该行首个原始字节的类别计。同行确有生产和测试等多类非空白字节时，各类 LOC 都计该行一次，`mixed_lines` 报出这种行数；因此分类 LOC 不直接相加当作原始 LOC。纯测试 span 外的缩进和换行仍是原始字节，不会把一行虚增成混合 LOC。AST span 内含的注释和空白随 span；非文档注释、空白、BOM 和 shebang 等若在 span 外，则留在文件底类，不宣称已识别为 AST 生产 token。这是源码体积度量，不是编译后的语句数。

## 分类决策与限制

- 普通库、二进制从 Cargo 目标沿 Syn 识别的 `mod` / 字面量 `#[path]` 追踪，另遍历 `cfg(test)` 分支。正常目标能触达的文件优先记普通 Rust；仅在 unit test 中能触达的文件记 `external_unit_test`，不用文件名或目录名推断。独立 Cargo `test` / `bench` / `example` / `custom-build` 目标分别统计，复用时依次归属独立测试、bench、example、构建、最后才是库/程序自身的 unit test。非 Rust 的 `tests` / `benches` / `examples` 配套文件按目录单列，Rust 不使用该兜底。独立非成员 Cargo 工程的文件不混入根 workspace 的 Rust。
- `embedded_test` 按 Syn 节点原始 byte span 扣分（支持 `#[test]`、`#[bench]`、`#[tokio::test]` 和已知 cfg 条件），不以 `mod tests` 命名识别。否定和嵌套 `all` / `any` / `not`、注入 `cfg` 的 `cfg_attr` 被解释为 normal / test 两个上下文；其它 target、feature、定制 cfg 谓词是静态可能值，不根据当前 OS、`default` features 或 Rust 编译器版本裁剪。`all(test, target_os = "linux")` 是有条件的 test-only，`any(test, feature = "benchmarks")` 可能进入正常构建，保留且注明条件；`cfg_attr(test, derive(Debug))` 不是 test-only。静态已知 normal/test 均不启用的区域记 `inactive_cfg`。未求解 feature/target 谓词之间的相关性或 Cargo feature 可满足性。
- 宏调用不展开（`opaque_macro_invocations`），只度量调用所在的原始源码。无法判断的 cfg、`cfg_if!` 中的分支、Syn 保留的 verbatim 语法或无法解析的 Rust 会记入逐路径 `notes`；影响生产分类的未知不会假作普通生产或测试代码。无法静态连接到目标的 Rust 记 `unknown_rust`，包括悬空模块、非成员之外的裸 Rust 等；无条件存在的资源、构建产物和宏展开代码并不由该数量推断。字面量 `include_str!` / `include_bytes!` 跟随使用位置区分资源。字面量 `include!` 的路径相对调用文件，被包含文件内部的子模块则从该文件所在目录开始解析，再应用内嵌 `mod` 和 `#[path]` 规则；目标没有可用 AST 时记录 `unresolved_source_edge`，不猜测模块归属。动态 `include!` / `concat!` 不展开并标注，不计算 `OUT_DIR` 或运行时下载内容。
- 生成文件需要生成器边界和实际生成标记：`code/anywork/rust/src/frb_generated.rs` 的 FRB 标头，Flutter/Dart 既有生成目录的生成器标头，以及 `code/anywork/l10n.yaml` 的 l10n 输出及标头。Runtime 的系统技能使用 `src/studio/runtime/skill_catalog/system.rs` 的嵌入目录，已核实的组合 prompt、run-export schema 资产及字面量读取资源分别列出，不扣除生产 Rust 中的读取表达式。
- `legacy_migration_rust` / `legacy_migration_resource` 仅用 `xtask/src/runtime_source_baseline/boundaries.rs` 的可审计路径和来源，归属旧版解码、转换或冻结 schema，先剥离 AST 测试，不以 `migration` / `legacy` 单词或目标名整体排除。当前与旧格式共用的模块、接纳与编排留在 `production_rust`（如 `history/upgrade.rs`、`config/document_migration/*`、`studio/startup/storage_layout.rs`），这是一份保守的独占迁移计量，不等于所有迁移耦合成本。跨版本移动边界时，先核对新模块调用方和文档并更新表，再用同一计量工具复跑两端。

## 核对固定基线

```sh
git ls-tree -rl 976654bd9a5c862b944ab5a1d0b90b5df4abb541 -- code/pl-studio-runtime/src |
  awk '$5 ~ /\.rs$/ { files++; bytes += $4 } END { print files, bytes }'
cargo test --locked -p pl-xtask runtime_source_baseline
```

还可对同一来源连续生成两份 JSON 并 `cmp`，逐路径抽查 `cfg(test)`、显式 `#[path]`、生成、资源和旧格式迁移各项。版本间比较同时保留 `raw`、各分类、混合 LOC 和未知项，不把单一生产 LOC 数字用作行为或复杂度证明。
