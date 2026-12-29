# Other configuration and storage

## SSH connections

Connections use the standard user's OpenSSH file: `$HOME/.ssh/config` on Unix,
`%USERPROFILE%\.ssh\config` on Windows, independently of Studio home. It is SSH
configuration syntax, not TOML:

```sshconfig
Host development
    HostName dev.example.com
    User developer
    Port 22
    IdentityFile ~/.ssh/id_ed25519
```

Use a literal single alias for a selectable Studio entry. `HostName` defaults to
the alias; port defaults to 22. Wildcard/multiple-pattern Host entries and Include
are not selectable entries in Studio's parser. Do not assume it implements every
OpenSSH configuration feature. The connection itself still uses SSH.

Studio edits only its managed blocks between `# BEGIN anywork server: <alias>` and
the matching END marker. Handwritten entries are read-only in the product editor;
other bytes are preserved. Use the connection UI to reload/select and verify an
actual connection. Keep passwords in the product credential flow and private keys
in their intended files; neither belongs in MCP TOML.

## Skill files and project instructions

User skills are read from the platform user's `.agents/skills/<name>/SKILL.md`.
Project skills default to `<workspace>/.agents/skills/<name>/SKILL.md`; the main
config can change `skills.project_dir` and add `skills.external_dirs`.
Each skill uses Markdown with YAML frontmatter, for example:

```markdown
---
name: example-workflow
description: Explain the concrete task this skill supports and when to use it.
---

# Example workflow

Instructions for the task. Link detailed material under references/ when needed.
```

Use `references/`, `scripts/`, `assets/` and `templates/` only when needed and keep
references within the skill. User skills are read-only; place authorized project
skill edits in the project directory. Inspect the current discovered skill catalog
after reload; a directory's existence alone does not prove discovery or enablement.

Project instructions are read from workspace root through the current directory.
Each directory selects the first existing candidate: `AGENTS.override.md`,
`AGENTS.md`, `Agents.md`, then `instructions.project_doc_fallback_filenames`.
The configured byte limit applies to the combined content. These Markdown
documents provide task context, not new tool permissions. Do not write model
credentials or runtime database paths into reusable instructions.

## Runtime-owned files

`<studio-home>/data/` contains the product database, catalogs, workspace/session
indexes, model observations and call records. Workspace/session keys hash stable
IDs, not display names. `workspace.toml`, `session.toml`, checkpoints, history
databases, attachments and resource indexes are runtime-owned, not manual settings.

Manage Feishu bots through the [connector console](#feishu-connectors).
The runtime coordinates their configuration, state, and credentials. Do not
hand-author or overwrite those files.

Use the current session's reported scratch, artifacts, and command-output paths
on the matching execution side. An SSH workspace's paths are on the remote
machine, not the Studio host. Put temporary files in scratch and deliverables in
artifacts or the user's requested location. Tool-owned output directories retain
their defined locations.

Host transfer staging, attachment drafts, helper caches, credential transaction
journals, migration backups and startup recovery records are not general-purpose
scratch or editable settings. Preserve originals and diagnostics on failure;
never reset data or remove journals to make an unrelated configuration task pass.

SSH connections are explicit and shared by active workspaces on the same server.
Disconnect or transport failure permanently closes existing process/file/LSP
handles. Connect creates a fresh execution binding; it does not resume commands,
file uploads, directory cursors or language servers. Do not retry a mutation from
a lost response without checking its actual result. OpenSSH user settings still
apply; anywork does not add keepalive settings or an automatic reconnect policy.
Project Skills and LSP files are read on their workspace target; user, system and
external read-only Skills remain on the desktop. Check each resource's actual
source before editing. No configuration format or field changes are required.


## Feishu connectors

Use the connector console to register the application, choose a model, review
pairing requests, and grant chat access. The connector configuration has
`schema_version = 5`. Its optional `workspace_id` associates an existing project
for `tools_enabled`; omit the field or use an empty value for a standalone
connector. Execution uses the managed workspace under the connector directory.
The protected credential store holds the application secret. Use the console
to edit a saved connector so changes participate in revision and credential
checks. Verify the connected state and send a test message from an authorized
chat.
