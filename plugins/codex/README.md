# Memex for Codex

Makes Codex use [Memex](https://github.com/mlafraise/memex) as your long-term memory: the
Memex MCP server in `config.toml`, a skill that says when and how to recall and to write,
and three skills to call by name (`$memex-remember`, `$memex-recall`, `$memex-save-session`).

```sh
plugins/codex/install.sh     # shows what it would change, then asks
codex mcp login memex
```

| File | Goes to |
|---|---|
| `config.toml` | one block into `~/.codex/config.toml` |
| `skills/*` | `~/.agents/skills/` |
| `AGENTS.md` | optional: into `~/.codex/AGENTS.md` or a project's `AGENTS.md` |
| `hooks/` | optional: a reminder at session start |
| `plugin.json` | the same skills as a Codex plugin (untested) |

Your own server, Local mode, what Codex cannot do compared with Claude Code, how to remove
it: [docs/plugins.md](../../docs/plugins.md#codex).

Nothing here holds a token or makes a network request. Licence: Apache-2.0.
