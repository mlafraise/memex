# Sync protocol

Memex clients keep a local copy of the folders they may read and exchange
changes with the server over HTTPS. There is no git on the client side.
The protocol is implemented by `memex-sync`: wire types, the server engine,
a headless client for one brain (`SyncClient`) and, behind the cargo feature
`manager`, the always-on engine of the [desktop app](desktop.md)
(`SyncManager`, one replica per visible brain).

## Concepts

- **Sequence number (`seq`)**: every brain has an append-only change log.
  Each change gets the next `seq`. A client remembers the last `seq` it has
  processed (its *cursor*).
- **Content hash**: BLAKE3 of the file content, lowercase hex.
- **Base**: for each synced file the client remembers the hash both sides
  last agreed on. It is sent with every local change so the server can tell
  a fast-forward from a concurrent edit.
- **Scope**: a fingerprint of the caller's rights on the brain. When it
  changes (a grant was added or removed, a folder moved, the role changed),
  incremental pulls are no longer enough and the client takes a snapshot.

A client only ever hears about paths it can read. Gaps in the sequence
numbers it receives are normal.

Whether a note or a passage is archived
([soft forgetting](api.md#soft-forgetting)) is written in the Markdown of
the note, so the protocol knows nothing about it: archiving is a change of
content and reaches every replica like any other edit.

The history that people browse groups the successive saves of the web
editor into one entry ([API](api.md#history-entries)). The change log does
not: each save is a change with the next `seq`. The server drops such a
save from the log only if nobody but its writer was ever given it — it was
never listed by `/snapshot` or `/changes`, never downloaded — so a client
never holds a `seq`, a hash or a base that the server has forgotten. To a
client that pulls later, a dropped save is one more gap.

## Endpoints

All under `/api/v1/sync/{brain}`, authenticated like the rest of the API
(first-party app token or OAuth access token). `{brain}` is an id or a slug.

### `GET /snapshot`

```json
{ "protocol": 1, "seq": 42, "scope": "9f2c…", "roots": ["Clients"],
  "files": [{ "path": "Clients/brief.md", "hash": "…", "size": 120 }],
  "access": [{ "path": "", "level": "none" },
             { "path": "Clients", "level": "editor" },
             { "path": "Clients/Archive", "level": "read" }] }
```

Everything the caller can read. Used on first sync and whenever `scope`
differs from the one the client stored. Files the client tracks that are
absent from the snapshot were deleted or are no longer visible: the client
removes its copy (unless it was modified locally).

`access` gives the caller's effective level (`none`, `read`, `editor`,
`owner`) on the root and on every folder where it changes; the level of any
path is that of the longest listed folder containing it, as for grants. A
replica uses it to know what it may write, and to tell a file that was
deleted from one that became invisible. A folder the caller is denied
(`none`) is listed only when a readable folder is listed below it; any
other denied folder is left out, so that the list does not give away the
names of hidden folders. A path in such a folder therefore resolves to the
level of the folder above: the server still serves nothing of it, and
refuses what a client writes there (404), which a client treats like any
refused edit. The field was added without
changing `protocol`: a server that predates it omits it, and clients then
fall back to `roots` (readable or not, nothing about writing).

### `GET /changes?since=<cursor>&limit=<n>`

```json
{ "scope": "9f2c…", "cursor": 57, "more": false,
  "changes": [{ "seq": 51, "path": "Clients/brief.md", "op": "put", "hash": "…", "size": 130 },
              { "seq": 57, "path": "old.md", "op": "delete", "hash": null, "size": 0 }] }
```

Changes after `since`, oldest first, filtered by rights. `cursor` is the
value to pass next time; it advances even when every change was filtered
out. A rename appears as a `delete` and a `put` with the same hash.

Below the `owner` level of a path, the changes of its earlier lives are
left out: of a path that was emptied (deleted or moved away) the caller
gets nothing older than the latest `delete` when a file stands there
again, and that `delete` alone when the path is empty. A client that
reads from `since=0` ends with the same files as one that followed the
log all along, or took a snapshot.

Each change may also carry, all optional and added without changing
`protocol` (older servers omit them, older clients ignore them):

| Field | Meaning |
|---|---|
| `author_name` | who made the change |
| `via` | interface it was made through: `web`, `mcp`, `sync`, `cli`, `external` |
| `client` | name of the AI client that made it, if any |
| `at` | UNIX time of the change |
| `moved_from` | on the `put` of a rename: the path the file came from |
| `moved_to` | on the `delete` of a rename: the path it went to |

`moved_from` / `moved_to` are left out when the caller cannot read the other
path. A replica uses these fields to record what it pulls in its own
history under the right name instead of as anonymous edits. Snapshot file
entries carry `author_name` and `at` of the last change only.

### `GET /blob?path=<path>&hash=<hash>`

Raw content of `path` at version `hash` (the current one or any past one).
Rights are checked on the path. Below the `owner` level, a past version is
one written since the path was last emptied.

### `POST /push`

```json
{ "device_id": "laptop-1", "device_name": "Laptop",
  "ops": [{ "op": "put", "path": "a.md", "base": "<hash or null>", "content": "<base64>" },
          { "op": "delete", "path": "b.md", "base": "<hash>" }] }
```

Each op succeeds or fails on its own; results come back in order:

| `status` | Meaning | Client action |
|---|---|---|
| `ok` | Applied (or already identical). | Record `hash` as the new base. |
| `merged` | The server had moved on; Markdown edits were merged (3-way, using `base`). | Write `content`, record `hash`. |
| `conflict` | Edits overlap (or the file is not Markdown). The server kept its version; the pushed one was saved as `conflict_path`. | Download both. |
| `kept` | A delete was refused because the file changed since `base`. | Download `server_hash`. |
| `error` | Refused: no right, invalid path, too large. | Keep the local file, report. |

Files are limited to 50 MB; content is not chunked.

Pushing is safe to repeat, which matters when the answer to a push is lost:

- a put whose content is already the server's is `ok`;
- a put that ended as a `conflict` and is sent again gets the same
  `conflict_path` back: the server recognises the copy it already made
  (same folder, same content) instead of creating another;
- a put with `base: null` whose content is a version the file already
  went through on the server is answered `merged` with the current
  content. This is what a client that lost its state sends for a file that
  is merely out of date: it is behind, not in conflict.

### Moves

There is no move operation in `/push`. A client that detects a local
rename calls the content API with the same credentials:

`POST /api/v1/brains/{brain}/move` with `{ "from": "…", "to": "…" }`

(a file or a whole folder; send `X-Memex-Client: sync` so the change is
attributed to sync). The server records one commit holding the delete and
the put, so the history of the file continues, and nothing is uploaded.
The move does not check a base: if the server's file is newer than the
client's, the newer version is what moves, and the client receives it by
the next pull. When the move is refused (destination taken, a part of the
folder is not writable), the client falls back to delete + put.

## Client algorithm

One pass (`SyncClient::sync_once`):

1. Scan the local folder (path → hash). A file whose size and
   modification time are those recorded with its hash is not read again.
   Files that never sync are skipped (see below).
2. **Pull.** Ask for changes since the cursor. If there is no state yet or
   the `scope` changed, take a snapshot instead. For each remote change:
   - local file equals the base (untouched): apply the remote state;
   - local file already equals the remote: just record it;
   - both changed: do nothing now — the push settles it.

   A delete and a put of the same content in one batch are a rename: the
   local file is moved instead of downloaded, along with any unsynced
   edits it holds. After a snapshot, a locally modified file that is no
   longer visible is moved to the client's quarantine folder (when it has
   one) rather than pushed back or deleted.
3. **Push** every local difference with its base and apply the results.
   Renames go first, as moves. An `error` result meaning "not allowed"
   (`error-forbidden`, `error-not-found`) is rolled back when the client
   has a quarantine folder: the refused content is kept there and the file
   returns to the server's version.
4. Save cursor, scope, bases and the hash cache. The state is also saved
   after the pull and after each push batch, and when a pass fails:
   every recorded hash is one both sides agreed on, and replaying remote
   changes is harmless.

Rules that make this safe: a locally modified file is never overwritten or
deleted by a pull (the check is repeated just before each replacement); a
delete never wins over a concurrent edit; paths received from the server
are validated before touching the disk and symbolic links are not
followed; the state file is replaced atomically, and a missing, empty or
corrupt one means "no state" (snapshot, then compare with the disk).

Never synced: paths the server refuses, `.DS_Store`, `Thumbs.db`, `*.swp`,
`*.tmp`, `~$*`, `.~lock.*`, `.obsidian/workspace*.json`, symbolic links,
and files over the size limit (reported, left in place).

A file or a folder whose name is not allowed (`: < > " | ? *`, a Windows
device name such as `NUL.md`, a trailing dot: see
[security](security.md#files)) is left where it is and reported with
`error-path-invalid`, on whichever side it is found: a local one is not
uploaded, one announced by a server is not downloaded, and neither is ever
taken for a deletion. The rest of the pass goes on.

The reference client bounds what it reads from a server: a file is copied
to disk as it arrives and refused past 51 MB (the 50 MB limit and a
margin), reported as `error-too-large` for that file alone; a JSON answer
is refused past 256 MB (`error-response-too-large`, the pass fails). A
snapshot weighs about 200 to 270 bytes per file, 10 to 13.5 MB for 50 000
files.

## Live updates

`GET /api/v1/events` (WebSocket, same credentials) tells a connected client
that something changed: `changed` (a file of `brain_id`), `scope_changed`
(rights on `brain_id`), `brains_changed` (the list of brains) and `resync`
(events were dropped: check everything). The client then runs a pass, and
lists its brains again (`GET /api/v1/brains`) for the last three. Polling
`/changes` gives the same result without the stream; the desktop engine
does both, the poll being a safety net.

## Not supported

Empty folders are not synced (folders exist through their files); large
files are not chunked or resumed; there is no end-to-end encryption.
