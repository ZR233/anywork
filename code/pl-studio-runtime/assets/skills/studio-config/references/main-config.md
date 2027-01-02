# Main configuration

`<studio-home>/config.toml` is UTF-8 TOML with `schema_version = 40`. A missing
file uses in-memory defaults in interactive hosts; `anywk exec` with saved accounts requires an existing
file. See [CLI execution](cli.md) for isolated runs with `--no-user-config`. An invalid existing file is an error. Use Settings
to create accounts from templates and preserve their provider-specific metadata.
External edits require explicit settings reload; Settings saves validate and write
atomically. A successful save is not proof of provider, usage API or MCP health.

Use the relevant account reference when changing [Native routes or credentials](native-accounts.md),
[model availability](model-catalog.md), [provider settings](provider-options.md),
[billing](billing.md) or [ACP account files](acp-accounts.md). For desktop logs
and capture permissions see [diagnostics](diagnostics.md).

## Runtime and delegation

| Section/key | Current type/default | Behavior |
| --- | --- | --- |
| `runtime.permission_mode` | `request-approval` (default), `auto-review`, `full-access` | Persisted desired value; this product currently enforces effective `full-access` |
| `runtime.active_skills` | string array, `[]` | Saved preselection only. Does not prove availability or load a body. Active skills come from successful document activations in the session. |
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

### Desktop speech and attention

Merge into the existing `[ui]` table. Replace `my-deepseek` with an existing,
enabled DeepSeek API-key account ID with a usable tools endpoint and credential.
Omit either account key to leave that feature unconfigured (the default).

```toml
[ui]
speech_input_account_id = "my-deepseek"
read_aloud_account_id = "my-deepseek"
read_aloud_voice = "stella"
interaction_sound = true
keep_screen_awake = true
```

The two account selections use independent DeepSeek ASR and TTS services, not
chat model IDs. Never put a secret here. `read_aloud_voice` accepts `stella`
(default) or `tide`. Recording or reading sends the selected audio or text
to the configured service and can incur charges. No automatic account fallback.
The two switches default to `true`: signal new human decisions, and keep the
display awake while any session works (not while only waiting for a person).
Settings saves apply immediately; explicitly reload external edits. Verify the
two selections in **Settings → General** without starting a paid call. Replace
or clear a stale selection in its menu. An unconfigured microphone or read-aloud
action opens only that service's choices. If none are available, add a DeepSeek
API key account or fix the existing one first, then select the service explicitly.
Saving a choice does not resume the original action.

### Search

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
