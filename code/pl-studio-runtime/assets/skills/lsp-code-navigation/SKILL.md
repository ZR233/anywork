---
name: lsp-code-navigation
description: Use for complex project development, code understanding, review, architecture analysis, symbol definitions, references, inferred types, implementations, call relationships and diagnostics; prepare and verify language servers when needed. 用于大型项目开发、代码理解与审查、架构分析、符号定位、类型查询、调用链分析、语言服务配置及故障排查。
category: development
---

# Semantic code navigation with LSP

Use semantic queries for code questions and edits when symbol resolution, types,
references, dispatch or cross-file relationships matter. Do not wait for the user
to mention LSP. Simple local reads and edits need no server setup.

## Workflow

1. Identify the actual execution workspace (including SSH or worktree), target
   files, language project and intended build/SDK context. Use the relevant
   language development skill if needed; it is not a prerequisite to this skill.
2. Discover the current host tools by the ID fragment `lsp` and inspect
   `lsp_status`. Obtain the actual call forms and schemas through the available
   discovery interface. Reuse a suitable healthy server; an empty server list
   means preparation may be needed, not that LSP is unsupported.
3. If configuration is missing, failed or mismatched, read
   [setup](references/setup.md). Verify project loading and the installed
   execution-side server, read the `studio-config` skill and its LSP reference,
   and prepare the minimal authorized workspace configuration. If a suitable
   server is already initializing, observe it instead of restarting it.
4. **After readiness, discover tools by the ID fragment `lsp` again.** The
   initial catalog may contain only status. Operation names such as `hover`
   and `definition` are not tool IDs. Inspect the advertised capabilities and
   query schema. If the catalog lags behind readiness, continue independent
   investigation and retry on a later model step within a bounded budget.
5. Perform a meaningful query (definition, hover/type, references,
   implementation, call hierarchy or diagnostics) at the intended symbol or file.
   Verify the result against the project, build context and source. Read
   [query](references/query.md) for exact-position and diagnostic workflows.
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
