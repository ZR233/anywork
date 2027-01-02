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

Native `name` and ACP `display_name` must be unique together, including disabled
accounts. Compare trimmed, case-sensitive names. For example, if `OpenAI` and
`OpenAI2` exist, use `OpenAI3` for a third account. Keep the stable ID unchanged
when renaming; check the account list and the model selector after saving.

For account choices, billing, catalog overrides, sign-in, ACP lifecycle or
concurrent edits, see [account setup](references/account-setup.md). Use the
table below to locate the exact format for the affected scope.

## Find the correct location

Confirm the running Studio host's configuration root before writing. Precedence
is `--studio-home`, then `ANYWORK_HOME`, then the platform user's `.anywork`.
For isolation, path discovery or a missing root, see [scope and reload](references/scope-and-reload.md).
Do not infer the host root from an SSH shell or dump the environment.

`<workspace>` means this Thread's actual execution checkout/worktree. SSH workspace
paths refer to the remote machine. Studio-owned configuration and execution-side
configuration are different locations:

| Configure | Current file/location | Read next |
| --- | --- | --- |
| Runtime, delegation, skills, instructions, UI, speech, interaction sounds, screen wake and search | `<studio-home>/config.toml`, TOML schema 40 | [Main configuration](references/main-config.md) |
| Native accounts, routes, sign-in, compaction and timeouts | `config.toml` account and mode tables; ChatGPT subscriptions prefer WebSocket, with `connection = "http"` available per model; explicit `response_idle_timeout_secs` (including `300`) overrides HTTP initial progress (120 s), WebSocket send and initial progress (300 s), and subsequent idle (300 s) | [Native accounts](references/native-accounts.md) |
| Catalog, model enablement and overrides | Account catalog in `config.toml` | [Model catalog](references/model-catalog.md) |
| Vendor defaults, request limits and prompt caching | Account and model fields | [Provider options](references/provider-options.md) |
| Prices, subscriptions and custom rates | Native account billing policy | [Billing](references/billing.md) |
| Desktop diagnostic logging | Studio host process startup environment; no TOML key | [Diagnostic logging](references/diagnostics.md#desktop-diagnostic-logging) |
| Noninteractive `anywk exec` | Default Studio home and saved accounts, optional `--no-user-config` direct provider parameters, runtime-only skill options and optional version-4 run export | [CLI execution](references/cli.md) |
| ACP definitions | `<studio-home>/acp/<id>.toml`, TOML schema 1 | [ACP accounts](references/acp-accounts.md) |
| MCP, including Dart MCP and DeepSeek Computer Use | `<studio-home>/mcp/host/<key>.toml` or `mcp/ssh/<ssh-key>/<key>.toml`, TOML schema 1; both directories are on the Studio host | [MCP formats and setup](references/mcp.md) |
| Feishu connectors | `<studio-home>/data/bots/<id>/config.toml`, TOML schema 5; manage through the connector console | [Connector configuration](references/other-config.md#feishu-connectors) |
| Language servers | `<workspace>/.anywork/lsp/<id>.toml`, TOML schema 1; local defaults at `<studio-home>/lsp/host/<id>.toml` | [LSP formats and setup](references/lsp.md) |
| User child Agent Profiles | `<studio-home>/agents/<id>.toml`, TOML schema 3. Automatic dispatch can use the shared `executor` role without a user file. | [Profiles, model selection and work modes](references/agents-and-modes.md) |
| Custom work modes | `<studio-home>/modes/<id>.json`, JSON editing document | [Profiles and work modes](references/agents-and-modes.md) |
| SSH connections, project instructions, skill files | Standard user/project locations, independent of Studio home | [Other configuration and storage](references/other-config.md) |

For voice input and read-aloud, use **Settings → General** or the two `[ui]`
account references in the [speech example](references/main-config.md#desktop-speech-and-attention).
These are separate services, not chat model IDs. Both the interaction sound and
keeping the display awake during work default to on.

For [HTTP SSE capture or SSH drive setup](references/diagnostics.md), check
the prerequisites first. Capture requests only with explicit consent.

## Edit and verify

Planning may include minimal, reversible project tooling setup needed for
investigation, within existing authorization and write permissions. Use a
writable preparation owner when an explorer is read-only; this does not grant
business implementation, installation or real user configuration access.
If configuration itself is the requested deliverable, follow that task's
implementation approval boundary rather than relabeling it preparation.

Preserve unrelated settings, account IDs and credential associations. Use Settings
for credentials. Never print secrets or put tokens in examples, logs or skills.
Check the exact feature schema before changing it. Apply its own reload mechanism
and verify real behavior, including a meaningful MCP call or semantic LSP result.
If reload is unavailable, complete the authorized edit and report what remains.
For safe edits, paths and verification see [apply and verify](references/scope-and-reload.md#apply-and-verify-a-change).

Keep only current supported formats in this skill. Migration journals, backups,
databases and credential records are runtime-owned; do not edit or delete them to
make configuration validation pass. Historical migration details are not setup
instructions.
