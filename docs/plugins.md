# Plugins for Claude Code and Codex

Any MCP client that connects to Memex is told to use it as your long-term memory
([mcp.md](mcp.md#memex-as-the-assistants-memory)). The two packages in `plugins/` add what a
coding assistant can do on top of that: the connection is set up for you, a skill explains
when and how to recall and to write, and three commands save and look things up on demand.

Nothing in them contains a token or a password, and nothing in them makes a network request:
the only traffic is the assistant's own connection to your Memex, with the rights you chose
on the consent screen. Nothing is written to Memex unless the assistant, in the conversation
you are watching, or you decide to.

| | Claude Code | Codex |
|---|---|---|
| Connection to Memex | set up by the plugin, address asked at install | a block in `config.toml` (copied by you or by `install.sh`) |
| Sign-in | `/mcp`, then **Authenticate** | `codex mcp login memex` |
| When and how to use Memex | skill `memex:memory` | skill `memex`, optional block in `AGENTS.md` |
| Commands | `/memex:remember`, `/memex:recall`, `/memex:save-session` | `$memex-remember`, `$memex-recall`, `$memex-save-session` |
| Reminder when a session starts | yes | optional, and Codex asks you to review it first |
| Before the conversation is compacted | asks the summary to list what was not saved, then offers to save it | no |
| When a session ends | no | no |

## Claude Code

### Install

In Claude Code:

```text
/plugin marketplace add mlafraise/memex
/plugin install memex@memex
```

The second command opens the details of the plugin. Choose where to install it (for you, for
the repository, or for you in this repository only); a dialog then asks for the **Memex MCP
address**. Keep the default for the hosted service.

Then sign in: run `/mcp`, select `plugin:memex:memex` and choose **Authenticate**. The Memex
consent screen opens in your browser; tick the brains and folders Claude Code may read and
edit. Tokens are kept by Claude Code, not by the plugin.

The same from a shell, without starting a session:

```sh
claude plugin marketplace add mlafraise/memex
claude plugin install memex@memex
```

The shell command does not ask for the address: it uses the hosted service unless you pass
one (next section).

### Your own server, or the desktop app in Local mode

The address is the plugin's one option, `mcp_url`. It is the whole address of the MCP
endpoint, without a trailing slash:

| Where your Memex is | Address |
|---|---|
| Hosted service | `https://app.openmemex.dev/mcp` (the default) |
| Your own server | `https://<host>/mcp` |
| Desktop app in Local mode | the address shown in *Settings → This device* once *AI assistants* is on, such as `http://127.0.0.1:47821/mcp` ([mcp.md](mcp.md#the-desktop-app-in-local-mode)) |

Set it when installing from a shell:

```sh
claude plugin install memex@memex --config mcp_url=https://memex.example.com/mcp
```

or change it later: `/plugin configure memex@memex` in a session (or **Configure options**
on the plugin in `/plugin`). After a change, sign in again with `/mcp`: a sign-in belongs
to one address.

In Local mode the browser page says to approve in the Memex app, and the consent screen is
in the app window. The app has to be running for the tools to answer.

### What each piece does

| Piece | File | What it does |
|---|---|---|
| MCP server `memex` | `.mcp.json` | Connects Claude Code to the address above over streamable HTTP. Shown as `plugin:memex:memex` in `/mcp`; its tools are named `mcp__plugin_memex_memex__<tool>`. |
| Skill `memex:memory` | `skills/memory/SKILL.md` | Loaded by Claude when a task may depend on your context or when something is worth keeping. Says how to recall (profile note, search, sections), what to write and what never to write (secrets), where, how to avoid duplicates, and to archive rather than delete. |
| `/memex:remember [text]` | `skills/remember/SKILL.md` | Saves what you typed, or the last decision of the conversation, in the right note. |
| `/memex:recall [topic]` | `skills/recall/SKILL.md` | Looks a topic up and answers with the paths of the notes. Changes nothing. |
| `/memex:save-session [brain or folder]` | `skills/save-session/SKILL.md` | Proposes a summary of what the session decided and did, shows you the text and the destination, and writes after you agree. |
| Hook at session start | `hooks/hooks.json`, `hooks/session-start.txt` | When a session starts or after `/clear`, adds one paragraph to Claude's context: read the profile note, search Memex for this project, and carry on without Memex if it is not reachable. |
| Hooks around compaction | `hooks/pre-compact.txt`, `hooks/after-compact.txt` | Before the conversation is compacted, asks the summary to end with the list of what was not saved to Memex. After it, tells Claude to show you that list and offer to save it. |

The three commands only run when you type them. The hooks are each one `cat` of a text file
shipped with the plugin: they read nothing from your project, contact nothing, keep no
state, and take a few milliseconds. They say the same thing whether Memex answers or not;
when it does not, Claude Code reports the server as failed and the session goes on without
it.

There is no hook at the end of a session: Claude Code runs such hooks after the
conversation is over and discards what they print, so nothing could be proposed to you
there. Use `/memex:save-session` before you leave.

On Windows the hooks run in Git Bash when it is installed and in PowerShell otherwise;
`cat` exists in both. This was not tested on Windows.

### Remove

```text
/plugin uninstall memex@memex
/plugin marketplace remove memex
```

(or `claude plugin uninstall memex@memex` and `claude plugin marketplace remove memex` in a
shell). This removes the server entry, the skills and the hooks. It does not revoke the
access Claude Code was given: do that in Memex, *Settings → Connected AIs*.

### For maintainers

The marketplace is `.claude-plugin/marketplace.json` at the root of this repository and the
plugin is `plugins/claude-code/`. Check both after a change:

```sh
claude plugin validate plugins/claude-code
claude plugin validate .
```

The manifest sets no `version` on purpose, and the validator warns about it: without one,
Claude Code takes the commit as the version, so users get every change of the plugin; with
one, they would stay on it until the number is changed.

## Codex

Codex reads MCP servers from `config.toml`, skills from `~/.agents/skills`, instructions
from `AGENTS.md` and hooks from `hooks.json`. `plugins/codex/` has one file for each, and a
script that puts them in place.

### Install

From a checkout of this repository:

```sh
plugins/codex/install.sh            # shows what it would change, then asks
codex mcp login memex               # opens the Memex consent screen
```

The script copies four skills to `~/.agents/skills/` and appends a marked
`[mcp_servers.memex]` block to `~/.codex/config.toml` (`$CODEX_HOME/config.toml` when that
variable is set). It prints the list of changes first and asks before making them; run
without a terminal, it stops after the list unless `--yes` is given. A file that exists is
copied to `<file>.memex-backup-<time>` before it is edited, an MCP server named `memex`
that you configured yourself is left alone, and running the script again changes nothing.
It makes no network request.

| Option | Effect |
|---|---|
| `--url <address>` | Address of the MCP endpoint, instead of the hosted service |
| `--agents` | Also append the Memex guidance to the global `AGENTS.md` of Codex |
| `--hooks` | Also install a reminder at session start, only when Codex has no `hooks.json` yet |
| `--uninstall` | Remove what the script installed |
| `--yes` | Do not ask |

By hand, the same is: copy the folders of `plugins/codex/skills/` into `~/.agents/skills/`,
and copy one block of [`plugins/codex/config.toml`](../plugins/codex/config.toml) into
`~/.codex/config.toml`.

### Your own server, or the desktop app in Local mode

```sh
plugins/codex/install.sh --url https://memex.example.com/mcp
plugins/codex/install.sh --url http://127.0.0.1:47821/mcp     # the address the app shows
```

or, in `config.toml`:

```toml
[mcp_servers.memex]
url = "https://memex.example.com/mcp"
```

Then `codex mcp login memex`. Codex runs the OAuth sign-in of the server and opens the
Memex consent screen in your browser; on a machine without one, `codex mcp login memex
--no-browser` prints the address to open. Codex keeps the tokens; none is written in
`config.toml`. In the IDE extension the server appears under *MCP
servers* with an **Authenticate** button.

### What each piece does

| Piece | File | What it does |
|---|---|---|
| MCP server `memex` | `config.toml` | Three ready-to-copy blocks: hosted service, your own server, Local mode. |
| Skill `memex` | `skills/memex/SKILL.md` | The same guidance as the Claude Code skill. Codex picks it by its description, or you name it with `$memex`. |
| `$memex-remember`, `$memex-recall`, `$memex-save-session` | `skills/memex-*/` | The three commands, as skills that only run when you name them (`agents/openai.yaml` turns implicit invocation off). |
| Guidance always in context | `AGENTS.md` | A short block to paste into `~/.codex/AGENTS.md` or the `AGENTS.md` of a project, for when you want Codex to consult Memex without relying on the skill being picked. `install.sh --agents` appends it to the global file. |
| Reminder at session start | `hooks/hooks.json`, `hooks/session-start.txt` | A `SessionStart` hook that prints the reminder. Codex does not run a hook until you reviewed it with `/hooks`. |
| Plugin manifest | `plugin.json`, `.agents/plugins/marketplace.json` at the root of the repository | Lets Codex install the four skills as a plugin (see below). |

### As a Codex plugin

Codex also has plugins and marketplaces. This repository declares one, with the skills only:

```sh
codex plugin marketplace add mlafraise/memex
```

then install **memex** from `/plugins`. The MCP server is still configured in `config.toml`
as above: a Codex plugin cannot ask for the address of a server, and the sign-in addresses
it would have to declare differ from one Memex to the next.

This path was written from the Codex documentation and **has not been run**: `plugin.json`
was checked against the published schema, the marketplace file against the documented
example only. If it does not work, use `install.sh`, which was.

### What Codex cannot do here

- **No proposal before compaction.** Codex has a `PreCompact` hook, but it can only stop the
  compaction; what it prints is ignored, so it cannot ask the summary to keep track of what
  was not saved.
- **Nothing at the end of a session.** `SessionEnd` hooks run for one second and cannot say
  anything to the model. A `Stop` hook can make Codex continue after every answer, which
  would be a nag on each turn: it is not used.
- **The address is not asked for.** It is a line of `config.toml`.
- **Custom slash commands are deprecated** in Codex in favour of skills, hence `$memex-recall`
  rather than `/memex:recall`.
- **Plugins are not available in the Codex IDE extension**; skills, `AGENTS.md` and
  `config.toml` are.

### Remove

```sh
plugins/codex/install.sh --uninstall
```

It removes the four skills (one you changed is moved to `~/.agents/memex-backups/` instead),
the marked block of `config.toml` and the marked block of `AGENTS.md`, after a backup of
each file. If you installed the hook, remove its entry from `~/.codex/hooks.json` yourself.
Revoke the access itself in Memex, *Settings → Connected AIs*.

## What was and was not tested

- Claude Code 2.1.340: both manifests pass `claude plugin validate`; the plugin was
  installed from the marketplace into an empty configuration; the address option reaches
  the server entry, by default and when set; against a running Memex the server shows
  *Needs authentication*, and against a closed port *Failed to connect* while the session
  goes on; in a real session the start hook's text reached Claude and the skill was listed.
- Not tested: the sign-in from Claude Code's `/mcp` screen, the two compaction hooks in a
  real compaction, Windows.
- Codex: nothing was run in Codex, which was not installed where this was written. The
  install script was run against a scratch home directory (install, run twice, change of
  address, changed skill, uninstall) and passes `shellcheck`; `config.toml` parses as TOML.
  The sign-in, the skills, the hook and the plugin marketplace are untested.
