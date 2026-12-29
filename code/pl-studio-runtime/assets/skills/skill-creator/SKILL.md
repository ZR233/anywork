---
name: skill-creator
description: Use when creating or updating 糊来帮 project skills. Guides SKILL.md structure, frontmatter, support directories, project-level writes, and self-learning boundaries.
category: skills
---

# 糊来帮 Skill Creator

Use this skill when the user asks to create, update, review, or improve a 糊来帮 skill.

## Skill Shape

Every skill is a directory containing `SKILL.md`.

The file must start with YAML frontmatter:

```markdown
---
name: example-skill
description: Use when ...
category: optional-category
platforms: ["windows", "linux", "macos"]
---
```

`name` and `description` are required. The description should say when the skill should trigger, not merely what the skill is.

## Project Writes

Runtime skill management writes only to the configured project skills directory, by default:

```text
<workspace_root>/.agents/skills/
```

System, user, and external skills are read-only. To customize one, create a project skill with the same name or create a project-specific companion skill.

This restriction concerns installed skill sources.
When explicitly developing anywork's bundled skills in its source repository,
edit the canonical `code/pl-studio-runtime/assets/skills/` assets through the
repository workflow, not the installed system cache or `skill_manage`. Preserve
the distinction between product-wide guidance and project-specific experience.

## Supported Files

Keep `SKILL.md` concise. Put additional context in:

- `references/` for documentation loaded only when needed.
- `templates/` for reusable text or code templates.
- `scripts/` for deterministic helper scripts.
- `assets/` for files reused in outputs.

Do not create extra README, changelog, quick-reference, or process notes unless they are directly used by the skill.

## Working Files and Outputs

Use the current `studio.session-files` host fact for temporary scripts, intermediate files, and unfinished outputs. Do not put one-off screenshots, logs, credentials, VM URLs, or session-specific absolute paths into a Skill bundle. Examples should accept an output path or refer to the current session fact rather than hard-code a machine's temporary directory. Keep only reusable scripts and knowledge in `scripts/` or `assets/`; final deliverables still follow the user's requested location.

## Editing Workflow

1. Discover candidates only when the exact name is unknown.
2. Inspect the current target before editing. Reuse an up-to-date document already in context.
3. Prefer `skill_manage` patch for small updates.
4. Use full edit only when the skill needs substantial restructuring.
5. Validate that frontmatter still has the same target name after any patch/edit.

## Quality Bar

- Start with the established term, the expected outcome and what to check if uncertain.
  Keep permissions, safety limits and mandatory outcomes visible. Link details by
  decision or failure mode. Require lookup of missing project facts, never a blanket
  prerequisite to read every related skill. Distinguish a recommendation from an
  explicit user request.
- Store project-specific lessons in project skills, not in system/user skills.
- Do not capture one-off tasks, transient provider/tool failures, or private user preferences.
- Mention related support files from `SKILL.md` so future agents know what to load.
