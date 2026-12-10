# Hosting Memex for other people

Out of the box an instance is private: accounts are created from
invitations, and members see each other. This page is for an operator who
opens an instance to people who do not know each other. Nothing here
changes a self-hosted instance until sign-ups are opened.

## Settings

All of them are in the database: they apply at once, from
**Administration → Instance → Sign-ups and limits** or `memex config set`.

| Setting | Default | Meaning |
| --- | --- | --- |
| `registration` | `closed` | `open` lets anyone create a member account from the sign-up page. |
| `max_accounts` | `0` | No account is created once the instance has this many. `0`: no limit. |
| `max_brains_per_member` | `0` | Brains a member may own. `0`: no limit. |
| `max_storage_mb_per_member` | `0` | Storage a member may use, in MiB. `0`: no limit. |
| `terms_url`, `privacy_url` | empty | Links to your legal pages, shown on the sign-up page. |

```sh
sudo memex config set registration open
sudo memex config set max_brains_per_member 3
sudo memex config set max_storage_mb_per_member 500
```

Opening sign-ups turns `allow_member_brains` on, once: a member who could
not create a brain would have nothing to do. You can turn it off again;
people then only work in brains shared with them. On an instance that
stays closed, `allow_member_brains` keeps its value (off by default) and
the two quotas, if you set them, apply to members all the same.

### Integration features on an open instance

API keys, login links, framing and webhooks ([integrations](integrations.md))
are off unless the configuration file turns them on, and an administrator
of the application cannot turn them on from the browser. If you do turn
them on where anyone can sign up, the rules of this page hold through
them: an administrator's API key or webhook reaches no brain the
administrator cannot read, and an administrator makes login links for
their own account only (their key, only for the accounts it invited
itself). Every account can create keys and webhooks for what it can
already read; keep `webhooks_allow_private` off.

## E-mail is required

Every sign-up must confirm its address by opening a link, so open
registration needs an e-mail channel (SMTP or Resend, see
[notifications](notifications.md)):

- `registration` cannot be set to `open` without one; the refusal says so.
- If the channel is removed or disabled later, the sign-up page closes by
  itself until one is back. No account is created that could never be
  confirmed.

## What a sign-up goes through

1. Name, e-mail address, password. When `terms_url` or `privacy_url` is
   set, a box must be ticked.
2. The answer is the same whether the address is new or already has an
   account. A new address gets a confirmation link; an address that has an
   account is told so by e-mail, and nothing changes.
3. The link works once, for 24 hours. Until it is used the account
   cannot sign in. "Send the link again" is on the sign-in page. A mailbox
   receives at most 3 confirmation messages an hour, sign-ups and "send
   the link again" together.
4. The link opens a page that asks for the password chosen at sign-up,
   with one button, **Confirm my address**. The address is confirmed when
   the password is the one typed with that sign-up; merely opening the
   link (as mail filters do) confirms nothing. The person then signs in
   with their password.

A link confirms the name and password typed with it, and only for someone
who types that password. If two people sign up with the same unconfirmed
address, each sign-up has its own link and none replaces the other: the
account takes the password that came with the link that is used first, and
the other links stop working. The person who reads the mailbox cannot
confirm the other person's sign-up by mistake, since that link refuses
their password. Wrong passwords are counted like failed sign-ins.

Protections against abuse:

- sign-ups share the per-address limit of invitation sign-ups (20 an hour
  per client address);
- a field that people cannot see catches programs that fill in every field:
  they get the usual answer and no account;
- accounts whose address was never confirmed are deleted after 48 hours
  (checked hourly);
- `max_accounts` caps the instance as a whole. It also applies to
  invitations sent by members; invitations sent by an administrator go
  through.

Behind a reverse proxy, set `trusted_proxy` (see [install](install.md)):
otherwise every visitor shares the proxy's address and its rate limits.

Sign-in has limits of its own, which count failures only: 10 per client
address and 10 per account over 5 minutes by default. If many of your
users share one address, raise the first one:

```sh
sudo memex config set login_attempts 200
```

Leave `login_account_attempts` low: it is what stops password guessing.
[Security](security.md#sign-in-limits) has the details and the trade-off.

## Quotas

- **Brains**: a member owns the brains they created. At the limit,
  creating one is refused (`error-quota-brains`), in the app, through an
  AI client (`create_brain`) and everywhere else.
- **Storage**: the total size of the current files of the brains a member
  created. A write that would go past the limit is refused
  (`error-quota-storage`, HTTP 413). Deleting, and saving a file that does
  not grow, always work, so nobody is locked out of making room. A device
  that syncs keeps the refused file locally and reports the error.
- The size is a counter kept with the file index, not a walk of the disk.
  Version history and the trash are not counted.
- **Administrators are exempt**, and so are the brains they created.
- Lowering a limit does not delete anything: accounts above it can no
  longer add, until they are back under it.

Each person sees their usage, with the limits, on their account page.

### Shared brains count for their owner

A brain counts for the account that created it, and only for it:

- a brain shared with someone does not use any of their brain or storage
  quota, so people who only collaborate can use the instance without
  owning anything;
- what a collaborator writes in a brain counts for the brain's owner. When
  the owner's storage is full, collaborators get the same refusal.

## Privacy between people who do not know each other

While `registration` is `open`:

- **No directory.** `GET /users` gives a member only their own line. There
  is no search and no completion of names or addresses.
- **Sharing is by exact e-mail address.** The owner of a folder types an
  address and chooses reader or editor. The app answers the same whether or
  not the address has an account. Account ids cannot be used to reach
  someone who is not already in the brain.
- **A member invites guests only.** Member accounts come from the sign-up
  page, where the address is confirmed.
- **An invited account confirms its address too.** Accepting an invitation
  answers "check your inbox": the account can sign in, and receives the
  folders of the invitation, once the link sent to its address was used
  with the password chosen when accepting.
  Only a person who comes with the invitation the instance itself e-mailed
  to them, and keeps that address, is signed in at once. Whether the
  address typed already has an account is told to that address only.
- **A new e-mail address must be confirmed** before it replaces the old
  one, with the same answer whether or not the address is taken. The link
  sent to the new address asks for the password of the account.
- **The address of a brain cannot be guessed.** A member's brain gets a
  random suffix (`notes-3fa9c1`), so a name already in use says nothing.
- **Administrators do not see other people's brains** (next section).
- What was already true still is: a path one cannot read is *not found*,
  the audit log and the administration pages are for administrators, and
  real-time events only carry what their recipient may see.

Who sees whom inside a shared brain: the owner sees the people the brain
is shared with, with name and address, since they invited them.
Collaborators do not get that list; they see each other's names where the
history and the notes show an author.

One thing cannot be hidden from an owner: after sharing with an address,
their list shows either a person or a share that waits, which tells
whether the address had an account. Each attempt sends an e-mail to that
address and is limited to 30 an hour per person.

Administrators keep the full list of accounts, and see which ones have
not confirmed their address.

A closed instance works as before: members see the list of members and
pick people from it.

## Administrators on an open instance

While `registration` is `open`, the administrator role gives no access to
what people keep on the instance. An administrator sees and opens the
brains they created and those shared with them, exactly like a member:
another person's brain is *not found* for them in the app, the API,
search, the tree, the graph, the history, exports, sync, real-time events
and through an AI client connected with their account.

This is a rule of the application, not encryption. Whoever controls the
machine, or holds a backup, can still read the files (see *What the
operator can read*). Brains their members chose to encrypt
([encryption](encryption.md)) are the exception. It keeps the people who administer an instance from
reading notes in the course of that work; it does not protect against the
operator.

What administrators keep:

- accounts: the list, roles, disabling, deleting, and for each account the
  number of brains it created and their total size, in numbers only;
- settings, limits, notification channels, semantic search, updates,
  backups;
- **deleting a brain they cannot open**, to remove content that must not
  be hosted: *Administration → Brains*, with the address of the brain or a
  link to it (`DELETE /api/v1/brains/{address}`). The brain goes to the
  trash of the instance; nothing of it is shown;
- **deleting an account**: the brains it created go to the trash with it,
  as when someone deletes their own account. (On a closed instance they
  stay, and the administrators see them.)

What changes for them:

- **Audit log.** Entries about brains, grants, shares and webhooks made
  by other people show the action, who did it and when, without the
  brain, the folder or the person it was shared with. An administrator
  still reads their own entries in full.
- **Invitations** made by other people are listed without the folders
  they open.
- **Reset links.** An administrator cannot make a password-reset link for
  another account: it would open that account. People reset their
  password by e-mail, which open registration requires. `memex reset` on
  the server still works; it needs the machine.
- **Nothing is restored from the app.** The trash is a folder on the
  server, as before; taking a brain back out of it is done on the machine.

Opening registration applies at once. **Closing it again gives nothing
back.** Every account created while sign-ups were open, and every brain
created then (or later by one of those accounts), is marked for good when
it is created: the administrator role never opens it, and nothing in the
application removes the mark. Those brains stay *not found* for
administrators, and for an AI client connected with their account, after
sign-ups are closed, and the audit log stays reduced. The same goes for
their owners' accounts: an administrator cannot make a password-reset
link or a login link for an account that holds such a brain. Brains that existed before sign-ups
were first opened, made by accounts that existed then, are the
administrators' to open again once sign-ups are closed. The change of
setting is written to the audit log (`settings.updated`,
`registration=closed`). An instance that is open when it is upgraded to
this version has all its accounts and brains marked.

What an administrator is shown of a brain the role does not open is its
name and its owners, nothing of its content:
`GET /api/v1/admin/brains` lists every brain of the instance that way
(`private: true` on those the role does not open), which is enough to
know what the instance hosts and whom to write to, and to delete a brain.
In the app, **Administration → Brains** shows that list under "All brains
of this instance": the name and the owners (name and e-mail address) of
each brain, with a **Private** badge on those the role does not open. A
name is a link only when the administrator can open the brain; while
sign-ups are open that is their own brains and those shared with them.

## Sharing with teammates

The owner of a brain opens **Share** on the brain or on one folder, types
the e-mail address of a teammate and chooses reader or editor.

- **The address has an account**: the brain appears for that person at
  once, and they get the usual "access granted" notification.
- **The address has no account** (or has not confirmed it): the share
  waits, and the address receives an invitation to sign up. When someone
  signs up with that address and confirms it, the share becomes a grant
  and the brain is there at their first sign-in. Signing up without
  opening the confirmation link gives nothing.

Waiting shares are listed in the sharing dialog, where the owner can cancel
them. A share that nobody takes up is dropped after 30 days. It is not
applied if, by then, the person who shared no longer owns the folder or
has no account.

## Leaving

On their account page, a person can:

- **download an archive** (`.tar.gz`) of each brain they created, with the
  current files as plain Markdown;
- **delete their account**, with their password. The brains they created
  go to the trash of the instance, for everyone they were shared with;
  their sessions, AI connections and grants are removed. What they wrote
  in other people's brains stays there. The last administrator cannot
  delete their own account.

An account deleted by an administrator while sign-ups are open leaves the
same way: its brains go to the trash.

The trash is `trash/` in the data directory: one folder per deleted brain
(`<address>-<time of deletion>`) holding its files and its version history.
The search index, the vectors of semantic search and the database rows of
the brain (rights, shares, file index) are destroyed when the brain is
deleted; they never reach the trash.

By default the trash is **kept for ever**. Set a retention to have Memex
empty it:

```sh
sudo memex config set trash_retention_days 90   # a public instance promising three months
```

| Setting | Default | Meaning |
| --- | --- | --- |
| `trash_retention_days` | `0` | Days a deleted brain stays in the trash before it is destroyed. `0`: never. |

A deleted encrypted brain is in the trash as ciphertext, next to an
`encryption.json` that holds the sealed keys of its members; the same
retention applies.

The running server checks once an hour (and a few seconds after it
starts). A brain that has been in the trash longer than the retention is
removed from the disk, files and history together; the audit log records
`trash.purged` with the number of brains destroyed and the retention, not
their names. The setting applies at the next check, to what is already in
the trash too, and cannot be undone: what a purge destroyed can only come
back from a backup made before it.

What the retention does **not** cover:

- **A file deleted inside a brain that still exists.** There is no trash
  for single files: the file leaves the brain, the search index and the
  vectors at once, but the versions it had stay in the brain's history
  (a git repository on the server), where people who can read that folder
  can still open and restore them. (Not every keystroke is a version:
  what the editor saves within 5 minutes makes one,
  see [API](api.md#history-entries).) It is destroyed when the brain itself is
  deleted and purged, not before. Do not promise your users that a deleted
  note is erased after the retention; promise it for deleted brains and
  deleted accounts.
- **Backups.** A backup made before the purge still contains the brain
  (see *Backups*).
- **Copies on devices.** The apps keep the brains of an account as files
  on the devices that synced them.

## What the operator can read

Be clear with your users about this; [security](security.md) has the full
model.

- Notes are stored as plain files unless their brain is encrypted:
  whoever administers the server, or holds a backup, can read every brain
  that is not.
- If you offer encrypted brains (`brain_encryption`, see
  [encryption](encryption.md)), the content, names and history of those
  brains are unreadable from the disk, the database and backups, and by
  administrator accounts. The server still holds their keys in memory
  while it serves their members: this is encryption at rest, not a
  guarantee against an operator who tampers with the running server. The
  name of an encrypted brain, its members and the times of their changes
  remain visible to you.
- On an instance that was never open, administrator accounts can open
  every brain in the app. While sign-ups are open, and afterwards for what
  came while they were, they cannot (see *Administrators on an open
  instance*); that limits the app, not the two points above and below.
- The database holds names, e-mail addresses, password hashes (Argon2id),
  rights, and the audit log (who did what, when, without note content).
- The server log holds addresses of clients and errors, not note content.

## Backups

`memex backup` ([backups](backup.md)) covers the database, the brains and
their history. The trash is not copied into a backup. With other people's
data:

- a backup made **before** a brain or an account was deleted contains it,
  as a live brain, until that backup expires; `trash_retention_days` does
  not reach into backup files. Set a retention for backups too and say
  what it is: what you can promise is the longer of the two delays;
- restoring such a backup brings the deleted brain and account back to
  life. Delete them again after a restore;
- backups contain every note of the brains that are not encrypted in
  clear text: encrypt them and restrict who can read them. Encrypted
  brains are in the backup as ciphertext, with their sealed keys.

## Legal pages

Memex does not write your terms or your privacy policy. Publish them
where you like and set `terms_url` and `privacy_url`: the sign-up page
then links to them and nobody signs up without ticking the box. The
acceptance itself is not stored; keep the dated versions of your pages if
you need to show what was accepted.
