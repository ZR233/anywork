# Identify the active configuration root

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

## Apply and verify a change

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
