# Connecting AIs over MCP

Memex speaks the [Model Context Protocol](https://modelcontextprotocol.io). An AI such as
Claude can connect to your instance and read, search and edit notes **on behalf of one
user, with exactly the rights that user chose to give it**.

## The endpoint

```
https://<host>/mcp
```

- Transport: MCP *streamable HTTP*. The client sends JSON-RPC in `POST` requests.
- Authentication: OAuth 2.1 bearer tokens (`Authorization: Bearer …`). Clients discover
  the authorization server by themselves: an unauthenticated request gets a `401` with
  `WWW-Authenticate: Bearer resource_metadata="https://<host>/.well-known/oauth-protected-resource"`.
  You never copy a token by hand.
- Use the URL without a trailing slash.

The desktop app in Local mode has an endpoint of its own, described
[below](#the-desktop-app-in-local-mode).

## Connecting a client

In every case the flow is the same: you give the client the URL, it opens a browser window
on your Memex instance, you sign in and land on the **consent screen**. There you tick the
brains and folders the AI may see, choose for each whether it may only read or also edit,
and approve.

### Claude (claude.ai and Claude Desktop)

1. Open **Settings → Connectors → Add custom connector**.
2. Name it `Memex` and paste `https://<host>/mcp` as the URL.
3. Click **Connect**. The Memex consent screen opens: tick the folders, approve.
4. In a conversation, enable the connector from the tools menu.

The instance must be reachable from the internet for claude.ai (Anthropic's servers make
the requests, not your browser).

### Claude Code

```sh
claude mcp add --transport http memex https://<host>/mcp
```

Then run `/mcp` inside Claude Code and choose **Authenticate** to go through the consent
screen.

The [Memex plugin for Claude Code](plugins.md#claude-code) does this for you and adds a
skill, three commands and reminders at the start of a session.

### Codex

Add the server to `~/.codex/config.toml`, then sign in:

```toml
[mcp_servers.memex]
url = "https://<host>/mcp"
```

```sh
codex mcp login memex
```

[plugins.md](plugins.md#codex) has the skills and the optional pieces that go with it.

### Cursor

Add the server to `~/.cursor/mcp.json` (or `.cursor/mcp.json` in a project):

```json
{
  "mcpServers": {
    "memex": {
      "url": "https://<host>/mcp"
    }
  }
}
```

Cursor shows a **Needs login** button next to the server; it opens the consent screen.

### Other clients

Any client that supports streamable HTTP with OAuth works the same way. Clients limited to
stdio servers can go through a bridge such as `mcp-remote`.

### The desktop app in Local mode

A device without a server serves MCP itself, on a computer, once *AI
assistants* is turned on in *Settings → This device*
([apps.md](apps.md)). The address is shown there:

```
http://127.0.0.1:<port>/mcp
```

It answers programs running on the same computer only. Give it to the
client as above (`claude mcp add --transport http memex
http://127.0.0.1:47821/mcp`, or the `url` of Cursor's configuration).
The flow is the standard one, with one difference: the browser page says
to approve in the Memex app, and the consent screen is in the app
window. The page returns to the client once you have answered.

For an assistant that does not run on the computer (claude.ai, another
machine), open a tunnel in the same panel and give the public address it
shows instead. A temporary address changes every time the tunnel starts.

## Memex as the assistant's memory

An assistant that is only given tools uses them when asked to. For Memex to work as a
memory, the assistant has to consult it and write to it without being told each time. Two
things make that happen in every MCP client, with nothing to install: the instructions the
server sends, and the profile note. The [plugins](plugins.md) for Claude Code and Codex add
commands and reminders on top.

### What the server tells the assistant

The answer to `initialize` carries `instructions`, which MCP clients add to the context of
the conversation. They are paid for in tokens in every conversation, so they are short
(about 180 tokens, measured with the `o200k_base` and `cl100k_base` tokenizers; other
models count differently). This is the whole text:

```text
Memex is the user's long-term memory: Markdown notes in "brains" (folder trees), limited to
what the user shared with you.

Recall: before answering anything that may depend on the user's context, projects or past
decisions, call `list_brains`, read each `profile` note it lists (who the user is, their
preferences), then `search` the relevant brain.

Remember: when a decision, preference, fact or outcome is worth keeping, save it in the
brain and folder where it belongs. Search first and update the existing note (`edit_note`,
`append_note`) rather than creating a duplicate. Link related notes with [[wiki links]].

Outdated notes: use `archive_note`, with `superseded_by` when a newer note replaces it,
rather than deleting. Pin a note (`pinned: true`) only when the user asks or says it is
permanent; never unpin, archive or delete a pinned note on your own.

Some folders may be read-only: if a write is refused, tell the user instead of retrying.
```

A connection approved without write access gets a shorter text (about 110 tokens): the
first two paragraphs, then

```text
This connection is read-only: do not call the writing tools. When something is worth
remembering, tell the user so that they can save it.
```

The server knows which one to send because the endpoint is stateless: the `initialize`
request carries the access token like every other request. The instructions change nothing
to what a connection may do: [permissions](#permissions) are enforced by the tools, whatever
the assistant was told.

What a client does with `instructions` is up to the client: the protocol lets it pass them
to the model, and does not oblige it to. Claude Code does. A client that ignores them still
sees the `profile` of each brain in `list_brains` and the descriptions of the tools, and can
be given the same guidance once in its own instruction file (see the snippet for Codex in
[plugins.md](plugins.md#codex)). There is no setting to turn the instructions off.

How to use each tool (paths, `expected_hash`, reading a long note by `outline` then
`section`) is in the descriptions of the tools, which the client sends to the model anyway.

### The profile note

The profile note of a brain is the note **`Profile.md` at the root of that brain**. It says
who the brain is about and how its owner wants assistants to work: who you are, what you
work on, the language and tone you want, what never to do. In a brain shared by a team it
describes the team or the project.

- It is an ordinary note: you write it, it is synced, versioned and shared like any other,
  and it opens in Obsidian.
- `list_brains` returns `"profile": "Profile.md"` for each brain that has one **and** whose
  profile the connection may read. Nothing else is added to the conversation: the assistant
  reads the note with `read_note` when it starts working with the brain.
- It follows the rights chosen on the consent screen. A connection that was only given
  `Clients/` does not learn that the note exists. To let an assistant read the profile but
  not the rest, share `Profile.md` alone.
- Memex never creates it for you, and neither does an assistant unless you ask. In the web
  interface, open the command palette (Ctrl/Cmd+K) and choose **Create the profile note**;
  once it exists the same place offers **Open the profile note**.

It is one note per brain, at a fixed path, rather than a setting of the account or a brain
set apart for it, because rights in Memex are attached to brains and folders: the note is
shared, hidden and revoked by what already exists, and what an assistant learns about you
is exactly what you put in a brain you opened to it. The name is case-sensitive.

## Tools

Every tool except `list_brains` and `create_brain` takes a `brain` argument: the brain id or its slug. Paths
are relative to the root of the brain and use `/` (for example `Clients/Martin/brief.md`).

| Tool | What it does |
|---|---|
| `list_brains` | Brains the AI can access: id, slug, name, its permission level, number of readable files, and `profile`, the path of the brain's [profile note](#the-profile-note) when it has one the AI may read. |
| `create_brain` | Creates a new, empty brain (`name`) owned by the user, and opens it to the AI with read and write access. Refused unless the user ticked **Can create new brains** on the consent screen. |
| `list_directory` | Folders and files under a folder (`path`, default: the root; `recursive`, default: false), with size, hash, last change and level. Archived notes are marked `archived`, pinned notes `pinned`. |
| `read_note` | Text of a note with its content hash, last modification time and author. With `outline: true`: only its headings (`level`, `heading`, estimated `tokens` of the section) and the estimated `tokens` of the whole note. With `section`: only the text under that heading, sub-sections included. Archived passages are left out and counted (`archived_passages`) unless `include_archived` is set; `archived` and `superseded_by` say when the note itself is outdated, `pinned` that the user asked never to forget it. |
| `write_note` | Creates a note or replaces its whole content. With `expected_hash` the write is refused if the note changed since it was read. |
| `edit_note` | Replaces an exact piece of text (`old_text` → `new_text`). The text must occur exactly once unless `replace_all` is set. |
| `append_note` | Adds text at the end of a note; creates the note if it does not exist. |
| `move_path` | Moves or renames a note or a folder. |
| `delete_path` | Deletes a note, or a folder and everything in it; returns the number of files deleted. Refused for a pinned note or a folder holding one. |
| `create_folder` | Creates an empty folder. |
| `archive_note` | Archives a note that is outdated, or restores it (`archived: false`). With `superseded_by`: marks it as replaced by that note. With `section` or `text`: archives or restores only that passage of the note. Nothing is deleted. With `pinned: true` or `false` instead: pins the note or unpins it. |
| `search` | The passages that best answer a `query`: full-text search, fused with semantic search where it is enabled (see [below](#how-search-answers)). Returns `mode` (`hybrid` or `keyword`), `results` (path, title, heading path, excerpt, day of last change), `truncated` and `tokens`. Options: `limit` (default 10, at most 50), `max_tokens` (default 2000), `neighbors` (default 0), `include_archived` (default false), `folder` (default: the whole brain). |
| `get_links` | Outgoing links, backlinks and unresolved wiki links of a note. |
| `recent_changes` | Latest changes in a brain (`limit` default 20): path, operation, author, interface, AI client, time (UTC). |

Results are small JSON objects. When something goes wrong (note not found, no permission,
conflict, no match for an edit…) the tool returns an error message the AI can read and
react to, for example by reading the note again.

Safeguards:

- `edit_note` and `append_note` only write if the note is still the version they read,
  and retry once otherwise, so a simultaneous edit by a human is never overwritten.
- `read_note` refuses binary files and more than 1 MiB of text in one call (the AI is told
  to read the note's `outline`, then one `section`, or to use `search`).
- `search` runs entirely on the Memex server, semantic part included: the query and the
  notes are not sent to any embedding service.
- Deleted or overwritten notes stay in the brain's history and can be restored from the
  web interface.
- `write_note` refuses to replace a note when the new content drops one of its archived
  passages, which `read_note` leaves out by default: the AI is told to use `edit_note` or
  `append_note`, or to read the note with `include_archived`.
- `write_note`, `edit_note` and `append_note` refuse a change that drops `pinned: true`
  from the front matter of a pinned note or archives it: the AI is told to unpin it with
  `archive_note` if that is what the user asked. (A person editing the front matter in
  the editor is free to do so.)
- `delete_path` refuses a pinned note, and a folder holding one, with `error-pinned`.
  `move_path` is allowed and keeps the pin.

### Archiving instead of deleting

There are 14 tools; `archive_note` is the only one soft forgetting adds. Archiving,
restoring, "replaced by" and passages are one tool because they are one decision for the
AI ("this is outdated") with the same arguments, and every tool description is paid for in
each conversation. `archive_note` is a write tool: it needs the write scope and the right
to write the note, exactly like `edit_note`. Reading archived content is not a tool but an
argument, `include_archived`, on the two tools that read (`search` and `read_note`).

- `archive_note {brain, path}` archives the note; `archived: false` restores it and
  removes a `superseded_by` mark. Calling it twice changes nothing.
- `superseded_by: "Folder/New note.md"` marks the note as replaced by another note of the
  same brain. `read_note` on the old note then returns `superseded_by` (the path of the
  new note, when the AI may read it) and a `notice` saying so.
- `section` (a heading, as for `read_note`) or `text` (exact text that occurs once)
  archives that passage only. With `archived: false`, any text of the archived passage
  restores it. A passage cannot be marked as replaced by a note: "replaced by" is for
  whole notes.

By default `read_note` returns the note without its archived passages, with
`archived_passages` (how many were left out) and a one-line `archived_notice` saying how
to read them. `outline` and `section` work on the same visible text. The `hash` is always
the hash of the whole file. With `include_archived` the passages come between their two
marker lines (`<!-- memex:archived -->` … `<!-- /memex:archived -->`). `search` with
`include_archived` also returns archived notes, marked `"archived": true`, and looks into
archived passages by keywords (their text has no vector: semantic search works on what is
current).

### Pinning: "never forget this"

A pinned note (`pinned: true` in its front matter) is never proposed for sorting and
cannot be archived or marked as replaced until it is unpinned. Pinning is not a 15th tool
but one more argument of `archive_note`, the tool that already holds what an AI decides
about the place of a note in memory:

- `archive_note {brain, path, pinned: true}` pins the note, `pinned: false` unpins it.
  `pinned` goes alone: with `archived`, `superseded_by`, `section` or `text` the call is
  refused (`error-invalid`). Same scope and rights as any write, one attributed entry of
  the history.
- Archiving, superseding or deleting a pinned note fails with `error-pinned`; pinning an archived
  or replaced note fails with `error-pin-archived` (restore it first). Archiving a
  *passage* of a pinned note is allowed.
- `read_note` returns `"pinned": true`, `list_directory` marks the entry, and each
  `search` result of a pinned note carries `"pinned": true`. Search does not rank pinned
  notes higher.

The instructions tell the assistant to pin only when the user asks for it or says
something is permanent, and never to unpin, archive or delete a pinned note on its own
initiative. A typical use is the [profile note](#the-profile-note): pin `Profile.md` and
no clean-up, by a person or an assistant, will archive it.

## How `search` answers

`search` is built for a reader that pays for every token: it returns passages, not notes,
and stops at a budget.

- **One tool, two modes.** The full-text index (BM25; every word of the query must occur
  in the note, the last one as a prefix, `"quoted words"` as a phrase) always runs. Where
  [semantic search](semantic-search.md) is enabled and its model loaded, the vectors run
  too and the two rankings are merged by reciprocal rank fusion (`k = 60`). The answer
  says which happened: `"mode": "hybrid"` or `"mode": "keyword"`. In hybrid mode each
  result also says which side found it (`"match"`: `keyword`, `semantic` or `both`).
- **Passages.** A result is one passage of a note, at most 1200 characters: for a note
  found by its words, the passage holding the most words of the query; for a note found by
  meaning only, the passage closest to the query. It comes with the note's `path` and
  `title`, the `heading` path above the passage (`Travel > Expenses`) and the day the note
  was last changed (`updated`). `read_note` with that `heading` as `section` returns the
  whole section.
- **Token budget.** Results are added best first until `limit` is reached or the next one
  would exceed `max_tokens` (default 2000, accepted from 200 to 20000); the last excerpt is
  shortened to fit when at least 80 characters of it remain. `truncated` is true when the
  budget ended the list. Tokens are estimated as **one token per four characters, rounded
  up**, of the JSON of each result; `tokens` is the total. This is an estimate, not the
  count of any tokenizer: it tends to be high for English prose and low for code and for
  scripts written without spaces. The few fields around the results are not counted, and
  MCP sends a tool result twice (as text and as structured content); the budget is for one
  copy.
- **Recency and use.** Before fusion, the score of each note in each ranking is multiplied
  by two factors.
  - Recency: `1 + 0.10 × 0.5^(age in days / 30)`, where the age is counted from the last
    modification: 1.10 for a note changed now, 1.05 after 30 days, 1.025 after 60, 1 for
    an old note.
  - Disuse: `1 − 0.10 × (1 − 0.5^(max(0, d − 90) / 180))`, where `d` is the number of days
    since the note was last used, that is modified or read, by a person or by an AI
    client: 1 for 90 days, then 0.95 after 270 days, 0.925 after 450, never below 0.90.

  Their product stays between 0.90 and 1.10, so the two together only decide between notes
  whose scores are within 22 % of each other (1.10 / 0.90); a note that matches clearly
  better stays ahead whatever its age, and no note is ever dropped from the results by
  them: demotion reorders, it does not hide. Reads are not recorded in an encrypted brain,
  where the last use is the last modification. The search of the web interface is not
  reordered by either factor.
- **One folder.** With `folder` (a path such as `Clients/Martin`), only the notes of that
  folder and of its sub-folders are candidates, on the full-text side and on the vector
  side alike. `limit` and `max_tokens` are therefore spent on the folder alone: its best
  passages come back even when a thousand notes elsewhere in the brain match better. This
  is the way to search a large brain when the folder is known; filtering the results of a
  search of the whole brain by path can leave nothing. Whole path segments are compared,
  with their case. The caps chosen at consent still apply: a folder the client cannot see
  answers like one that does not exist, with no result.
- **Linked notes.** With `neighbors` set to 1–5 (default 0: none), each of the first three
  results lists up to that many notes it links to, then notes linking to it, as `links`
  (`path` and `title` only). They count in the budget and are the first thing dropped when
  a result does not fit.

### Measured latency

The benchmark generates a brain (10 000 notes of 2 to 6 sections with three wiki links
each, plus 20 long notes of 150 sections), indexes it, and times `tools/call` requests
over HTTP on the loopback interface, from the client, until the response body is read:

```sh
cargo test -p memex-mcp --release --test bench -- --ignored --nocapture
```

`MEMEX_BENCH_NOTES` and `MEMEX_BENCH_CALLS` change the size of the brain and the number
of calls per line; `MEMEX_BENCH_MODEL_DIR=<unpacked model directory>` also measures hybrid
mode with the real model. The numbers below are one run and say nothing about other
machines, other brains or a server under load: run it where it matters.

Measured on 2026-12-04 on an Intel Xeon @ 2.10 GHz virtual machine (4 logical cores,
16 GB RAM, Linux x86_64), release build, one client, 400 calls per line after 20 warm-up
calls. The brain held 10 020 notes (47.8 MB of Markdown, 30 059 links); semantic search
held 68 790 passages. Queries are, in equal parts, one common word, two words, and three
or five consecutive words of a note. "results" and "tokens" are means per call.

| `search`, full-text mode | p50 ms | p95 ms | max ms | results | tokens |
|---|---:|---:|---:|---:|---:|
| defaults (10 results, 2000 tokens) | 4.74 | 13.08 | 29.11 | 8.5 | 1964 |
| `max_tokens` 500 | 3.55 | 5.68 | 10.26 | 2.4 | 495 |
| `limit` 50, `max_tokens` 20000 | 10.87 | 45.30 | 68.74 | 45.8 | 11304 |
| `neighbors` 5 | 5.52 | 11.41 | 25.18 | 7.5 | 1987 |
| client limited to 1 folder of 20 | 10.32 | 15.50 | 25.46 | 6.4 | 1522 |

| `read_note` | p50 ms | p95 ms | max ms | note kB | bytes returned |
|---|---:|---:|---:|---:|---:|
| typical note, whole | 0.59 | 0.86 | 2.28 | 4.5 | 4484 |
| typical note, `outline` | 0.85 | 1.14 | 2.74 | 4.5 | 297 |
| typical note, `section` | 0.80 | 1.15 | 2.65 | 4.5 | 1000 |
| long note, whole | 1.64 | 1.98 | 3.79 | 150.1 | 150120 |
| long note, `outline` | 1.67 | 2.17 | 3.84 | 150.1 | 7340 |
| long note, `section` | 1.05 | 1.30 | 3.24 | 150.1 | 979 |

| `search`, hybrid mode, hash embedder | p50 ms | p95 ms | max ms | results | tokens |
|---|---:|---:|---:|---:|---:|
| defaults (10 results, 2000 tokens) | 9.23 | 16.45 | 27.80 | 9.3 | 1797 |
| `neighbors` 5 | 10.91 | 16.60 | 29.57 | 8.6 | 1899 |
| client limited to 1 folder of 20 | 11.99 | 19.27 | 33.25 | 8.5 | 1763 |

| `search`, hybrid mode, real model | p50 ms | p95 ms | max ms | results | tokens |
|---|---:|---:|---:|---:|---:|
| defaults (10 results, 2000 tokens) | 10.15 | 17.51 | 35.31 | 9.7 | 1799 |
| `neighbors` 5 | 12.14 | 18.46 | 26.44 | 8.9 | 1910 |
| client limited to 1 folder of 20 | 12.32 | 19.20 | 33.10 | 9.5 | 1871 |

Notes on these figures:

- "real model" is `potion-multilingual-128M`, the model Memex installs; the hash embedder
  is the stand-in used by the tests and only shows the cost of the vector scan and fusion.
- The links of a brain are resolved once and kept until the brain changes. The `neighbors`
  lines measure the kept state; before that was added, resolving them on every call
  measured 66 ms (p50) and 102 ms (p95) in full-text mode on the same brain. The first
  `neighbors` search after a change resolves them again; that call was not measured apart.
- A client limited to one folder measured slower in full-text mode than one that reads
  everything. The cause was not profiled; the index is paged through until enough readable
  notes are found, which is the likely one.
- The time to build the brain (about 260 s here, dominated by indexing notes one by one)
  is not part of any figure.

## Permissions

- **Never more than the user.** An AI acts for the user who approved it. Whatever that user
  cannot see or change, the AI cannot either.
- **Per-folder caps chosen at consent.** On the consent screen the user ticks the brains
  and folders to share and picks *read* or *edit* for each. Everything else does not exist
  as far as the AI can tell: it is absent from listings and from the results of `search`
  (excerpts and linked notes included; it does not even influence the ranking), and
  reading it, whole, as an outline or by section, answers "not found", exactly like a
  path that really does not exist.
- **No administration.** A connected AI can never delete a brain, nor change who has
  access to what, even when the user is an owner or an administrator. It creates a brain
  only when the user ticked "Can create new brains" on the consent screen.
- **Read-only connections.** If the connection was approved without write access, every
  writing tool answers with a permission error.
- **Everything is attributed.** Each change made by an AI is recorded in the history with
  the user's name, the interface (`mcp`) and the name of the AI client.
- **Encrypted brains.** A connected AI reads and writes an
  [encrypted brain](encryption.md) like any other when the user ticked it
  on the consent screen: its tokens carry the key of that brain. A
  connection approved before the brain was encrypted, or before the user
  could open it, gets an error asking to reconnect: revoke it in
  **Settings → Connected AIs** and connect the client again. A brain the
  user cannot open at consent time (signed in without the password) is
  not offered on the consent screen. `create_brain` never creates an
  encrypted brain.
- **Revocation.** Open **Settings → Connected AIs** in Memex to see every connected client,
  what it may access and when it was last used, and to revoke it. Revocation is immediate:
  the next request of that client is refused.

## Stateless JSON responses and quick tunnels

The endpoint is deliberately simple on the wire:

- It is **stateless**: there is no `Mcp-Session-Id`, every request stands alone, and a tool
  call works without a prior `initialize` on the same connection. The server can restart at
  any time without clients noticing.
- Every `POST` is answered with one plain `application/json` body. The server never opens an
  SSE stream, and a `GET` on the endpoint answers `405 Method Not Allowed` (that is how a
  server tells MCP clients it has no server-to-client stream).

This matters behind proxies that buffer or cut event streams, **Cloudflare Quick Tunnels**
in particular: plain request/response JSON goes through them untouched.

In quick-tunnel mode the public URL (`https://<random-words>.trycloudflare.com`) **changes
every time the server restarts**. The connection configured in the AI client then points to
an address that no longer exists: remove the connector and add it again with the new URL
(`https://<new-host>/mcp`), then approve the consent screen again. For a stable setup use a
named tunnel or your own domain, so that the URL never changes.

## Embedding the endpoint

The endpoint lives in the `memex-mcp` crate:

```rust
let mcp = memex_mcp::router(memex_mcp::McpConfig { service, authenticate, public_url });
let app = axum::Router::new().nest_service("/mcp", mcp);
```

`authenticate` turns a bearer token into a `Principal` (with `via = Mcp`, the client name
and the restrictions chosen at consent) and `public_url` returns the current public base
URL, used in the `WWW-Authenticate` challenge. With `nest_service` both `/mcp` and `/mcp/`
reach the endpoint; with `Router::nest` only `/mcp` does (axum does not route the
trailing-slash form to a nested router).
