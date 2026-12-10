# Design decisions

Decisions that are not obvious from the code, and the reason for each.
Add an entry when a change settles a question a future reader would ask.

## Architecture

- **One service layer (`memex-service`).** Every operation on a brain
  (authorize → vault → store → index → events) lives in one synchronous
  crate. REST, MCP and sync are thin adapters over it, which is what
  guarantees that the three interfaces enforce the same rights.
- **Synchronous core, async edges.** Store, vault, search and service are
  plain blocking Rust; HTTP handlers call them through `spawn_blocking`.
  SQLite and the filesystem are blocking anyway, and tests need no runtime.
- **Git history lives outside the brain folder.** A brain is a plain folder
  (`brains/<slug>/`, Obsidian-compatible) and its history is a bare
  repository in `history/<id>.git`. Trees are built directly with `gix` (no
  index, no working tree), one commit per change. The folder stays clean and
  nothing in it can be mistaken for a repository by other tools.
- **Saves of the editor make one history entry per 5 minutes, and the
  change log is not rewritten for it.** One commit per save cost about
  18 KB and four or five files each (measured under load: 165 000 saves
  took 3.2 GB and 950 000 files), nearly all of it the trees and the
  per-file overhead, and a history of a thousand entries an hour is of no
  use to a reader. The grouping is asked for by the editor (`autosave=1`)
  rather than guessed from timing, so that API clients, AI clients and
  sync keep one entry per write. The window is counted from the first save
  of the entry, not from the previous save: a gap-based rule would turn an
  afternoon of typing into one entry. Three designs were weighed:
  amending the previous change in place (a sync client that already
  pulled it would never hear of the newer content, or would hold a base
  the server forgot: refused); squashing old saves later in housekeeping
  (a device that pulled mid-session and went offline for a week comes
  back with a base that was squashed: its edit would end as a conflict
  copy instead of a merge); and what is implemented: every save is
  appended to the log with its own `seq`, the entry is a view (the
  superseded rows are marked, not listed), the commit of the entry is
  replaced while it is the latest of the brain, and a superseded version
  is deleted only when the server knows nobody but its writer received
  it. "Received" is recorded on the row when content or hashes are served
  (reads, version lists, sync listings, export); it is persistent, and a
  row never marked is the only kind ever removed. The latest superseded
  save is kept regardless, because the answer to the save that replaced
  it may not have reached its writer.
- **Histories are packed by Memex itself, hourly.** `gix` writes loose
  objects only. A pack writer of 150 lines (whole objects, no deltas, the
  same format `git` reads) was preferred to depending on a `git` binary,
  which a self-contained server cannot assume, and to the pack generation
  of `gix-pack`, which would pull its delta machinery for a job that does
  not need it. What must be kept is what `HEAD` reaches **and** the blobs
  the change log points at (versions whose commit was replaced): the
  second set lives in the database, so a plain `git gc` would prune it.
  Do not run `git gc` or `git prune` in `history/`. Deletion happens
  under the lock every commit takes, after looking again at `HEAD` and at
  the log, because a save made while the pack was written can bring an
  unused object back into use (same content saved again); the pack is
  flushed, renamed into place and read back object by object before any
  loose file goes. Every eighth pack, all of it is rewritten into one.
  Not delta-compressed: a save still costs its compressed note and trees
  (about 3 KB packed, against 17 KB loose, for a brain of a hundred notes
  when nothing is grouped); deltas are the next step if disk ever matters
  again.
- **Content hashes are BLAKE3; git object ids are an internal pointer.** The
  `changes` table maps `(path, hash)` to the git blob, which is how the base
  version of a three-way merge is read back.
- **Failed sign-ins are limited per address and per account; successful
  ones are not counted.** Counting every attempt per address locked out
  offices and schools behind one address on a Monday morning. The limits
  are settings (`login_attempts`, `login_account_attempts`,
  `login_window_minutes`) with the former fixed values as defaults. The
  per-account limit is what bounds guessing, so that the per-address one
  can be raised freely. An attempt is counted when it arrives and given
  back when it succeeds, otherwise a burst of parallel guesses would all
  pass before the first failure was recorded. Failures for an account are
  counted apart for each address the account recently signed in from, so
  that someone failing from elsewhere does not keep the owner out; and a
  success does not clear the count of failures from elsewhere, which
  would tell the one failing there that the account exists. See
  [security](security.md#sign-in-limits) for what this does not prevent.
- **A brain's slug is immutable** and is the folder name on disk; the display
  name can change freely.
- **Deleting a brain moves it to `trash/`** in the data directory instead of
  destroying it. The trash is kept forever by default; an instance can set
  `trash_retention_days` to have it emptied automatically
  ([hosting.md](hosting.md)).
- **The web UI is built without Trunk.** `cargo xtask ui` runs
  `cargo build --target wasm32-unknown-unknown` and then `wasm-bindgen`, so
  the only extra tool is `wasm-bindgen-cli`.
- **One i18n mechanism everywhere.** `memex-i18n` embeds the Fluent catalogs
  and serves the UI (WASM), the CLI and the notification templates, rather
  than one library per target. A unit test fails when a key is missing in a
  translation.

## Permissions

- **Grants are keyed by path.** Moving or renaming a folder rewrites its
  grants and OAuth caps in the same SQLite transaction.
- **Prefix matching is case-sensitive.** Paths are case-sensitive, so the
  database runs with `PRAGMA case_sensitive_like = ON`: an operation on
  `clients` must never touch grants under `Clients`.
- **Denials survive folder moves and deletes.** `none` grants are copied to
  the destination and kept at the source, and a deleted folder keeps its
  denials. Otherwise the history of the old path would become readable by
  the people it was hidden from.
- **A move never overwrites a grant** already present at the destination.
- **The past of a vacated path is owner-only.** History is served to the
  current readers of a path only while a file still lives there. Rights are
  attached to paths, so the history of a path that was moved away or deleted
  must not go to whoever can read that location today.
- **Folder moves and deletes need write access everywhere below.** They are
  refused when the caller holds a narrower right anywhere under the folder,
  whether or not that sub-folder contains files, so the answer reveals
  nothing about hidden content.
- **A parent of a readable folder is listed but not readable.** A guest with
  access to `Clients/Martin` sees `Clients` as a folder containing only
  `Martin`.
- **Unreadable means missing.** A path the caller cannot read answers 404,
  never 403, across REST, MCP and sync, so folder names do not leak.
- **A link to an unreadable note looks like a broken link**, so links cannot
  be used to probe which hidden notes exist.
- **Instance admins can read every brain of a closed instance.** They
  administer the server and could read the files on disk anyway. On an
  instance anyone can join (`registration` is `open`) the role gives no
  access to brains: the people who run a public instance should not come
  across other people's notes while doing so. That promise outlives the
  setting: what was created while anyone could join stays out of the
  role's reach after registration is closed, or closing it would be a
  way to read what strangers were told was theirs. The role still shows
  the name and the owners of every brain, which running an instance takes. It is documented as an
  application rule, not as protection against whoever controls the
  machine ([hosting](hosting.md)).
- **Members cannot create brains by default** (`allow_member_brains` is
  off); an admin enables it in the settings.
- **OAuth clients are capped at `editor`.** A delegated client can never
  change grants or delete a brain, even for an owner or an admin.

## API and sessions

- **CSRF defense is `SameSite=Lax` plus an `Origin` check**, not a token.
  A state-changing request authenticated by cookie must carry no `Origin` or
  the instance's own, scheme included. The WebSocket handshake is checked
  the same way.
- **Files are never served as active content.** Notes and attachments come
  from the same origin as the app, so every file response carries a
  `sandbox` CSP and `nosniff`, and anything that is not a known-safe type is
  a download.
- **The admin key is single-use and stored hashed.** If the server starts on
  an empty instance with no key at all (run without the installer), it
  creates one and logs the setup link.
- **Invitations are validated again when accepted.** The author must still
  exist, be enabled and still own each folder; disabling or deleting a user
  revokes their invitations.
- **Sensitive account changes need the password.** Changing the account
  e-mail requires the current password, and a password reset revokes the
  account's AI connections.
- **The event stream judges every event against current rights.** An event
  is handed only to the sockets of the users it may concern (those holding
  a grant on the brain, the administrators where the role opens every
  brain), and each socket then decides whether its session may see it. What
  a socket found about its session and its rights is remembered only while
  nothing that could change either has been written: the database counts
  every write to sessions, users, grants, brains, keys and settings, and a
  socket whose count is behind checks its credentials and rights again
  *before* sending. A logout, a password change, a disabled or deleted
  account, a role change, a revoked grant or a deleted brain therefore
  applies to the very next event, as it did when every event was checked
  against the database; so does the expiry time of the session. Every 25
  seconds the credentials are checked whatever the counts say, and the
  stream closes when the session has ended. Nothing is remembered about
  encrypted brains: their events are checked with the session's keys each
  time. A socket too slow to follow is told to `resync`, alone.
- **Password hashing is bounded.** At most one Argon2id run per core is in
  progress at a time; the others wait their turn. A burst of sign-ins then
  costs a fixed amount of memory (19 MiB per core, kept and reused, wiped
  after each use) instead of 19 MiB per request in flight, and finishes no
  later, the cores being the limit either way.
- **Search indexes are opened on demand and closed when idle.** A search
  opens the index of its brain for reading; only a write gives it a writer
  (threads, a memory budget, the lock of its directory). The writer is
  given back after ten seconds without a write, the index is closed after five
  minutes without use, and at most 512 stay open, the least recently used
  going first. An index in use is never closed, so a brain never has two.
- **Rate-limit keys come from the right-most `X-Forwarded-For` entry**
  (behind a trusted proxy) or from the socket address. Headers a client can
  set freely would let it choose its own bucket. Per-account login limits
  count failures only, so successful logins never lock an account.

## Hosted mode

- **Open registration is a database setting, closed by default**, and only
  takes effect with an e-mail channel: every sign-up confirms its address,
  so an instance that cannot send e-mail does not accept sign-ups.
- **Opening registration turns `allow_member_brains` on once.** It is not
  forced afterwards: an operator may want members who only collaborate.
  Closed instances keep their defaults.
- **Stricter privacy is tied to `registration = open`**, not to a separate
  switch: no member directory, sharing by exact e-mail address with one
  answer for every address, random suffix on the address of a member's
  brain, confirmation of a changed e-mail address, guests-only invitations
  for members.
- **Storage is a counter, not a measure.** `brains.bytes` is updated in the
  transaction that records file changes, so checking a quota is one indexed
  sum over the brains an account created. History and trash are not
  counted. A brain counts for its creator, whoever writes in it.
- **Files found on disk are recorded even over the quota.** The index must
  describe the disk; refusing would hide files that exist.
- **A share with an unknown address is a row, not an invitation.** It
  becomes a grant when an account confirms that address, and expires after
  30 days. Invitations create accounts without confirming an address, which
  is what an open instance must not allow between strangers.
- **Deleting an account trashes the brains it created.** They would
  otherwise stay with nobody answerable for them, counting against no
  quota.
- **The repository address is one constant** (`memex_core::REPOSITORY`).
  The web UI receives it in `/status` and builds the issue links from it.

## OAuth and MCP

- **Tokens are opaque and hashed at rest**: 1 hour for access tokens,
  30 days for refresh tokens, with rotation. Reusing a refresh token or an
  authorization code revokes the whole consent.
- **Consent is per folder.** The screen lists top-level folders (plus the
  whole brain); what is ticked becomes a cap stored with the consent. The
  effective right is always min(user right, cap), evaluated at each request.
- **Client registration**: Client ID Metadata Documents first (fetched with
  SSRF guards and cached for an hour), Dynamic Client Registration as the
  fallback. Public clients only (`token_endpoint_auth_method: none`).
- **Consent errors never redirect automatically.** Anyone can register a
  client, so an automatic error redirect would be an open redirector. The
  page shows the error and offers an explicit "return to the application"
  link.
- **MCP is stateless and answers in plain JSON** (rmcp streamable HTTP with
  no session manager and `json_response`), because Cloudflare quick tunnels
  break SSE. The cost is that the server cannot send notifications to
  clients.
- **A session cookie is not accepted on `/mcp`**; only OAuth access tokens.
- **Secret-bearing notifications never go to shared channels.** Invitation
  and password-reset messages are only sent to personal addresses, never to
  a team webhook.

## Semantic search

- **Embeddings are computed in the server process, by a static model.**
  `potion-multilingual-128M` (Model2Vec, MIT) is a table of token vectors:
  embedding a text is a tokenizer pass and an average. That runs in plain
  Rust inside the single static binary, with no ONNX runtime, GPU or
  external service, at thousands of passages per second and per core. A
  small transformer (`multilingual-e5-small` on `candle`) found 78 of the 80
  test queries against 75, at 5 passages per second: three orders of
  magnitude slower for three more hits. The numbers are in
  [semantic-search.md](semantic-search.md).
- **The tokenizer is implemented in the crate.** The reference `tokenizers`
  library keeps the model's 500,000-token vocabulary in about 450 MB of
  memory; a flat byte trie brings the whole loaded model under 100 MB and
  tokenizes several times faster. The implementation
  covers exactly the pipeline of the model (added tokens, precompiled
  character map, Metaspace, Unigram), refuses any other `tokenizer.json`,
  and is compared with the reference library in the tests, where that
  library remains a development dependency.
- **The model is data next to the database, not part of the binary.** It
  weighs 530 MB and most instances may never enable semantic search. It is
  published with each release and downloaded on demand; `--from` installs
  it from a file.
- **A download is trusted through hashes compiled into the binary.** The
  manifest of the published model, with the SHA-256 of every file, is part
  of the source. A downloaded archive is installed only if its content
  matches, whatever its own manifest and the checksum beside it say, so the
  release page and the network do not have to be trusted and no signature
  check is needed.
- **Vectors live in SQLite; search is a linear scan.** One row per passage,
  loaded into memory per brain at the first query. An exact scan needs no
  index to build, repair or keep consistent with rights, and takes about
  20 ms for 200,000 passages. An approximate index is only worth its
  complexity beyond that.
- **Rights are applied before scoring.** Passages of unreadable notes are
  skipped by the scan instead of being filtered from its output, so hidden
  content cannot shift the scores or the order of visible results.
- **There is no indexing queue.** The work to do is the difference between
  the file index and the `embeddings` table (content hash and model id per
  note), recomputed at each pass. Restarts, crashes and dropped events
  cannot lose work, and changing the model reindexes by construction.
- **The worker listens to the service's event stream** instead of being
  called from the write path. Writes never wait for it, and a new way of
  writing notes cannot forget to notify it.
- **Identical content shares vectors.** A note whose hash already has
  vectors (a move, a copy) takes them instead of going through the model.
  The price is that the title given as context to a moved note is the one
  of its old path until its next edit.
- **Hybrid results are merged by reciprocal rank fusion.** BM25 scores and
  cosine similarities are not comparable; ranks are. A note found by both
  sides rises above notes found by one.
- **Keyword search is untouched when semantic search is unavailable.** The
  same endpoint answers with the same hits; asking for an unavailable mode
  falls back rather than failing, and the answer names the mode used.

## Soft forgetting

Forgetting demotes, it never deletes: nothing here removes or rewrites the
text of a note on its own, and nothing is archived without someone asking.

- **The state is in the Markdown.** A note is archived by `archived: true`
  in its front matter, replaced by `superseded_by: "[[Folder/Note]]"`, and a
  passage is archived by two marker lines around it. The alternatives were a
  table of the server or a side file. In the file, an archive action is an
  ordinary write, and everything that already handles writes handles it:
  it syncs to replicas like any edit, survives export, import and a life in
  Obsidian (which shows the two properties, the second as a link), is one
  entry of the history, obeys the same permissions, and puts nothing new on
  the disk of an encrypted brain. What the server keeps beside it is derived
  and can be rebuilt: the search index knows which documents are archived.
- **The marker is an HTML comment alone on its line**:
  `<!-- memex:archived -->` … `<!-- /memex:archived -->`. It is invisible in
  every Markdown renderer, Obsidian included, and it does not touch the lines
  it surrounds, so a concurrent edit inside the passage merges cleanly.
  Obsidian's `%%` comments would hide the text there and break across
  blank lines; a callout would prefix every line (every line then conflicts
  with a concurrent edit) and cannot hold a heading.
- **Malformed markers hide nothing.** Markers in a code block or in the
  front matter are text. A start pairs with the next unpaired end; a marker
  that pairs with nothing is ignored and the note reads in full. Losing a
  marker in a merge therefore shows more text, never less. The rules are in
  one small crate without dependencies, `memex-archive`, shared by the
  server and the web app.
- **Archived passages have no vector.** Search works on the text without
  them: the full-text index holds two documents for a note with archived
  passages (what is current, and everything), and vectors are computed on
  what is current. Asking for archived content finds archived passages by
  their words only.
- **A pin is the same kind of state, in the same place.** `pinned: true` in
  the front matter, read by the same crate and known to the search index as
  one more term, so the list of notes to sort leaves pinned notes out
  without reading them. No table, no migration. It blocks what forgetting
  does to a whole note (archiving, "replaced by", deleting it or a
  folder above it) and nothing else: passages of a pinned note can be
  archived, the note can be edited and moved like any other, and search
  does not rank it higher. Sync is the exception for deletions: a device
  pushes a rename as a deletion and a creation, so refusing the deletion
  would duplicate every pinned note renamed in another editor. Pinning an
  archived note is refused rather than restoring it in passing, because
  restoring also drops `superseded_by`. The index is rebuilt once for it,
  so that a note pinned by hand before the upgrade is known too.
- **Only notes and passages are archived, not folders.** A folder has no
  file to carry the state, and the owner asked for lines rather than folders.
- **"Replaced by" is for whole notes.** A passage can be archived but not
  marked as replaced by a note: the marker would need an argument, and a
  link written next to the passage says the same thing in plain Markdown.
- **Demotion by use is bounded** (the numbers are in [mcp.md](mcp.md)): a
  note nobody modified or read for 90 days loses at most 10 % of its score,
  over a long time. It reorders near ties and never removes a result, so an
  exact match is never hidden by it.
- **Reads are recorded in memory and written in batches**, at most every
  30 seconds, in one transaction: reading a note never costs a write. One
  row per note read (when, how many times), in a table that is not part of
  the content: it does not sync, and losing the last half minute in a crash
  loses nothing that matters. Reads by people and by AI clients count the
  same; sync does not count.
- **Nothing is recorded for an encrypted brain.** Which notes are read, and
  when, would be new clear metadata next to a brain whose paths are
  encrypted, and an encrypted table of reads would be one more thing to
  re-encrypt and to reason about. So an encrypted brain has no reads: its
  "to sort" list and its demotion use the last modification only, and the
  app says so.
- **The search index is rebuilt when its format changes.** This version
  adds a field to it. A plain index that is found in an older format is
  emptied and filled again the first time its brain is opened; an encrypted
  one already was, when unlocked.

## Search in a folder

In a large brain, a client that searched everything and then kept the
results of one folder could be left with nothing: the notes it wanted were
beyond the top of the whole brain. Search therefore takes a `folder`.

- **The folder restricts the candidates, not the answer.** Filtering the
  best N of the whole brain is what failed. The full-text query carries the
  folder as one more required term, and the vector scan skips the notes
  outside of it before comparing anything, so the limit, the fusion depth
  and the token budget of the AI search are all filled from the folder.
- **The index holds the folders of each note.** One field, one exact term
  per ancestor (`a` and `a/b` for `a/b/c.md`), neither tokenized nor stored.
  The alternatives were a prefix or regular-expression query on the path,
  which walks the term dictionary and needs care at segment boundaries, and
  tantivy's facets, a second notion of path with its own encoding. Exact
  terms make a folder a posting-list lookup and get segments and case right
  by construction: `a/b` cannot match `a/bc`. The filter has a constant
  score of zero, so a note scores the same with or without it.
- **Vectors need no new storage.** They are scanned in memory per brain,
  and the scan already skipped notes the caller cannot read; the folder is
  one more condition of that test.
- **The index is rebuilt once.** Adding the field changes its format, as
  the archived state did: an index of an older version is emptied and
  filled again the first time its brain is opened (an encrypted one when it
  is unlocked, with its key proven first).
- **An unknown folder is an empty answer, not an error.** `list_directory`
  says "not found" for a folder that does not exist and for one the caller
  cannot see alike; a search says "no result" for both, and for a folder
  that holds no match. Either way nothing tells a hidden folder from a
  missing one. Only a value that cannot be a path at all is refused.
- **Paths are compared as they are stored**: case-sensitive, whole
  segments, without Unicode normalization. A folder matches under the
  spelling the tree shows.
- **In the web app the folder is in the address** of the search page
  (`/search?q=…&folder=…`) and shown as a chip that can be removed; it is
  set from the menu of a folder. A scoped search can be reloaded and
  bookmarked, and typing never drops the scope silently.

## Sync

- **Archiving needs nothing from the protocol.** An archived note or passage
  is a change of content; replicas receive it like any other.
- **A scope fingerprint replaces "rights changed" bookkeeping.** Instead of
  logging synthetic events per user, every sync answer carries a hash of the
  caller's rights; when it changes, the client takes a snapshot.
- **Empty folders are not synced**; they exist on the server's disk only.
- **Pushed content is base64 in JSON**, not chunked: simple, and enough for
  the 50 MB file limit.

## Apps

- **Local mode reuses the embedded instance.** An app without a server
  is the same local instance with a generated single user and no sync
  engine, not a second storage path. Brains live in the notes folder like
  replicas, so connecting later only has to change who they belong to.
- **Several spaces, one local instance each.** An app connected to two
  servers runs two local instances (database, history, index, sync
  engine, token), plus one for Local, behind one front that routes by a
  header. Sharing one database between accounts would have made every
  query, permission and slug space-aware; separate instances keep each
  one exactly what it was, and make "a token only goes to its own
  server" a matter of structure.
- **A space never changes hands.** It is created for one account on one
  server; another account always gets another space. The old rule
  (changing account quarantines the replicas) is gone with the case
  that needed it.
- **Existing installations are not moved.** Their brains stay directly
  in the notes folder, as a space whose folder is empty; only new spaces
  get `<notes>/<space>/<brain>`. Moving them would break the paths other
  programs hold and add a multi-step migration that can stop half-way,
  for uniformity alone.
- **Connecting no longer adopts.** Adding a server leaves Local alone; a
  brain goes to another space when the user copies or moves it. The copy
  is file-level, journaled, verified against the server's snapshot, and
  never overwrites. History is not carried: that would mean pushing git
  history through the sync protocol, which transfers files.
- **A brain on a server is copied, not moved, from the app.** Removing
  it from its server is a deletion for everyone it is shared with; that
  stays an explicit act on the server.
- **Removing a space renames its folder, never deletes it.** Even for
  replicas the server still has: unsynced edits may be in them, and a
  rename is one step that cannot half-succeed.
- **No sign-out in the Local space.** There is no session to close; the
  space is removed like any other, its notes moved aside.
- **A brain deleted in Local mode goes to the quarantine folder**, not to
  a trash inside the app data: the user's files stay where the user can
  see them.
- **AI access in Local mode is a listener of its own.** The private API
  sits on an ephemeral port behind a per-launch secret; AI clients need a
  stable address and must never get near that API. A second loopback
  listener, on a kept port, serves the OAuth and MCP endpoints and
  nothing else.
- **Approval in the app window, not in the browser.** Local mode has no
  password, so a browser cannot prove it is the user: any page of any
  site can reach a loopback address. The standard flow is kept (dynamic
  registration, PKCE, consent), but the browser only waits; the decision
  travels through the private API, which only the app window holds. A
  short code shown on both sides ties the request seen in the app to the
  page seen in the browser.
- **The issuer follows the name the client used.** The same listener is
  `http://127.0.0.1:<port>` for the device and `https://<host>` through
  the tunnel, at the same time, so opening a tunnel does not break the
  assistants already connected locally. Names other than these are
  refused, which is also what stops DNS rebinding.
- **The desktop app does not download cloudflared.** The server's
  `memex tunnel` fetches the latest release without a published checksum
  to compare with; that is acceptable for an administrator at a
  terminal, not for a switch in an app. The app uses an installed
  `cloudflared` and says so when there is none.
- **A tunnel is never remembered as open.** Exposure to the internet is
  a decision for the session: it ends with the app and is asked again.

## Web UI

- **The app matches routes itself** rather than through `leptos_router`'s
  `<Routes>`: note paths contain arbitrary file names, and the consent
  screen must keep its query string intact across the login step.
- **The CodeMirror bundle is committed**
  (`crates/memex-ui/static/editor.js`), so building Memex needs no Node
  toolchain. [ui.md](ui.md) explains how to rebuild it.
- **The reading view never injects note HTML.** Raw HTML in Markdown is
  escaped; only `http(s)`, `mailto` and in-brain links are allowed.
- **PDFs open in a new tab** instead of inline: file responses are sandboxed
  and cannot be framed, which is what keeps uploaded files from running
  script on the app's origin.
- **Archiving in the editor is an edit.** Archiving the selected lines there
  adds the two marker lines to the text being edited, saved with the rest;
  archiving a note, or restoring a passage from the reading view, is an
  action of its own with its own entry in the history.
- **Presence is inferred from real changes.** "Claude is writing…" appears
  when another author changed the note in the last minute; there is no
  separate presence protocol.

## Installer and updates

- **The installer is a pure plan plus an executor.** `plan::build` turns the
  answers and the detected machine into a list of steps; `apply` runs them
  through the `System` trait. The plan is shown before anything is done, and
  tests assert exactly which files and commands a scenario produces without
  root, systemd or a web server.
- **Memex only adds its own reverse-proxy site.** It never installs or
  reconfigures nginx, Apache or certbot. The web server's configuration is
  validated before anything is written and again with the site in place; a
  rejected site is removed and what it replaced is restored.
- **The binary lives in `<data_dir>/bin`**, owned by the service user, so
  the service can replace it when updating itself. The trade-off (a
  compromised service could replace the program that `sudo memex …` runs)
  and the root-owned alternative are described in [install.md](install.md).
- **Updates trust a compiled-in key, nothing else.** An update is installed
  only if its archive carries a valid minisign signature for the public key
  embedded in the running binary; the release feed and the download servers
  are not trusted. A build without a real key refuses every update.
- **`install.sh` checks the published SHA-256 only.** It protects a first
  install against corrupted downloads; signatures are verified by the binary
  for every later update.
- **An update is confirmed by booting.** A full backup is taken first, the
  previous binary is kept, and a marker file makes the service fall back to
  it when the new version fails to start twice.
- **Quick tunnels are the default tunnel mode** because they need no
  account, although their address changes at every restart and MCP clients
  must then be reconnected. Named tunnels are the stable option.

## Encryption at rest

See [encryption.md](encryption.md) for the feature and
[security.md](security.md) for the threat model.

- **Off by default (`brain_encryption = off`).** An encrypted brain can be
  lost for good by forgetting a password, and it makes the operator unable
  to help. An operator has to decide that and tell their users; an update
  must not start offering it on its own.
- **Encryption at rest, keys held by members, server-side crypto.** The
  server encrypts and decrypts, with keys it only holds while it serves a
  member. Doing it in the clients instead would take search, semantic
  search, merges, MCP and the web UI away from the server, which is the
  product. The documentation never calls this anything stronger than
  encryption at rest.
- **Keys derive from the account password; no second secret to type.**
  Argon2id runs once at sign-in and yields both the verifier that is
  stored and the key that wraps the account's X25519 secret key. A
  session carries that secret wrapped under its own token, so the
  database alone opens nothing.
- **The recovery key is mandatory before the first encrypted brain**, and
  the person confirms having saved it. A reset without it replaces the
  key pair and drops the sealed brain keys: access is lost, data is never
  touched.
- **Translation at the store and vault boundary.** Paths, hashes and
  contents are encrypted where they are written and decrypted where they
  are read; the service above works on clear values. A brain whose key is
  not open is refused as a whole (`error-brain-locked`), so no code path
  can see ciphertext as if it were content, or an unreadable brain as an
  empty one.
- **A fingerprint of the brain key is stored** (`brains.key_check`, HKDF
  output). A key that does not match is refused before anything is read
  or written with it.
- **Names are encrypted deterministically (AES-SIV)**, one path component
  at a time, so that the tree keeps its shape on disk, lookups by path
  work, and git can still store the history. The cost: equal names in
  the same brain give equal ciphertexts, and names are limited to 175
  bytes.
- **One key per brain.** Folder rights stay enforced by the server. A key
  per folder would make moving a folder, sharing a sub-folder and search
  across the brain each a re-encryption or a multi-key operation.
- **No key rotation when a member is removed.** Their sealed copy is
  deleted. Replacing the key would mean re-encrypting the brain and its
  history; the threat it answers (a former member who extracted the key
  from server memory and later obtains the disk) was judged out of scope
  for a first version.
- **Open keys are evicted after 15 minutes without a request**
  (`ENCRYPTED_IDLE_SECS`), with the vault, index, link and vector caches
  of the brain. Shorter makes the first request after a pause pay the
  reopening often; longer widens the window in which a memory dump
  yields the key.
- **Background work never holds a key.** Reindexing, reconciliation and
  semantic indexing of an encrypted brain run only while a member has it
  open; `memex reindex` and `memex restore` mark it and the work is done
  at the next unlock.
- **Sharing with an account that has no key pair is deferred**, not
  refused: a request is recorded and any member holding the key completes
  it on their next request to the brain.
- **AI tokens carry brain keys, not the account key.** The authorization
  code, access token and refresh token each wrap the keys of the brains
  of the consent. An AI client can therefore never open more than what
  was ticked, and cannot create encrypted brains (it has no account key
  to seal a new one with).
- **Conversion starts a fresh history.** Rewriting every past commit
  encrypted would take time proportional to the whole history while
  writers wait, and would have to be resumable commit by commit. The
  conversion keeps the list of changes (encrypted paths, no contents) and
  one encrypted commit of the current files. The dialog says so.
- **Conversion is copy, verify, switch, delete.** The encrypted copy is
  built beside the brain, read back and compared by hash; the database
  rows are switched in one transaction; the clear files are removed only
  after. Every step can be repeated, and an interruption before the
  switch leaves the clear brain in service.
- **No "decrypt this brain".** Export and import cover the need, and it
  removes a path that would write clear text back to a disk the owner
  chose to keep it off.
- **The hand-composed sealing was kept, not replaced by the `hpke`
  crate.** `hpke` has no XChaCha20-Poly1305 suite, the AEAD used
  everywhere else here: adopting it would add a second AEAD and a new
  dependency for one function, not drop in. The sealing
  is ephemeral X25519, HKDF-SHA256 bound to both public keys and the
  brain id, then XChaCha20-Poly1305, with known-answer tests.
- **Metadata stays clear**: brain name and slug (the slug is the folder
  name and the URL), members, authors, times, sizes. Hiding them would
  need the listing of brains itself to require keys.
- **Measured cost** (5,000 notes, release build, 4 cores; plain versus
  encrypted, through the service layer): p95 of a small read
  0.34 → 0.56 ms, a small write 48 → 34 ms (p50 12 → 17 ms), keyword
  search 9.6 → 11.3 ms, hybrid search 22 → 27 ms, tree 26 → 41 ms, graph
  230 → 326 ms, sync change list unchanged within 0.3 ms, first request
  of a cold process +15 ms. The largest addition to the p95 of a request
  was 96 ms (graph); the budget was 400 ms. The history takes about a
  third more disk. The benchmark is
  `crates/memex-service/tests/encryption_bench.rs`.

## Integrations

API keys, login links, framing, embedded mode, change feed, webhooks, the
OpenAPI description ([integrations.md](integrations.md)).

- **Off by default, turned on in the configuration file.** Not in the
  administration pages: a login link opens an account and framing changes
  the session cookie, and on an open instance an application administrator
  must not be able to enable either from a browser. The keys are not
  written to the file while they have their default value.
- **A key is its account, capped.** Keys reuse `Principal` with
  `restrictions` (as AI clients do) rather than a second permission
  system, so every existing rule (open instances, encrypted brains,
  redaction of moves) applies without new code, and rights are recomputed
  per request. Scopes gate actions; grants gate folders.
- **SHA-256, not Argon2, for keys and link tokens**: they are 256 random
  bits, a slow hash would only slow every request.
- **No keys on the events WebSocket or on MCP.** The socket caches rights
  per connection and is invalidated by store epochs; adding a third kind
  of caller there, for programs that are better served by a cursor, was
  not worth the risk. MCP stays OAuth-only: per-user consent is its point.
  The new tables are classified *neutral* for epochs: none changes what a
  session or socket may see.
- **Keys and webhooks are refused encrypted brains** rather than given a
  way to hold a brain key: a long-lived bearer secret that also decrypts
  would undo what encryption at rest is for.
- **Login links: narrowest rule that still serves.** Administrators only;
  on an open instance only for themselves (as `error-reset-link-private`
  does for reset links); a key only for accounts its own invitations
  created (recorded in `invitation_origins` / `user_origins`), never for
  an administrator or itself, so a scoped key cannot be turned into a full
  session of its creator.
- **A login link is used by `POST`.** `GET` shows a page and consumes
  nothing, which makes prefetch, previews and mail scanners harmless. The
  page submits by itself only when framed (a frame is only possible from a
  listed site, and nobody can click in the embedding flow); at top level
  it waits for a click. That page sends `Referrer-Policy: same-origin`
  instead of the usual `no-referrer`, because under the latter browsers
  post forms with `Origin: null`, which the same-origin check refuses.
- **Framing: `SameSite=None; Secure; Partitioned`, only when
  `frame_ancestors` is set.** Without `None` no browser sends the cookie
  in a cross-site frame. `Partitioned` limits the cookie to the embedding
  site. The CSRF check is tightened in that mode (`Sec-Fetch-Site` must be
  `same-origin` when present; a request with neither it nor `Origin` is
  refused) since `SameSite` no longer helps. Only an allowlist of note
  pages is framable; everything else, present and future, keeps `DENY`.
- **Embedded mode is presentation only**, kept in `sessionStorage` so it
  lasts for the frame and not beyond. `postMessage` targets each listed
  origin explicitly.
- **Webhooks are best-effort, the feed is the ledger.** Deliveries are in
  memory (bounded, retried, dropped on restart); a durable queue was not
  built because `changes?since=` already gives an exact, resumable record.
  The sender lives in `memex-notify`, which already had `reqwest` and
  `hmac`; it gained `tokio` (already in the workspace) to resolve hosts.
  The address check is the one written for OAuth client metadata.
- **The feed re-authenticates while it waits.** A long poll outlives the
  moment its caller was checked; each later read starts from the request's
  credentials again.
- **OpenAPI from a table, held to the routes by a test.** axum offers no
  listing of routes, and a generator would be a new dependency for one
  file. The table lists every path and method with who may call it; a test
  parses the route declarations and fails on any difference. Request and
  response bodies are precise only for the integration endpoints.
- **No base path.** `base_path = "/memex"` was left out rather than
  shipped partly. Done properly it touches: about a hundred absolute links
  and navigations in the web app and its router; absolute asset and
  service-worker paths in `index.html`; the cookie path; every redirect
  and e-mail link; OAuth metadata, whose well-known locations
  (RFC 8414/9728) are defined at the root of the host and outside any
  prefix Memex controls; the MCP resource URL that clients have stored;
  and the desktop, mobile and sync clients, which build URLs from a host.
  A prefix that works for pages but not for OAuth discovery or the apps
  would be a setting that half works. A host name per instance is the
  supported way, and it also keeps Memex's origin (cookies, storage)
  apart from the embedding application's.

## License and contributions

- **License: Apache License 2.0, `Apache-2.0`.** Memex is open source:
  free to use, modify, distribute and self-host, including commercially.
  Versions up to 0.1.0-rc.3 were published under `FSL-1.1-ALv2`.
- **Contributions require a CLA** ([CLA.md](../CLA.md)) that allows the
  project to relicense them, including under commercial terms. Signatures
  are collected by the CLA Assistant GitHub Action on the `cla-signatures`
  branch.
- **Changes reach `main` through pull requests**; nothing is pushed to
  `main` directly.
- **The repository uses SHA-256 object ids.** CI workflows set
  `GIT_DEFAULT_HASH=sha256`, because `actions/checkout` otherwise
  initializes a SHA-1 repository.
