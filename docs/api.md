# REST API

Base path: `/api/v1`. JSON in, JSON out, unless stated otherwise.

## Conventions

- **Authentication**: the `memex_session` cookie (web UI), or
  `Authorization: Bearer <token>` — an OAuth access token (MCP clients) or an
  app token `mxs_…` (first-party clients, obtained by logging in with
  `device_name`).
- **CSRF**: a cookie-authenticated request that changes state and carries an
  `Origin` header must come from the instance's own origin.
- **Errors**: `{"error": {"kind": "not_found", "code": "error-not-found", "message": "…"}}`.
  `code` is a translation key (see `locales/*/errors.ftl`); `message` is an
  English fallback. Kinds map to HTTP statuses: `invalid` 400, `unauthorized`
  401, `forbidden` 403, `not_found` 404, `conflict` 409, `too_large` 413,
  `rate_limited` 429, `internal` 500.
- **Not found vs forbidden**: a path the caller cannot *read* is reported as
  missing. `forbidden` is only returned for things the caller can see but not
  change.
- **Brain ids**: every `{brain}` accepts the id or the slug.
- **Paths**: relative to the brain root, `/`-separated, URL-encoded per segment.
  A name cannot contain `\ : < > " | ? *` or a control character, end with a dot or a space, or
  be a name Windows reserves (`CON`, `NUL`, `COM1`…, with or without an extension); the rule is
  the same on every platform ([security](security.md#files)). Anything else is refused with
  `400` `error-path-invalid`.
- **Delegated callers** (OAuth tokens) can only use the `brains` and `sync`
  endpoints, within the folders ticked on the consent screen.
- Times are UNIX seconds. Levels: `none` < `read` < `editor` < `owner`.
  Roles: `admin`, `member`, `guest`.

## Instance and session

| Method | Path | Body → Result |
|---|---|---|
| GET | `/status` | → `{version, setup_required, instance_name, public_url, languages: [{code, name}], repository_url}` (public). While sign-ups are open, also `registration: true`, `terms_url`, `privacy_url`. |
| POST | `/auth/bootstrap` | `{key, email, name, password, locale?}` → `{user}` + cookie. First admin only. |
| POST | `/auth/login` | `{email, password, device_name?}` → `{user}` + cookie, or `{user, token}` when `device_name` is set |
| POST | `/auth/logout` | → 204 |
| POST | `/auth/register` | `{email, name, password, locale?, accept_terms?}` → 202. Open registration (see below). |
| POST | `/auth/verify/{token}` | `{password}` → `{email}`. Confirms an e-mail address (and, for a sign-up, the name and password typed with that link) when `password` is the one the link stands for; signs nobody in. Called by the form of the page the link opens, never by opening the link. |
| POST | `/auth/verify/resend` | `{email}` → 204 always. Sends the confirmation link again. |
| GET | `/me` | → `{user, can_create_brain, delegated, pending_email, brains_private, encryption?}`. `brains_private`: sign-ups are open, so the administrator role opens no brain ([hosting](hosting.md)). |
| PATCH | `/me` | `{name?, email?, locale?, current_password?}` → `{user, pending_email?}`. Changing `email` requires `current_password`; the address the account has is told by e-mail. |
| DELETE | `/me` | `{password}` → 204. Deletes the caller's own account (see below). |
| GET | `/me/usage` | → `{usage: {brains, max_brains, storage_bytes, max_storage_bytes, owned: [{id, slug, name, bytes}]}}`. A limit of `0` means none. |
| POST | `/me/password` | `{current, new}` → `{user}` (other sessions are closed; pending password-reset links and a pending change of address are cancelled). The account key is wrapped again under the new password: encrypted brains are kept. |
| POST | `/me/recovery-key` | `{password}` → `{recovery_key}`. Makes the recovery key of the account, shown once; it replaces any earlier one. Needs a session that carries the account key (403 `error-brain-locked` otherwise). |
| POST | `/me/recovery-key/confirm` | → 204. The person says they saved the key; encrypted brains can be created from then on. |
| GET | `/me/authorizations` | → `{authorizations: [{id, client_id, client_name, scope, created_at, last_used, restrictions: [{brain_id, path, level}]}]}` — the "Connected AIs" |
| DELETE | `/me/authorizations/{id}` | → 204, revokes every token of that client |
| GET | `/me/notifications` | → `{events: [{event, label_key}], channels: [{id, name, kind, address_kind}], contacts: {email?, phone?, telegram?}, prefs: [{event, channel_id}], customized}` |
| PUT | `/me/notifications` | `{contacts: {kind: address}, prefs: [{event, channel_id}]}` → 204 |

`user` is `{id, email, name, role, locale, disabled, created_at}`.

`encryption` is present where the instance offers [encrypted brains](encryption.md)
or the account has some: `{mode, unlocked, recovery_key_saved, encrypted_brains}`.
`mode` is the instance setting (`off`, `optional`, `default`); `unlocked`
says that this session can open encrypted brains (it was opened with the
password after the account got its keys); `encrypted_brains` counts those
the account holds a key for.

`DELETE /me` needs the current password (wrong → 403 `error-credentials`)
and a first-party session. The account goes with its sessions, AI
connections and tokens, grants, devices and notification preferences; the
invitations it created are revoked, and the brains it created are moved to
the trash. Notes it wrote in other brains stay, and the history keeps the
author's name. The last active administrator is refused with 409
`error-last-admin`.

### Open registration

Only while the `registration` setting is `open` and an e-mail channel
exists ([hosting](hosting.md)); otherwise `POST /auth/register` answers 403
`error-registration-closed` or 409 `error-registration-no-email`.

- `POST /auth/register` answers 202 whether the address is new or already
  has an account; the address itself is told which by e-mail. Other
  refusals: 400 `error-terms-required` (legal links are set and
  `accept_terms` is not `true`), 409 `error-registration-full`
  (`max_accounts` reached), 429.
- The account is a member and cannot sign in until
  `POST /auth/verify/{token}` was called with the token of the link:
  `POST /auth/login` answers 403 `error-email-unverified` (only to the
  right password). A link works once, for 24 hours, and confirms the name
  and password sent with the sign-up it belongs to: signing up again with
  an unconfirmed address adds a link and replaces nothing, and the first
  link used cancels the others. "Send the link again" replaces the last
  link sent. A mailbox gets at most 3 of these messages an hour, sign-ups
  included (429 beyond).
- `POST /auth/verify/{token}` takes `{password}`: the password sent with
  the sign-up the link belongs to, or the password of the account for a
  link that only confirms an address (an account made from an invitation,
  a change of address). A wrong one answers 403 `error-credentials`,
  leaves the link usable and is counted per account with the settings of
  failed sign-ins (429 `error-rate-limited` once the budget is spent). A
  link that is unknown, used or expired answers 404 `error-token-invalid`
  whatever the password.
- While sign-ups are open, `PATCH /me` does not change `email` at once: it
  sends a link to the new address and answers with `pending_email`, the
  same way whether or not that address is taken.

### Confirming the password

`POST /me/password`, `POST /me/recovery-key`, `DELETE /me` and a `PATCH /me`
that changes `email` take the current password. A wrong one answers 403
`error-credentials` and is counted per account, with the settings of
failed sign-ins (`login_account_attempts`, `login_window_minutes`). Once
the budget is spent these requests answer 429 `error-rate-limited`
whatever the password, and the session that sent them is closed.

### Quotas

`POST /brains` answers 403 `error-quota-brains` when a member already owns
`max_brains_per_member` brains. A write that would take the files of the
brains its owner created past `max_storage_mb_per_member` answers 413
`error-quota-storage`. Administrators, and the brains they created, are
not limited.

## Invitations and password resets

| Method | Path | Body → Result |
|---|---|---|
| GET | `/invite/{token}` | → `{role, email, inviter, instance_name}` (public) |
| POST | `/invite/{token}` | `{email, name, password, locale?}` → `{user}` + cookie. While sign-ups are open: 202 `{pending_email}` and no cookie, whether the address is new or has an account (told to the address only); the account signs in, and gets the grants of the invitation, once the link sent to it was confirmed. Only the link the server e-mailed to the invitation's `email`, accepted with that address, still answers `{user}` + cookie. |
| GET | `/invitations` | → `{invitations: [{id, role, grants, email, created_by, created_at, expires_at, max_uses, uses, revoked}], now}` (own ones; all for admins, without the `grants` of other people's while sign-ups are open) |
| POST | `/invitations` | `{role, grants: [{brain_id, path, level}], email?, ttl_hours?, max_uses?, send?}` → `{invitation, url, sent}`. The URL is only returned here. |
| DELETE | `/invitations/{id}` | → 204 |
| POST | `/password-reset` | `{email}` → 204 always |
| GET | `/password-reset/{token}` | → `{email, name, encrypted_brains?}`. `encrypted_brains`: how many encrypted brains the account would lose by resetting without its recovery key. |
| POST | `/password-reset/{token}` | `{password, recovery_key?, forfeit_encrypted?}` → `{user}` + cookie. For an account with encrypted brains, either `recovery_key` (kept; wrong → 403 `error-recovery-key-invalid`, the link is not consumed) or `forfeit_encrypted: true` (access to them is lost); neither → 409 `error-recovery-key-needed`. |

A member may only attach grants on folders it owns; only admins can invite admins; guests cannot invite.
While sign-ups are open, a member can only invite guests, and accepting an
invitation that was not sent by an administrator answers 409
`error-registration-full` once `max_accounts` is reached.

## Users

| Method | Path | Body → Result |
|---|---|---|
| GET | `/users` | → `{users, directory}`. Admins: full records, with `verified`, `brains` and `storage_bytes` (what the account created, in numbers). Members: `{id, name, email, role}` of everyone, or only themselves (`directory: false`) while sign-ups are open. Guests: themselves. |
| PATCH | `/users/{id}` | admin. `{role?, disabled?}` → `{user}` |
| DELETE | `/users/{id}` | admin → 204. While sign-ups are open the brains the account created go to the trash. |
| POST | `/users/{id}/reset-link` | admin → `{url}` (to pass on by hand when no channel is configured). While sign-ups are open, only for the administrator's own account: 403 `error-reset-link-private` otherwise. |

## Brains and files

| Method | Path | Body → Result |
|---|---|---|
| GET | `/brains` | → `{brains: [{id, slug, name, created_by, created_at, seq, level, file_count, encrypted?, locked?, converting?}]}`. See [Encrypted brains](#encrypted-brains). |
| POST | `/brains` | `{name, encrypted?}` → `{brain}` |
| GET / PATCH / DELETE | `/brains/{brain}` | PATCH `{name}`. Owner of the root only. An administrator may DELETE any brain, including one they cannot open. |
| GET | `/brains/{brain}/tree` | → `{entries: [{path, is_dir, size, hash, updated_at, updated_by, level, restricted, archived?}], seq}` — the whole visible tree, sorted by path. `archived` is present (and true) on a note that is archived or replaced by another, `pinned` on a pinned note. |
| GET | `/brains/{brain}/files/{path}` | raw content. Headers: `X-Memex-Hash`, `X-Memex-Seq`, `X-Memex-Updated-At`. `?seq=N` reads an old version, `?download=1` forces a download. |
| PUT | `/brains/{brain}/files/{path}` | raw body (≤ 50 MB). Query: `mode=overwrite\|create\|merge`, `base=<hash>` (merge), `if_match=<hash>`, `autosave=1` (a save of the editor, see [History entries](#history-entries)). → `{outcome, meta, content?, conflict_path?, conflict_meta?}` |
| DELETE | `/brains/{brain}/files/{path}` | file or folder (recursive). `?if_match=`. → `{deleted}` |
| POST | `/brains/{brain}/move` | `{from, to}` → 204 (file or folder; grants follow). 400 `error-path-invalid`, with nothing moved, when a path at the destination would not be valid (too long, for instance). |
| POST | `/brains/{brain}/folders` | `{path}` → 204 |
| GET | `/brains/{brain}/history/{path}` | → `{changes: [{seq, path, op, hash, prev_hash, size, author_id, author_name, via, client, commit_oid, at, moved_from, moved_to}]}` newest first: the [entries of the history](#history-entries). Below the `owner` level, only what was written since the path was last emptied (deleted or moved away), and 404 for a path that holds no file; the same holds for `?seq=`, for versions read by hash and for the change feeds ([security](security.md#authorization)). |
| GET | `/brains/{brain}/links/{path}` | → `{outgoing, incoming, unresolved}` |
| GET | `/brains/{brain}/search?q=&limit=&mode=&include_archived=&folder=` | → `{hits: [{path, title, snippet, score, match}], mode, semantic_available}`. See [Search](#search). |
| GET | `/brains/{brain}/graph?include_archived=` | → `{nodes: [{path, title, degree, archived?}], edges: [{source, target}]}`. Archived notes and their links are left out unless `include_archived` is set. |
| POST | `/brains/{brain}/archive` | `{paths: [..], archived}` → `{files: [meta]}`. Archives notes or restores them. See [Soft forgetting](#soft-forgetting). |
| POST | `/brains/{brain}/archive/passage` | `{path, archived, lines?: [first, last], section?, text?, all?, if_match?}` → `{meta}`. Archives or restores a passage of a note. |
| POST | `/brains/{brain}/supersede` | `{path, by}` → `{meta}`. Marks a note as replaced by the note `by`; `by: null` removes the mark. |
| POST | `/brains/{brain}/pin` | `{paths: [..], pinned}` → `{files: [meta]}`. Pins notes or unpins them. See [Soft forgetting](#soft-forgetting). |
| GET | `/brains/{brain}/to-sort?days=&limit=` | → `{notes: [{path, size, updated_at, read_at, reads, level}], total, older_than_days, reads_recorded, now}`: notes nobody modified or read for a long time. |
| GET | `/brains/{brain}/changes?limit=` | → `{changes, now}` recent activity |
| GET | `/brains/{brain}/changes?since=&wait=&limit=` | → `{changes, cursor, now}`: the [change feed](integrations.md#change-feed), oldest first from a cursor; `wait` (≤ 30 s) long-polls |
| GET | `/brains/{brain}/grants` | → `{grants: [{path, user_id, user_name, user_email, level}]}` on the folders the caller owns and everything below them |
| PUT | `/brains/{brain}/grants` | `{path, user_id, level}` or `{path, email, level}` → 204. See [Sharing by e-mail](#sharing-by-e-mail). 409 `error-grant-owner-above` when the person owns a folder above `path` and `level` is lower than `owner`; 409 `error-last-owner` when it would leave the root without an owner. |
| DELETE | `/brains/{brain}/grants?path=&user_id=` | → 204. 409 `error-last-owner` for the grant of the last owner of the root. |
| GET | `/brains/{brain}/shares` | → `{shares: [{id, path, email, level, created_at, expires_at}]}`: shares that wait for an account, on folders the caller owns |
| DELETE | `/brains/{brain}/shares/{id}` | → 204, cancels a waiting share |
| POST | `/brains/{brain}/encrypt` | → `{brain}`. Owner of the root only. Encrypts an existing brain; see [Encrypted brains](#encrypted-brains). |
| GET | `/brains/{brain}/export` | → a `.tar.gz` archive of the files the caller can read, under a folder named after the brain |

### Encrypted brains

See [encryption](encryption.md) for the model. Every route works the same
on an encrypted brain once it is open for the caller; content travels in
clear over TLS. In `GET /brains`:

- `encrypted: true` marks an encrypted brain;
- `locked` is set when the caller is a member but cannot open the brain
  now, and holds the reason as an error code; `level` and `file_count`
  are then not meaningful;
- `converting: true` marks a brain whose encryption was started and not
  finished.

A request on an encrypted brain the caller cannot open answers 403 with
one of:

| Code | Meaning |
|---|---|
| `error-brain-locked` | The session does not carry the account key: sign in again with the password. |
| `error-brain-reconnect` | An AI client approved before it could be given the key of this brain: disconnect and connect it again. |
| `error-brain-key-pending` | The brain was shared with the caller; their copy of the key is made when a member who holds it next uses the brain. |
| `error-brain-key-lost` | The account lost its copy of the key (password reset without the recovery key). |

Someone who is not a member gets 404, administrators included.
`error-decrypt` (500) means stored data did not decrypt with the right
key: it is damaged or was moved. Nothing is rebuilt or overwritten in
answer to it. A file or folder name over 175 bytes is refused with 400
`error-name-too-long`.

`POST /brains` with `encrypted: true` answers 403
`error-encryption-disabled` when the instance does not offer it, 403
`error-brain-locked` without the account key, and 403
`error-recovery-key-required` until the caller confirmed their recovery
key. A connected AI cannot create an encrypted brain.

`POST /brains/{brain}/encrypt` has the same refusals, plus 400
`error-already-encrypted`. It returns when the brain is encrypted. Past
versions are not kept (the list of changes is). If the brain changed
while the copy was made the call answers 409
`error-conversion-out-of-date` and nothing was switched: call again. An
interrupted call leaves the brain readable, with `converting: true`;
calling again resumes.

### Sharing by e-mail

`PUT /brains/{brain}/grants` with `email` shares `path` with whoever reads
that address, as `read` or `editor`. It requires owning `path` and is
limited to 30 calls an hour per person.

- The address has a confirmed account: the grant is set and the person is
  notified.
- It has none, and sign-ups are open: the share waits (30 days) and the
  address is invited to sign up; the grant is set when an account confirms
  that address. The answer is 204 in both cases.
- It has none, and sign-ups are closed: 404, nobody could take it up.

While sign-ups are open, `user_id` is only accepted for someone who
already has a grant in the brain (404 otherwise).

A rename is two changes in one commit: a `delete` of the old path with
`moved_to`, and a `put` of the new one with `moved_from` (both `null` on
any other change, and when the caller cannot read the other path).
`author_id` is `null` for a change made on another instance and recorded
here by a replica.

### Search

`mode` is `keyword`, `semantic` or `hybrid`. Without it the server uses
`hybrid` when [semantic search](semantic-search.md) is available and
`keyword` otherwise. Asking for `semantic` or `hybrid` when it is not
available is not an error: the search runs by keywords, and the `mode` of the
answer says which mode was actually used. `semantic_available` tells a client
whether offering the other modes makes sense. `limit` defaults to 20 (at
most 100).

Each hit has:

- `match`: `keyword` (the words of the query occur in the note), `semantic`
  (a passage of the note is close in meaning) or `both`. In `keyword` mode it
  is always `keyword`, in `semantic` mode always `semantic`.
- `snippet`: HTML-escaped. For a keyword match, an excerpt with `<mark>`
  around the matches. For a semantic-only hit, the beginning of the best
  matching passage (up to 300 characters), without `<mark>`.
- `score`: higher is better; only comparable within one answer. BM25 in
  `keyword` mode, cosine similarity in `semantic` mode, the fused rank score
  in `hybrid` mode.

Only notes the caller can read are searched, in every mode. Archived notes,
notes replaced by another and archived passages are left out unless
`include_archived` is `true` (or `1`); see [Soft forgetting](#soft-forgetting).

`folder` limits the search to one folder and everything below it: a path of
the brain such as `Clients/Martin`, percent-encoded like any query value.
Without it, or when it is empty, the whole brain is searched. The folder is
part of how candidates are chosen, in every mode: the full-text query only
matches notes of the folder and only their vectors are compared, so `limit`
is filled with the best notes of the folder however many notes outside of it
match better. Scores are the ones the same notes get in a search of the whole
brain.

- Whole path segments are compared, with their case, as paths are stored:
  `Clients/Martin` holds `Clients/Martin/2024/brief.md`, and neither
  `Clients/Martinez/x.md` nor `clients/martin/x.md`. Slashes around the value
  are ignored. The path of a note is not a folder and matches nothing.
- Rights are unchanged: only notes the caller can read are returned, so a
  folder above the one a caller was given shows that folder only. A folder
  that does not exist, one the caller cannot see and one that holds no match
  all answer `200` with the same empty `hits`.
- A value that cannot be a path of a brain (`..`, an empty segment, a
  reserved name) is refused with `400` `error-path-invalid`.

### Soft forgetting

Forgetting demotes, it never deletes. An archived note stays where it is,
readable, editable, in the history, in sync and in exports; search and the
graph leave it out by default. Nothing is ever archived automatically.

The state is in the Markdown of the note, so every action below is an
ordinary write: one entry of the history, one change for sync, and the same
rule for permissions as any write (the caller must be able to write each
note; a note they cannot read answers `404`).

- **A note** is archived by `archived: true` in its front matter.
  `POST /brains/{brain}/archive` sets or removes it on every note of `paths`
  as one entry of the history, or does nothing at all if one of the paths is
  refused. A note already in the wanted state is left untouched. Restoring
  also removes `superseded_by`. Only Markdown notes can be archived
  (`error-not-a-note`); folders cannot.
- **Replaced by.** `POST /brains/{brain}/supersede` writes
  `superseded_by: "[[Folder/Note]]"` in the front matter. `by` must be another
  Markdown note of the same brain that the caller can read
  (`error-supersede-target`, or `404`). Search and the graph treat the note
  as archived.
- **A passage** is archived by two marker lines around it, each alone on its
  line: `<!-- memex:archived -->` and `<!-- /memex:archived -->`.
  `POST /brains/{brain}/archive/passage` adds them (`archived: true`) or
  removes them (`archived: false`) around the lines designated by exactly one
  of `lines` (first and last line, counted from 1), `section` (a heading
  title or a path such as `Travel > Expenses`: the section with its
  sub-sections), `text` (exact text that occurs once) or, to restore only,
  `all: true` (every archived passage of the note). To restore, any line of
  the passage designates it. The lines are widened to whole blocks: blank
  lines at the ends are left out, and a code block or an archived passage
  that the lines cut through is taken whole. With `if_match`, nothing is done
  unless the note still has that hash (`409 error-conflict`). Errors:
  `error-archive-empty`, `error-archive-front-matter`,
  `error-already-archived` (409), `error-archive-markers`,
  `error-not-archived`, `error-no-section`, `error-no-match`,
  `error-ambiguous-match`.

  Markers inside a code block or the front matter are text. A start marker
  pairs with the next unpaired end marker; a marker that pairs with nothing
  is ignored, and the note then reads in full: malformed markers never hide
  text. Text between markers stays in the file and is returned by
  `GET /brains/{brain}/files/{path}` like the rest.
- **Pinned.** The opposite gesture: `pinned: true` in the front matter marks
  a note that must never be forgotten. `POST /brains/{brain}/pin` sets or
  removes it on every note of `paths`, with the rules of `/archive` (one
  entry of the history, all or nothing, the right to write each note). A
  pinned note is never listed to sort, whatever its age, and is neither
  archived, replaced nor deleted until it is unpinned: `/archive`,
  `/supersede` and `DELETE /brains/{brain}/files/{path}` answer
  `409 error-pinned`, for a person and for an AI client alike. A call naming
  several notes is refused as a whole, and so is the deletion of a folder
  that holds a pinned note (the message names one the caller can read).
  Moving or renaming a pinned note is allowed and keeps the pin. A deletion
  pushed by a sync client is not refused: a rename made on a device arrives
  as a deletion and a creation, and refusing the first would leave the note
  in both places; the deleted version stays in the history. Passages of a pinned note
  can still be archived: the pin keeps the note in use, not each of its
  lines current. An archived or replaced note is not pinned
  (`409 error-pin-archived`): restore it first. The pin changes nothing in
  search, ranking included. Like `archived`, the key can be typed in any
  editor; a note that holds both by hand stays archived until restored.
- **To sort.** `GET /brains/{brain}/to-sort` lists the notes the caller can
  read that are not archived, not pinned, and were neither modified nor read for `days`
  (default 180), least recently used first, at most `limit` (default 200, at
  most 1000); `total` counts them all. `read_at` and `reads` say when the note
  was last read and how many times since reads are recorded. In an
  [encrypted brain](#encrypted-brains) reads are not recorded
  (`reads_recorded: false`): only the last modification counts there.

A read is counted when a person or an AI client opens a text file through
this API or through MCP; sync does not count. Reads are kept in memory and
written at most every 30 seconds, never one write per read.

### Write outcomes

`outcome` is one of:

- `written` — stored as sent;
- `unchanged` — the server already had this exact content;
- `merged` — (mode `merge`) the server version had changed; both edits were
  combined. `content` is the merged text now stored: the editor must show it;
- `conflict` — (mode `merge`) edits overlap. The server version stays at the
  path; what was sent is saved as `conflict_path`.

The web editor saves with `mode=merge&base=<hash it loaded>&autosave=1`.

### History entries

Every write is a change with its own `seq`, and the history of a path
lists its changes. One case is grouped: the editor saves a little over a
second after the last keystroke, and those saves would bury everything
else. Successive writes sent with `autosave=1` to one note, by one person,
make **a single entry while they fall within 5 minutes of the first of
them**. The entry shows the latest of these saves (`seq`, `hash`, `at`);
its `prev_hash` is the version the first one started from. A note typed in
for an hour has about twelve entries, not a thousand.

- Only a person writing through the web interface on top of the version
  they hold is grouped. A creation, a move, a deletion, a restored
  version, a merge, a conflict copy, a write by an AI client (MCP), by a
  sync client, from the command line or without `autosave=1`: each is an
  entry of its own, and ends the entry being typed.
- Nothing changes in the change log that sync follows
  ([sync protocol](sync-protocol.md)): each save still gets the next `seq`
  and is listed by `/sync/{brain}/changes`.
- **A version that was given to anyone stays**: once it was read
  (`GET /files`, `?seq=`, the history list, a sync listing or download, an
  export, MCP), by its author's other devices or by someone else, it
  remains readable by `hash` and by `seq` and is the base later edits are
  merged on, exactly as if it were an entry. Only saves that nobody but
  their writer ever received are dropped when a later save of the same
  entry replaces them (the latest replaced save is always kept, in case
  its writer has not heard yet that the next one went through). Asking for
  the `seq` of a dropped save answers 404.
- `commit_oid` is the commit of the entry; grouped saves share one commit.

## Administration (admins only)

| Method | Path | Body → Result |
|---|---|---|
| GET / PATCH | `/admin/settings` | `{instance_name, allow_member_brains, update_mode, registration, max_accounts, max_brains_per_member, max_storage_mb_per_member, brain_encryption, terms_url, privacy_url, login_attempts, login_account_attempts, login_window_minutes, email_channel, public_url, public_url_is_configured}`; PATCH all but the last three. `registration: "open"` without an e-mail channel → 409 `error-registration-no-email`. The three `login_*` values bound failed sign-ins (1 to 100000 attempts, 1 to 1440 minutes; anything else → 400): see [security](security.md#sign-in-limits). See [hosting](hosting.md). |
| GET | `/admin/audit?before=&limit=` | → `{entries: [{id, at, user_id, actor, client, action, target, detail}]}`. Once sign-ups have been open (even if they were closed since), `target` and `detail` are empty on entries about other people's brains, grants, shares and webhooks. |
| GET | `/admin/brains` | → `{brains: [{id, name, owners: [{id, name, email}], private}]}`: every brain of the instance that is not encrypted (and the encrypted ones the caller is a member of), with the owners of its root and nothing of its content. `private` marks a brain the administrator role does not open: one created while sign-ups were open, or by an account created then. See [hosting](hosting.md#administrators-on-an-open-instance). |
| GET | `/admin/notify/providers` | → `{providers: [{kind, label_key, address, fields: [{name, label_key, secret, required, placeholder, kind, options}]}]}` |
| GET / POST | `/admin/notify/channels` | POST `{kind, name, config, enabled?}` → `{channel}` |
| PATCH / DELETE | `/admin/notify/channels/{id}` | PATCH `{name?, config?, enabled?}`. Secret fields come back blank with `<field>_set: true`; send them blank to keep the stored value. A change of where the channel connects (host, port, encryption, `api_base`, `url`) must carry every stored secret again, or is refused with `error-channel-secrets-required`. |
| POST | `/admin/notify/channels/{id}/test` | `{to?}` → `{ok, error?}`. `error` is the status code the provider answered with, or a reason of the server's own; never the body of the answer. |
| GET | `/admin/semantic` | → the semantic search status (below) |
| POST | `/admin/semantic` | `{enabled}` → status. Enabling downloads and installs the model in the background when it is missing, then indexes; disabling stops indexing and keeps the vectors. |
| POST | `/admin/semantic/reindex` | → status. Drops every vector and embeds all notes again. |
| POST | `/admin/semantic/purge` | → status. Drops every vector (they are computed again while semantic search is enabled). |
| GET | `/admin/update` | → `{current, latest, available, mode, last_checked, notes_url, can_self_update, error}` |
| POST | `/admin/update/check` | → same |
| POST | `/admin/update/apply` | → `{ok, error?}`; the server restarts shortly after |

The semantic search status:

```json
{
  "enabled": true,
  "model": { "id": "potion-multilingual-128M", "name": "…", "dimensions": 256, "size_bytes": 530984948, "license": "MIT" },
  "installed": true,
  "install": { "state": "idle", "progress": null, "error": null },
  "index": { "state": "idle", "notes_indexed": 1040, "notes_total": 1040, "chunks": 6040 }
}
```

- `model` describes the installed model, or the one that enabling would
  download when none is installed.
- `install.state` is `idle`, `downloading` (with `progress` from 0 to 1 when
  the size is known), `verifying` or `failed` (with `error`: a failed
  download, or an installed model that could not be loaded).
- `index.state` is `idle` or `indexing`. `notes_total` counts the notes that
  can be embedded (Markdown and text files); `chunks` the stored vectors.

Poll `GET /admin/semantic` to follow an installation or an indexing run.

## OAuth consent screen

The authorization endpoint `/oauth/authorize?…` is a page of the web UI. It
calls:

| Method | Path | Body → Result |
|---|---|---|
| GET | `/oauth/consent?<the authorize query string>` | 401 when signed out. Otherwise either `{client: {id, name, kind, redirect_host}, scope, can_write, user, brains: [{id, name, slug, root_level, folders: [{path, level, partial}]}]}`, or `{error: {code, message}, return_url?}`: show the message and never navigate automatically; `return_url`, when present, is offered as an explicit "return to the application" button. |
| POST | `/oauth/consent` | `{params: {…authorize query…}, approve, restrictions: [{brain_id, path, level}]}` → `{redirect}` |

`restrictions` lists what the client may touch: `path: ""` shares a whole
brain; `level` is `read` or `editor`. Protocol endpoints
(`/.well-known/oauth-authorization-server`,
`/.well-known/oauth-protected-resource`, `/oauth/register`, `/oauth/token`,
`/oauth/revoke`) are described in [security.md](security.md).

## Real-time events

`GET /api/v1/events` upgrades to a WebSocket (cookie auth, same origin).
The server sends JSON text frames:

- `{"type": "changed", "brain_id", "change": {…}}` — only for paths the listener can read;
- `{"type": "scope_changed", "brain_id", "user_id"}` — rights or folders changed: refetch the tree;
- `{"type": "brains_changed"}` — refetch the brain list; sent to the people whose list may
  have changed (those who can see the brain, the people sharing a brain with an account that
  changed), not to everyone;
- `{"type": "public_url", "url"}` — the instance's public URL changed (quick tunnel);
- `{"type": "resync"}` — events were dropped for this connection, which was too slow to
  follow: refetch everything.

A change of rights or the end of the session applies to the next event: a connection never
receives an event its session could not read at that moment, and is closed once the session
has ended (at the next event that concerns its user, or within 25 seconds).

An account holds at most 32 of these connections at a time, all devices and tabs together,
and an instance 4096. One more is refused at the handshake with `429` and
`error-too-many-streams`; the connections in place are not touched, and a place is free again
as soon as one of them closes. The server pings every 25 seconds and closes a connection
that has not answered for 80 seconds, so a connection lost without a goodbye does not keep
its place: a client must answer pings (browsers and WebSocket libraries do).

## Integrations

Off unless the configuration file turns each on; the whole set is
explained in [integrations.md](integrations.md).

| Method | Path | Notes |
| --- | --- | --- |
| GET | `/api-keys` | → `{api_keys: [{id, name, scopes, grants, created_at, last_used_at, owner_name}], enabled, scopes}`; never a secret. `?all=1` for administrators: every account's keys, without the folders of other people's |
| POST | `/api-keys` | `{name, scopes: [...], grants: [{brain_id, path, level}]}` → the key and `key: "mx_…"`, shown once. A signed-in person only. `403 error-api-keys-disabled`, `400 error-api-key-encrypted`, `409 error-api-key-limit`, `404` for a folder the caller cannot read |
| DELETE | `/api-keys/{id}` | revokes; `204` |
| POST | `/login-links` | `{user, redirect?, ttl_seconds?}` → `{url, expires_at}`. Administrator, or key with `login-links:create`. `403 error-login-links-disabled`, `403 error-login-link-private`, `409 error-login-link-account`, `400 error-redirect-invalid` |
| GET | `/webhooks` | → `{webhooks: [{id, brain_id, path, url, created_at, failures, disabled_at, last_status, last_at, api_key_id}], enabled}` |
| POST | `/webhooks` | `{url, brain_id, path?, secret?}` → the webhook and `secret`, shown once. `403 error-webhooks-disabled`, `400 error-webhook-url`, `400 error-webhook-secret`, `400 error-webhook-encrypted`, `409 error-webhook-limit` |
| DELETE | `/webhooks/{id}` | `204` |
| GET | `/openapi.json`, `/docs` | the description of this API; no session needed |

An API key is sent as `Authorization: Bearer mx_…`. `POST /invitations`
accepts a key with `invitations:create`. Outside `/api/v1`:
`GET /login-link/{token}` shows the page of a login link and
`POST /login-link/{token}` uses it (303 to its redirect, with the session
cookie).

## Sync

See [sync-protocol.md](sync-protocol.md): `GET /sync/{brain}/snapshot`,
`GET /sync/{brain}/changes?since=`, `GET /sync/{brain}/blob?path=&hash=`,
`POST /sync/{brain}/push`.

## Importing existing notes

`POST /imports` opens an import session; the files of a folder are then
sent one by one, or a `.zip` archive whole, and `POST /imports/{id}/finish`
answers with the report. The routes, the limits and the rules (nothing is
replaced, refused names are cleaned, links follow) are in
[import.md](import.md).

## Other

- `GET /health` → `{status: "ok", version}`.
- `POST /mcp` — the MCP endpoint (see [mcp.md](mcp.md)).
