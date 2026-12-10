# Notifications

Memex can tell people about things that concern them — an invitation, a
password-reset link, a new access, an AI application connected to their
account — through the channels the administrator has configured: e-mail,
Telegram, SMS, WhatsApp, or a webhook (Discord, Slack, anything that accepts
an HTTP POST).

Everything lives in the `memex-notify` crate, which is deliberately small and
independent of the database:

- a **provider** knows how to deliver a message through one service;
- a **channel** is a provider plus its configuration (credentials, sender);
- an **event** is something worth a message; its text is translated through
  the shared catalogs (`locales/<lang>/notify.ftl`).

The rest of the server decides who receives which event on which channel and
with which address, then calls:

```rust
let message = memex_notify::render(Event::Invitation, "fr", &params);
let channel = memex_notify::build("smtp", &stored_config, policy)?;
channel.send("ada@example.org", &message).await?;
```

## Configuring channels

Channels are managed by an administrator, in two equivalent places: the
**Notifications** page of the administration in the app, and the `memex`
program on the server. Both go through the same code and the same rules, and
write to the same place: the database of the instance. Secrets are stored
there as they are, since the server has to present them to the provider:
whoever can read the database file can read them (see the
[security model](security.md#notifications)).

### From the assistant

`sudo memex`, then **Notifications**: the screen lists the channels with
their state, and offers to add one. Adding a channel asks for the provider,
then shows a form with the fields of that provider (those of the tables
below); secrets are masked while typed and never shown again. A channel can
then be edited, turned off and on, tested and removed. An invalid value (a
sender address that is not one, a missing key) is refused in the form, with
the reason.

**Send a test message** asks for a recipient and shows what the provider
answered, success or refusal, which is the quickest way to find a wrong key
or an unverified sender domain. (The app shows less: see
[Where a channel may send](#where-a-channel-may-send).)

### From the command line

```sh
# What can be configured, and with which fields
sudo memex notify providers

# Create a channel; the secret comes from the environment
sudo MEMEX_NOTIFY_API_KEY=re_xxxxxxxx memex notify set mail \
    --kind resend --field 'from=Memex <memex@example.org>'

# Check it, with the provider's answer
sudo memex notify test mail --to you@example.org

# Change a field, turn the channel off, list, remove
sudo memex notify set mail --field 'from=Team <team@example.org>'
sudo memex notify set mail --disable
sudo memex notify list
sudo memex notify remove mail --yes
```

| Command | Effect |
| --- | --- |
| `memex notify list` | The channels, their state and their fields. Secrets appear as `********`. |
| `memex notify providers` | The providers and the fields each one takes. |
| `memex notify set <channel>` | Creates the channel (`--kind` is then required) or changes it. `--field KEY=VALUE` is repeatable and an empty value clears the field; `--name` renames; `--enable` and `--disable` switch it. Fields that are not given keep their value, except that a new destination needs the secrets again (below). |
| `memex notify test <channel>` | Sends a test message. `--to` is the recipient; by default, the first administrator's address for that kind of channel. |
| `memex notify remove <channel>` | Deletes the channel, after confirmation (`--yes` to skip it). |

`<channel>` is the name of the channel, or its id.

A secret given with `--field` ends up in the shell history and is visible in
the list of processes while the command runs. Pass it in the environment
instead: `MEMEX_NOTIFY_<FIELD>`, with the field name in capitals
(`MEMEX_NOTIFY_API_KEY`, `MEMEX_NOTIFY_PASSWORD`, `MEMEX_NOTIFY_BOT_TOKEN`,
`MEMEX_NOTIFY_AUTH_TOKEN`). In a terminal, `memex notify set <channel>`
without any field opens the form instead.

### No restart needed

The server does not keep channels in its configuration: it reads them from
the database each time it has something to send, and rebuilds a channel when
its settings changed. A channel created, changed, disabled or removed with
`memex notify` — or in the app — is therefore used by the running server from
the next message on. Nothing has to be restarted or reloaded.

## When no channel is configured

Notifications are optional. On an instance without any channel — or when the
recipient has no usable address for the configured ones — nothing is sent:
an administrator generates the link (invitation, password reset) in the app
and passes it on by hand, through whatever means they already use. Every flow
that sends a link therefore also works without this crate being configured.

## Events

| Event | Sent when | Parameters (besides `instance`, `recipient`, `url`) |
|---|---|---|
| `invitation` | someone is invited to create an account | `inviter`, `role` |
| `password_reset` | a password-reset link is issued | — |
| `email_verification` | an address must be confirmed: at sign-up on an instance with open registration, when it changes there, or for an account created there from an invitation | — |
| `account_exists` | someone signs up with an address that already has an account (sent to that address) | — |
| `email_change_requested` | a change of the account's address is asked for; sent to the address the account still has | `address` |
| `email_changed` | the address of the account changed; sent to the address it had | `address` |
| `share_invitation` | a folder is shared with an address that has no account yet; `url` is the sign-up page | `actor`, `brain` (see below) |
| `access_granted` | a user gets access to a brain, a folder or a note | `actor`, `brain`, `path`, `level` |
| `ai_connected` | an AI application (MCP client) is connected to the account; `url` is the page where it can be revoked | `client` |
| `update_available` | a new version of Memex is published (administrators) | `version`, `current` |
| `test` | an administrator presses "Send a test message" | — |

Users choose their channels per event in their preferences, for every event
except `test`, the three that go to a bare e-mail address
(`email_verification`, `account_exists`, `share_invitation`) and the two
warnings about the address of the account (`email_change_requested`,
`email_changed`), which go by e-mail to the address being replaced whatever
the preferences say. The first three are the reason
[open registration](hosting.md) needs an e-mail channel.

Missing parameters render as empty text, and the sentences built around the
optional ones (`inviter`, `role`, `actor`, `path`, `level`, `current`) are
left out. `instance` defaults to "Memex". Values are inserted as they are:
translate `role` and `level` before passing them.

A rendered message has a subject, a plain-text body (which ends with the link
when there is one), and an HTML body used only by e-mail providers.

`share_invitation` is the one message that carries text chosen by a member
(their name, the name of their brain) to someone who is not one and asked
for nothing. That text is therefore kept out of the subject, and in the
body it is shown between quotation marks and made inert: the dots of
anything shaped like a host name become `[.]`, `://` is broken, quotation
marks and invisible or text-direction characters are removed, and it is cut
at 80 characters. No mail client turns it into a link, and it cannot pass
for a sentence of the instance. Such messages are also counted: 20 an hour
per client address (a `/64` for IPv6) and 100 an hour for the instance,
besides the 30 shares by address an account may make in an hour. Past a
count the share is recorded and answered as usual, and waits for the person
to sign up; only the message is not sent.

## Providers

Each provider is configured with a flat JSON object. Fields marked *secret*
are never sent back to the admin UI: it receives an empty value and a
`<field>_set` flag, and leaving the input empty keeps the stored secret.

Every HTTP call has a 15-second timeout, does not follow redirects, and
reports a non-2xx answer with its status and the beginning of its body.
Secrets and URLs that embed them are never part of an error message.

### Where a channel may send

Whoever configures a channel decides where the server connects, and the
server sends its secrets there. Three rules follow.

**A new destination needs the secrets again.** A change of `host`, `port`
or `encryption` (SMTP), of `api_base` (Resend, Telegram, Twilio) or of `url`
(webhook) is refused with `error-channel-secrets-required` unless the same
request gives every secret the channel stores (or clears it with `null`).
Without this, an administrator who cannot read an API key could point the
channel at a server of their own and receive it. Other fields change as
before, with the secret left empty. From the command line:

```sh
sudo MEMEX_NOTIFY_API_KEY=re_xxxxxxxx memex notify set mail \
    --field api_base=https://api.eu.example
```

**HTTP providers only reach public addresses, over `https`.** `api_base`
and `url` go through the guard of
[outgoing webhooks](integrations.md#outgoing-webhooks): `https` only, no
credentials in the URL, the host is resolved once when a message leaves, a
single loopback, private, link-local or otherwise non-public address among
its answers refuses the message, the connection is pinned to the address
that was checked, redirects are not followed and no proxy from the
environment is used. A URL that names a private address is refused when the
channel is saved; one that hides it behind a name, when a message leaves.

To send to a service on the server's own network (a self-hosted chat, a
relay of webhooks), set in `/etc/memex/config.toml` and restart:

```toml
notify_allow_private = true
```

It lifts the scheme and address rules for notification channels, and only
for them (`webhooks_allow_private` is the setting of outgoing note
webhooks). It is not a setting of the app: with it, an administrator of
the instance can make the server call what only the server reaches.

**SMTP is not held to the address rule.** A relay on the server itself or
on its network is an ordinary way to send mail, so `host` may be private.
The first rule still applies to it, and what a relay answers is not handed
back through the API.

**The test button of the app shows a status, not an answer.**
`POST /api/v1/admin/notify/channels/{id}/test` answers `{"ok": false,
"error": "the provider answered with status 403"}` or a reason found by
the server itself (an invalid setting, a refused destination, "could not
reach the provider"). The body of the provider's answer is written to the
server log and shown by `memex notify test`, which only someone on the
server can run.

### `smtp` — e-mail through any SMTP server

| Field | Required | Notes |
|---|---|---|
| `host` | yes | e.g. `smtp.example.org` |
| `port` | no | defaults to `587` |
| `username` | no | leave empty for a relay without authentication |
| `password` | no, *secret* | |
| `from` | yes | `memex@example.org` or `Memex <memex@example.org>` |
| `encryption` | no | `starttls` (default, port 587), `tls` (implicit TLS, port 465) or `none` |

Use the credentials given by your e-mail host or transactional e-mail service
(most of them offer SMTP). `none` sends the password and the messages in
clear text: keep it for a relay on the same machine or private network.
Messages are sent as `multipart/alternative` (plain text and HTML). TLS uses
rustls with the bundled Mozilla root certificates; the 15-second timeout
applies to each step of the SMTP dialogue.

### `resend` — e-mail through Resend

| Field | Required | Notes |
|---|---|---|
| `api_key` | yes, *secret* | starts with `re_` |
| `from` | yes | an address on a domain verified in Resend |
| `api_base` | no | defaults to `https://api.resend.com` |

Create an account on <https://resend.com>, add and verify your domain
(**Domains**), then create a key in **API Keys** — "Sending access" is
enough. Without a verified domain, Resend only delivers to your own address,
from `onboarding@resend.dev`.

### `telegram` — Telegram bot

| Field | Required | Notes |
|---|---|---|
| `bot_token` | yes, *secret* | looks like `123456789:AAF...` |
| `api_base` | no | defaults to `https://api.telegram.org` |

1. In Telegram, talk to [@BotFather](https://t.me/BotFather), send `/newbot`
   and follow the questions. It answers with the bot token.
2. Each recipient must **start a conversation with the bot** (open it and
   press *Start*): a bot cannot write first.
3. Each recipient enters their **chat ID** in their Memex preferences. To find
   it: send any message to the bot, then open
   `https://api.telegram.org/bot<token>/getUpdates` (administrator) and read
   `message.chat.id`; or ask a bot such as `@userinfobot`, which replies with
   your numeric ID. For a group, add the bot to the group and use the group's
   ID (a negative number); for a public channel, `@channelname` works too.

### `twilio_sms` — SMS through Twilio

| Field | Required | Notes |
|---|---|---|
| `account_sid` | yes | starts with `AC` |
| `auth_token` | yes, *secret* | |
| `from` | yes | your Twilio number (`+15551234567`) or an alphanumeric sender ID |
| `api_base` | no | defaults to `https://api.twilio.com` |

The **Account SID** and **Auth Token** are on the home page of the
[Twilio Console](https://console.twilio.com). Buy or pick a number under
**Phone Numbers → Manage → Active numbers**. Recipients enter their phone
number in international format (`+33612345678`). A trial account only sends to
numbers verified in the console, and some countries require a registered
sender. Messages are billed per segment by Twilio.

### `twilio_whatsapp` — WhatsApp through Twilio

Same fields as `twilio_sms`; `from` is your WhatsApp-enabled Twilio number.
Memex adds the `whatsapp:` prefix to both numbers.

Caveats, which come from WhatsApp rather than from Memex:

- **Sandbox.** Until a WhatsApp sender is approved for your account, you can
  only use the Twilio sandbox (**Messaging → Try it out → Send a WhatsApp
  message**): `from` is the sandbox number (`+14155238886`), and every
  recipient must first send the `join <your-code>` message to that number.
  The opt-in expires after 72 hours.
- **24-hour window.** Outside the sandbox, a business can only send free-form
  text to someone who wrote to it during the last 24 hours. Anything else
  must be a template approved by Meta, which Memex does not use. WhatsApp is
  therefore fine for a small team that accepts these limits, and a poor
  choice as the only channel for invitations.

### `webhook` — Discord, Slack, or your own endpoint

| Field | Required | Notes |
|---|---|---|
| `url` | yes | where the message is POSTed; `https`, and a public address (see [Where a channel may send](#where-a-channel-may-send)) |
| `format` | no | `json` (default), `discord` or `slack` |
| `secret` | no, *secret* | signs each request, see below |

A webhook has a fixed destination: there is no per-user address, so it suits
a shared team channel (or your own automation).

- **Discord**: channel settings → **Integrations → Webhooks → New Webhook →
  Copy Webhook URL**. Use `format: discord`. Body: `{"content": "**subject**\ntext"}`.
- **Slack**: create an app on <https://api.slack.com/apps>, enable **Incoming
  Webhooks**, **Add New Webhook to Workspace**, and copy the URL. Use
  `format: slack`. Body: `{"text": "*subject*\ntext"}`.
- **Custom** (`format: json`):

  ```json
  {
    "id": "0b6f3c1e-5a0d-4f6e-9a57-3f0e2c8f6c11",
    "event": "invitation",
    "subject": "You are invited to join brain.example.org",
    "text": "Hello Ada, ...",
    "action_url": "https://brain.example.org/invite/..."
  }
  ```

  `id` is unique to the message. `event` is absent when the message was
  not rendered from an event, and `action_url` is `null` when there is no
  link.

Webhook URLs are credentials: anyone who knows one can post to the channel.

Every request carries two headers, whatever the format:

```
X-Memex-Timestamp: 1767225600      (Unix time of the request)
X-Memex-Delivery: 0b6f3c1e-…       (the `id` of the json format)
```

When `secret` is set it also carries `X-Memex-Signature: v1=<hex>`: the
HMAC-SHA256, keyed with the secret, of `<timestamp>.<raw body>`. This is
the signature of [outgoing note webhooks](integrations.md#outgoing-webhooks),
so one verifier serves both. On your side, before trusting the payload:

1. recompute the signature over the bytes received and compare in constant
   time;
2. refuse a timestamp more than five minutes from your clock;
3. refuse an `id` you have already accepted (keep them for those five
   minutes).

The time and the id are both covered by the signature, so a captured
request can neither be sent again later nor under a fresh timestamp.

```python
timestamp = request.headers["X-Memex-Timestamp"]
signed = timestamp.encode() + b"." + request.body
expected = "v1=" + hmac.new(secret, signed, hashlib.sha256).hexdigest()
ok = (
    hmac.compare_digest(expected, request.headers["X-Memex-Signature"])
    and abs(time.time() - int(timestamp)) <= 300
    and first_time_seen(json.loads(request.body)["id"])
)
```

> **Changed.** Earlier versions sent `X-Memex-Signature: sha256=<hex>`, the
> HMAC of the body alone, with no timestamp and no id: a request captured
> once could be replayed for ever. A receiver that verifies the old form
> must be updated as above; it will otherwise refuse every message. Plain
> `http://` URLs are no longer accepted either, unless
> `notify_allow_private` is set.

## Adding a provider

Adding a channel or a provider means implementing one trait in one file.

1. **Create `crates/memex-notify/src/providers/<kind>.rs`** with:
   - `pub const SPEC: ProviderSpec` — the identifier, how recipients are
     addressed (`AddressKind`), and the configuration fields. The admin UI
     renders its form from this description; nothing else has to change
     there.
   - `pub fn build(config: &serde_json::Value, policy: Policy) -> Result<Box<dyn Channel>, NotifyError>`
     — validates the configuration (`NotifyError::Config`) and returns your
     type implementing `Channel` (`kind()` and `async send(to, message)`).

   `telegram.rs` is a good model for an HTTP API: read the fields with
   `Fields`, check the URL with `http::destination` and send with
   `http::post` (the address guard, timeout, error mapping and secret
   hygiene are handled there), and use `Message::plain()` for services
   without a subject line. Mark the fields that decide where the provider
   connects with `.destination()` (`FieldSpec::url` already is one): a
   change of those asks for the secrets again.
2. **Register it** in `src/providers/mod.rs`: one `pub mod` line and one line
   in `REGISTRY`.
3. **Add the labels** to `locales/en/notify.ftl` and `locales/fr/notify.ftl`
   (`notify-provider-<kind>`, plus a `notify-field-<name>` for each new
   field), and describe the provider in this file.

Give the provider an `api_base` (or `url`) field and test it in the same file
against the local mock server of `test_support`: tests must never need the
network or a real account. `cargo test -p memex-notify` checks that every
label exists, and `cargo test -p memex-i18n` that English and French define
the same keys.
