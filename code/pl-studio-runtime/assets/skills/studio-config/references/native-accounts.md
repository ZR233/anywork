# Native accounts in config.toml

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
Responses over WebSocket first (`wss://api.openai.com/v1/responses`), with
HTTP/SSE fallback when safe. Model discovery uses `/v1/models`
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

Leave the model connection unset for the default. To force HTTP, set
`connection = "http"` in the account's `catalog.models."<model-id>"` table
for a model returned by the official catalog. Remove the override to restore
WebSocket preference and start a new session. Only an uninterrupted authenticated
socket can send just the appended input. HTTP always sends the full context.
If delivery is uncertain, check the interrupted turn before retrying it.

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
existing native checkpoint, the next send restores the verified public history
for the target provider. Long histories may need multiple paid summaries on
the new account. No inference is sent to the previous account. The original
encrypted checkpoint stays local to its source. If the history cannot be
verified, switch back to the original model or start a new conversation.

Only Responses routes are affected. To verify the setting, reload after a file
edit or reopen the saved Settings account, then check the actual implementation
on a successful manual compaction. This setting does not change automatic
compaction thresholds.

### Response idle timeout

Native streaming HTTP allows 120 seconds for initial progress including headers. WebSocket send and initial progress each allow 300 seconds. Both transports allow 300 seconds between progress events. Keepalives do not count as progress.
Add `response_idle_timeout_secs` inside an existing `[models.accounts.<id>]`
table to override both intervals:

```toml
[models.accounts.my-slow-gateway]
response_idle_timeout_secs = 600
```

Allowed values are integers from `15` through `3600` seconds. Omit the field
(or leave the field empty in Settings) to restore the two defaults.
An explicit `300` sets both intervals to 300 seconds; it is not the same as
omitting the field. Local consumer backpressure does not consume these budgets,
and continuous meaningful progress has no total-duration limit.
Values outside `15..=3600` (including `0`) are rejected during validation.
Connection establishment and WebSocket handshake/send remain capped at 15
seconds. Reload settings after a manual file edit or reopen the account in
Settings to verify the saved value.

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
