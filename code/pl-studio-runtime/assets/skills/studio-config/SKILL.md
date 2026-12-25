---
name: studio-config
description: Configure anywork accounts, model routes, MCP servers, language servers (LSP), skills, Agent Profiles and work modes. Explains current file formats, configuration paths, scope, reload and verification. Use for setup or configuration repair, including Dart MCP.
metadata:
  category: guides
---

# anywork configuration

Use the current formats below to configure anywork. Read only the reference for
the requested feature; do not copy another client's JSON configuration into anywork.
This main document is an index: load the selected support file through the skill
reader, not a guessed installation path.

`anywk acp-options` discovers real ACP session options without a prompt;
`anywk exec-acp` applies explicit service options and executes one task. See the
CLI section of the main configuration reference; Native model flags do not apply.

ACP programs and authentication remain on the Studio host for SSH projects too.
Enabled ACP accounts prepare one shared background instance and check existing
authentication without interactive login. Disabling or deleting an account stops
its sessions and pending reconnects; see the ACP account lifecycle in the reference.
Remote workspace tools use the ordinary session execution binding through Host MCP;
see the ACP section in the main configuration reference, not remote agent setup.

A Native account defaults to enabled. Set `enabled = false` in its
`[models.accounts.<id>]` table to prevent new model requests, including from open
sessions. The account remains editable; credentials, model switches and saved
routes stay in place. See the [Native account example](references/main-config.md#native-account-enablement).

Use [Sign in with ChatGPT](references/main-config.md#chatgpt-subscription-sign-in)
in Settings to connect an OpenAI subscription or reconnect a migrated account.
The first successful plan enablement shows a one-time plan confirmation, remembered
in the app-maintained `[ui].chat_gpt_plan_acknowledged_users` list; do not edit that
list by hand. Responses accounts, including ChatGPT subscriptions, use the
account-level `remote_compaction_policy`. See
[Remote compaction policy](references/main-config.md#remote-compaction-policy).
Any Native account can also override its LLM response idle timeout with
`response_idle_timeout_secs` (`15..=3600`, default `300`). See
[Response idle timeout](references/main-config.md#response-idle-timeout).

An account model needs only `base.slug`. Set `base.supports_parallel_tool_calls`
to override the catalog declaration for parallel tool calls.
After a successful online catalog refresh, use the account's model switch or
[`model_enabled_overrides`](references/main-config.md#native-account-enablement)
to enable a bundled model that a non-ChatGPT provider omits. ChatGPT subscription
models must be in the connected account's official catalog.

Gemini 的对象参数、单候选、输出上限及系统指令保留字段见
[Gemini 请求限制](references/main-config.md#gemini-请求限制)，原生请求配置不能绕过这些边界。

官方多币种价格表与账号实际费率分开；选模比较使用当前时刻的官网 USD 基础档单价，
不改变“不计费、订阅、按量”的类别顺序。账号合同价格的时区、时段及有效期配置见
[Account billing policy](references/main-config.md#account-billing-policy)。
已保存路由的型号被移出目录后，不会自动改成后继型号；应主动选择有效型号。

使用 [MiniMax 账号模板](references/main-config.md#minimax-账号模板)时，按 Key 的地区
和计费方式选择模板。按量 Key 查余额，M Plan／Token Plan Key 查订阅额度。该节也列出
内置模型的默认自动压缩阈值和账号覆盖方式。

When editing a Mode, Agent Profile or ACP account through Studio, open its current document before saving. Another editor can save a different document independently. If the same document changed, keep your draft and reopen the current version to reconcile the edits. A new document requires an unused ID. Ordinary settings switches and sidebar pins save individual changes. Saving an Agent Profile with the same effective contents preserves the file, including its comments. Repair malformed Profile TOML in the file before reloading settings. Reloading an MCP scope also applies its current configuration to open sessions in that scope. On Windows and macOS the desktop app detects an installed DeepSeek Harness automatically. Manage Computer Use under Host MCP. Turn it off there to keep it off across restarts. See the [managed document and probe checks](references/mcp.md#deepseek-computer-use).

## Find the correct location

`<studio-home>` is the running application's configuration root, resolved in order:
`--studio-home <absolute path>`, `ANYWORK_HOME` (nonempty absolute path), then
the platform user's `.anywork` directory. Windows uses the system Profile known folder,
typically `%USERPROFILE%\.anywork`. Linux and macOS use `$HOME/.anywork` when `HOME`
is present and nonempty, otherwise they use the current user's system home directory.
An isolated application may use a different root. Confirm the running instance's
root before writing; the default path alone is not evidence of the active root.

For a local Thread, inspect the inherited `ANYWORK_HOME` value with the available
command tool (`$env:ANYWORK_HOME` in PowerShell); do not dump the whole environment.
Check any known launch override before using it. If necessary, inspect the running
instance's launch arguments or product settings. A remote shell's environment does
not identify the Studio host's root. Ask for the missing root only after available
local evidence cannot establish it; absence of a settings tool alone is not proof
that the path is unavailable.

`<workspace>` means this Thread's actual execution checkout/worktree. SSH workspace
paths refer to the remote machine. Studio-owned configuration and execution-side
configuration are different locations:

| Configure | Current file/location | Read next |
| --- | --- | --- |
| Native accounts, routes, runtime, skills, UI, search | `<studio-home>/config.toml`, TOML schema 39 | [Main configuration](references/main-config.md) |
| Desktop diagnostic logging | Studio host process startup environment; no TOML key | [Diagnostic logging](references/main-config.md#desktop-diagnostic-logging) |
| Noninteractive `anywk exec` | Default Studio home and saved accounts, optional `--no-user-config` direct provider parameters, runtime-only skill options and optional version-4 run export | [CLI execution](references/main-config.md#noninteractive-cli-execution) |
| ACP definitions | `<studio-home>/acp/<id>.toml`, TOML schema 1 | [Main configuration](references/main-config.md#acp-accounts) |
| MCP, including Dart MCP and DeepSeek Computer Use | `<studio-home>/mcp/host/<key>.toml` or `mcp/ssh/<ssh-key>/<key>.toml`, TOML schema 1; both directories are on the Studio host | [MCP formats and setup](references/mcp.md) |
| Feishu connectors | `<studio-home>/data/bots/<id>/config.toml`, TOML schema 5; manage through the connector console | [Connector configuration](#feishu-connectors) |
| Language servers | `<workspace>/.anywork/lsp/<id>.toml`, TOML schema 1; local defaults at `<studio-home>/lsp/host/<id>.toml` | [LSP formats and setup](references/lsp.md) |
| User child Agent Profiles | `<studio-home>/agents/<id>.toml`, TOML schema 3 | [Profiles and work modes](references/agents-and-modes.md) |
| Custom work modes | `<studio-home>/modes/<id>.json`, JSON editing document | [Profiles and work modes](references/agents-and-modes.md) |
| SSH connections, project instructions, skill files | Standard user/project locations, independent of Studio home | [Other configuration and storage](references/other-config.md) |

## Read-only SSH network drives

In `<studio-home>/config.toml`, set the optional boolean in the
existing runtime table. The default is true. To disable mounts, use

~~~toml
[runtime]
remote_mount_enabled = false
~~~

Save and reload settings, or toggle network drives in SSH settings. Disabling
retires active mounts. Enabling is lazy. Check the workspace menu of an active
SSH session. A missing Rclone or driver still allows ordinary downloads and
local copies. Do not install drivers or change system settings automatically.

## Edit and verify

Planning may include minimal, reversible project tooling setup needed for
investigation, within existing authorization and write permissions. Use a
writable preparation owner when an explorer is read-only; this does not grant
business implementation, installation or real user configuration access.
If configuration itself is the requested deliverable, follow that task's
implementation approval boundary rather than relabeling it preparation.

1. Inspect the active scope and existing configuration. Prefer available product
   settings/document operations for validation and correct path generation. For a
   file edit, preserve the original and change only the requested settings.
   When the root and write scope are established, complete the authorized file edit
   even if reload is a separate unavailable operation; report that remaining step.
2. Follow the relevant reference's exact field spelling and nesting. Schema
   versions belong to individual documents; never bump a header to repair a file.
   Use TOML literal strings for Windows paths, for example `'C:\SDK\dart.exe'`,
   or escape backslashes in double-quoted strings.
3. Preserve account IDs and credential associations. Use Settings for credential
   changes; do not print secrets or copy tokens into examples, logs or skill files.
4. Apply the feature's reload mechanism. Main settings, MCP and LSP do not have
   interchangeable reload behavior. If no suitable operation is exposed to the
   current agent, report the required UI action rather than inventing a tool.
5. Confirm the canonical configuration and actual behavior. For MCP, a saved file
   is not a connection: verify discovered tools and a meaningful tool call. For
   LSP, verify initialization and a real semantic query. Preserve exact failures;
   do not report success based only on a process, a version check or your own summary.

Keep only current supported formats in this skill. Migration journals, backups,
databases and credential records are runtime-owned; do not edit or delete them to
make configuration validation pass. Historical migration details are not setup
instructions.


## Feishu connectors

Use the connector console to register the application, choose a model, review
pairing requests, and grant chat access. The connector configuration has
`schema_version = 5`. Its optional `workspace_id` associates an existing project
for `tools_enabled`; omit the field or use an empty value for a standalone
connector. Execution uses the managed workspace under the connector directory.
The protected credential store holds the application secret. Use the console
to edit a saved connector so changes participate in revision and credential
checks. Verify the connected state and send a test message from an authorized
chat.
