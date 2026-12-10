# Memex

**The long-term memory of your AI assistants, shared with you and your team.**

Open source under the [Apache License 2.0](#license). Self-hosted.

An AI assistant forgets you when the conversation ends, and again when you
switch to another one. Memex is where they remember: every assistant you
connect (Claude, Cursor, anything that speaks MCP) recalls from it before
answering and writes down what is worth keeping, so the next conversation,
the next assistant and the next teammate pick up where the last one stopped.

That memory is not a black box. It is made of *brains*: folders of Markdown
notes, compatible with Obsidian, that people read and correct from the web
and desktop apps. An assistant acts on behalf of a user, with exactly that
user's rights — never more.

- **The assistant's memory, not one more tool.** The server tells a
  connected AI to recall before answering and to write down what is worth
  keeping; a `Profile.md` note says who you are. Plugins for Claude Code and
  Codex set it all up.
- **One binary.** API, web UI, MCP server, OAuth 2.1 authorization server and
  sync engine in a single Rust executable with an embedded SQLite database.
- **Your files stay files.** A brain is a plain folder of `.md` files on your
  server. Every change is a commit in a git history kept beside it.
- **Rights per folder.** Owner / editor / read / none, inherited by
  sub-folders. Admins, members and guests. Invitations by link.
- **AIs are first-class, and fenced in.** When an AI connects, you tick the
  folders it may see and whether it may write. Everything it does is signed
  with your name and its own.
- **Search by meaning, on your server.** Optional semantic search with a
  multilingual model that runs inside the binary: a question in French finds
  a note written in English, and nothing is sent to any outside service.
- **A memory that forgets gently.** Archive a note or a few lines of it, or
  say which note replaces it: outdated content leaves search and what AIs
  read, and stays in the file, restorable. Nothing is archived or deleted
  automatically, and a note you pin is never proposed for sorting,
  archived or deleted, by you or by an AI, until you unpin it. Search can be limited to a folder.
- **Made to be embedded.** Scoped API keys, one-time login links, framing by
  the sites you list, an embedded mode, a change feed, signed webhooks and
  an OpenAPI description. All off until you turn them on.
- **Bring your notes.** Import an Obsidian vault, a folder of Markdown
  files or a Notion export in one go, from the browser or the desktop app:
  nothing is overwritten, and a report says what came in, what was renamed
  and what was left out. See [Importing existing notes](docs/import.md).
- **English and French** out of the box, built to take more languages.

- **Apps that work offline.** The desktop app (Linux, macOS, Windows) keeps a
  copy of your brains as plain folders on your disk and syncs them in real
  time, merging concurrent edits. The same app builds for Android and iOS.

> Status: 0.1.0 is the latest stable release; 0.3.0 is in pre-release and
> adds soft forgetting, search in a folder, the assistant's memory, the
> plugins and the integrations above. The desktop apps for Windows and
> macOS are in beta and their builds are not signed yet; signed builds wait
> for the signing certificates described in
> [docs/desktop-release.md](docs/desktop-release.md) and
> [docs/mobile.md](docs/mobile.md).

![Memex web UI](docs/screenshots/note.png)

## Install

On a Debian or Ubuntu server (x86_64 or arm64):

```bash
curl -fsSL https://raw.githubusercontent.com/mlafraise/memex/main/install.sh | sh
```

The script downloads the binary, checks it, and starts an interactive
assistant in your terminal. It asks how the instance should be reached:

| Mode | What it does |
|---|---|
| **IP and port** | Plain HTTP on a port. Good for a LAN or a first try. |
| **Domain** | Detects nginx or Apache and writes a reverse-proxy site (with certbot if available). With neither, Memex serves HTTPS itself with automatic Let's Encrypt certificates. |
| **Tunnel** | No open port. *Quick*: a free Cloudflare quick tunnel, no account (the address changes at every restart). *Permanent*: a named Cloudflare tunnel on your own domain. |

It then creates a `memex` system user, a systemd service, and prints an
**admin key** with a **setup link**. Open the link, create your account, and
do everything else from the app.

The same assistant handles the rest of the server's life. `memex` alone opens
it full screen, with every action as a box to select (arrows, Enter, Esc);
each action is also a command, for scripts:

```bash
memex            # install, update, status, backup, restore, configuration,
                 # notifications, semantic search, admin access, reset, uninstall
memex status
memex backup
memex update
memex config set public_url https://brain.example.com
memex notify set mail --kind resend --field 'from=Memex <memex@example.org>'
memex notify test mail --to you@example.org
```

Without a terminal, on a `dumb` one, or with `--plain`, the same questions
are asked line by line.

Details: [docs/install.md](docs/install.md) ·
[backups](docs/backup.md) · [updates](docs/updates.md).

## Connect an AI

The MCP endpoint is `https://<your-instance>/mcp`.

- **Claude** (claude.ai or Claude Desktop): *Settings → Connectors → Add
  custom connector*, paste the URL.
- **Claude Code**:
  ```bash
  claude mcp add --transport http memex https://<your-instance>/mcp
  ```
- **Cursor**: add `{"mcpServers": {"memex": {"url": "https://<your-instance>/mcp"}}}`
  to `mcp.json`.
- **Codex**: add `[mcp_servers.memex]` with `url = "https://<your-instance>/mcp"`
  to `~/.codex/config.toml`, then `codex mcp login memex`.

The client opens Memex's consent screen. You choose the folders it may read
or write, and it gets tools to list, read, search, write, edit, move and
link notes. Revoke it any time under *Settings → Connected AIs*.

Memex presents itself to the assistant as your long-term memory: it is
told to look things up before answering and to write down what deserves to
be remembered, without you asking each time. Claude Code and Codex get more
with a plugin (commands, a reminder at the start of each session). In
Claude Code:

```text
/plugin marketplace add mlafraise/memex
/plugin install memex@memex
```

Details: [docs/mcp.md](docs/mcp.md) · [plugins for Claude Code and Codex](docs/plugins.md).

## How it works

```
                 ┌──────────────────────── memex (one binary) ───────────────────────┐
 browser ──────▶ │ web UI (Leptos/WASM)                                              │
 AI client ────▶ │ MCP (streamable HTTP) ─┐                                          │
 apps ─────────▶ │ sync protocol ─────────┼─▶ service layer ─▶ vault (files + git)   │
                 │ REST API ──────────────┘   authorize first   store (SQLite)       │
                 │ OAuth 2.1 server                             search (tantivy)     │
                 └───────────────────────────────────────────────────────────────────┘
```

Everything that touches a brain goes through one service layer that checks
the caller's rights first, so the web UI, MCP and sync cannot disagree about
who may do what.

| Crate | Role |
|---|---|
| `memex-core` | Domain types, path validation, permission resolution |
| `memex-store` | SQLite: users, grants, file index, change log, OAuth state |
| `memex-vault` | Files on disk, git history (gix), 3-way merge |
| `memex-search` | Full-text index (tantivy), wiki links, backlinks |
| `memex-embed` | Local embeddings for semantic search: model, tokenizer, chunker, vector search |
| `memex-service` | Every operation on a brain, behind the authorization check |
| `memex-archive` | Soft forgetting: the archived state of notes and passages, read from their Markdown |
| `memex-auth` | Accounts, sessions, invitations, OAuth 2.1 |
| `memex-sync` | Sync protocol: wire types, server engine, client and sync manager |
| `memex-desktop` | The app's local instance: local API, connection to a server, always-on sync |
| `memex-mcp` | MCP tools (rmcp) |
| `memex-notify` | Notification channels: e-mail, Telegram, SMS, WhatsApp, webhooks |
| `memex-api` | HTTP API, OAuth endpoints, real-time events, embedded UI |
| `memex-ui` | The web app (Leptos, CodeMirror 6) |
| `memex-i18n` | Translations shared by the UI, the CLI and notifications |
| `memex-cli` | The `memex` binary: server, installer, backup, update |

The Tauri shell of the desktop and mobile apps lives in `apps/desktop`,
outside the workspace.

Data lives in one directory (`/var/lib/memex` by default):

```
memex.db            users, rights, index, change log
brains/<slug>/      your notes, as plain files
history/<id>.git    one commit per change
index/<id>/         search index (rebuildable)
models/<id>/        embedding model of semantic search, when enabled
```

## Documentation

- [Installation](docs/install.md) · [Backups](docs/backup.md) · [Updates](docs/updates.md)
- [Connecting AIs over MCP](docs/mcp.md) · [Plugins for Claude Code and Codex](docs/plugins.md) · [Integrations](docs/integrations.md)
- [Notifications](docs/notifications.md)
- [Hosting for other people](docs/hosting.md): open sign-ups, quotas, privacy
- [Semantic search](docs/semantic-search.md)
- [Security model](docs/security.md) · [Encrypted brains](docs/encryption.md)
- [Desktop and mobile apps](docs/apps.md) · [How the desktop app works](docs/desktop.md)
- [Releasing the desktop app](docs/desktop-release.md) · [Mobile builds and stores](docs/mobile.md)
- [REST API](docs/api.md) · [Sync protocol](docs/sync-protocol.md)
- [Web UI development](docs/ui.md) · [Releasing](docs/release.md)
- [Design decisions](docs/decisions.md)

## Build from source

Requirements: Rust (stable) with the `wasm32-unknown-unknown` target, and
`wasm-bindgen-cli`.

```bash
cargo install wasm-bindgen-cli --version 0.2.130 --locked
cargo xtask ui --release        # build the web UI into crates/memex-ui/dist
cargo build --release -p memex-cli
./target/release/memex serve    # reads /etc/memex/config.toml, or --config <file>
```

[CONTRIBUTING.md](CONTRIBUTING.md) shows how to run a throwaway local
instance.

Tests:

```bash
cargo test --workspace                    # unit and end-to-end API tests
tests/mcp-interop/run.sh                  # MCP + OAuth against the official MCP SDK
tests/mcp-interop/run-local.sh            # the same against the desktop app in Local mode
crates/memex-ui/e2e/run.sh                # browser tests (Playwright)
crates/memex-ui/e2e/run-desktop.sh        # the app's screens against a real local instance
```

## Roadmap

- **V0** — server, installer, web UI, MCP + OAuth, members, rights, invitations ✔
- **V1** — desktop app (Tauri), local sync, conflict handling in the app ✔
- **V2** — visual history, semantic search, mobile ✔ (store publication pending)

## Contributing

Contributions are welcome, including translations: see
[CONTRIBUTING.md](CONTRIBUTING.md). Report security problems privately, as
described in [SECURITY.md](SECURITY.md).

## License

Memex is open source under the
[Apache License, Version 2.0](LICENSE) (`Apache-2.0`). In short: you may
use, modify, distribute and self-host it, including commercially, as long
as you keep the license and copyright notices; it comes with a patent
grant and without warranty.

The [license text](LICENSE) is what applies; this summary is only a guide.
