# Troubleshooting and bounded recovery

## Missing sources or project context

Before declaring sources absent, check the execution root, manifest paths and
search filters or ignore rules. An empty default file listing can exclude an
ignored nested project even when its manifest and sources exist. Verify expected
paths with scoped reads; do not alter ignore rules or scan parent workspaces.

If a verified target is outside the loaded language project, check actual
workspace membership, toolchain and dependency resolution using the setup
reference before changing server options.

## Initialization and tool discovery

Configuration, initialization, catalog publication and useful query results are
separate. Check the published status and configuration source; distinguish an
empty initial directory, disabled capability, missing executable, detection
mismatch, initialization failure and a slow indexing task. Do not mistake
ordinary tool availability for LSP readiness.

The current model request's catalog may lag behind server readiness. If discovery
still shows only status, finish useful independent work and rediscover on a later
model step with bounded attempts. Do not restart a healthy server just to refresh
tool names or substitute an SDK command for the semantic query.

Continue useful work while a server is preparing. Native initialization does not
by itself promise a wake for the current Turn. If a later check is genuinely
needed and there is no internal wake source, use the actual available `wait`
control with a positive bounded delay, then check status again. For other
backends use their advertised observation/wait contract. If none is available
or the bounded budget is exhausted, report the observed state and continue
independent work; do not fabricate a wake source or emit meaningless calls.

## Query failures and indexing

For an invalid position or unexpected empty result, reread the file's own lines
and verify the cursor and the advertised encoding/base before retrying.

Initial indexing can produce transient empty results or `ContentModified` even
without a source edit. Preserve the response, wait for progress through bounded
retries, and inspect the eventual result; do not rewrite source to provoke an
update. For persistent failure, inspect the actual configuration, initialization
or query error and fix its cause within scope. If a ready server repeatedly gives
empty results at a verified position, inspect project loading and membership
rather than treating readiness as proof that indexing will eventually succeed.
Retry after correcting a concrete cause; reload only the affected server if that
server's lifecycle requires it. Keep ordinary development available.

Preserve the precise failure and distinguish initial success from recovery.
Never hide missing semantic evidence behind a process check or a textual guess.
