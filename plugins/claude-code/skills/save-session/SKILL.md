---
name: save-session
description: Save a summary of what this session decided and did to Memex, the user's long-term memory
argument-hint: "[brain or folder]"
disable-model-invocation: true
---

Save what this session produced to Memex, with the tools of the MCP server `memex`
(`mcp__plugin_memex_memex__*`). Destination asked by the user, if any:

$ARGUMENTS

1. From the conversation, list what a later session will need: decisions and their reasons,
   preferences the user stated, facts learnt, what was done, what remains to do. Leave out
   the steps that led there, anything the repository already records, and secrets, tokens
   and passwords.
2. `list_brains`, then `search` for the notes of this project. Without a destination above,
   use the folder where the project already lives; ask when no place fits.
3. Show the user the destination and the text before writing, and wait for their answer.
4. Update the existing notes with `edit_note` or `append_note`: decisions go in the note
   that holds the project's decisions, not in a new note per session. Create a note with
   `write_note` only for a subject that has none. Use absolute dates and `[[wiki links]]`.
5. If a decision of this session replaces an earlier note, mark the old one with
   `archive_note` and `superseded_by` rather than deleting it.
6. Answer with the list of notes created or updated, with their paths.

If there is nothing worth keeping, say so and write nothing. If the Memex tools are missing
or a write is refused, say so and show the summary instead. Do not retry.
