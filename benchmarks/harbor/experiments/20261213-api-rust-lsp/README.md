# Axum 多模块任务中的工具动态加载

**Harbor 官方任务 `tokio-rs__axum-1730` 最终得分 1/1，`reward_valid=true`。** 运行总耗时 736.260 秒。同一会话里，模型先看到 `lsp_status`，索引结束后回查得到三项工具。查引用命中了 5 个文件中的 10 处位置。

验证器注入的 `method_router_fallback_with_state` 是编译检查。修复输出上限前的候选代码在此处编译失败，最后一轮通过。验证器还运行了 8 项测试，全部通过，另有 263 项被过滤。其中 7 项来自任务的 `PASS_TO_PASS` 列表，另 1 项由模型的候选补丁新增。任务 `FAIL_TO_PASS` 列表为空。这个结果只代表该任务的官方验证范围。

选取 `swebench_multilingual@1.0` 的一个 hard 级 Rust 调试任务。工作区含 `axum`、`axum-core`、`axum-extra`、`axum-macros` 四个 crate。题目要求改善依赖 `State` 的 `MethodRouter` 回退处理。计分只覆盖这个任务，提示中明确要求先查语言服务。没有进行无提示对照，结果不能外推到整个数据集，也不能据此估算工具自然采用率。

[完整指标、时间点和输入哈希](data.json) · [最终计分版本](https://github.com/ZR233/anywork/commit/f75378803e1ba4daf3c05e7334bb610e3c64e817) · [输出上限修复前](https://github.com/ZR233/anywork/commit/560d9bb96d4d018044c0ca52ffcb253cc516c95b)

## 真实模型运行

两轮均在全新容器中运行，使用 `anywk 6.93.0`、`deepseek-flash`、`mode.auto` 和 high 推理强度，关闭子代理。原题后追加相同的通用操作要求，原文见 `harborTrial.agentInput`。每轮只尝试一次，推理上限均为 160。两轮使用同一题，不能当作两个独立样本。

先在 `560d9bb96` 验证关闭修复，再针对实际发现的 `maxResults` 超限问题做定向重放。修正上限并同步主线 `idle_ms` 变更后，指定 `f75378803` 做最后一轮完整计分。数据中 `harborTrial` 对应最终轮，`preLimitTrial` 保留上限修复前的完整记录。

| 指标 | 最终版本 `f75378803` | 修复上限前 `560d9bb96` |
| --- | ---: | ---: |
| 官方验证器 | 1/1 | 0/1 |
| 推理次数 / 上限 | 77 / 160 | 79 / 160 |
| 解题 / 验证 / 整轮耗时（秒） | 608.291 / 59.780 / 736.260 | 721.643 / 39.045 / 848.820 |
| 输入 / 命中缓存的输入 token | 7,452,915 / 7,384,704 | 6,533,367 / 6,473,856 |
| 输入缓存命中率 | 99.08% | 99.09% |
| 输出 token | 79,109 | 71,032 |
| 仓库参考费率估算（美元） | 0.159702324 | 0.141934836 |
| `api` / `lsp_status` / `lsp_query` 调用 | 2 / 1 / 2 | 6 / 2 / 3 |
| `run_code` / 内部 `exec` 调用 | 65 / 46 | 76 / 55 |
| 提示版本数 / 上下文追加次数 | 1 / 76 | 1 / 78 |
| 压缩次数 | 0 | 0 |
| LSP 收到 `exit` 至进程退出（毫秒） | 2,664 | 3,664 |
| CLI 退出码 / 关闭状态 | 0 / clean | 0 / clean |

缓存命中率用命中缓存的输入 token 除以总输入 token。命中率还受模型服务、已有前缀长度和其他上下文影响。费用按仓库参考费率估算，未对账。两轮的模型行为和代码版本都有差异，不能将结果变化归因于某一项修复。

### 最终版本的会话记录

- 从第一条原生事件计时，2.271 秒时 `api({"group":"lsp"})` 只返回 `lsp_status`。从语言协议 `initialized` 计时，前两轮索引分别在 1.566 和 19.789 秒结束。
- 模型先通过命令行查看代码。203.189 秒时，`lsp_status` 回执为 `ready / idle`。219.604 秒时，同一会话再次查询 `lsp` 分组，已能看到 `lsp_query`、`lsp_capabilities` 和 `lsp_status`。这个时间点取决于模型何时回查，不能用来衡量目录更新耗时。
- 模型在 `axum/src/routing/mod.rs:398:12` 查引用，`maxResults=30`，返回 5 个文件中的 10 处位置。`tool_called` 和 `tool_completed` 事件分别出现在第 221.360 和 229.351 秒，相隔 7.991 秒。转发器测得语言服务请求到响应约 7.918 秒。
- `apiAndLspReceipts` 中的 `msSinceFirstEvent` 指 `completion` 事件的导出时间。上面这次查询直到第 259.820 秒才导出该事件，期间有另一轮推理在进行。为区分两者，最终轮还记录了调用与完成的生命周期事件时间。
- 后续还记录到五次索引结束。第 418.433 秒，模型对 `axum/src/routing/method_routing.rs` 调用 `diagnostics`，结果为 0 条。这次读取已有诊断，因此两次 `lsp_query` 中只有查引用产生一条新的语义请求。关闭了保存检查，空诊断不能证明编译或测试通过。
- 7 轮索引期间，77 次推理的 `promptGeneration` 一直为 1，初次之后 76 次都标为 `contextAppended`。没有观察到由目录更新引起的提示前缀重建。
- 语言服务收到 `exit` 后用了 2.664 秒退出，超过原本两秒的等待时间。CLI 退出码为 0，关闭状态为 `clean`，导出校验通过。

### 输出上限修复前的会话记录

Harbor 标记 `reward_valid=true`。官方测试在 `axum/src/routing/tests/mod.rs:812:19` 遇到编译错误 `E0277`，模型的候选代码未满足带状态的 `MethodRouter` 作为 `Handler` 使用时的约束。

- 从第一条原生事件计时，1.808 秒时 `api({"group":"lsp"})` 只看到 `lsp_status`。3.700 秒时状态是 `ready / indexing`。同一步里模型把 `query` 和 `full=true` 混用，得到一次 `invalid_argument`，这次失败计入六次 `api` 调用。完整声明需要使用 `ids`。
- 5.016 秒时，模型用 `api({"query":"lsp"})` 得到三个签名。这个时间包含模型思考和请求往返。按语言协议记录，从 `initialized` 起 13.727 秒才完成第二轮索引。后续编辑又触发了四轮索引。
- 最后一次索引结束后，模型调用 `lsp_capabilities`，随后三次 `lsp_query` 均有结果。语言服务分别收到两次 `textDocument/references` 和一次 `textDocument/definition`。

| 请求位置 | 操作 | 结果 |
| --- | --- | --- |
| `axum/src/routing/method_routing.rs:735:12` | 查引用 | 3 处，1 个文件 |
| `axum/src/routing/mod.rs:405:61` | 查定义 | 同文件 `404:44` |
| `axum/src/routing/mod.rs:613:6` | 查引用 | 52 处，2 个文件，触发下文的输出上限修复 |

服务收到 `exit` 后 3.664 秒才退出，进程退出码为 0。CLI 正常完成，关闭状态为 `clean`，导出校验通过。这里的 `trackedDiffSha256` 是已跟踪文件 `git diff` 的哈希。官方验证在任务工作区上运行，不依赖该哈希。

## 复测输出上限

修复前的轮次请求最多展示 20 处引用，工具却返回了 52 处，所有位置都进入了上下文。在未修改的任务源码上，用相同参数和同一版 rust-analyzer 分别重放 `560d9bb96` 与[修复后的版本](https://github.com/ZR233/anywork/commit/af9530a26f45e69e92246878046b8902fb7b887b)。这里使用脚本驱动，不计入 Harbor 分数。

| 版本 | 匹配 / 文件 | 展示 | 省略 | JSON 回执字节 |
| --- | ---: | ---: | ---: | ---: |
| `560d9bb96` | 52 / 2 | 52 | 0 | 2,359 |
| `af9530a26` | 52 / 2 | 20 | 32 | 990 |

这次重放的 JSON 回执缩小了 58.0%。修复后保留匹配总数、涉及文件数和省略说明。未根据这个比例推算 token 或整轮费用。

## 在同一会话检查 LSP 生命周期

这部分在 `560d9bb96` 上用本地脚本按预定顺序发送 Chat Completions 工具调用。实际执行的是构建出的 `anywk`、任务镜像里的四个 Rust crate 和真实 rust-analyzer。脚本不参与计分。转发进程记录方法、时间、进度阶段、请求编号及响应大小，不保存源码和响应正文。

先延迟启动 rust-analyzer，让第一次目录查询可以确定发生在握手前。收到 `initialized` 后继续查询，观察到两次 `rustAnalyzer/Indexing` 结束，距握手分别为 1.919 秒和 18.709 秒。这里以最后一次结束并进入空闲的状态为准。构建与测试在同一台机器上运行，这些单次耗时不适合作为性能基线。

| 观测点 | `api` 返回的工具 | 回执字节 |
| --- | --- | ---: |
| 握手前 | `lsp_status` | 220 |
| 状态为 `indexing`，握手后 594 毫秒已观察到 | `lsp_status`、`lsp_capabilities`、`lsp_query` | 1,117 |
| 索引完成，同三项按 ID 要求完整声明 | 同上 | 5,447 |
| 关闭唯一服务器，后续步骤刷新后 | `lsp_status` | 220 |

回执按返回文本的 UTF-8 字节数计算。三项签名相比完整声明减少 79.5%，不代表节省了同等比例的计费 token。已经发给模型的请求按原目录处理。握手后 272 毫秒收到的回执仍只有状态项，下一次查询已返回三个工具。手动停止服务器后，在途请求仍可见三项，后续查询已撤下语义工具。时间点取自本地服务收到回执的时刻，包含模型协议往返，无法精确反推出后台安装延迟。

1. 从 `axum/src/routing/mod.rs` 第 125 行、第 58 个 UTF-16 码元查询 `MethodRouter` 的定义，命中 `axum/src/routing/method_routing.rs:516:12`。LSP 请求到响应为 4,318 毫秒。
2. 按 `MethodRouter` 做工作区符号查询，命中同一文件，请求到响应为 5 毫秒。
3. 逐一对比 15 次请求，顶层工具数组和系统消息各只有一个版本。相邻的 14 对请求中，前一个 `messages` 数组均为后一个的完整前缀。

### 重放同一会话中的关键调用

每次把 `api` 当作顶层工具调用，Lua 片段单独传给 `run_code.input`。首次请求时暂缓启动 rust-analyzer，下一次请求进入后再放行，关闭时只停止本次测试启动的服务。

| 阶段 | 请求或 Lua 输入 |
| --- | --- |
| 握手前、握手后和服务器关闭后 | `api({"group":"lsp"})` |
| 检查状态和进度 | `return tools.lsp_status({})` |
| 读取完整约束 | `api({"ids":["lsp_query","lsp_status","lsp_capabilities"],"full":true})` |
| 索引后跨文件定位 | `return tools.lsp_query({languageId="rust",operation="goToDefinition",filePath="axum/src/routing/mod.rs",line=125,character=58})` |
| 检索工作区符号 | `return tools.lsp_query({languageId="rust",operation="workspaceSymbol",query="MethodRouter",maxResults=4})` |

另起同样的会话，完成索引和两项查询后让 CLI 正常结束。语言服务器在 `exit` 后 1,522 毫秒退出，CLI 的关闭阶段共 1,607 毫秒，结果为 `clean`，退出码为 0。

## 复核环境

- [任务目录](https://github.com/laude-institute/harbor-datasets/tree/61366953049fd63a7dff54f67193bf39f5d1cde6/datasets/swebench_multilingual/tokio-rs__axum-1730) 和 [Harbor 版本](https://github.com/laude-institute/harbor/tree/06d0e86a8cfbac213548e0caec533afc5d81ff31) 已固定。用 `cargo build --locked -p pl-studio-cli` 分别构建上表中的两个提交，使用 `integrations/harbor` 的锁定依赖和 `AnyworkInstalledAgent`。
- 用任务 Dockerfile 指定的基础镜像作为预构建环境，工作目录为 `/testbed`。安装 uv 0.7.13、匹配 Rust 1.85.1 的 rust-src 和 rust-analyzer，用 `cargo metadata --all-features --locked` 预取 Cargo 依赖。构建主机的 glibc 新于镜像，本次仅为 CLI 打包配套动态加载器和运行库。题面文件、验证脚本和验证配置哈希见 [数据](data.json)。
- 在 `.anywork/lsp/ra.toml` 登记 rust-analyzer，语言为 `rust`，扩展名为 `rs`，根标记为 `Cargo.toml`。关闭保存检查、构建脚本和过程宏以控制索引成本，可能影响依赖这些功能的语义结果。通过 stdio 转发器启动服务，在执行侧把 `$(rustc --print sysroot)/lib` 加入服务的 `LD_LIBRARY_PATH`。
- 在全新工作区运行计分任务，设置 `CARGO_NET_OFFLINE=true`。解题期间只接入 Docker 内部网络，固定转发到模型服务。验证阶段恢复网络，由原始 `tests/test.sh` 评估。

## 调试记录和计分边界

一次可联网的调试运行拿到了上游补丁，已中止并丢弃，之后的解题全部使用全新容器和隔离网络。另有网络预检失败的启动尝试，均未执行模型。以下两轮有解题轨迹，Harbor 均将成绩标成无效，分开保存。

| 推理上限 | 原始验证器结果 | 为什么排除 |
| --- | --- | --- |
| 48 | 0，候选代码编译失败 | 推理预算耗尽，CLI 关闭异常 |
| 96 | 1，12 项测试通过 | 推理预算耗尽，CLI 关闭异常 |

96 步这轮在同一会话先看到 `lsp_status`，索引空闲后第二次查询看到三项工具。三次语义调用包含一次命中两处引用、一次悬停命中，以及一次空结果。客户端为最后一次查引用重试了四次，所以三次工具调用共发出七个语义请求。96 次请求只使用一代提示，首次之后 95 次均记录为追加上下文。该轮的行为仅用于排查动态加载与关闭问题。

### 根据实测做的调整

- 紧凑签名原来遇到空对象和引用本地枚举的参数会退化成 `null`。现在空对象能显示 `{}`，`lsp_query` 能直接列出支持的操作，复杂嵌套仍按需读取完整声明。
- 默认预取漏掉了可选特性。48 步之后补全依赖并让 Cargo 离线运行。更新静态工具指引和测试提示，告诉模型可以在服务就绪后再查分组。
- 旧观测脚本转发 `exit` 后仍会阻塞读取。修正转发器后，完整索引场景仍能复现关闭异常。单独启动 rust-analyzer，等待索引、查询引用再退出。直接启动两次测得 2,155 毫秒、1,521 毫秒，经转发器启动两次为 1,872 毫秒、1,571 毫秒。四次退出码都是 0，其中一次直接启动的正常退出超过原有两秒。
- 现在只有成功收到 `shutdown` 响应且 `exit` 已排入发送队列时，才给进程最多十秒退出。协议失败和发送 `exit` 的两秒上限不变。超时后仍须终止、等待退出并保留失败信息。之后两轮均将推理上限改为 160，保留 96 步那轮的通用提示。多项条件同时变化，无法把任务结果归因于其中一项。
