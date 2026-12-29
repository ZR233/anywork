# Desktop logging, network diagnostics and SSH drives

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

## Diagnose failed native HTTP SSE requests

Only with explicit consent, set `ANYWORK_HTTP_FAILURE_DIR` to a private **absolute local directory** in the environment of the process that sends model requests, then start that process. This is not a TOML field. For example, in PowerShell before starting the desktop app:

```powershell
$env:ANYWORK_HTTP_FAILURE_DIR = Join-Path $env:LOCALAPPDATA 'anywork-private-diagnostics'
```

Look under `http-failures/` in that directory for failed attempts, including failures followed by a successful retry. Successful attempts and deliberate cancellations do not retain bodies. Check completeness before using a record: the client cannot recover unread bytes. Limits are 64 MiB per attempt, 512 MiB total and 48 hours of retention, cleaned on use. Even after redaction, files can contain prompts, private code, attachments and tool output. Do not attach them to issues or PRs.

Unset the variable (`Remove-Item Env:ANYWORK_HTTP_FAILURE_DIR` in PowerShell) and restart to stop capture. Remove sensitive records locally when done; disabling capture does not erase them.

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
