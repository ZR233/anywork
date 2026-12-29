# Main configuration

`<studio-home>/config.toml` is UTF-8 TOML with `schema_version = 40`. A missing
file uses in-memory defaults in interactive hosts; `anywk exec` requires an existing
file and fails strictly. An invalid existing file is an error. Use Settings
to create accounts from templates and preserve their provider-specific metadata.
External edits require explicit settings reload; Settings saves validate and write
atomically. A successful save is not proof of provider, usage API or MCP health.

## Desktop diagnostic logging

Desktop diagnostics read the Studio host's startup environment, not the SSH
workspace or an ACP definition's `env`. A valid `ANYWORK_LOG_LEVEL` (`error`,
`warn`, `info`, `debug`, `trace`) takes precedence over `RUST_LOG`; otherwise
`RUST_LOG` accepts tracing EnvFilter directives. The default is `warn`. Restart
the isolated application to apply startup logging changes; settings reload does
not replace its process-wide subscriber.

`pl_studio_runtime::acp_host_call_evidence=trace` records the original Host MCP
domain result with its bound caller and host call ID in the existing log. It is
disabled at the default level. A global `trace` level also enables this target and
may record complete arguments and results, as may protocol-library TRACE logs.
Use payload tracing only for explicitly authorized, disposable synthetic-data
acceptance processes; do not enable it for everyday conversations or upload raw
logs. To select a narrow target, leave `ANYWORK_LOG_LEVEL` unset and use a scoped
`RUST_LOG` directive in that process's launch environment. This is not an ACP/MCP
configuration key, a business result store, a recovery mechanism or a peer ACK.

## Noninteractive CLI execution

`anywk exec "task text"` uses the current directory and the selected Mode's configured
account, model and reasoning effort. `--studio-home` is optional: explicit home,
`ANYWORK_HOME`, then the platform user's `.anywork` directory. `--cwd` overrides
the task directory. All hosts share one runtime lock per home; an occupied home
fails immediately. CLI startup does not automatically connect configured bots or start ACP package update checks.

User configuration must exist and be valid. Startup preserves invalid configuration
and pending startup recovery without resetting it. Saved API keys, environment
references and existing ChatGPT login sessions use the desktop credential loader
and refresh owner. The CLI does not initiate interactive login.
On headless Linux without a system credential service, API accounts can still use
their configured environment references. Accounts that require protected stored
credentials, including ChatGPT sessions, fail explicitly when that service is unavailable.

Use `--account <id> --model <id>` to select a saved account, or `--model` to change
the model within the default account. `--reasoning-effort` explicitly overrides
the chosen model's reasoning level. Task text and `--prompt-file` are mutually
exclusive; `--prompt-file -` reads stdin to EOF.

```sh
anywk exec "Analyze this project"
anywk exec --account benchmark --model vendor/model --prompt-file ./prompt.txt
anywk exec --no-user-config --base-url https://example.com/v1 \
  --api-key-env MY_API_KEY --model vendor/model --api responses "Analyze this project"
```

`--no-user-config` uses built-in settings and a one-run account, without reading
Studio user configuration, saved account credentials, user MCP/Agent/Mode files
or host LSP defaults. It works without `config.toml` and preserves invalid existing
files. The same home still owns runtime data and the exclusive lock. Standard
project/user skill sources remain controlled by the skill options.

Direct parameters require `--no-user-config` and cannot combine with `--account`.
`--provider` is a built-in account template ID. Without it, use `openai-compatible`
and supply `--base-url`. Other templates inherit their official endpoint and
protocol. `--model` is required. Compatible services accept
`--api chat-completions|responses`. `--api-key` and `--api-key-env` are mutually
exclusive; otherwise use the template's credential environment reference.
Compatible services may omit authentication under the native protocol rule.
Temporary accounts and keys are never saved to user configuration or credential
storage, or included in logs and exports.

All relative paths resolve once against the process startup cwd; the task cwd is
passed separately. The CLI does not change HOME/USERPROFILE or initialize Git.
`--prompt-file -` reads UTF-8 from stdin to EOF. Optional `--reasoning-effort` uses
the selected model's native validation; `--mode` defaults to `mode.auto`.
`--max-model-steps` tightens only the root input's budget, not the whole tree.

`--no-default-user-skills` only removes the implicit user source.
`--skill-dir` repeats to append read-only collection roots after configured
`skills.external_dirs`, in argument order; it does not append `.agents/skills` or
grant write permission. Normalized duplicate argument paths keep the first.
Explicitly adding the default user path still enables it as External. Missing or
unreadable explicit directories fail, including later rediscovery. Project,
System, configured External and existing enable/disable/platform rules remain.
These options are process-local: `SkillSearchOptions`, `include_default_user_dir`
and `additional_dirs` are not accepted TOML keys.

Use explicit model catalogs and existing capability settings for an isolated
evaluation profile. Keep unrelated MCP/model-discovery activity disabled and do
not put enabled bots in the evaluation home. CLI diagnostics use stderr; stdout
contains only the final assistant text after shutdown. Optional `--output-dir`
writes a version-4 native run archive (`run.json`, `events.jsonl`, `result.json`
and content-addressed originals). Use a fresh or empty non-symlink directory;
failed export is an explicit failure. Unknown usage and costs are not treated as
zero; the export preserves separate standard and actual pricing completeness.

Native desktop bundles include `bin/anywk` (`bin/anywk.exe` on Windows;
`Contents/Resources/bin/anywk` inside the macOS app). Linux package installation
provides `/usr/bin/anywk`; the Windows user installer offers a PATH task.
Harbor is an optional local Linux consumer, never installed into the project
Docker image or run by CI. Its profile renderer consumes this same native
schema and requires explicit catalogs, environment-only credentials and isolated
homes. Do not invent benchmark-only TOML keys. Frozen history is a separate
validated data snapshot, not an alternative configuration file.

### ACP command-line sessions

Use `anywk acp-options --account <acp-id>` (with optional home/cwd overrides)
to open a real ACP draft, print its declared capabilities/configuration, then
close cleanly without sending a prompt. The existing valid `config.toml` is still
required. ACP accounts come from that home's `acp/<id>.toml`; they are not Native
model accounts. The external agent uses its own existing login, not imported tokens.

ACP startup validates the existing configuration's structure, model catalogs and
account references, but does not require credentials for unused Native routes or
start Native online model discovery. User configuration and protected credentials
use the same loader as the desktop, including migrations and existing ChatGPT
bindings. A broken or missing protected binding fails through that loader.
Missing or invalid account references still fail startup.
For an account with online model discovery, a declared model being temporarily
unavailable (including an authentication-scoped cache no longer matching) does
not block ACP startup. Missing accounts, unknown models in static catalogs and
invalid route parameters still fail. Native Profile declarations follow the same
rule on initial scan and reload; listing a candidate does not certify its credentials.
Native `anywk exec` validates the selected route and credentials, and any later Native Thread
or child selection still resolves the model and validates the selected account
and required capabilities. ACP authentication errors
come from the chosen external agent and are not replaced by a Native fallback.

Use `anywk exec-acp --account <acp-id>` with task text or `--prompt-file <path>` (or `-`
for UTF-8 stdin), and repeated `--config <id=value>` from the actual declarations.
For example, when the server declares those exact IDs:

```sh
anywk exec-acp --studio-home /runs/profile --cwd /workspace/task \
  --account local-agy --config model=gemini-4-hydrogen \
  --config thought_level=high --prompt-file /runs/prompt.txt
```

Settings are applied in argument order and checked again before submission; invalid
or changed selections fail without a model fallback. `--no-default-user-skills` and
`--skill-dir` use the same runtime-only source policy as Native execution. The ACP
commands do not accept Native `--model`, `--mode`, effort/step budgets, temporary provider parameters or Native run exports.
The business session resolves eligible Host MCP permission requests automatically.
If a permission request, structured question or Plan confirmation needs a user
decision, the CLI cancels the interaction and exits with code 3. Output is written
only after clean, drained shutdown. Unpackaged
execution requires the matching `pl-studio-mcp` on PATH, using the existing external
asset source.

Local and SSH ACP instances expose enabled host workspace and skill tools through
`anywork_` names, using the same source and permission owners as ordinary sessions.
LSP uses the actual execution workspace and shared language-service lease. The
external agent's own local tools are not a sandboxed replacement for host tools.
Use the current tool catalog for tool names and argument schemas rather than
copying a call from another session or execution mode.

## Accounts and model routes

This minimal API-account example requires a real credential supplied through the
environment. Do not replace an existing file wholesale with this example:

```toml
schema_version = 40

[models.accounts.deepseek]
template = "deepseek"
protocol = "deep_seek"
name = "DeepSeek"
authentication = "apiKey"
base_url = "https://api.deepseek.com"
bearer_token_env = "DEEPSEEK_API_KEY"

[models.accounts.deepseek.catalog]
bundled = "deepseek"

[mode_model_routes."mode.auto"]
account_id = "deepseek"
model_id = "deepseek-flash"
effort = "high"
```

Account IDs are stable and independent of display names. Account documents require
`name`, `base_url`, `catalog` and `authentication` (`apiKey` or `chatGpt`). Preserve
the template's `protocol` and capability declarations rather than guessing them
from the URL. Optional
`bearer_token_env` names an environment variable; `http_headers` is a string map.
Use the account editor for protocol-specific capabilities, manual model definitions
and connection settings so their typed validation remains visible.

### ChatGPT subscription sign-in

`authentication = "chatGpt"` on the Native `openai` template (`protocol = "open_ai"`)
means OpenAI's official Sign in with ChatGPT (SIWC) for open-source clients. The
account is bound to `base_url = "https://api.openai.com/v1"`: inference uses
Responses over HTTP (`/v1/responses`), and model discovery uses `/v1/models`
without a client-version parameter. There is no Codex endpoint or API Key
fallback. Custom URLs, `bearer_token` and `bearer_token_env` are rejected. For an
enabled `chatGpt` account, `http_headers` and model `headers` accept no custom
entries at all: identity, routing and private client markers (`User-Agent`,
`Authorization`, `Host`, OpenAI account/organization/project, forwarding headers,
`originator`, `client_version`, `x-codex-*`, `x-openai-internal-*`, and case or
underscore variants) are refused, and no query parameter is added to `/v1/models`.
Declarations on a disabled or `chatgpt_needs_migration` account stay inert so the
file still loads; enabling the account or saving a connected one reports the same
error. Use a separate API Key connection when you need an API credential or custom
endpoint.

In Settings, open or add a Native OpenAI account and start **Sign in with ChatGPT**.
Complete authorization in the system browser on the Studio host. The app chooses
an available loopback port for each login; there is no callback port to configure.
Save the account after the identity is verified. A browser login alone does not
replace a saved connection. If connected without subscription access, explicitly
choose **Enable plan usage** and grant permission before running inference.
Normal reauthorization reuses the account's issued client ID; to connect a
different account or workspace, add a separate account instead.

Refresh the saved account's model list and try a small request with a model from
that list. A bundled or manual model cannot be made eligible by an override if
the account's current official catalog does not include it. A successful list
refresh alone does not prove inference works. anywork does not query or display
remaining subscription quota, reset times, or an inferred plan tier. Use
[Manage usage](https://chatgpt.com/settings/usage) to check usage with ChatGPT.
Reasoning levels in the composer come from the catalog declaration of the selected
model, so a level such as `persistent` appears only for model versions that declare
it. After a usage-limit pause, only an explicit model-list refresh can check
eligibility again.

#### Reconnect after upgrading

The app migrates existing schema-37 files; do not change the version header by
hand. API Key accounts and other providers keep their configurations and
credentials. Existing SIWC connections keep their original issued client ID
and protected credentials. The migration preserves explicit account compaction policies.

An old Codex subscription connection keeps its account ID, saved routes and
model overrides, but is marked `authentication = "chatGpt"` and
`chatgpt_needs_migration = true`. Its old credentials cannot be reused. The
account stays visible, but inference and model discovery are blocked until
reauthorized; quota queries are no longer supported, even after reconnecting.

Open the existing account in Settings, choose **Reconnect with ChatGPT**, and
confirm the workspace rebind. Select the intended ChatGPT account and workspace
in the browser, grant plan usage, then save the verified connection. A successful
save clears the migration flag. Do not clear it or fill in identity fields by
hand: cancelling or failing to save leaves the account needing migration.

### Remote compaction policy

Set the policy inside the Native account table, for example:

```toml
[models.accounts.my-responses-account]
remote_compaction_policy = "disabled"
```

This snippet is a field to add to the existing account table, not a complete
account. Omit the field to restore `"auto"`. Auto follows the service declaration.
Official OpenAI API Key and ChatGPT subscription accounts both default to
[native compaction](https://developers.openai.com/api/docs/guides/compaction#request-compaction-with-an-explicit-trigger)
on Responses. Subscriptions use the [public inference route](https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference).
Use `"enabled"` to request native compaction explicitly. A failed native request
leaves context in place and does not start a second request for a text summary.
Use `"disabled"` for text summaries. Existing checkpoints still require the
same account, credential binding, model and protocol for direct replay. Both
methods consume usage.

Switching models alone makes no request. When the new model cannot replay an
existing native checkpoint, the next send uses the target model to summarize
the verified conversation history once. This sends the necessary original
messages to the target provider and consumes additional usage. The original
encrypted checkpoint stays local to its source. If the history cannot be
verified, switch back to the original model or start a new conversation.

Only Responses routes are affected. To verify the setting, reload after a file
edit or reopen the saved Settings account, then check the actual implementation
on a successful manual compaction. This setting does not change automatic
compaction thresholds.

### Response idle timeout

Native accounts default to a 300-second response idle timeout covering HTTP
response headers, HTTP body read idle wait, and Responses WebSocket idle wait.
Add `response_idle_timeout_secs` inside an existing `[models.accounts.<id>]`
table to override it:

```toml
[models.accounts.my-slow-gateway]
response_idle_timeout_secs = 600
```

Allowed values are integers from `15` through `3600` seconds. Omit the field
(or leave the field empty in Settings) to restore the 300-second default.
Values outside `15..=3600` (including `0`) are rejected during validation.
Connection establishment and WebSocket handshake/send remain capped at 15
seconds. Reload settings after a manual file edit or reopen the account in
Settings to verify the saved value.

## Account billing policy

The optional `billing_policy` is an actual-charge policy, not the model's official
standard price. On a Native account, omitting it selects the current inferred
template/endpoint policy. ChatGPT subscription sign-in defaults to subscription
with unknown overage. An explicit policy overrides either default, including for
ChatGPT accounts. Changing billing never switches authentication, purchases a
plan, or recalculates old calls. For example,
merge this into an existing account only when the subscription really includes
the calls without additional charges:

```toml
[models.accounts.deepseek.billing_policy]
kind = "subscription"

[models.accounts.deepseek.billing_policy.overage]
kind = "included"
```

The supported `kind` values are `metered`, `subscription`, `noCharge`, and
`unknown`. A `metered` policy requires a `tariff` object with `kind` of
`standard`, `custom`, or `unknown`; custom tariffs also require their typed
pricing and source. A `subscription` requires an `overage` object: its `kind`
is `unknown`, `included`, or `metered` (the latter carries a tariff in `value`).
Use the account editor for custom tariff declarations. `noCharge` explicitly
declares no incremental charge; `unknown` explicitly says the policy is unknown.
Neither changes official standard pricing. Subscription, authentication and a
model listing alone do not establish included coverage or a zero charge.

Official catalog prices are a list of independently sourced currency tables.
Delegation prefers the current official USD unit rates at the base tier
(zero tokens for tier matching). For a manual entry in an explicit catalog,
the first candidate list can include a short `description` and, when
official USD rates are unavailable, a public comparison price. Both are
visible to the deciding model. Keep private account rates out of these fields.
Merge the relevant fields into the existing model entry. This example uses
illustrative nonnegative decimal strings in USD per million tokens.

```toml
[models.accounts.example.catalog.models."example-small"]
manual = true
description = "Lightweight model for search and summarization."
reference_usd_per_mtok = { input = "0.20", output = "0.80", cacheRead = "0.02" }
```

Omit `cacheRead` and `cacheWrite` when unknown. Without both `input` and
`output`, omit the whole price field. Reference prices only inform selection.
The priority remains no-charge, subscription, then metered; comparing USD prices
does not change the account's billing category or actual-charge currency.
Official tariffs are read-only. Account `pricing` and custom `billing_policy`
tariffs are private rate declarations.

For an existing `metered` policy with `tariff.kind = "custom"` and its complete
typed `tariff.value.pricing`, optional source validity and weekly conditions can
be merged as follows. This is a shape example, not a provider offer or a complete
standalone account; retain the existing currency and tiers:

```toml
[models.accounts.example.billing_policy.tariff.value.source]
kind = "accountConfiguration"
reference = "Example account contract"
verifiedAt = 1796601600
effectiveFrom = 1796601600
effectiveUntil = 1798732800

[models.accounts.example.billing_policy.tariff.value.pricing.weeklyAdjustment]
timeZone = "Asia/Shanghai"
weekdays = [1, 2, 3, 4, 5]
windows = [{ startMinute = 1320, endMinute = 120 }]
excludedDates = ["2026-12-25"]
multiplier = "0.5"
```

Source validity uses Unix seconds with an inclusive start and exclusive end.
Weekly adjustments also accept optional `effectiveFrom` and `effectiveUntil`.
Use an IANA `timeZone`, or a fixed `utcOffsetMinutes`; do not combine a zone
with a nonzero fixed offset. Weekdays use Monday = 1 through Sunday = 7.
The example's Monday window extends from Monday 22:00 to Tuesday 02:00,
excluding the endpoint; `excludedDates` checks the window's starting local
date. Monetary rates and multipliers are exact decimal strings. Validate the
saved tariff in Settings and inspect the matched rates; a reference estimate
is not proof of the provider's final charge.

To restore automatic inference, clear the override in Settings or remove
the entire `billing_policy` table and its child tables from TOML. Setting
`kind = "unknown"` instead is an explicit override and does not restore inference.
Save through the existing settings flow and inspect the effective and inferred
policies; a saved policy is not proof of a provider's actual settlement.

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

### MiMo and saved unavailable routes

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

### MiniMax 账号模板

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

### Gemini 请求限制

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

### Prompt cache hints for compatible Responses endpoints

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

### 模型目录与账号补充资料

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

### Native account enablement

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
[ChatGPT subscription catalog requirement](#chatgpt-subscription-sign-in).

`auto_compact_limit` in the same model table accepts positive
integer thresholds up to 90% of the known maximum context (inclusive, rounded down). Removing the key restores the current automatic value across all protocols (Gemini, OpenAI, and compatible endpoints). For bundled models and members matching an account’s bundled catalog ID, the automatic default takes 90% of the provider’s `context_window` (or `max_context_window` if absent) and caps it at `auto_compact_token_limit` when supplied. For online models without a bundled counterpart and unbundled manual models, an omitted `auto_compact_token_limit` defaults to `min(256000, floor(window * 90%))` when context is declared (or stays disabled if 90% floors to `0`) and `256000` when context is unknown, without writing the fallback into `config.toml`; an explicit `auto_compact_token_limit` is still honored (capped at 90% when context is known). Unknown context and prices can be omitted.

## Credentials

API credentials saved in Settings use the protected credential store with service
`anywork` and account `account:<id>`. Stored credentials take precedence over
`bearer_token_env`. Leaving the editor credential field empty preserves the secret;
clearing it is an explicit operation. Never retrieve a secret to populate an editor
or put it in TOML, logs or screenshots.

For ChatGPT subscription credentials, use the [Settings sign-in flow](#chatgpt-subscription-sign-in).
Do not hand-edit `chatgpt_account`, import another application's token files, or
copy tokens into TOML or diagnostics. Changing the billing policy does not change
authentication. To switch back to API Key authentication, provide a new API key;
the subscription credentials are not reused.

Subscription authentication changes commit the configuration and protected
credentials together. If Settings reports a concurrent change, reopen the account
before retrying. If startup or reload reports pending credential recovery, preserve
the files and diagnostics. Do not delete transaction records or refresh markers,
manually restore old tokens, or switch Studio home to bypass recovery.

## Runtime and delegation

| Section/key | Current type/default | Behavior |
| --- | --- | --- |
| `runtime.permission_mode` | `request-approval` (default), `auto-review`, `full-access` | Persisted desired value; this product currently enforces effective `full-access` |
| `runtime.active_skills` | string array, `[]` | Explicitly active skills |
| `runtime.tool_capabilities` | boolean table | `exec`, `workspace_files`, `skills`, `mcp`, `lsp`, `ask_user` default `true`; `git` defaults `false` |
| `delegation.mode` | `profile` (default), `automatic` | New-Thread child routing mode |
| `delegation.preference` | `economy`, `balanced` (default), `fast` | Automatic routing preference; retained but inactive in profile mode |

These are independent of work modes and workspace isolation. Delegation defaults
do not modify existing Threads.

## Skills and instructions

`[skills]` accepts:

| Key | Default |
| --- | --- |
| `enabled`, `auto_learn` | `true` |
| `project_dir` | `".agents/skills"` |
| `external_dirs`, `disabled` | `[]` |
| `auto_learn_min_tool_calls` | `5` |
| `system.enabled` (under `[skills.system]`) | `true` |

`auto_learn` and `auto_learn_min_tool_calls` are reserved. Saving them does
not start background review. With skills enabled, a standalone `$name` or
`/name` in a Native user message loads a user-invocable skill once per message.
A plain name or a project instruction can guide discovery without loading it.
Disabling skills removes the shortcuts and recommendations. The built-in
Stepdown Rule belongs to the replaceable `system` base.

User skills are read-only at the platform user's `.agents/skills`, independent of
Studio home. There is no configurable `user_dir`. For skill file structure and
project instructions, see [other configuration](other-config.md).

`[instructions]` accepts `base_override`, `developer`, `user` (strings, default
empty), `project_doc_max_bytes` (default `65536`) and
`project_doc_fallback_filenames` (string array, default `[]`). `base_override`
replaces only the replaceable default base guidance slot (`system` or Native
model template) while always preserving the required host contract
(`host-contract`), real backend/protocol/channel rules, and active capability
constraints. It does not replace frozen Agent identities, Mode definitions, or
tool permissions. ACP has no Native model template: it keeps the required host
contract and ACP-specific protocol instructions, consumes nonempty
`base_override` in that replaceable base slot (falling back to built-in
`system`), and appends nonempty `developer` and `user` configuration blocks.
Built-in Native and ACP guidance shares role, communication, delegation and
verification semantics; backend-specific blocks only describe their tool,
channel and runtime differences. This does not replace the external ACP service's
own system prompt or disable its own tools. `developer` names a trusted configuration
source, not a guarantee of the role sent to every provider. Project documents
remain user context. Do not edit protocol/account capabilities to force a prompt
role.

## UI and search

`[ui]` accepts `language = "system" | "zh" | "en"` (default `system`),
`follow_active_turn = true`, `compact_timeline = false`, optional integer
`sidebar_width`, and `pinned_thread_ids` / `pinned_project_ids` (default `[]`).
Pin arrays contain stable IDs. `chat_gpt_plan_acknowledged_users` (default `[]`) is
the app-maintained list of SHA-256 user keys that already saw the one-time ChatGPT
plan confirmation; settings commands only append valid keys and refuse anything
else, so do not edit it by hand. The application uses a fixed light theme.

`[web_search]` configures OpenAI standalone search: `mode` is `disabled`, `cached`
(default), `indexed` or `live`; optional `context_size` is `low`, `medium` or `high`;
`allowed_domains` defaults to `[]`. Optional `[web_search.location]` contains
string `country`, `region`, `city`, `timezone` fields, each independently optional.
OpenAI standalone search uses the current request model ID when it starts with
`gpt-`, and uses `gpt-6-luna` otherwise. The current account has priority when
it declares standalone search and has working credentials.

`[deepseek_web_search]` has only `enabled` and `fetch_enabled`, both default `true`.
They independently enable Search and Fetch; it has no result-count or OpenAI
location/context fields. Search providers and generic MCP tools can coexist;
there is no exclusive search-backend selector. Available accounts and credentials
still determine whether their tools can be registered.

## ACP accounts

```toml
# <studio-home>/acp/local-agy.toml
schema_version = 1
id = "local-agy"
display_name = "Local agy"
command = "agy"
args = ["acp"]
```

For the ordinary `agy acp` command, use the service's session `model` option to
select Hydrogen. The command arguments remain `["acp"]`.

ACP definitions are separate from `config.toml` and Native `[models.accounts]`.
An ACP definition can include the same optional `billing_policy` structure under
`[billing_policy]` and, for a subscription, `[billing_policy.overage]`. Its
absence means unknown actual-charge policy, not Native template inference.
Clearing it removes the override; an explicit `kind = "unknown"` remains an
override. Settings updates that omit the policy preserve it; explicitly clearing
it removes it. Existing sessions retain their execution-bound policy.

For example, to record a subscription with unknown overage on an existing
`agy` account, add the following to that account's `acp/<id>.toml`:

```toml
[billing_policy]
kind = "subscription"

[billing_policy.overage]
kind = "unknown"
```

For metered use with no confirmed tariff, replace **both** tables above with:

```toml
[billing_policy]
kind = "metered"
tariff = { kind = "unknown" }
```

Reopen the account and check its billing label separately from connection
status. The model menu shows public comparison rates, not the bill. A paired
model can show separate planner and executor rates. Account-level model
observations can be reused for 30 days across restarts. Recheck the account
to refresh its options after the provider changes its catalog.

Only first-level files in this user directory are read. The required `id` equals
the filename stem and uses ASCII letters, digits, `-`, `_` or `.`, excluding empty,
`.` and `..`. `display_name` defaults to the ID, `enabled` to true, and args/env
to empty. A name is at most 200 bytes and contains no control characters.

Choose either a PATH program name/absolute `command` plus independent `args`, or
`template = "antigravity"` with no command/args. Both may use an explicit `[env]`
table; do not expose values in diagnostics. There is no shell, variable or `~`
expansion, configured cwd, model list or UI schema. Only the managed template
requires a verified SemVer `1.x` (`>= 1.5.2, < 2.0.0`) installation, supports
parallel startup and manual update checks against the official ACP registry, and
upgrades in-place within major version `1` (switching idle connections immediately
or deferred until active sessions close); local `agy acp` is an ordinary command
and does not inherit that brand/version requirement.

Use Settings for atomic document-CAS save/delete and explicit reload after
external edits. Startup/reload scans this directory; ordinary reads are cache-only,
and one bad file does not replace healthy definitions. Changing command/args/env or
template advances the runtime connection identity; renaming does not. Existing
business sessions on a replaced, disabled or deleted connection are closed; no
prompt or session-open request is replayed. Finish active work before changing
connection settings. The old process and pipes must settle before a replacement
can start; a display-name edit does not restart the service.

Every enabled ACP account, including ordinary commands, is prepared in the
background after Studio assembly and effective configuration changes. Invalid
commands or unavailable managed installations are blocked with a visible reason;
they are not installed automatically. Preparation does not block startup or start
interactive login. Authentication-required keeps the same instance for the user's
explicit login continuation. Authentication, supported quota queries and independent
business sessions reuse one initialized service; closing one session leaves it alive.

Transient connection/process failures reconnect only after the old instance has
been reclaimed, using 1, 2, 4, 8, 16, then at most 30 seconds between attempts.
After an initialized connection survives 60 seconds, the backoff resets. Definition,
installation, authentication, protocol-version and cleanup failures wait for user
action. No existing session or request with an unknown result is replayed. Generic
commands do not inherit Antigravity's private `/usage` capability. Connection and
authentication state are separate observations; old authentication/quota observations
are revoked when an instance fails. A successful managed installation wakes its
blocked enabled accounts.

Setting `enabled = false`, deleting the definition, replacing its connection fields,
or closing Studio cancels pending reconnects and closes the affected operations and
sessions before joining the process tree. Renaming does not restart the instance.
This behavior adds no TOML key, and reading settings never starts a process.

Local detection only checks help/version; it neither downloads nor logs in and
does not prove authentication. ACP accounts are not Native model-route candidates.
Never repair a conflict by deleting migration records, definitions or credentials.

For SSH projects, keep this same host-side definition and login. Do not install
agy or an ACP server on the SSH target, copy credentials, or add an SSH tunnel.
Host MCP exposes the ordinary session command, file and enabled Git capabilities
through the project's frozen execution binding. Existing tool capability switches
and permission checks still apply; tool availability is not a sandbox for the
external agent's own local tools. ACP uses a private host session working directory
while business tool paths refer to the real SSH workspace. Command receipts,
stdin, task wait/results and cancellation must use the original returned identity;
an accepted cancellation is not proof of remote process exit.

`runtime.tool_capabilities.exec` controls managed commands, including those exposed
to ACP by Host MCP. It does not disable unrelated tools or control commands that
the external ACP agent runs on its own.
