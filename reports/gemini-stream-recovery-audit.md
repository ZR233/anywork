# Gemini 原生 REST 对照与实验

核对基线为 `a3d8881148d329bbe829db05535c92cb3d8e8f91`。实际账号使用 Gemini Developer API `v1beta` 的 `streamGenerateContent?alt=sse`。Vertex Express 共用编解码器，其端点和鉴权以静态核对及本地测试为据。

| 代码 | 核对的请求或响应字段 | 结论 |
| --- | --- | --- |
| [endpoint.rs](../code/model-protocols/pl-model-gemini/src/endpoint.rs)、[adapter.rs](../code/model-protocols/pl-model-gemini/src/adapter.rs) | Developer API 与 Vertex Express 的路径、`x-goog-api-key`、目录分页参数 | 当前默认路径与地址前缀符合两种接入。Developer API 每页最多 1,000 条，分页传回原 token。 |
| [catalog.rs](../code/model-protocols/pl-model-gemini/src/catalog.rs)、[models.rs](../code/model-protocols/pl-model-gemini/src/models.rs) | `name`、`supportedGenerationMethods`、输入输出上限、Hydrogen 思考档位和默认输出上限 | 目录资源名用于调用，生成方法不推断媒体支持。Hydrogen 的 1,048,576 token 统一上下文、65,536 token 单次输出和四个思考档位与规格一致。 |
| [request.rs](../code/model-protocols/pl-model-gemini/src/request.rs) | 模型 URL、`contents` 的角色与顺序、`systemInstruction`、`inlineData`、`generationConfig` | 实验发送 `thinkingLevel: medium` 与 `includeThoughts: true`。现役附件能力为本地文件内联。单次流式生成的上限按当前能力校验。 |
| [request.rs](../code/model-protocols/pl-model-gemini/src/request.rs)、[codec.rs](../code/model-protocols/pl-model-gemini/src/codec.rs)、[replay.rs](../code/model-protocols/pl-model-wire/src/completion/replay.rs) | `functionDeclarations`、`parametersJsonSchema`、`VALIDATED`、调用 ID、结果顺序和 `thoughtSignature` | 每批结果紧随调用，发送上游 ID（若有）。保留原响应 Parts 及签名，现役客户端只接收完整工具参数。 |
| [sse.rs](../code/model-protocols/pl-model-gemini/src/sse.rs)、[decode.rs](../code/model-protocols/pl-model-runtime/src/stream/decode.rs) | SSE 分帧、正文与思考区分、单候选、完成原因、流尾签名和用量 | 修复默认 `FINISH_REASON_UNSPECIFIED` 被当作永久协议错误的问题。HTTP 读体错误保留原失败及请求 ID，缺少完成帧的正常 EOF 也进入有界恢复。 |
| [sse.rs](../code/model-protocols/pl-model-gemini/src/sse.rs) | `includeThoughts` 与响应 Part 的 `thought: true` | 文本进入思考摘要通道并在分段结束后进入会话历史。原始 Parts 继续用于工具签名回放。 |
| [error.rs](../code/model-protocols/pl-model-gemini/src/error.rs) | Google RPC 错误及等待提示、`promptFeedback.blockReason`、`Candidate.finishReason` 和 `finishMessage` | `ESCALATION`、`MISSING_THOUGHT_SIGNATURE`、`PUP_LIMITED_DISABLED` 分别归为内容拦截、无效请求、授权失败。保留并脱敏供应商结束说明。 |
| [usage.rs](../code/model-protocols/pl-model-gemini/src/usage.rs)、[recovery.rs](../code/model-protocols/pl-model-runtime/src/runtime/invocation/recovery.rs) | 输入、输出、思考、缓存及总量；失败与成功尝试的结算 | 思考计入输出，缓存命中属于输入。已收到的失败用量按原代次保存，重试只发送原始请求。 |

官方依据见 [GenerateContent 响应](https://aistudio.google.com/api-reference/generate-content)、[流式请求](https://aistudio.google.com/api-reference/generate-content/stream-generate-content)、[模型目录](https://aistudio.google.com/api-reference/models/list-models)、[Hydrogen 规格](https://aistudio.google.com/docs/models/gemini-4-hydrogen)、[函数调用](https://aistudio.google.com/docs/function-calling?generate-content=true)、[思考签名](https://aistudio.google.com/docs/thought-signatures?generate-content=true)、[长输出](https://aistudio.google.com/docs/long-decode?generate-content=true)和 [Google RPC 错误](https://google.aip.dev/193)。

长输出续接、Vertex 函数参数增量和供应商内置工具需要额外的协议能力。此次覆盖当前启用的单次流式生成及本地函数调用。价格核对聚焦本次实际 Hydrogen 请求的标准费率，Argon 和 Carbon 的后续费率生效机制未纳入这次验证。

## 真实账号对照

用当前源码构建的 Linux `anywk` 在独立数据目录运行。场景要求模型读取一组服务请求日志，实际创建 Python CLI、单元测试和说明，并验证乱序重试、5xx、429、P95、5 分钟窗口及异常值。主线构建完成了 8 次真实请求，耗时 72,977 毫秒，干净关闭且运行记录、用量和费用完整。独立重跑 6 项测试全部通过，并额外核对报告数值、乱序、坏行和空数据。样本结果为 8 次尝试、7 个请求、2 个失败、1 个恢复。

真实请求没有自然出现截图中的正文读取超时。回归用例让 HTTP 返回 200 并发送部分正文和用量，再截断正文，另覆盖 HTTP 正常关闭但缺少完成帧。修复前因永久协议错误直接失败，修复后恰好重试一次，失败代次保留已收到的用量及传输诊断，最终结果只使用成功代次。结束分类和脱敏说明通过同一公开模型调用入口验证。
