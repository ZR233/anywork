# Agent Profiles and work modes

Profiles select child Agent behavior and backend. Work modes define the root
Thread's workflow. They are separate file types, not interchangeable role settings.

Built-in root roles own user communication, architecture, delegation and the final
delivery decision. Handle simple changes directly. Delegate independent work when
the expected benefit justifies preparation, coordination and verification.
Native and ACP roots share these semantics. Backend-specific instructions only adapt
the tool, channel and runtime contracts. Implementers default to quick scoped static
or compile checks and necessary critical-logic black-box tests. Once the whole change
is stable, verify the affected behavior, using independent review when warranted.
Reuse applicable checks and supplement gaps with hands-on evidence where useful.
This does not disable CI or override explicit user requests.

For Native Profiles in automatic delegation, roles do not prescribe model tiers. Use the current catalog
and `subagent-workflow` as needed. Compare suitable lightweight models for exploration,
with concrete reasons for a more expensive model or higher effort. Existing child
routes remain frozen. These defaults do not require a new configuration key.

## User Agent Profiles

Store each UTF-8 TOML file at `<studio-home>/agents/<profile-id>.toml`.
The filename supplies the ID; use 1–64 lowercase ASCII letters, digits, `-` or `_`.
Built-in child IDs and root IDs are reserved. Current schema is `3`.
All four built-in child Profiles are Native. Custom ACP Profiles can
be created and edited either in the GUI Agents settings or in these TOML files.

```toml
schema_version = 3
enabled = true
display_name = "Code reviewer"
description = "Review a bounded code change."
when_to_use = "Use for independent code review."
workspace_mode = "directory"

[binding]
kind = "native"
system_instructions = "Review the requested change and report actionable findings."

[binding.route]
account_id = "deepseek"
model_id = "deepseek-flash"
effort = "high"
```

`display_name`, `description`, `when_to_use` and `binding` are required; text fields
must be nonblank. `enabled` defaults to `true`. `workspace_mode` defaults to
`directory`; alternatives are `unrestricted`, `worktree`, `review`. The mode controls
workspace selection, not permission escalation.

A Native child requires nonblank `binding.system_instructions` and a route with
`account_id`, `model_id`, optional supported `effort`. Substitute an existing usable
account/model; do not create a fake account merely to satisfy a Profile.

An ACP binding instead contains exactly the backend reference:

```toml
[binding]
kind = "acp"
account_id = "antigravity"
```

This replaces the whole Native binding, including its route. It references an
existing user-level ACP definition; do not persist a runtime connection revision
in the Profile. It has no Native model or instruction placeholders. Both Native and
ACP roots can use an eligible ACP Profile as a direct child, including alongside
Native children. Non-root members have no dispatch tools such as `spawn_agent` or
`agent_once` and cannot create grandchildren.

In both `profile` and `automatic` modes an ACP child uses the account bound to its
Profile. In `automatic` mode, select a compatible Profile from the candidate
account's `profileIds`. Pass `modelSelection` using that account's `accountId`,
`modelId` and a listed `effort` when available. Copy tool IDs verbatim; do not
write them back to account files. In automatic mode an enabled ACP account
can receive tasks through a host-provided `directory` entry without a saved
Profile. That entry requires `modelSelection`. A custom Profile can use the
default of a service without model selection. In `profile` mode the route stays
fixed. For custom ACP Profiles, choose
`unrestricted`, `directory`, or `worktree`, not `review`. Do not pass
`writablePaths`, `parallel=true`, `reviewTargetAgentId`,
`reviewFeedback`, or Native workflow arguments to an ACP child.

Do not mix `modelSelection` and `acpConfig`. For explicit first-session options
in fixed mode, use the optional ordered `spawn_agent.acpConfig`
array, for example `[{"id":"model","value":"gemini-4-hydrogen"}]` if the service
currently declares those IDs. Use a declared option ID and a declared value ID or
boolean as appropriate. A new ACP child may inherit its parent's `DesiredConfig`
as a best-effort default only when they use the same ACP account; it does not inherit
dynamic Native model routing. After publication the host sets each explicit option,
reads it back, and checks all requested values again for overwrites before submitting
the first prompt. Only those explicitly confirmed entries are saved in the child's
own `DesiredConfig`, not inferred from the full snapshot or saved to the Profile or
account. Cold recovery uses the child's saved intent; later changes belong to the
child's session owner. If initial configuration fails after publication, the child
remains listed with `messageAccepted=false` and no first prompt is submitted. Native
targets do not use ACP configuration.

ACP callers receive the `anywork_` collaboration tools through direct HTTP when advertised,
or the standard ACP v1 stdio MCP transport otherwise. The host provides the authenticated
instance-local service. HTTP and stdio share one MCP handler; the native `pl-studio-mcp`
stdio server calls the original runtime over local IPC, without an HTTP MCP relay.
Do not persist transient IPC endpoints or capabilities, add them to prompts, or change
the agent's own MCP settings. Packaged applications must contain the host-native
`pl-studio-mcp` in `data/host-mcp/<target>/` separately from Linux SSH workers.
Bundled sources never fall back to PATH; unpackaged entries use an explicit external
source. HTTP capability alone is not the
qualification for an ACP child. Tool prefixes and prompt instructions do not
disable the service's own tools. If the service advertises `systemPrompt`, host
instructions use its `append` mode; otherwise they accompany user prompt content.

For an unpackaged host using the external source, install the executable from the
same source revision with `cargo install --path code/pl-studio-mcp --locked` and
ensure it is on that host process's PATH. The SSH supervisor remains a separate
`pl-remote-helper` installation. Desktop `build-gui`, `run-gui`, and native tests
prepare both assets through xtask. Do not copy runtime connection details or
build-time inputs into user configuration.

Use the Agents settings save/reload operation after editing and inspect its
diagnostics and executable catalog. File validity and route availability differ;
an unavailable route must not silently select another model. Already running
children retain their frozen configuration. Built-in declarations are not editable
Profile files; their enablement and optional routes belong to the main config.

## Work modes

Custom modes live at `<studio-home>/modes/<mode-id>.json`. The filename must equal
the document `id` plus `.json`. Use the current JSON editing shape below, without
a TOML schema header. `mode.auto` is built-in and read-only.

```json
{
  "id": "mode.review-flow",
  "displayName": "Review flow",
  "description": "Review one bounded change.",
  "order": 10,
  "prompt": "Follow the active review stage.",
  "workflow": {
    "title": "Review",
    "goal": "Finish the review.",
    "initialStateId": "inspect",
    "states": [
      {
        "id": "inspect",
        "title": "Inspect",
        "instructions": "Inspect the change.",
        "completionCriteria": ["Findings are recorded."],
        "kind": "atomic"
      },
      {
        "id": "done",
        "title": "Done",
        "instructions": "",
        "completionCriteria": [],
        "kind": "final"
      }
    ],
    "transitions": [
      {
        "sourceStateId": "inspect",
        "targetStateId": "done",
        "guard": "The review is complete."
      }
    ]
  },
  "editor": {
    "nodes": [
      { "stateId": "inspect", "x": 80, "y": 80 },
      { "stateId": "done", "x": 320, "y": 80 }
    ]
  }
}
```

The six execution fields are `id`, `displayName`, `description`, `order`, `prompt`,
`workflow`; `editor` is optional layout data. Use the Settings editor's schema and
validation for other workflow node kinds rather than inventing fields.

The compiler validates unique state IDs and transition identities, existing initial
state/endpoints, completion criteria for atomic stages, no outgoing transitions from
final stages, and reachability to a final stage. Editor nodes use existing state IDs
and finite coordinates; layout does not change workflow execution.

Saving validates before publication. External JSON edits require explicit mode
reload. A malformed document, filename mismatch, unknown field or compiler error
rejects the reload and retains the previous published catalog. The product exposes
`thread_mode_definition_schema` and `validate_thread_mode_definition` APIs; these
are not standalone shell commands. Custom modes use `mode.auto`'s model route
unless the main config supplies their own `mode_model_routes` entry.
