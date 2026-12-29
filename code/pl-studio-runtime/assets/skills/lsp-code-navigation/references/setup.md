# Language-server preparation

## Check project context and permission

Identify the actual execution workspace, target files, language projects and
relevant SDK/build context. Trace the target file to its actual manifest and
workspace membership, including nested packages; do not equate the shell
directory, repository root and language project root. Reuse a suitable healthy
server when possible, but verify it covers the intended project and conditional
or generated code.

Before starting a missing server, verify that the language's project tooling can
resolve the target project's structure. Prefer the lowest-cost official metadata
or project-inspection command for the installed toolchain, using the project's
existing SDK and build context. Check its exit status and whether the target file
belongs to the resolved project; reading a manifest is not a successful load.
An enclosing workspace, missing dependency resolution or generated inputs can
prevent analysis even when the server starts. Repair an authorized preparation
gap before initialization; do not conceal it with server tuning or a dummy
manifest. Standalone files may be valid without a manifest. This check does not
require a full build, dependency upgrade or execution of untrusted project code.

An empty status is a preparation step, not proof that LSP is unavailable. In an
authorized writable workspace, a code question or “do not change business code”
does not itself prohibit local tooling configuration. An explicit no-write
request or a read-only role does: reuse existing services and report the gap.
Do not invent such a restriction from your own “read-only analysis” commentary.
Do not install programs, execute untrusted project code or expand access without
authorization.

For shared prerequisites, let the root or a tasked writable preparation owner
handle minimal, reversible setup within existing authorization. Planning alone
does not forbid that preparation, but it does not authorize business changes,
real user settings or credentials; requested configuration deliverables retain
their approval boundary. Read-only explorers reuse the environment and query their
own symbols, reporting missing setup to the parent rather than writing it.
Hand off the actual workspace, config source, analysis context, observed results
and remaining gaps, not just "ready". Independent worktrees need their own scope
check; shared checkouts do not share session scratch.

## Prepare only what the task needs

Before a configuration change, verify the current anywork schema, target and
reload behavior. If any are missing, consult `studio-config` at
`references/lsp.md` through the skill reader. Never guess an installation path
or search a user's home.

Verify the executable on the execution side. Consult that server's official
manual and installed-version help for startup, configuration namespaces, option
semantics and lifecycle. Derive parameters from the task and project rather than
copying a universal preset. In particular, analysis platform/features, package
roots, generated-code support, background checks and resource use should reflect
actual development needs. Account for build scripts or other code execution
that server initialization may trigger. Do not claim options were applied without
a corresponding status/query check.

For every non-default option, verify its exact name, nesting and value type in
official documentation. Do not add optional tuning from memory; omit unnecessary
options when their contract is uncertain. Readiness does not validate arbitrary
server-specific fields or prove that an optional setting took effect.

When setup is useful and authorized, use the verified executable and options to
write the missing workspace server document in the current anywork format.
Observe initialization and discover the query interface. If package resolution
is needed, use the project's authorized preparation command; a missing generated
package file alone does not establish that preparation is impossible.

Preserve unrelated configuration. Follow
current workspace/session paths, especially over SSH; local executables cannot
serve a remote project through a substituted host path. Keep temporary auxiliary
files in the current session's scratch and reference them explicitly.
