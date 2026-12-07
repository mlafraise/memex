# Encrypted brains

A brain can be stored encrypted on the server, with a key that only its
members hold. This is **encryption at rest**: it protects what is written
to the disk, the database and the backups. It does not hide a brain from a
server that is serving it to one of its members at that moment. The exact
limits are in [What it protects, and what it does not](#what-it-protects-and-what-it-does-not).

Encryption is optional, per brain, and chosen by the person who creates
the brain. An instance that does not offer it behaves exactly as before.

## Turning it on (operators)

```sh
sudo memex config set brain_encryption optional
```

| `brain_encryption` | Meaning |
| --- | --- |
| `off` (default) | Not offered. Nothing about encryption is shown anywhere. |
| `optional` | The dialog that creates a brain has an *Encrypt this brain* box, unticked. Owners can encrypt an existing brain. |
| `default` | The same, with the box ticked. |

The setting is also in **Administration → Instance**. It never changes an
existing brain, and setting it back to `off` does not decrypt anything:
encrypted brains keep working, new ones can no longer be made.

Before offering it, tell your users the one thing they must understand:
**someone who forgets their password and has lost their recovery key loses
their encrypted brains, and nobody, you included, can give them back**
(unless another member of the brain still holds its key).

Encryption is not offered by the desktop app in Local mode, whose files
are plain files on the person's own disk.

## For the people using it

### No second password

The keys come from the account password. The first time a person signs in
after the instance started offering encryption, a key pair is made for
their account, silently. A session opened before that (or restored by a
"stay signed in" cookie from before) cannot open encrypted brains: sign
out and sign in again.

### The recovery key

When someone creates or converts their first encrypted brain, Memex shows
a **recovery key** once and asks them to confirm that they saved it. It
is the only way to keep encrypted brains through a forgotten password.
**Settings → Encrypted brains** shows whether a recovery key is saved and
makes a new one (which replaces the previous one); the password is asked
again.

- **Changing the password** (knowing the old one) keeps everything.
- **Resetting the password** (e-mail link, `memex reset`, a link made by
  an administrator) asks for the recovery key when the account has
  encrypted brains. With it, everything is kept. Without it, the page
  says what will be lost and asks for an explicit confirmation: the
  account then loses its copy of the keys of its encrypted brains. Its
  other brains are untouched. If another member of an encrypted brain
  still holds the key, sharing the brain with the account again gives the
  access back; if the account was the only member, the brain can no longer
  be read by anyone.

### Creating an encrypted brain

Tick *Encrypt this brain* when creating it. The brain carries an
*Encrypted* badge everywhere it is listed. It cannot be made clear again
(export it and import the files into a new brain to get a clear copy).

### Encrypting an existing brain

The owner of a brain finds **Encrypt this brain** next to it in the list
of brains of the **Administration** page. The confirmation lists the consequences:

- only members can read it afterwards;
- **the history starts again**: past versions of the notes are not kept.
  The list of earlier changes (who, when, which note) remains, without
  their contents;
- AI clients connected to the brain must be reconnected;
- it cannot be undone, and backups made before the conversion still hold
  the brain in clear text.

The conversion writes an encrypted copy next to the brain, reads it back
and compares it with the original, and only then switches and removes the
clear files. It can be interrupted at any point (crash, restart, closed
page): before the switch the brain is still the clear one and asking again
resumes; after the switch the leftovers are removed when the server
starts. Writes to the brain wait while it is converted.

### Sharing

Sharing works as before. Each member gets their own sealed copy of the
brain key, made by a member who already holds it:

- sharing with someone whose account already has a key pair is immediate;
- sharing with someone who has no key pair yet (never signed in since
  encryption was offered), or sharing by a pending e-mail invitation,
  **completes the next time a member who holds the key uses the brain**.
  Until then the newcomer sees the brain as *waiting for its key*.

Removing a member removes their sealed copy of the key. The brain key
itself is not replaced: see the limits below.

Rights inside the brain (per-folder shares, read or edit) and the folder
restrictions of an AI client are enforced by the server, exactly as for
any brain. There is one key per brain, not one per folder.

### AI clients

The tokens of an AI client carry the keys of the encrypted brains its
consent covers, wrapped under the token itself. A client connected
**before** a brain was encrypted, or before its user had access to it,
gets a clear error asking to reconnect; disconnect it in **Settings →
Connected AIs** and connect it again. An AI client cannot create an
encrypted brain.

### Apps and sync

The desktop and mobile apps keep a **plain** copy of the brains they sync,
as files on the device: sync serves the decrypted content to the signed-in
member, over TLS. Protect the devices (disk encryption, screen lock).

### Export

An export is asked by a member and is delivered in clear text.

## What it protects, and what it does not

For an encrypted brain, the following are stored encrypted and
authenticated: the content of every file, every file and folder name, the
history (contents and names), the search index, the vectors of semantic
search, link data, content hashes, and every folder path kept in the
database (rights, pending shares, invitations, AI client restrictions).

**Protected against:** anyone who obtains the disk, the database, a backup
or the trash, and instance administrators using the application or
reading the data directory, **as long as no member is being served**.
An administrator's role gives no access to an encrypted brain, on closed
instances too.

**Not protected against:**

- **A server that is serving a member.** While a member's session or an
  AI client's token is in use, the brain key is in the memory of the
  server process, and stays there until the brain has been idle for 15
  minutes. Someone who controls the running server during that time (root
  on the machine, a modified Memex binary, a memory dump) can read what
  that member can read. The password itself reaches the server at sign-in.
  This is not a zero-knowledge design.
- **Session cookies and tokens.** A stolen live session or AI token opens
  what its owner can open, as for any brain.
- **A removed member who kept a copy of the key.** The brain key is not
  replaced when someone is removed. The server refuses them from then on,
  but someone who had both the key (obtained from server memory while
  they were a member) and later a copy of the disk could still decrypt.
- **Metadata.** The following stay in clear: the name of the brain and
  its address, who its members are and their level, who changed something
  and when, the number of files, approximate sizes, and the shape of the
  folder tree (how many entries, not their names). The audit log records
  actions on an encrypted brain without paths.
- **Devices.** Synced copies and exports are plain files.
- **The past.** Backups and disk snapshots taken before a brain was
  converted hold it in clear text. The conversion removes the clear files
  and compacts the database, but does not overwrite the freed disk blocks.

Notification e-mails and webhooks about an encrypted brain name the brain
and the person, never a folder or a note.

**Archiving adds nothing to what is stored in clear.** Whether a note or a
passage is archived is written in the note itself, which is encrypted like
the rest of its content, and the search index that knows it is encrypted
too. Which notes are opened, and when, is **not recorded** for an encrypted
brain: the list of notes to sort and the ranking of search use the last
modification only there (the time of a change is metadata that was already
kept).

### Lost keys are lost

A wrong or missing key is always an error (`error-brain-locked`,
`error-decrypt`), never an empty result: Memex does not rebuild, reset or
wipe an encrypted brain it cannot read. A brain whose last key holder
lost both password and recovery key stays on disk as ciphertext until its
owner or an administrator deletes it.

## Operating an instance with encrypted brains

- **Backups** ([backups](backup.md)) contain encrypted brains as
  ciphertext, together with the sealed keys in the database: restoring a
  backup restores access for the same accounts with the same passwords.
- **`memex reindex` and `memex restore`** cannot read an encrypted brain.
  They leave its files alone and mark it: its index is rebuilt, and files
  are reconciled, the next time a member opens it. That first request is
  slower.
- **Background work** (index rebuilds, semantic indexing, reconciliation
  with the disk) runs for an encrypted brain only while it is open.
  Semantic indexing of a large encrypted brain therefore progresses while
  its members use it.
- **Trash.** A deleted encrypted brain goes to the trash as ciphertext,
  with an `encryption.json` holding the sealed keys of its members (no
  usable key). `trash_retention_days` applies as for any brain.
- **Files dropped into the folder.** Do not copy plain files into the
  folder of an encrypted brain on the server: they are ignored. Use the
  app, the API or sync.
- **Names** of files and folders are limited to 175 bytes each in an
  encrypted brain (`error-name-too-long`).
- **Cost.** Storage grows by about a third for the history. Measured
  timings are in [decisions](decisions.md#encryption-at-rest).

## Cryptography

Only well-known primitives, from the RustCrypto crates and `x25519-dalek`:

| Purpose | Primitive |
| --- | --- |
| Password to keys | Argon2id, then HKDF-SHA256 |
| Account key pair | X25519 |
| Brain key sealed to a member | ephemeral X25519, HKDF-SHA256, XChaCha20-Poly1305 |
| File contents, history objects, index, vectors | XChaCha20-Poly1305 (random nonces; large files in authenticated chunks) |
| File and folder names, content hashes | AES-SIV (deterministic, so that a path can be looked up) |
| Keys carried by sessions and AI tokens | HKDF-SHA256 of the token, XChaCha20-Poly1305 |

```text
password ──Argon2id──► key-wrapping key ──wraps──► account secret key
recovery key ─────────────────────────────wraps──► account secret key (second copy)
session token ────────────────────────────wraps──► account secret key (for that session)
AI token ─────────────────────────────────wraps──► the brain keys of its consent
account public key ◄──seals── brain key (one sealed copy per member)
brain key ──HKDF──► keys for contents, names, index and history
```

The server stores only wrapped or sealed keys, and hashes of tokens. Each
stored file is bound to its place: moving or swapping ciphertext files on
disk is detected.
