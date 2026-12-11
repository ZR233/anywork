# Semantic queries and evidence

Inspect the capability/query schemas returned by the post-readiness `lsp`
discovery. Definition, hover and references may be operations within one query
tool. Use the actual advertised operation, path, position and result-limit fields;
native and MCP tools may use different coordinates.

Use a relevant definition, hover/type, references, implementation or supported
call query. Text search can locate candidates and surrounding code, but does not
resolve imports, inferred types, trait dispatch or conditional compilation.
For position queries, read the target file's relevant lines and place the cursor
inside the intended identifier, or use a symbol query's returned source position.
Keep each file's path and own line numbers together: numbering across concatenated
files is not a position in any one file. Follow the advertised character encoding
and coordinate base rather than counting output prefixes or bytes. Recompute the
position after an edit; a cursor on a neighboring module or import can produce a
valid response about the wrong symbol.

Check the returned declaration and type against the intended symbol. A jump from
an import path to a library is not evidence that a function call resolved. For an
invalid position or unexpected empty result, reread that file's local context and
correct the position before blaming initialization or repeating the request.
An empty result, server process or listed tools alone do not prove success.

For example, a cross-file method query should reach its declaring source and
identify its signature/type. A conditional Rust call should resolve to the branch
selected by the intended platform/features. Do not count textual inference as a
semantic result, or navigation as proof of runtime behavior or passing tests.

When demonstrating diagnostic refresh, query the original error before repairing
the probe, then observe its disappearance after the edit. If query tools remain
unavailable, preserve the probe for later verification rather than fixing it
without the requested before/after evidence.

Report useful semantic results and relevant locations when obtained. Otherwise
explain the observed permission, executable, project, configuration or query gap,
and what the available source evidence does establish. Do not claim unavailability
from an empty initial catalog, or overstate unverified branches and platforms.
Distinguish first-attempt success from recovery after retries or repairs. A useful
setup report identifies the execution side, project, configuration source and
meaningful query result, with any remaining gap; do not report only "configured".
