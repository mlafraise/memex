# Security model

This document describes what Memex protects, how, and what it does not.
To report a vulnerability, open a private security advisory on the GitHub
repository rather than a public issue.

## Accounts and sessions

- Passwords are hashed with Argon2id; at least 10 characters.
- Every token (session, invitation, password reset, admin key, OAuth code,
  access and refresh tokens) is 256 random bits, opaque, and stored only as
  a SHA-256 hash. A stolen database does not contain usable credentials, and
  revoking is deleting a row.
- Web sessions use an `HttpOnly`, `SameSite=Lax` cookie (`Secure` over
  HTTPS), valid 30 days. Changing or resetting a password closes every
  session of the account; disabling an account also revokes its AI
  connections.
- First-party apps (desktop, sync) log in with `device_name` and receive an
  app token (`mxs_…`) used as a bearer token.
- Login, bootstrap, sign-up and client registration are rate limited per IP
  and per account. Login and password-reset requests answer the same way
  whether or not the account exists. See [Sign-in limits](#sign-in-limits).
- A user can delete their own account (`DELETE /api/v1/me`) with their
  current password; a session alone, or an AI client acting for them, is
  not enough. Everything that gives access goes with it (sessions, AI
  connections and tokens, grants, devices, pending invitations they
  created), and the brains they created are moved to the trash, which
  is emptied after `trash_retention_days` when the operator set one
  ([hosting](hosting.md); by default it is kept, and backups made before
  the deletion still hold the data until they expire). Notes
  they wrote in other brains stay and the history keeps their name. The
  last active administrator cannot delete their account. The deletion is
  written to the audit log.
- **Open registration** is off by default ([hosting](hosting.md)). When an
  administrator opens it, an account cannot sign in until its e-mail
  address is confirmed through a single-use link (24 hours, stored as a
  hash); sign-up, "send the link again" and a change of address answer the
  same way whether or not the address has an account. Accounts never
  confirmed are deleted after 48 hours.
- The **admin key** printed by the installer is single-use: it creates the
  first administrator and is destroyed. Later recovery goes through
  `memex reset` on the server, which issues a password-reset link.

## Authorization

Every operation — from the web UI, MCP or sync — goes through one function
in `memex-service` that resolves the caller's level on a path before
touching anything.

- Rights are granted per folder and inherited by everything below. The grant
  on the longest matching folder wins, so a deeper grant can widen, narrow or
  remove (`none`) what is inherited.
- Levels: `read`, `editor` (write), `owner` (manage rights, delete the brain).
- Roles are instance-wide: `admin` (manages the instance), `member`,
  `guest` (never creates brains or invitations).
- On an instance whose accounts come from invitations (`registration` is
  `closed`), an administrator can read every brain. While `registration`
  is `open`, the role gives no right on brains: the same function resolves
  an administrator's level from their grants alone, so another person's
  brain is *not found* for them through every interface, and for an AI
  client acting for them. They can still delete a brain or an account
  without opening it; audit entries about other people's brains are shown
  to them without the brain, the folder or the person; they cannot make a
  password-reset link for another account. The setting is read at each
  request: changing it applies at once, in both directions
  ([hosting](hosting.md)).
- A path the caller cannot read is reported as *not found*, never as
  *forbidden*. Search results, the link graph, backlinks, change feeds,
  history and real-time events are filtered the same way, so the name of a
  hidden note does not leak through a link or a search hit.
- Folder operations (move, delete) require write access to every file
  inside. Rights attached to a moved folder follow it, atomically.
- Members of an instance see the list of members (name, e-mail, role), to
  share folders with them. While registration is open they are strangers
  to each other: the list is reduced to oneself, a folder is shared by
  typing an exact e-mail address with the same answer whether or not it
  has an account, an account id only reaches people already in the brain,
  and the address of a member's brain carries a random suffix.
  Collaborators of a brain do not see its list of grants; only owners do.
- Quotas (brains owned, storage of the brains one created) are enforced
  in the same service layer, so they hold for the web app, MCP and sync.

## AI clients (OAuth 2.1 + MCP)

Memex is its own OAuth 2.1 authorization server.

- Authorization code flow with PKCE (`S256` only). Public clients only.
- Clients identify themselves with a Client ID Metadata Document (fetched
  over HTTPS, public addresses only, no redirects, size- and time-limited,
  cached one hour) or register dynamically (RFC 7591).
- Redirect URIs must match exactly what was registered (the port of a
  loopback `http` URI is free, per RFC 8252). `https` anywhere, `http` on
  loopback only, or a native app scheme.
- Discovery through RFC 8414 and RFC 9728 metadata; the MCP endpoint answers
  401 with a `WWW-Authenticate` header pointing to them. Tokens are bound to
  this instance's resource (RFC 8707).
- Access tokens last 1 hour, refresh tokens 30 days and rotate at each use.
  Reusing a refresh token or an authorization code revokes the whole
  connection, as OAuth 2.1 requires.
- **The consent screen is per folder.** The user ticks the folders the client
  may see and chooses read or read/write for each. Those caps are stored
  with the connection; the effective right is always the minimum of the
  user's current right and the cap, evaluated at each request. An AI can
  therefore never see more than its user, and loses access at the same time
  the user does.
- An AI client is capped at `editor`: it cannot change rights, manage
  members, delete brains, or touch account settings. It creates a brain
  only when the user allowed it on the consent screen.
- Every change records who (the user), through what (`mcp`) and with which
  client ("Claude"), in the change log and in the git history.
- Connections are listed under *Settings → Connected AIs* and can be revoked
  there; revocation is immediate.

## AI access on a device in Local mode

The desktop app in Local mode can serve MCP itself
([desktop.md](desktop.md)). There is no password to protect the consent,
so the design rests on where a decision can come from.

What is exposed, and to whom:

- **Off by default.** Nothing listens until the user turns AI access on.
  The tunnel is a second, separate decision, never remembered.
- **Loopback only.** The listener binds `127.0.0.1` and `::1`. Another
  machine on the network cannot connect to it.
- **Only the protocol.** It serves OAuth discovery, registration, token,
  revocation, `/mcp` and two pages without script. The app's private API,
  its interface and its secret cookie live on another port and are not
  reachable through it, tunnel included.

What stops a web page in the user's browser:

- **No ambient authority.** The browser gets no cookie and no session
  from the listener, and no request to the listener can approve
  anything. Approval is a call to the private API, which needs the
  per-launch secret that only the app window holds.
- **`Host` is checked** on every request against the listener's own
  names. A page that points its own domain at `127.0.0.1` (DNS rebinding)
  sends that domain as `Host` and gets 403.
- **`Origin` and `Sec-Fetch-Site` are checked** on requests to the
  loopback name. A page of another site cannot register a client,
  exchange a code or call `/mcp`. It can only navigate the browser to the
  authorization page, which is what every client does, and which grants
  nothing.
- **Tokens are bound** to the address they were issued for (RFC 8707),
  with PKCE, as on a server.

What stops someone on the internet while a tunnel is open:

- They reach the same protocol endpoints and nothing else. They can
  register a client and ask for access; the request then waits in the
  app, marked as coming from the internet, and expires after five
  minutes. Without the user's approval in the app window no token exists.
- Requests through the tunnel are limited to eight waiting at a time and
  counted apart from those of the device, so a flood cannot hide or block
  a local request. Registration is rate limited as on a server, in a
  single bucket for the whole device.
- The tunnel's hostname is accepted only while the tunnel is open.

What remains the user's judgement:

- **Approving is granting.** A request shows the name the client gave
  itself and the host it will be redirected to; both are chosen by the
  client. A page can send the browser to the authorization page with a
  client of its own, hoping the user approves it. The code shown in the
  browser and in the app, the origin (this device or the internet) and
  the redirect host are there to recognise a request one did not start;
  an unexpected request should be refused.
- **Other programs of the same user** can read the notes folder directly;
  the listener protects against browsers and the network, not against
  software already running with the user's rights. On a computer shared
  by several accounts, another account can reach the loopback port and
  ask for access, and waits for the same approval.
- While a tunnel is open, the address is public and Cloudflare carries
  the traffic and terminates TLS, as for `memex tunnel` on a server.

## Web application

- CSRF: cookies are `SameSite=Lax`, and a state-changing request carrying an
  `Origin` header is refused unless it is the instance's own origin. The
  WebSocket handshake is checked the same way. (An instance that lets
  other sites frame it uses a different cookie and a stricter check: see
  [Integrations](#integrations).)
- CORS is open only on the OAuth protocol endpoints and `/mcp`, which never
  read cookies.
- Pages are served with a strict Content-Security-Policy (own scripts and
  WebAssembly only, no framing), `nosniff`, `Referrer-Policy: no-referrer`
  (setup, invitation and reset links carry a token in the URL).
- Notes are untrusted input. The reading view escapes raw HTML and only
  allows `http(s)`, `mailto` and in-brain links. Attachments are served with
  a `sandbox` CSP; anything that is not a known-safe media type is a
  download, so an uploaded HTML or SVG file cannot run script on the origin.

## Sign-in limits

Failed sign-ins are counted over a sliding window, twice:

| Setting | Default | Counts |
| --- | --- | --- |
| `login_attempts` | `10` | failed sign-ins from one client address |
| `login_account_attempts` | `10` | failed sign-ins to one account, whatever the addresses |
| `login_window_minutes` | `5` | length of the window |

Change them with `memex config set`, in *Administration → Instance →
Sign-in protection*, or through `PATCH /api/v1/admin/settings`; a change
applies to the next attempt. Counts go from 1 to 100 000 and the window
from 1 to 1 440 minutes: none of the limits can be turned off. Past a
limit the answer is 429 `error-rate-limited` until the oldest counted
failure is older than the window. The counters are in memory: a restart
clears them.

- **Only failures count.** A successful sign-in costs nothing, so any
  number of people behind one address (an office, a school, a mobile
  carrier) can sign in. Raise `login_attempts` if many of them mistype in
  the same five minutes; it does not make any one account easier to
  attack, because of the next limit.
- **The per-account limit is what bounds password guessing**: at the
  defaults, 10 guesses per 5 minutes per account (2 880 a day) however
  many addresses the guesses come from and whatever `login_attempts` is.
  Keep it low. Attempts are counted as they arrive, so sending many at
  once does not get more of them through.
- **The address typed need not have an account.** Unknown addresses get
  the same counters, the same `error-credentials` and the same 429 after
  the same number of failures, and a password is hashed either way, so
  neither the answers nor their timing tell whether an account exists.
  Someone else signing in to the account does not lift a block either.

The trade-off of a per-account limit is that failing on purpose blocks
sign-in to that account. It is contained, not removed:

- Failures are counted apart for each address the account signed in from
  during the last 30 days (the last 8 of them). The owner signing in from
  home or from the office is not affected by guesses coming from
  elsewhere. Someone at one of those addresses gets their own
  `login_account_attempts` guesses per window there and no more.
- Sessions that are open stay open: nobody is signed out.
- From an address the account never used (a new device on a new network,
  or any address after a restart of the server, which forgets them), the
  owner cannot sign in while the guessing goes on, and for at most
  `login_window_minutes` after it stops. An attacker who keeps at it keeps
  that door shut for as long as they do. Lowering the window shortens the
  wait and gives the attacker more guesses per day; that is the dial.
- Nothing is ever locked for good, and there is no unlock to ask an
  administrator for.

## Files

- Paths are normalized and validated in one place (`NotePath`): no `..`,
  absolute paths, backslashes, control characters or reserved names
  (`.git`, `.memex`, `.trash`).
- The vault refuses to follow symbolic links and writes atomically.
- Files are limited to 50 MB.
- History is a separate bare git repository per brain; nothing in the brain
  folder itself is a repository. Its objects are packed hourly by the
  server ([backup](backup.md#the-histories-on-disk)); for an encrypted
  brain this moves ciphertext and needs no key.

## Semantic search

Semantic search is off until an administrator enables it. Embeddings are
computed by a model that runs inside the Memex process; no note, query or
vector is sent to another service, and the only network access is the
download of the model itself from the project's release, which `memex model
install --from` replaces on machines without Internet access. The model is
data, not code: the SHA-256 of each of its files is compiled into the
binary, a download that does not match is discarded, and the files are
checked again against their manifest every time the model is loaded.
Queries go through the same authorization function as everything else:
passages of notes the caller cannot read are left out *before* any score is
computed, so hidden notes neither appear in results nor change the ranking
or the scores of visible ones. The vectors are stored in the instance's
database and are as sensitive as the notes they derive from. See
[semantic-search.md](semantic-search.md).

## Updates

Self-updates are verified with a minisign signature against a public key
compiled into the binary before anything is replaced; the previous binary is
kept for rollback. See [updates.md](updates.md).

## Notifications

Channel credentials are stored in the database and never sent back to the
browser. Messages containing a secret link (invitation, password reset) are
only sent to a personal address, never to a shared destination such as a
team webhook.

## Encrypted brains

An instance can let people encrypt a brain (`brain_encryption`, off by
default; [encryption](encryption.md) is the full description). The threat
model, exactly:

- **What is encrypted.** File contents, file and folder names, the history,
  the search index, semantic vectors, link data, content hashes and every
  folder path the database keeps for the brain. Each brain has one random
  256-bit key. A copy is sealed to the X25519 public key of each member;
  the secret key of an account is wrapped under a key derived from the
  password (Argon2id) and, separately, under the recovery key.
- **Who can decrypt.** The members of the brain, and the AI clients a
  member approved for it. Nobody else: not an instance administrator
  (the role gives no access to an encrypted brain, on closed instances
  too), and not someone holding the disk, the database, a backup or the
  trash.
- **When that holds.** While no member's session or AI token is being
  served for that brain. A request from a member unwraps the brain key
  into the memory of the server process, where it stays until the brain
  has been idle for 15 minutes. During that window, whoever controls the
  running process (root on the machine, a replaced binary, a memory dump)
  can read what the member can. The server also sees the password at
  sign-in. The design does not defend against an operator who actively
  attacks their own running instance; it defends the data at rest and
  keeps administrators out of the application-level access.
- **What the server enforces rather than cryptography.** Per-folder
  rights, read versus edit, and the folder restrictions of an AI client:
  there is one key per brain. A member with access to one folder holds
  the key of the whole brain inside their session; the server only serves
  them their folders.
- **No key rotation.** Removing a member deletes their sealed copy of the
  key and the server refuses them; the brain key is not replaced. Someone
  who extracted the key while a member and later obtains the disk can
  still decrypt.
- **Metadata in clear.** Brain name and address, member list and levels,
  authors and times of changes, file count, approximate sizes and the
  shape of the tree. The audit log holds no paths for an encrypted brain,
  and notifications name no folder or note.
- **Tokens.** Sessions and AI tokens are stored hashed; the keys they
  carry are wrapped under the token itself, which the database does not
  hold. A database copy therefore opens nothing. A stolen live token opens
  what its owner can open.
- **Failure is loud.** A wrong, missing or mismatching key is an error
  (`error-brain-locked`, `error-decrypt`). Nothing is rebuilt, emptied or
  overwritten because it could not be read. Stored files are bound to
  their path, so ciphertext moved or swapped on disk is refused.
- **Loss.** Password forgotten and recovery key lost: the account's
  access to its encrypted brains is gone. If no other member holds the
  key, so is the brain.
- **Devices and exports** hold plain files.
- **Before conversion.** A brain encrypted after the fact was in clear
  before: older backups, snapshots and unallocated disk blocks may still
  hold it.

## Integrations

API keys, one-time login links, framing and outgoing webhooks
([integrations](integrations.md)) are each off unless the configuration
file turns it on. With none set, no code path of this section is
reachable: a bearer token starting with `mx_` is refused like any unknown
token, login-link pages answer 404, headers and cookie are unchanged, and
nothing is delivered.

**API keys.** A key is 256 random bits; only its SHA-256 is stored and the
comparison is constant-time. It acts through the same `Principal` as
everything else, as its account capped by its scopes and folders, so every
rule above applies to it unchanged, re-evaluated at each request. It is
refused on every account, administration, sharing and brain-management
endpoint, on the events WebSocket and on MCP. Revoking is deleting the
row; disabling an account or resetting its password deletes its keys.

**Login links** are an account-takeover primitive by design, and are
fenced accordingly: administrators only; where anyone can sign up, for the
administrator's own account only; through a key, only for accounts that
key's own invitations created, never an administrator. Tokens are 256
bits, stored hashed, valid 60 seconds by default and 10 minutes at most,
consumed by an atomic update. `GET` never consumes (prefetch, scanners);
the `POST` that does must come from the instance's own origin. The
redirect is a same-origin path, validated when stored and when used.
Creation is rate-limited per creator and audited, as is use.

**Framing.** Listing a site in `frame_ancestors` trusts that site with
three things:

- *Clickjacking of what it may frame.* The framing page can cover or
  disguise Memex. Only the pages of notes can be framed; the screens where
  one click gives something away (consent of an AI client, API keys,
  account deletion, administration, password and invitation pages) keep
  `frame-ancestors 'none'` and `X-Frame-Options: DENY`, and the app refuses
  to render them inside a frame. A framing site can still trick a user
  into editing or deleting notes they can edit.
- *A weaker cookie.* To be sent inside a frame of another site the session
  cookie is `SameSite=None; Secure; Partitioned`, so `SameSite` no longer
  stops cross-site requests. The check on the request becomes the whole
  defence and is stricter in this mode: a cookie-authenticated request that
  changes state must carry `Origin` or `Sec-Fetch-Site`, `Origin` must be
  the instance's own, and `Sec-Fetch-Site`, when present, must be
  `same-origin`. A request showing neither header is refused. The
  WebSocket handshake goes through the same check. `Partitioned` (CHIPS)
  keeps the cookie of a frame separate per embedding site, in browsers
  that implement it; in a browser that ignores the attribute the cookie is
  an ordinary third-party cookie, which browsers increasingly block: the
  frame then shows the sign-in page.
- *What the frame is told.* In embedded mode Memex posts the brain and path
  of the open note to the listed origins, never to `*`, never the content.

Origins are validated at start (`https`, or `http` for localhost; no
wildcard, no path).

**Outgoing webhooks** make the server send requests to URLs chosen by
users. The guard against server-side request forgery: `https` only, no
credentials in the URL, host resolved at delivery with every resolved
address required to be public (not loopback, private, link-local, CGNAT,
multicast, or IPv4-embedding IPv6), connection pinned to the checked
address, no redirects, no ambient proxy, 10-second limit, response body
never read, nothing from the response stored but its status code.
`webhooks_allow_private` removes the scheme and address rules and should
stay off on any instance with accounts you do not fully trust. The signing
secret is stored in clear (it has to sign), and is returned once. Payloads
carry paths and hashes, never content; the owner's rights are re-evaluated
before each attempt; encrypted brains have no webhooks. Residual risks: a
webhook tells its receiver *when* notes under a folder change, and a
receiver that does not verify signatures and timestamps can be fed forged
or replayed events.

**The description of the API** (`/api/v1/openapi.json`, `/api/v1/docs`) is
public: it is identical on every instance and holds only what the
published documentation does, plus the version that `/health` already
gives.

## Known limitations

- **Brains are stored in clear text unless they are encrypted.** For a
  brain that is not encrypted, the server administrator (and anyone with
  access to the disk or backups) can read every note. Protect the machine
  and the backups accordingly. See *Encrypted brains* above for what
  encrypting a brain changes, and its limits.
- **Instance admins can read every brain that is not encrypted** on a
  closed instance. On an open instance the application refuses them other
  people's brains, but that is an access rule, not encryption: anyone with
  access to the disk, the database or a backup reads those brains, and an
  administrator can close registration to get the access back (the change
  is in the audit log).
- **Encryption of a brain is encryption at rest.** The server holds the
  key of an encrypted brain in memory while it serves one of its members,
  and the account password reaches the server at sign-in: whoever controls
  the running server at that time can read what that member reads.
- No two-factor authentication yet.
- **The owner of a folder can tell whether an address has an account**
  after sharing with it on an open instance: their own list then shows a
  person or a waiting share. Each attempt e-mails the address and is rate
  limited; nothing else lets members enumerate accounts.
- A user who could read a note keeps whatever they copied; revoking access
  removes it from their synced copy at the next sync but cannot erase the
  past.
- Rate limits are per process and in memory: a restart resets them.
- **The owner of a sub-folder can deny it to the brain owner.** The deepest
  grant wins for everyone; only an instance admin is exempt, and only on a
  closed instance.
- **Sequence numbers reveal the volume of hidden activity.** Change feeds
  are filtered by rights, but the gaps in `seq` show that something changed
  elsewhere in the brain.
- **Moving a folder out from under a denied ancestor declassifies it.**
  Rights follow paths, so the moved folder inherits from its new parent.
  Only someone who can write both locations can do this.
- **An administrator of an open instance can tell whether a brain address
  exists** by asking to delete it, and learns the number and total size of
  the brains of each account.
- **The installed binary is owned by the service user**, which is what makes
  self-update possible. [install.md](install.md) describes the trade-off and
  how to use a root-owned binary instead.
