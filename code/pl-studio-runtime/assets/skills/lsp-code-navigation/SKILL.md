---
name: lsp-code-navigation
description: LSP server setup, semantic queries and incomplete results. 语言服务配置、定义与引用、调用链和诊断结果排查。
category: development
---

# Semantic code navigation with LSP

Start with the question. Prefer LSP when resolving existing symbols, types,
dispatch or cross-file relationships. Skip probes for unrelated files, new
symbols or languages outside the server's scope. A ready server needs no
demonstration query.

## Workflow

1. Match the workspace (including SSH or worktree), language project and build
   context. Reuse relevant findings while the source and configuration match.
2. Reuse known tools and healthy servers. If needed, discover tools by the ID
   fragment `lsp` and inspect `lsp_status`. An empty server list may mean setup
   is needed.
3. For absent, broken or mismatched setup, verify project loading and the
   execution-side server. For unfamiliar setup steps see [setup](references/setup.md).
   Before editing, obtain missing anywork-specific fields and scope rules from
   `studio-config`, file `references/lsp.md`. Reuse valid configuration
   evidence. Observe a suitable initializing server instead of restarting it.
4. If only status was available, discover `lsp` tools again after readiness.
   Check the advertised capabilities and query schema. Operations like
   `hover` are not tool IDs. If discovery lags, continue independent work
   before retrying.
5. Perform a meaningful query (definition, hover/type, references,
   implementation, call hierarchy or diagnostics) at the intended symbol or file.
   Verify the result against the project, build context and source. If positions
   or diagnostic timing are unclear, see [query](references/query.md).
   Configuration, readiness, discovery and a meaningful result are distinct
   evidence; none of the first three proves semantic success.

## Wait and recover

While initialization or indexing runs, do independent work. If a later check is
needed and no event will wake the current Native Turn, use the existing `wait`
control if available for a bounded delayed check; ending the response alone may
end the Turn. Do not poll indefinitely or restart a healthy server to refresh
the tool catalog. See [troubleshooting](references/troubleshooting.md) for
missing tools, project loading, empty results and query errors.

Read support files through the skill reader using this skill's name and the
listed relative path; do not guess installation paths. If LSP is disabled,
unavailable or blocked, continue ordinary investigation and distinguish
source-based inference from verified semantic results.

## Authorization

Minimal reversible tooling preparation may be done in an authorized writable
workspace, including during planning; it is not approval for business changes.
An explicit no-write request or read-only role permits reuse only. Do not
expand permissions, install programs, execute untrusted project code or change
user settings/credentials without authorization. Shared setup belongs to a
writable owner; read-only explorers report the missing prerequisite.
