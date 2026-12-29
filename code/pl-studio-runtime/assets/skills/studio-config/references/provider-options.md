# Provider-specific models and request options

The built-in OpenAI template recommends `gpt-6.2-sol` with `medium` effort for new
selections. `gpt-6.3-astra`, `gpt-6.2-astra` and `gpt-6.2-sol` default to `medium` and support
`low`, `medium`, `high`, `xhigh` and `max`; `none` and `minimal` are not supported.
Their automatic compaction threshold follows the current model catalog. Use the account's
model settings to override that threshold; restoring automatic mode uses the
current catalog default. These recommendations do not replace saved routes, Thread model
selections or explicit compaction overrides.

The built-in Google Gemini templates use native Gemini REST (`protocol = "gemini"`,
wire API `gemini_generate_content`, credential header `x-goog-api-key`) and recommend
`gemini-4-hydrogen` (`high` effort, 1M unified context, `512,000` default automatic compaction
threshold, image/PDF/text inline input).
The bundled catalog includes the Gemini 4 series: `gemini-4-hydrogen` and `gemini-4-neon`
(default `high`; support `low`, `medium`, `high`, `xhigh`), plus
`gemini-4-carbon` (default `medium`; support `low`, `medium`, `high`). All three models default
to a `512,000`-token automatic compaction threshold (overridable per account/model up to 90% of
the 1M context window, i.e. `943,718`). None of the Gemini 4 models support `minimal`, and
official Google endpoints use implicit prefix caching:

- `vertex-ai`: Google Cloud Vertex AI Gemini (`base_url = "https://aiplatform.googleapis.com/v1/publishers/google"`,
  `bearer_token_env = "GCP_API_KEY"`, catalog `"vertex-ai"`). Vertex AI API Keys do not
  expose publisher `/models` listing, so online discovery is disabled for this template.
- `gemini`: Google Gemini Developer API / AI Studio (`base_url = "https://generativelanguage.googleapis.com/v1beta"`,
  `bearer_token_env = "GEMINI_API_KEY"`, catalog `"gemini"`). Supports paginated `/models`
  online discovery (`pageSize=1000`, `pageToken`).

## MiMo and saved unavailable routes

MiMo API and Token Plan templates retain protocol support and online model
discovery, but have no bundled recommended model. Refresh the account's model
list or manually add a currently supported exact model ID, then explicitly
select a valid route.

Removing a retired bundled model does not delete saved account routes, manual
definitions, conversations or billing snapshots. A saved route whose model is
no longer in the effective catalog remains identifiable but unavailable for
execution; select a valid model explicitly. The application does not silently
replace it with a successor. A separately configured manual model or a model
reported by current online discovery follows the ordinary catalog rules;
its presence alone does not prove the provider will accept a request.

## MiniMax 账号模板

在模型账号设置中，按 Key 的地区和计费方式选择模板。四个模板共用
`protocol = "minimax"`、HTTP Chat Completions 和官方模型列表。
`bearer_token_env` 是不在设置中保存 Key 时可选的环境变量名：

| 模板 | `base_url` | `bearer_token_env` | 账号用量 |
| --- | --- | --- | --- |
| `minimax` | `https://api.minimax.io/v1` | `MINIMAX_API_KEY` | 按量余额 |
| `minimax-cn` | `https://api.minimax.cn/v1` | `MINIMAX_CN_API_KEY` | 按量余额 |
| `minimax-m-plan` | `https://api.minimax.io/v1` | `MINIMAX_M_PLAN_API_KEY` | 订阅额度 |
| `minimax-cn-m-plan` | `https://api.minimax.cn/v1` | `MINIMAX_CN_M_PLAN_API_KEY` | 订阅额度 |

按量使用开放平台普通 API Key，M Plan 或仍有效的 Token Plan 使用订阅 Key；不能互换。
保存后可刷新账号的模型列表与用量。M Plan 显示 API 实际返回的额度窗口；默认不按请求
估算费用。仅显式选用 `metered` 才根据参考价做本地估算，不改变 Key、额度刷新或供应商扣费。
四个模板中，`MiniMax-M4` 和 `MiniMax-M3.1-Flash` 的默认自动压缩阈值分别为
735,808 和 473,664 token。Anywork 按普通请求的内置输出预算另留 2,048 token
计算该默认值，不代表供应商的硬容量。可用
`[models.accounts.<id>.catalog.models."<型号>"]` 中的 `auto_compact_limit` 设置阈值，
在安全上限内可高于默认值；移除覆盖即恢复默认。
默认推理强度为 `max`，也可选 `low`、`medium`、`high`、`xhigh`。
聊天可发送图片和视频，官方端点支持原生视频上传；将 URL 改为自定义网关不会继承
原生上传或用量查询。不需要配置单独的文件服务或通用文档上传。

## Gemini 请求限制

Gemini 当前使用单候选、单次输出最多 65,536 个词元的 HTTP 流式接口。原生正文配置和参数映射中的
`generationConfig.candidateCount`（或 `generation_config.candidate_count`）只能为 `1`，
`maxOutputTokens`／`max_output_tokens` 不得超过 `65536`；配置超限时直接报错，不截小后发送。
尚未实现自动多跳续接，不能在固定正文中设置 `continuationToken`／`continuation_token`。
系统指令通过统一 `SystemPrompt` 生成，固定正文和参数映射不得注入 `systemInstruction`／`system_instruction`。
这些限制在实际发送前检查；它们不是新增的 TOML 根字段。

完整绑定采用 `gemini_generate_content` 的 `use_parameters_json_schema = true`。
不支持将完整 JSON Schema 切换到旧 `parameters` Schema 接口；该选项设为 `false` 会明确报错。
工具历史中的参数须为 JSON 对象，不对非法参数自动补包或修复。
内置 Gemini 4 使用上述思考级别，不声明上游已忽略的温度调节能力。在线目录仅报告生成方法时，
已知模型沿用核实过的媒体限制，未知模型按最低文本绑定处理，不自动开启图片／文件输入。

A compatible Responses model can declare `input_modalities = ["text", "file"]`,
`supports_parallel_tool_calls = true`, and `capabilities.web_search = true`.
Use `capabilities.input` only when you need to constrain sources or MIME types.
Document handling depends on the endpoint. The GLM Coding Plan Responses route accepts PDFs,
and DeepSeek Flash accepts uploaded text and PDFs by file ID. Parallel tool calling is
configured in `supports_parallel_tool_calls` across manual, online and bundled models.

## Prompt cache hints for compatible Responses endpoints

With default capabilities, `open_ai` and `open_ai_compatible` accounts send
`prompt_cache_key` on Responses HTTP and WebSocket requests, including custom
base URLs and accounts without a template. Chat Completions omits this field.
Other providers keep their own defaults.

If a gateway rejects the field, disable it on that account. Replace `gateway`
with the account ID and preserve any other required capabilities, since
`source = "explicit"` replaces the complete set of defaults.

```toml
[models.accounts.gateway.capabilities]
source = "explicit"

[models.accounts.gateway.capabilities.prompt_cache]
dialect = "none"
```

Existing explicit declarations keep their settings. To send the key under
an explicit declaration, set `dialect = "open_ai_prompt_cache_key"`.
An omitted dialect, `none`, or `implicit_prefix` sends no explicit key.
The server may still cache matching prefixes.

Conversation and compaction share one stable cache scope across retries and
restarts. Ordinary delegation and excerpt handoffs start independent scopes.
A full conversation fork can inherit its source scope. Account, deployment,
model and wire protocol still partition keys. Title generation and tool review
use separate purposes on the actual thread. Do not put `prompt_cache_key` into a model's fixed request body
or parameter wire: conflicts with the runtime-owned field fail before network I/O.
Keys cannot replace matching prompt prefixes or isolate permissions and history.

Save through the existing main-settings flow. Subsequent model admission resolves
the current account capabilities; an already prepared request remains frozen.
Verify the actual Responses request and reported cache read/write usage. A saved
capability or a present key does not prove a cache hit or lower cost.

The built-in `mode.auto` route is required. A route contains `account_id`, `model_id`
and optional `effort`, which must be supported by that model. Omit it to resolve the active
model catalog default when the model is bound. Custom Modes inherit
`mode.auto` unless their full ID has an explicit route. Existing Threads retain
their own route; changing these defaults does not replace their frozen selection.

`[models.routes.<system-child-id>]` optionally overrides a declared built-in child
Agent's route. Omission inherits the complete `mode.auto` route; an invalid
explicit route does not fall back. Root Agent identities are not child routes.
`disabled_system_agents = ["<child-id>"]` is a root-level array, default `[]`; get
actual child IDs from the current catalog instead of inventing them.
