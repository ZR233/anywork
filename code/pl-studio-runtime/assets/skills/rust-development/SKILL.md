---
name: rust-development
description: Rust Cargo workspace, build targets, features and rust-analyzer. Rust 工程构建上下文、条件编译与工具链排查。
category: development
---

# Rust project development

Resolve missing build context before drawing conclusions. Follow project instructions and command entry points.

## Establish the build context

- Read the relevant Cargo manifest, workspace membership, toolchain and Cargo
  configuration, plus the task's build/run instructions. Identify the package and
  lib/bin/test being discussed; inspect only the necessary files.
- Determine the intended platform and enabled features, including whether default
  features apply. The host platform is not necessarily the product target. Use
  the documented deployment/build context; ask only when an unresolved choice
  changes the answer. Never default to all features.
- Distinguish the platform triple, Cargo target kinds (lib/bin/test/example), and
  build output directory. They answer different questions. Conditional code must
  be analyzed under the requested combination, not an arbitrary host default.

## Understand the code

For questions about existing symbols or cross-file relationships, prefer
rust-analyzer with the build context above. Use `lsp-code-navigation` as needed.
Use the installed version and its [manual](https://rust-analyzer.github.io/book/configuration.html)
to select server options. A query under one feature combination covers only
that configuration.

For a monorepo, confirm that the intended Cargo project is analyzed. Account for
generated code, build scripts and procedural macros when relevant: server setup
may execute project code or invoke Cargo even if no check was requested. Respect
project trust and execution authorization; do not fabricate project descriptions
or cfg values to conceal an incomplete environment.

## Implement and verify

Follow ownership, invariants, error propagation and affected callers rather than
introducing parallel abstractions. Prefer standard libraries and existing project
components; consult official API contracts before integrating dependencies.
Use relevant quality skills when available, without assuming every specialty is
installed or loading them all for a small question.

Choose checks for the changed behavior using the same toolchain, platform and
feature selection as the analysis. When a focused test already builds the
affected target, consider going straight to it. Check for pending Cargo jobs
before queuing another build in the same target directory, even within one
session. Reuse their results and continue independent work while they run.
Preserve lockfiles and repository build entry points. Report source locations,
actual evidence and unverified branches. Check builds and behavior directly.
