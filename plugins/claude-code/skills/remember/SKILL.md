---
name: remember
description: Save something to Memex, the user's long-term memory
argument-hint: "[what to remember]"
disable-model-invocation: true
---

Save this to Memex with the tools of the MCP server `memex`
(`mcp__plugin_memex_memex__*`):

$ARGUMENTS

If nothing is given above, save the last decision, preference, fact or outcome of this
conversation, and say which one you picked.

1. `list_brains`, then `search` for an existing note on the subject.
2. If one exists, update it with `edit_note` or `append_note`. Otherwise create a note with
   `write_note` in the brain and folder where the subject belongs; ask when no place fits.
3. Write it so that it can be understood without this conversation: full sentences, absolute
   dates, `[[wiki links]]` to related notes. Leave out secrets, tokens and passwords.
4. Answer with the brain and path of the note, and whether it was created or updated.

If the Memex tools are missing or a write is refused, say so and show what you would have
saved. Do not retry.
