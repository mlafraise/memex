---
name: memory
description: Use Memex, the user's long-term memory, through the MCP server "memex" of this plugin. Use it to recall before answering anything that may depend on the user's context, projects, preferences or past decisions, and to write down a decision, preference, fact or outcome worth keeping. Also use when the user says remember, recall, note this, what did we decide, or mentions Memex.
---

# Memex as memory

Memex holds the user's notes: Markdown files in "brains" (folder trees). The tools come from
the MCP server `memex` of this plugin; their full names start with `mcp__plugin_memex_memex__`
(for example `mcp__plugin_memex_memex__search`). You only see what the user shared with this
connection, and some folders may be read-only.

If the tools are missing, ask for authentication or do not answer, tell the user once (they
can run `/mcp` to connect or sign in), carry on without Memex and do not retry in a loop.
Never guess what a note says.

## Recall

Before answering something that may depend on who the user is, what they work on or what was
decided earlier:

1. `list_brains`. A brain that lists a `profile` has a profile note (`Profile.md`): read it
   once per session. It says who the user is and how they want you to work.
2. `search` the relevant brain with few, specific words: the project or repository name, the
   person, the topic. Use `folder` when you know where to look. Try a second wording before
   concluding that nothing is there.
3. Read more only when needed: `read_note` with `outline`, then with `section`.
4. `read_note` tells when a note is `archived` or `superseded_by` another: follow the
   replacement and do not present an outdated note as current.

Say where an answer comes from (the path of the note) when it rests on a note. When Memex has
nothing on the subject, say so rather than filling the gap.

## Remember

Write a note when something will still matter in a later session:

- a decision and its reason;
- a preference or a rule the user states ("always", "never", "from now on");
- a durable fact about the user, their projects, clients or tools;
- the outcome of a piece of work: what was done, what remains, where things are.

Do not write: secrets, passwords, tokens or keys; what the user asked to keep out; passing
chatter; what the repository already records (code, commit messages); guesses presented as
facts.

How:

1. Pick the brain and folder where the subject already lives. `search` and `list_directory`
   show the existing layout: follow it rather than inventing a new one. When nothing fits,
   ask the user where it should go.
2. Search before writing. If a note on the subject exists, update it with `edit_note` or
   `append_note`; create a note with `write_note` only when none exists. One subject, one
   note.
3. Write for a reader with no memory of this conversation: full sentences, absolute dates
   (2026-03-09, not "yesterday"), names rather than "he" or "it".
4. Link related notes with `[[wiki links]]`.
5. Tell the user in one line what was saved and where.

Preferences about how to work with the user belong in the profile note. Create `Profile.md`
only when the user asks for it.

## Outdated notes

Nothing is forgotten by deleting. When a note or a passage is no longer true, use
`archive_note`; when a newer note replaces an old one, pass `superseded_by`. Use `delete_path`
only when the user asks to delete.

## When a write is refused

The connection or the folder is read-only. Do not retry and do not write elsewhere instead:
tell the user what you would have saved, and that write access is chosen when the connection
is approved (Memex, Settings, Connected AIs).
