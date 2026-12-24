---
id: CM-DOC-USERS-AGENTS-CLAUDE-CODE
title: "Claude Code"
status: accepted
description: "Set up Claude Code hooks and MCP, and optionally import existing project memories."
---

# Claude Code

Configure Claude Code hooks and MCP, manage native memory guards, and import project notes.

## Connect Claude Code

```sh
cairn setup https://cairn.example.com --agent claude
cairn doctor
```

Supply the device token on stdin. On a previously configured device, run `cairn setup --agent claude`.

- **Instructions**: Writes the 337-byte pointer line into `CLAUDE.md`. The hook delivers the full session instruction.
- **Permissions**: Appends `mcp__cairn` to `permissions.allow` in the Claude Code settings.
- **Verify**: Restart Claude Code and verify that `cairn` appears active under `/mcp`.
- **On Windows**: Claude Code 2.1.139 or newer starts Cairn's hooks itself, so Git Bash is not needed. With an older version the hooks need Git Bash (Git for Windows): update Claude Code and run `cairn setup --agent claude` again.
- **Recall**: Name recall can add one "Cairn project" card, once per project and at most 3 per session, outside the 8-card budget. A personal memory saved in the project applies only there, except a rule or a preference.

## Native memory

By default, Cairn installs a local write guard denying Claude Code's file-writing tools (`Write`, `Edit`, `MultiEdit`, `NotebookEdit`) inside `projects/*/memory/` to prevent dual-memory conflicts.

- **Keep native writes**: Run setup with `--keep-native-memory` to allow native memory writes while retaining Bash warning hooks:
  ```sh
  cairn setup https://cairn.example.com --agent claude --keep-native-memory
  ```

### Import Claude Code memory

Migrate existing native Claude Code memory files into Cairn:

```sh
cairn import claude-memory
# Or apply immediately without prompt:
cairn import claude-memory --yes
```

| Claude file type | Cairn kind | Default scope |
| --- | --- | --- |
| `user` | `rule` | Personal |
| `feedback` | `rule` | Personal |
| `project` | `fact` | Project (if `.cairn/project.json` exists), otherwise Personal |
| `reference` | `fact` | Personal |

- **Safe backup**: Backs up existing `MEMORY.md` to `MEMORY.md.pre-cairn` and writes a pointer to Cairn.
- **Deduplication**: Files with matching content deduplicate cleanly without creating redundant records.

See [Claude Code hook details](../../technical/hooks/claude-code.md).
