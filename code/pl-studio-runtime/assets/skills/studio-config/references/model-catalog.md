# Model catalog and enablement

## 模型目录与账号补充资料

每个账号的 `catalog.bundled` 可绑定一个内置目录。未绑定时省略该字段，仍保留 `[models.accounts.<id>.catalog]`。`catalog.models` 以区分大小写的完整型号为键。含点、斜杠的型号须加引号。只填写需要覆盖的字段。

以下示例给代理已公布的型号补充官方参考和账号合同价格。省略 `reference` 时只在本账号绑定的内置目录中精确匹配同名型号。引用只提供标准价格和选模资料，调用仍使用代理的型号、协议和能力。金额为示例，每百万词元计价。

```toml
[models.accounts.gateway.catalog.models."fast-gemini"]
reference = { catalog = "gemini", model_id = "gemini-4-hydrogen" }

[models.accounts.gateway.catalog.models."fast-gemini".pricing]
kind = "rates"
currency = "USD"
[[models.accounts.gateway.catalog.models."fast-gemini".pricing.tiers]]
inputFrom = 0
outputFrom = 0
inputPerMtok = "0.20"
outputPerMtok = "0.80"
```

`pricing` 保存该账号的单价，优先于同一型号的在线报价。自动推断为按量计费，或显式设置 `billing_policy = { kind = "metered", tariff = { kind = "unknown" } }` 时，实际费用采用该型号的单价。若已明确指定账号费率、订阅、不计费或未知策略，仍按账号策略处理。

仅补资料不会新增成员。要在没有在线声明时也能选用该型号，显式添加手填项。省略 `protocol` 时沿用账号目录默认协议，可使用 `responses`、`chatCompletions` 或 `geminiGenerateContent`。连接选择使用 `connection`，仅填写当前模型支持的 `http` 或 `web_socket`。

```toml
[models.accounts.gateway.catalog.models."my-model"]
manual = true
display_name = "文档模型"
max_context_window = 128000
max_output_tokens = 4096
protocol = { api = "responses" }
```

如果服务支持思考强度但未公布候选，可以在上面的型号表中填写 `parameters`。只有对应服务确认支持时才使用这些示例值。省略 `wire` 时，供应商适配器按实际调用协议写入原字符串。例如 DeepSeek 使用顶层 `reasoning_effort`，OpenAI Responses 使用 `reasoning.effort`。Gemini 在线目录中的 `thinking = true` 只说明支持思考，不会生成强度候选。设置 `parameters` 会替换可调参数，在线服务档位仍由供应商控制。

```toml
parameters = [{ name = "effort", candidates = ["low", "Ultra-vNext"], default = "Ultra-vNext" }]
capabilities = { reasoning = true }
```

重新加载配置并刷新目录，核对成员来源、标准价格和账号价格。仅补价格时来源应保持不变。删除对应字段即可恢复继承。思考强度和服务档位按目录给出的字符串原样选择，保留大小写。不要复制其他型号的候选值。

## Native account enablement

In `<studio-home>/config.toml`, add `enabled = false` to the existing Native
account table (omitting the field is equivalent to `true`):

```toml
# Inside the existing [models.accounts.gateway] table:
enabled = false
```

Prefer the account switch in Settings, or reload main settings after a file edit.
The account and its models remain editable. New model requests from both new and
existing sessions are rejected locally; requests already sent are not cancelled.
Saved routes and the default choice remain selected but unavailable. Set `enabled`
to `true` or remove it to re-enable the account without reselecting its routes.
The account switch neither changes model switches nor removes credentials.
Verify the disabled account is absent from model selection and a saved session
route works again after re-enabling it (if its model is still eligible).

Set `enabled` inside `[models.accounts.<id>.catalog.models."<model-id>"]`.
An absent key uses automatic enablement. Models in the latest successful online
inventory and independent manual models are enabled by default. A bundled ID
missing from that inventory is disabled by default, including after a successful
empty list. Before any successful inventory, bundled models default to enabled.
A failed refresh keeps the last successful inventory. To force-enable a bundled
model, turn it on in the account's model list or set `enabled = true` in
this table. Set `enabled = false` to disable it. Removing `enabled` restores
automatic enablement. Model availability still requires valid capabilities and
credentials. These defaults and overrides do not bypass the
[ChatGPT subscription catalog requirement](native-accounts.md#chatgpt-subscription-sign-in).

`auto_compact_limit` in the same model table accepts positive
integer thresholds up to 90% of the known maximum context (inclusive, rounded down). Removing the key restores the current automatic value across all protocols (Gemini, OpenAI, and compatible endpoints). For bundled models and members matching an account’s bundled catalog ID, the automatic default takes 90% of the provider’s `context_window` (or `max_context_window` if absent) and caps it at `auto_compact_token_limit` when supplied. For online models without a bundled counterpart and unbundled manual models, an omitted `auto_compact_token_limit` defaults to `min(256000, floor(window * 90%))` when context is declared (or stays disabled if 90% floors to `0`) and `256000` when context is unknown, without writing the fallback into `config.toml`; an explicit `auto_compact_token_limit` is still honored (capped at 90% when context is known). Unknown context and prices can be omitted.
