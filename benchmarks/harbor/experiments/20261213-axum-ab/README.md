# Axum 多模块 Rust 任务的 Codex 与 Anywk 对照

两组使用 DeepSeek Flash、`high` 推理强度和相同题面，均取得有效成绩。以 Codex 为基准，本次 Anywk 的解题时间减少 25.0%，参考费用减少 28.6%。每组仅一次，不能据此推断总体速度、成本或通过率。

[脱敏配对数据](../../reports/2026/20261213070927-dev-a-b-fc406d68.json) · [开发清单](../../../../integrations/harbor/manifests/dev.json) · [运行命令](../../../../integrations/harbor/README.md#axum-多模块-rust-任务的-codex-与-anywk-配对)

| 指标 | Codex CLI 0.172.0 | Anywk 6.93.0 |
| --- | ---: | ---: |
| 官方奖励 | 1 | 1 |
| 解题时间（秒） | 862.549 | 646.612 |
| 验证时间（秒） | 57.386 | 64.941 |
| 整轮时间（秒） | 991.150 | 788.425 |
| 推理次数 | 83 | 66 |
| 输入 token（含缓存） | 9,529,946 | 5,555,181 |
| 缓存命中 token | 9,416,960 | 5,486,336 |
| 未命中输入 token | 112,986 | 68,845 |
| 输入缓存命中率 | 98.81% | 98.76% |
| 输出 token（含推理） | 93,278 | 75,666 |
| 总 token | 9,623,224 | 5,630,847 |
| 参考费用（美元） | 0.202331160 | 0.144370716 |

解题时间取 Harbor 的 `agent_execution`，整轮还包括环境启动、安装、验证和收尾。推理次数取 Codex 的 ATIF 和 Anywk 的原生事件。输入按各次请求累计，命中率按命中量除以总输入。统一使用 [2026-12-12 参考费率](../../pricing/reference-rates.json)，每百万 token 的未命中输入、命中输入、输出依次为 0.30、0.006、1.20 美元。费用由用量折算，两组均无实际扣款数据。Anywk 单独上报的 Standard 费用为 0.072185358 美元，Codex 未提供同口径数据。

## 验证与工具使用

[官方任务](https://github.com/laude-institute/harbor-datasets/tree/61366953049fd63a7dff54f67193bf39f5d1cde6/datasets/swebench_multilingual/tokio-rs__axum-1730) 来自 `swebench_multilingual@1.0`，难度为 hard。工作区含 `axum`、`axum-core`、`axum-extra` 和 `axum-macros` 四个 crate。任务要求让 `MethodRouter` 的 fallback 能使用 `State`。

两组均为 `reward_valid=true`，都通过了 `tests/config.json` 指定的 7 项 `PASS_TO_PASS` 回归测试。`FAIL_TO_PASS` 列表为空。官方脚本注入 `routing::tests::method_router_fallback_with_state` 作为编译检查。两组另有不同的补丁测试被过滤条件选中。

| 项目 | Codex | Anywk |
| --- | ---: | ---: |
| 补丁新增且被执行的测试 | 1 | 2 |
| 验证器实际执行并通过 | 8 / 8 | 9 / 9 |
| 验证器过滤的测试 | 261 | 262 |
| 补丁涉及的已跟踪文件 | 4 | 5 |

Anywk 新增的同名运行测试位于 `routing::tests::fallback` 子模块，与官方编译检查分开。两组的原始通过数量受各自补丁影响，应以官方奖励和共同的 7 项回归测试比较。

- Anywk 自动启动 rust-analyzer，启动后约 13.33 秒完成首批工作区索引，整个会话收到 9 次索引结束事件。模型没有调用 `api` 或 LSP 工具，服务也没有收到语义查询。服务在 `exit` 后约 1.48 秒正常退出，Anywk 退出码为 0，关闭状态为 `clean`。Codex 轨迹中也没有调用 rust-analyzer 的命令。
- 两组都没有发生上下文压缩。Anywk 的 66 次推理使用同一版提示，第一次之后有 65 次上下文追加。缓存命中率比 Codex 低约 0.054 个百分点，累计输入少 41.71%，未命中输入少 44,141 token。费用下降伴随输入和输出量下降。
- Codex 的 ATIF 记录 110 次工具调用。Anywk 的 115 次含 65 次 `run_code` 和 50 次内层 `exec`，其中共 5 次标为失败。两种轨迹对嵌套调用的计数不同。

[此前的 LSP 定向实验](../20261213-api-rust-lsp/README.md) 额外要求先检查语言服务，单独记录。此处两组均只加开发基准的 1800 秒时限提示。单次观察无法估计自然采用率，也无法把耗时或费用差异归因于工具加载机制。

## 复核条件

- [Harbor 版本](https://github.com/laude-institute/harbor/tree/06d0e86a8cfbac213548e0caec533afc5d81ff31) 固定，运行 `dev` 并显式指定该题，报告标为 `subset`。A 先于 B，每组一个全新容器，各 4 核、8 GiB，未追加模型步数或输出上限。配对计划不重跑。早先一次环境安装因 rustup 缺少组件中止，未发起推理。补齐两侧工具后重新冻结了完整配对计划。
- Codex 使用 Responses，开始时 WebSocket 遇到 HTTP 405，出现四次重连提示后切到 HTTP，这部分等待计入解题时间。Anywk 使用 [`f75378803`](https://github.com/ZR233/anywork/commit/f75378803e1ba4daf3c05e7334bb610e3c64e817) 的 Linux x86_64 本地调试构建，已剥离符号并随附匹配的 glibc 加载器。原生 DeepSeek 路由使用 `mode.auto`，保留默认委派策略。两侧系统提示、接口及构建模式存在差异。
- 云端环境使用官方 Dockerfile 指定的预构建基础镜像，工作区起点为 `b4204e223dc96df3d51fc8893f32d37b66be7005`。在两组的安装阶段加入 Rust 1.85.1 对应的 rust-src 和 rust-analyzer、ripgrep 15.2.0、uv 0.7.13 及公共 CA，先以 `cargo metadata --all-features --locked` 预取依赖。解题时设置 `CARGO_NET_OFFLINE=true`，独立网络仅转发模型服务。验证时恢复网络，运行原始 `tests/test.sh`。工具安装和网络限制由运行环境提供。
- 两组均提供 `rust-analyzer` 命令和 `.anywork/lsp/ra.toml`。Anywk 通过该配置在 Cargo 项目中启动服务，stdio 转发器记录索引与请求元数据。关闭保存检查、构建脚本和过程宏，涉及这些特性的语义结果可能不完整。

<details>
<summary>输入与补丁的 SHA-256</summary>

| 项目 | 摘要 |
| --- | --- |
| 计划 | `cd88daf3cc400a8a8fdf03d2361cb922d9e1a7a22caa51051df51e489083fa50` |
| 基础镜像 | `67c573f22265133e0eba6f3f3119330674c494a109ea9eb77e4c37d2c1f2e3ae` |
| 两组实际题面 | `0c0cb713d62b1f052e6c5616c362ae572178cae725459e6199428b3f8e71e8b1` |
| 官方验证脚本 | `7bb86cba8341a4c252f5893145dc22fd7408b2ad4e9d594b252bf503da5cdd10` |
| 官方验证配置 | `cbdd7ecf4ad088f20ad82fb602221578a75e3cd03704f5a3dec20d7a6decfdb8` |
| Codex 二进制 | `ad83b94c093f0cdd8176a6bc8005a461bdf23a759863e157d40f562b8a9d664d` |
| Anywk 二进制 | `3e8ec9ff4e1f2d5ffdc9970ad0f4273e19b6da2b06480d6c09045f5dc08c8c34` |
| Codex 工作区 git diff | `213ea3b3c154c0a3117510cc2e47365dbb199a1a7fa59191b5909ced652c7406` |
| Anywk 工作区 git diff | `5db8f2ff1336de298f40ca4f29030acd3b80c199052fc20d176419471e14b8e3` |

</details>
