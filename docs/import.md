# Importing existing notes

Memex can take in notes that already exist: an Obsidian vault, any folder
of Markdown files, or a Notion export ("Markdown & CSV"). The source is
only read. Nothing in it is changed, moved or deleted.

## In the app

*Import notes…* is in the menu of the brain switcher and on the home page
when there is no brain yet; *Import here…* is in the menu of every folder
you can write to.

- **In a browser**, choose a folder or a `.zip` file (a `.zip` can also be
  dropped on the dialog). The files of a folder are sent one by one; an
  archive is sent whole and read by the server.
- **In the desktop app**, choose a folder with the system's dialog (or type
  the full path of a folder or of a `.zip` file). The app reads the disk
  itself and copies the files into the brain, in a server space and in the
  Local space alike. In a server space the new brain is created on the
  server and the notes are then synced like any other change.

The destination is either a **new brain**, named after the folder or the
archive, or an **existing folder**: the import then goes into a new folder
named after the source, inside the one you chose.

When it is over, a report says how many files came in, which ones were
renamed, what was left out and why.

## What is imported

- The folder structure is kept. Markdown files and every other file next
  to them (pictures, PDFs…) are imported; a common top folder of an archive
  is removed.
- **Left out:** hidden files and folders (`.obsidian/`, `.git/`, `.trash/`,
  `.DS_Store`, anything whose name starts with a dot), housekeeping files
  (`Thumbs.db`, `desktop.ini`, `__MACOSX/`, `~$…` lock files), symbolic
  links, password-protected entries of an archive, files over 50 MB, and
  entries whose path would leave the imported folder (`..`, absolute
  paths).
- **Nothing is ever replaced.** A file whose name is already taken in the
  destination is skipped and listed in the report (`already in the brain,
  identical` when the content is the same, `this name is already taken`
  otherwise). Importing the same folder twice therefore changes nothing.
- **Names Memex refuses** (`: ? * " < > |`, a trailing dot or space, names
  reserved by Windows, names that are too long) are imported under a
  cleaned name: each refused character becomes `-`, and a number is added
  when two files would end up with the same name (`Note (2).md`). The
  report lists every such file, old name → new name.
- **Links follow renamed notes.** A wiki link (`[[Note]]`,
  `[[Note|label]]`, `![[picture.png]]`) or a Markdown link that pointed to
  a renamed file is rewritten when the target is certain: the link led to
  exactly one imported file before, and the new text is checked to lead to
  that same file. A link that is ambiguous is left as it was, and the
  report names the notes that hold one. Links to files that were not
  renamed are not touched, nor is anything inside code blocks.
- **Notion exports.** Notion adds a 32-character identifier to every file
  and folder name (`Road map 0123…cdef.md`) and writes links as encoded
  addresses. When an export is recognised, the identifiers are removed from
  the names and the links are rewritten with the rule above. Databases come
  as the `.csv` files Notion exports; they are imported as attachments. An
  export that Notion split into several archives, or nested inside another
  archive, has to be unpacked first and imported as a folder.

## Limits

| | |
| --- | --- |
| Files per import | 50,000 |
| Total size (and largest archive) | 2 GiB |
| One file | 50 MiB, as everywhere in Memex |
| Entries listed by a source, skipped ones included | 200,000 |
| Archive expansion | refused when the content is over 100 times the size of the archive and over 64 MiB |

The storage quota of the instance applies as for any other write: an
import that would exceed it stops, and what was written before stays.
On an instance with a storage quota per member, an archive larger than
that quota is refused before it is stored.

An archive is stored in a private file of the data directory while it is
read, and removed as soon as the import ends, is cancelled, or has been
idle for an hour. Its entries are read one at a time and are never
unpacked to disk.

## History, search, rights

- The import is recorded in the history under the name of whoever ran it,
  as one entry per batch of at most 2,000 files or 32 MiB: one entry for
  most vaults.
- Imported notes are indexed for full-text search before the import
  answers, and queued for semantic search like any saved note.
- Importing into a folder needs the right to write there; each file is
  checked. Creating a brain by import follows the rules (and the quotas) of
  creating a brain. An API key needs the `notes:write` scope and cannot
  create a brain; AI clients (MCP) cannot import.
- **Encrypted brains** accept an import of a folder (files sent one by
  one, or read by the desktop app): the notes are encrypted on the way in
  like any other write. A `.zip` cannot be imported into an encrypted
  brain, because the archive would lie unencrypted on the server while it
  is read; unpack it and import the folder.
- The administration's audit log records `brain.imported`.

## API

See also the OpenAPI description (`/api/v1/openapi.json`, tag `import`).
An import is a short-lived session of its user (at most four at a time; a
session idle for an hour is dropped).

| | | |
| --- | --- | --- |
| POST | `/imports` | `{name, brain?, folder?, files?: [{path, size}], hidden?}` → `{import}`. Opens a session. Without `brain`, a brain named `name` is created. With `files` (the list of what the source holds, at most 32 MiB of JSON), the answer carries `upload`: the positions in that list of the files to send. Without `files`, an archive is expected. |
| PUT | `/imports/{id}/files/{index}` | raw bytes of one listed file → `{import}` |
| POST | `/imports/{id}/zip` | raw bytes of a `.zip` archive → `{import}`, once it is imported |
| POST | `/imports/{id}/finish` | → `{import}` with the report. Files that were announced and not sent are reported as skipped. |
| GET | `/imports/{id}` | → `{import}`: `state` (`open`, `running`, `done`, `failed`), `total`, `done` |
| DELETE | `/imports/{id}` | Cancels. What was already written stays. |

```json
{ "import": {
    "id": "…", "state": "done", "total": 4, "done": 4,
    "brain": { "id": "…", "slug": "my-vault", "name": "My vault" },
    "report": {
      "imported": 4, "skipped": 4, "renamed": 1,
      "links_rewritten": 1, "links_left": 0,
      "bytes": 412, "history_entries": 1, "notion": false, "folder": "",
      "skipped_reasons": { "hidden": 3, "system": 1 },
      "skipped_files": [],
      "renamed_files": [{ "from": "Ideas/What next?.md", "to": "Ideas/What next-.md" }],
      "links_left_in": [], "truncated": false
    } } }
```

Each list of the report holds at most 200 items (`truncated` says when
one was cut); the counts are always complete. Reasons are codes, which the
apps translate: `hidden`, `system`, `unsafe-path`, `symlink`, `encrypted`,
`too-large`, `invalid-name`, `exists`, `identical`, `forbidden`,
`unreadable`, `not-received`. When an import fails half-way, `state` is
`failed`, `error` holds `{code, message}` (translated, like every error)
and `report` says what was written before.

In the desktop app the page calls `POST /api/v1/desktop/import` instead
(see [How the desktop app works](desktop.md)) and follows the import with
`GET /imports/{id}`.
