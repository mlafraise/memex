# Memex plugin for Claude Code

Makes Claude Code use [Memex](https://github.com/mlafraise/memex) as your long-term memory:
it connects the Memex MCP server, recalls your context before answering and writes down
decisions, preferences, facts and outcomes.

```text
/plugin marketplace add mlafraise/memex
/plugin install memex@memex
```

Then run `/mcp`, select `plugin:memex:memex` and choose **Authenticate**.

Commands: `/memex:remember`, `/memex:recall`, `/memex:save-session`.

Your own server, Local mode, what each piece does, how to remove it:
[docs/plugins.md](../../docs/plugins.md#claude-code).

The plugin holds no token and makes no network request of its own. Licence: Apache-2.0.
