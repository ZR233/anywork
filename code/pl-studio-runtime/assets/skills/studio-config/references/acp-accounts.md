# ACP accounts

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
`.` and `..`. Give `display_name` a name distinct from all Native and ACP
accounts (e.g. `"Local agy2"` if `"Local agy"` is taken). An omitted name uses
`Antigravity` for the managed template or `ACP` for a command, not the file ID. `enabled` defaults to true
and args/env to empty. A name is at most 200 bytes and contains no control characters.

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
