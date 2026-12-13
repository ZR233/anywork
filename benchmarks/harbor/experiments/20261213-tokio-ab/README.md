# Tokio-4384 的 Codex 与 Anywk 同模型对照

两组都通过官方两项测试，得分各为 1/1。Codex 解题快 110.788 秒。Anywk 的未命中输入少 30.98%，输出多 4,869 token，统一参考费用高 0.75%。两组各运行一次，不能据此推断整体表现。

[配对报告](../../reports/2026/20261213083557-dev-a-b-39383a62.json) · [脱敏数据](./data.json) · [43 题筛选记录](./selection.json) · [Axum 提示实验](../20261213-capability-notices/README.md)

| 指标 | Codex CLI 0.172.0 | Anywk 6.93.0 |
| --- | ---: | ---: |
| 官方得分 | 1/1 | 1/1 |
| 解题时间（秒） | 180.307 | 291.095 |
| 整轮时间（秒） | 323.461 | 430.030 |
| 推理次数 | 37 | 34 |
| 输入 token | 1,531,766 | 1,286,232 |
| 已缓存输入 | 1,487,872 | 1,255,936 |
| 未命中输入 | 43,894 | 30,296 |
| 缓存命中率 | 97.13% | 97.64% |
| 输出 token | 22,737 | 27,606 |
| 参考费用（美元） | 0.049380 | 0.049752 |

两组在这一次解题中都比[此前的 Axum 实验](../20261213-axum-ab/README.md)用时更短。历史通过率较低的任务在本轮没有拉开得分差距。两个任务的验证范围和运行版本不同，也不能只凭时间判断难度。

## 模型是否使用了语言服务

- Anywk 自动启动 rust-analyzer。启动后约 2.71 秒第一次 `Indexing` 结束时仍有其他进度未完，第二次在 20.12 秒结束。第 5 步前追加 141 字节提示正文。采样覆盖到第 34 步，期间共 5 次索引结束，提示保持一条。34 次推理共用一个提示版本，首次之后的 33 次均为上下文追加。
- Anywk 调用一次 `api`，按 ID 查询 `show_files` 完整声明。运行记录没有 `lsp_query`，语言服务也未收到语义请求。CLI 和语言服务退出码均为 0，关闭状态为 `clean`。通知按预期投递，尚未观察到模型自然采用语义查询。
- Codex 执行的命令中未提及 rust-analyzer。启动时遇到 HTTP 405，记录到 4 次 WebSocket 重连错误，之后转为 HTTP。这段等待计入解题时间。两组均未发生上下文压缩。

## 为什么选这个任务

Harbor 的 `swebench_multilingual@1.0` 里，这 43 个 Rust 任务都标为 `hard`。为找出更有区分度的题目，按任务 ID 对齐 [SWE-bench 公开的逐题结果](https://github.com/SWE-bench/experiments/tree/40f164d5b8f1d249bf95a6df8b74b577fd8e519d/evaluation/multilingual)，取覆盖全部 300 题的 12 份记录，省略仅有 297 和 264 题的两份。按 `resolved` 计数，4 题为 0/12。其中 Tokio-4384 涉及网络类型、I/O 驱动和共享状态，适合观察 Rust 跨模块导航。旧题 Axum-1730 为 4/12。

这些记录来自不同模型与运行条件，也未必使用相同版本的验证器。Harbor 于 2026 年 3 月[单独修订过该题验证脚本](https://github.com/laude-institute/harbor-datasets/commit/19fb29e2b4d1e24615f620541b1a91461c00f5c5)。历史通过数仅用于筛选，不能直接比较本文两次模型运行或证明当前版本一定更难。

## 验证器与实验条件

- 使用 [Harbor 官方题包](https://github.com/laude-institute/harbor-datasets/tree/19fb29e2b4d1e24615f620541b1a91461c00f5c5/datasets/swebench_multilingual/tokio-rs__tokio-4384)，起始提交为 `553cc3b194df875cac8736473e1f01cf3e40a660`。在独立容器中执行原始 `tests/test.sh`。未修改的仓库触发 `E0277`，得分 0。官方参考解通过 `net_types_unwind` 的两项测试，得分 1。该题没有额外的 `PASS_TO_PASS` 条目。评分只覆盖官方指定目标。
- 两个正式样本各用新容器。使用 [Harbor](https://github.com/laude-institute/harbor/tree/06d0e86a8cfbac213548e0caec533afc5d81ff31) 的项目 `dev` 清单显式指定单题，报告标记为 `subset`。每侧 4 核、8 GiB，解题限时 1800 秒，先 A 后 B，各 1 次，不重试。题面只增加统一的时间提示，未指定工具使用方式。
- 采用官方 Dockerfile 指定的预构建镜像。在安装阶段为双方加入 Rust 1.85.1 对应的 rust-src 和 rust-analyzer、ripgrep 15.2.0、uv 0.7.13 与公共 CA。原镜像中的未跟踪 `Cargo.lock` 不能直接通过 `cargo metadata --all-features --locked`。按验证脚本的版本要求将 `proptest` 从 1.9.0 调整为 1.6.0，再冻结同一份锁文件，预取依赖。解题阶段设置 `CARGO_NET_OFFLINE=true`，仅转发模型服务。验证阶段恢复网络。安装与网络策略由这次运行的环境提供。
- 使用 DeepSeek Flash 和 `high` 推理强度。Codex CLI 0.172.0 使用 Responses。Anywk 6.93.0 使用 [`6d70e07bd`](https://github.com/ZR233/anywork/commit/6d70e07bd04d0cc3a0cffd7c1253812b37382be2) 的 Linux 调试构建、原生 DeepSeek 路由和 `mode.auto`。两者接口、系统提示和工具执行方式不同。统一参考费用按每百万 token 未命中输入 0.30 美元、已缓存输入 0.006 美元、输出 1.20 美元折算，实际账单未知。
