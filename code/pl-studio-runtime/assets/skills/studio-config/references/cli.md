# Command-line execution

## Noninteractive CLI execution

`anywk exec "task text"` uses the current directory and the selected Mode's configured
account, model and reasoning effort. `--studio-home` is optional: explicit home,
`ANYWORK_HOME`, then the platform user's `.anywork` directory. `--cwd` overrides
the task directory. All hosts share one runtime lock per home; an occupied home
fails immediately. CLI startup does not automatically connect configured bots or start ACP package update checks.

When using saved accounts, user configuration must exist and be valid. Startup preserves invalid configuration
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
`--max-model-steps` tightens only the root input's budget. Use `--max-inferences`
for the entire task tree including retries, and `--time-limit` for its execution
time in seconds. On timeout, normal cleanup still runs. `--no-subagents`
disables delegation for this invocation.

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
