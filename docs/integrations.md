# Building on Memex

This page is for someone who puts Memex inside another application: a
customer portal that shows each customer their folder, a back office that
writes notes, a service that reacts when a note changes.

Everything here is **off by default**. An instance that sets none of the
settings below behaves exactly as an instance did before these features
existed: no key is accepted, no login link opens, no site may frame it, no
webhook leaves. Each feature is turned on in the configuration file
(`/etc/memex/config.toml`), by the person who operates the machine, and
takes a restart:

```toml
api_keys = true
login_links = true
frame_ancestors = ["https://app.example"]
webhooks = true
# webhooks_allow_private = true   # only to deliver inside your own network
```

They are in the file, not in the administration pages, on purpose: a login
link opens an account and a frame puts Memex inside another site. On an
instance where anyone can sign up, an administrator of the application
must not be able to turn those on from a browser.

| Piece | What it gives |
| --- | --- |
| [API keys](#api-keys) | A program calls the REST API as an account, within chosen folders and actions. |
| [Login links](#one-time-login-links) | Your application signs one of its users in to Memex, without a password. |
| [Framing](#memex-in-a-frame) and [embedded mode](#embedded-mode) | Memex shown inside a page of your application, without its own navigation. |
| [Change feed](#change-feed) and [webhooks](#outgoing-webhooks) | Your application learns that a note changed. |
| [Description of the API](#description-of-the-api) | `GET /api/v1/openapi.json`, `GET /api/v1/docs`. |

A base path (`base_path = "/memex"`, the instance under a prefix of another
site) is **not** available: see [what is not there](#what-is-not-there).

## A typical setup

1. An administrator creates a brain, a folder per customer, and an API key
   in **Settings → API keys** with the scopes `notes:write`,
   `invitations:create`, `login-links:create` and a grant on `Customers`.
2. When a customer is created, the back office invites them with the key
   (`POST /api/v1/invitations`, with a grant on `Customers/acme`) and
   accepts the invitation for them (`POST /api/v1/invite/{token}`), or
   sends them the link.
3. When the customer opens the portal, the back office asks for a login
   link (`POST /api/v1/login-links`) with
   `redirect: "/b/portal/Customers/acme?embed=1"` and puts the URL in the
   `src` of an `<iframe>`.
4. The portal listens to `message` events to know which note is open, and
   the back office follows the change feed or receives webhooks.

## API keys

Needs `api_keys = true`.

```
POST /api/v1/api-keys
{"name": "Portal", "scopes": ["notes:write", "invitations:create"],
 "grants": [{"brain_id": "…", "path": "Customers", "level": "editor"}]}
→ {"id": "…", "key": "mx_…", "name", "scopes", "grants", "created_at", "last_used_at"}
```

The key (`mx_` and 43 characters) is in this answer and nowhere else
afterwards. `GET /api/v1/api-keys` lists the keys of the account without
their secret, with `last_used_at` (written at most once a minute);
`DELETE /api/v1/api-keys/{id}` revokes one, at once. Keys are created and
revoked by a signed-in person, in **Settings → API keys** or with these
calls; a key never creates a key. An account holds at most 50.

Use it as `Authorization: Bearer mx_…` on the REST API.

**A key acts as the account that created it, and never does more.** What it
may do is worked out again at every request: the lesser of its grants and of
what its account holds *then*. If the account loses a folder, is demoted, is
disabled or deleted, the key follows at that moment. Disabling an account
and resetting its password delete its keys.

| Scope | Lets the key |
| --- | --- |
| `notes:read` | Read notes, trees, history, search, the change feed, within its grants. |
| `notes:write` | The same, and write, move and delete within grants of level `editor`. |
| `invitations:create` | Invite people to folders the account owns, never as administrators, never with more than the key itself holds there. |
| `login-links:create` | Make login links for the accounts created from its own invitations (administrators' keys only). |
| `webhooks:manage` | Create, list and delete its own webhooks, within its grants. |

Grants name folders, with the meaning they have in invitations: `read` or
`editor` on a folder and everything below. A key without a `notes:` scope
opens no brain at all. A key cannot create, rename, delete, share or encrypt
a brain, change settings, manage accounts, or reach the administration.

What a key writes is in the history of the note under the name of its
account, with the origin `api` and the name of the key. Creating and
revoking keys, and what a key invites or signs in, are in the audit log
with the name of the key.

**Where keys are refused.** The events WebSocket (`/api/v1/events`) and the
MCP endpoint (`/mcp`) do not accept keys: the first is for the app, the
second authenticates AI clients with OAuth. A program follows changes with
the [change feed](#change-feed).

**Encrypted brains.** A key carries no key of an encrypted brain, so it
cannot be granted one (`error-api-key-encrypted`), and when a brain is
encrypted the grants keys had on it are deleted. Such a brain then answers
404 to the key, like any brain it has nothing on.

**Open instances.** Where anyone can sign up, an administrator cannot read
other people's brains; neither can their keys, including keys made before
registration was opened.

Only a SHA-256 digest of a key is stored (a key is 256 random bits, so a
slow password hash would add nothing), compared in constant time. Keys are
never logged.

## One-time login links

Needs `login_links = true`.

Where sign-ups are open, an account made from an invitation must first
confirm its address with the link sent to it ([hosting](hosting.md)): a
login link for it is refused until then.

```
POST /api/v1/login-links
{"user": "acme@example.org", "redirect": "/b/portal/Customers/acme?embed=1", "ttl_seconds": 60}
→ {"url": "https://brain.example/login-link/…", "expires_at": …}
```

The link signs `user` (an id or an e-mail address) in, **once**, then goes
to `redirect`. It lasts 60 seconds unless `ttl_seconds` says otherwise, 600
at most. Make it when the user opens the page, not ahead of time.

**Who may make one.** Only an administrator:

- signed in, on an instance where accounts come from invitations: for any
  account (they could already reset its password);
- signed in, where anyone can sign up: for their own account only
  (`error-login-link-private`), as for reset links;
- through a key with `login-links:create`, on any instance: only for the
  accounts created by accepting an invitation **that same key** made, never
  for an administrator, never for the key's own account. A leaked key
  therefore opens the accounts of the integration and no other.

A disabled account, or one whose address is not confirmed, gets none
(`error-login-link-account`).

**The redirect** is a path of the instance: it starts with one `/`, and
holds no scheme, no `//`, no backslash and no control character
(`error-redirect-invalid`). It is checked when the link is made and again
when it is used.

**Opening the link does not use it.** `GET /login-link/{token}` shows a
small page and changes nothing, so that mail scanners, link previews and
browser prefetch cannot spend the link or sign anyone in. The page then
posts its form: by itself when it is shown in a frame of a site listed in
`frame_ancestors` (the embedding case, where nobody is there to click),
after a click on **Continue** otherwise. The token is consumed by that
`POST`, atomically: of two requests at the same instant, one gets the
session.

Only a digest of the token is stored. Creating and using a link are in the
audit log. A session opened by a link carries no password, so **encrypted
brains stay locked** in it (`error-brain-locked`) until the person signs in
with their password.

## Memex in a frame

```toml
frame_ancestors = ["https://app.example", "https://admin.app.example"]
```

Each entry is an origin: `https://host[:port]`, without path. `http` is
accepted for `localhost` only; wildcards are refused. With the list set:

- the pages of notes (`/`, `/b/…`, `/graph…`, `/search`, `/login` and the
  login-link page) are served with
  `Content-Security-Policy: … frame-ancestors https://app.example …` and
  without `X-Frame-Options`;
- **every other page keeps `frame-ancestors 'none'` and
  `X-Frame-Options: DENY`**: settings (API keys, account deletion),
  administration, the consent screen of AI clients (`/oauth/authorize`),
  invitations, password pages. The app also refuses to show them when a
  link inside a framed page leads there, and offers to open them in a tab;
- the session cookie becomes `SameSite=None; Secure; Partitioned`, without
  which a browser does not send it from a frame of another site. It
  therefore needs `https` (or `localhost`).

Without the setting, headers and cookie are byte for byte what they were.

`Partitioned` means the browser keeps one cookie per embedding site: a
person signed in to Memex in a tab is not signed in inside your frame, and
the other way round. That is what login links are for.

Read [the risks](security.md#integrations) before turning this on: a
cookie with `SameSite=None` is sent on requests made from any site, and a
framed page can be covered by the page that frames it.

## Embedded mode

Add `?embed=1` to any address of the app: the activity bar, the brain
switcher, the account menu and the command palette are gone; the tree of
the folders the account can see and the editor stay. The mode is
remembered for the frame (or the tab) across navigation and reloads;
`?embed=0` leaves it. It is a presentation: it grants and hides nothing
that the account's rights do not.

In embedded mode, inside a frame, Memex tells the page that frames it
which note is open and when one is saved:

```js
window.addEventListener('message', (e) => {
  if (e.origin !== 'https://brain.example') return;   // always check
  // {source: "memex", type: "note:open",  brain: "portal", path: "Customers/acme/welcome.md"}
  // {source: "memex", type: "note:saved", brain: "portal", path: "…", hash: "…"}
});
```

Messages are posted to the origins of `frame_ancestors` only, never to
`*`: a page that is not listed receives nothing. They never hold the
content of a note. Memex listens to no message.

## Change feed

Always there; with a key it needs `notes:read`.

```
GET /api/v1/brains/{brain}/changes?since=0
→ {"changes": [{seq, path, op, hash, prev_hash, size, author_name, via, client, at, moved_from, moved_to}, …],
   "cursor": 42, "now": …}
```

Changes after `since`, oldest first, limited to what the caller can read.
Keep `cursor` and pass it as `since` next time: the feed loses nothing, in
order, across restarts. `wait=20` (30 at most) holds the request until
something the caller can read changes, or the time is up (long polling);
`limit` caps a page (500 by default, 1000 at most). While a request waits,
the caller is authenticated again before each look: a key revoked meanwhile
gets 401, not one more change.

Without `since` the endpoint answers as before: recent changes, newest
first.

## Outgoing webhooks

Needs `webhooks = true`.

```
POST /api/v1/webhooks
{"url": "https://hooks.app.example/memex", "brain_id": "…", "path": "Customers", "secret": "…"}
→ {"id", "brain_id", "path", "url", "secret", "created_at", "failures", "disabled_at", "last_status", "last_at"}
```

`GET /api/v1/webhooks` lists the caller's webhooks without their secret;
`DELETE /api/v1/webhooks/{id}` deletes one. `secret` (16 to 200
characters) is generated when absent, and returned once. A person manages
the webhooks of their account; a key (`webhooks:manage`) those it created,
within its grants, and they end with it. An account holds at most 20.

A delivery is a `POST` for each note created, modified, moved or deleted
under `path`:

```
X-Memex-Event: note.modified
X-Memex-Delivery: 7c1e…            (the same across the attempts of one delivery)
X-Memex-Timestamp: 1767225600
X-Memex-Signature: v1=<hex>

{"id": "7c1e…", "type": "note.modified", "webhook_id": "…", "brain_id": "…", "brain": "portal",
 "path": "Customers/acme/welcome.md", "seq": 43, "hash": "…", "at": 1767225600, "via": "web"}
```

`type` is `note.created`, `note.modified`, `note.moved` (with
`moved_from`) or `note.deleted` (with `moved_to` when the note left the
folder for a place the account can read). **The body never holds the
content of a note, nor who wrote it**: fetch the note with the API, with
the rights of your key.

**Verify every delivery.** The signature is HMAC-SHA256, keyed with the
secret, of `<timestamp>.<raw body>`, in hexadecimal. Recompute it over the
bytes received, compare in constant time, and refuse a timestamp more than
five minutes from your clock: that is the replay window. The timestamp is
that of the attempt, so a retry is signed afresh. Deduplicate on `id`.

**Rights are those of the account when the delivery leaves**, not when the
webhook was created: before each attempt the account (and the key, if any)
is looked up again; a note it can no longer read is not announced, and a
disabled account's webhooks fall silent. On an instance where anyone can
sign up, an administrator's webhook hears nothing of other people's
brains.

**Encrypted brains have no webhooks**: creating one is refused
(`error-webhook-encrypted`), and encrypting a brain deletes those it had.
Even a path would say something the encryption is there to keep.

**Delivery.** Answer `2xx` within 10 seconds; the response body is not
read. Anything else (a redirect included: they are not followed) is
retried after 5 s, 30 s, 2 min and 10 min, then given up on. After 10
deliveries given up on in a row the webhook is disabled (`disabled_at`,
and `webhook.disabled` in the audit log): delete it and create it again.
At most 1000 deliveries wait at once, 8 are in flight; beyond that new ones
are dropped and logged. Waiting deliveries do not survive a restart.
Webhooks are a prompt, not a ledger: each carries `seq`, and the
[change feed](#change-feed) from your last cursor gives what was missed.

**Where a webhook may point.** A URL chosen by a user and called by the
server must not reach what only the server reaches. So: `https` only; no
credentials in the URL; the host is resolved when the delivery leaves, and
if *any* of its addresses is loopback, private, link-local (cloud metadata
services), carrier-grade NAT, multicast or an IPv6 form embedding IPv4, the
delivery is refused; the connection is pinned to the address that was
checked; redirects are not followed; no proxy from the environment is
used. `webhooks_allow_private = true` lifts the scheme and address rules,
for an operator who delivers inside their own network and trusts every
account with it.

## Description of the API

`GET /api/v1/openapi.json` is an OpenAPI 3.1 document of every path and
method of the REST API, with who may call each; `GET /api/v1/docs` is the
same as a page that loads nothing from anywhere. Both are served without a
session, on every instance: they are the same everywhere, say nothing about
the instance, and nothing this documentation does not. A test fails when a
route exists without its line, or a line without its route. Bodies are
described precisely for the endpoints of this page; for the others, see
[api.md](api.md).

## What is not there

- **A base path.** Serving an instance under a prefix
  (`https://app.example/memex/`) is not supported; give Memex a host name
  of its own (`memex.app.example`), which is also what keeps its cookies
  and its origin apart from your application's. See
  [decisions](decisions.md#integrations) for what a prefix would take.
- **Keys on the events WebSocket and on MCP**, as said above.
- **A page to manage webhooks** in the app, and commands for keys, links
  and webhooks in the `memex` CLI: use the API.
- **Durable webhook deliveries**: use the change feed to catch up.
