# 本地供应商模拟服务

所有命令从仓库根目录运行。服务只绑定 IPv4 回环地址，默认由操作系统分配端口。使用隔离的测试配置和样本凭据。无需真实账号，也不会访问供应商。

## 选择入口

| 想验证的行为 | 启动入口 | 验收依据 |
| --- | --- | --- |
| 项目内置账号、模型和协议能否实际调用 | `pl-model` 的 `provider_fixture` 示例 | 生产客户端完成模型发现、生成、工具往返或错误分类 |
| 多轮流程、工具结果、暂停和恢复 | `FixtureServer::start` 或 `--scenario` | 逐步匹配请求，消费所有必需步骤，结束时验证 |
| 供应商返回过的特殊错误或损坏的数据 | `--case-file` 或 `fault::Scenario::from_json` | 检查真实客户端的告警、重试、最终结果和副作用 |

### 启动全部内置供应商

```sh
cargo run --locked -p pl-model --example provider_fixture
```

启动后终端会打印本地测试凭据和每个账号模板的地址、模型 ID。将测试账号的 API 地址和凭据设置为对应行的值，保留该模板的协议与模型配置。按 Ctrl+C 停止。需要固定端口时在命令末尾追加 `-- 19321`。

[目录装配](../pl-model/tests/support/provider_inventory.rs)读取项目的账号模板、模型声明和服务能力。仅在线发现的空目录使用明确标记的测试模型。自定义兼容端点可通过 `Provider::new` 和 `Model::new` 指定自己的模型及传输方式。生产客户端与模拟端共享 [OpenAI 兼容协议](../model-protocols/pl-model-openai-schema/src/lib.rs)和 [Gemini 协议](../model-protocols/pl-model-gemini-schema/src/lib.rs)的 serde 数据类型。两个协议包只依赖 serde 和 serde_json。

- 新增通用字段时，在对应协议包定义一次。各端的必填项或扩展不同，可以仅共享嵌套消息，保留各端的外层结构。
- 模拟端独立检查鉴权、模型能力、字段组合、工具顺序与续接状态。生产端独立决定请求投影、错误分类、重试、计费和告警。
- 回归样本应保留脱敏后的原始请求或帧。对端返回畸形数据时，用 `--case-file` 直接回放，避免经过同一套 serde 编解码后掩盖问题。

`Behavior::Text`、`ToolRoundTrip` 和 `ProviderError` 分别驱动文本、工具往返和供应商错误案例。通过 `ProviderServer::shutdown` 取得报告，再调用 `verify()`。报告区分主动注入的错误与真实违规。只记录已注册的供应商、模型、操作和状态。超过 4096 条的记录会被淘汰，验证会指出证据缺失。

### 编写有顺序的场景

```rust
use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step, responses_text};

let steps = vec![Step::prompt(
    Protocol::ResponsesHttp,
    "hello",
    0,
    Reply::Sse(responses_text("ready", "response-1", "fixture-model")),
)];
let server = FixtureServer::start(steps).await?;
// 将真实客户端接到 server.base_url()，发起请求并验证客户端结果。
server.finish().await?;
```

`Step::prompt` 校验当前轮次和最后一条用户输入。需要核对所有字段时用 `Step::exact`，数组顺序有意义。精确匹配失败会在报告中给出首个不一致字段的 JSON Pointer 和两边的类型。普通脚本允许兼容账号后台查询空模型目录，声明 `Step::models` 后目录请求也必须符合脚本。

`ReplyStage` 可在流中设定明确的暂停位置。等待 `wait_reached()`，验证中间状态，再调用 `release()`。同一场景的选择、推进与记录在同一把锁内完成。需要独立顺序的并行会话应分别启动服务实例。

正常验收使用 `finish()`。需要检查拒绝原因时使用 `shutdown()` 取得报告并检查 `verify()` 的结果。重试成功不会清除之前的拒绝。CLI 的 `--status-file` 提供实时和最终计数。仅在隔离环境中开启 `--requests-file`，其中含脚本匹配所需的请求正文，保存前应确保输入已经脱敏。

### 增加 Bug 回归

参考[故障案例与字段说明](fixtures/regressions/README.md)。先通过原有客户端复现并保留最小失败样本。正常回复使用共享构造，涉及畸形 JSON、SSE 终止和 WebSocket 原始文本的错误保留原始载荷。HTTP 传输分块边界由网络栈决定。异常帧头和保留位由底层 socket 测试验证。

在故障所属的产品层增加断言。限流需要验证等待事件、重试和恢复回执，工具异常需要验证没有重复执行。避免为 Serde 自动保证的字段形状另写镜像断言。

## 维护边界

- `server` 管理监听器、路由和关闭顺序。先取消等待，再等待 HTTP 和已升级连接退出，最后生成报告。
- `transport` 负责请求提取、SSE 分帧、限速、上传和 WebSocket。协议事件顺序由 `protocol` 负责。
- `providers` 处理端点、鉴权、能力和厂商差异。新增协议时更新目录映射，并使用真实客户端加入兼容性测试。
- `scenario` 管理步骤、条件、上下文和证据。产品验收脚本放在 `scenes` 或各自的业务模块。
- `fault` 在监听前编译和校验回放声明。故障脚本只提供环境，恢复策略由产品决定。

```sh
cargo test --locked -p pl-provider-fixture
cargo test --locked -p pl-model --test provider_compatibility
cargo test --locked -p pl-model --test integration provider_faults
cargo test --locked -p any-agent --test integration rate_limited_route_warns_the_thread_and_recovers
```
