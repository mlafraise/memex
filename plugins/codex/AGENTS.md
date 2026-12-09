<!-- memex:begin -->
## Memex: long-term memory

Memex holds my notes; you reach it through the MCP server `memex`. You only see what I
shared with this connection.

- Before answering anything that may depend on my context, my projects or past decisions:
  call `list_brains`, read the profile note of each brain that lists a `profile`, then
  `search` the relevant brain (project or repository name, then the topic).
- When a decision, a preference, a fact or an outcome is worth keeping, save it in the brain
  and folder where the subject already lives. Search first and update the existing note
  (`edit_note`, `append_note`) rather than creating a duplicate. Never save secrets, tokens
  or passwords.
- When a note is outdated, use `archive_note` (with `superseded_by` when a newer note
  replaces it) rather than deleting.
- If the Memex tools are missing, need a login (`codex mcp login memex`) or refuse a write,
  tell me once and carry on without retrying.
<!-- memex:end -->
