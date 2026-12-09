---
name: recall
description: Look up what Memex, the user's long-term memory, holds about a topic
argument-hint: "[topic]"
disable-model-invocation: true
---

Look up what Memex holds about this, with the tools of the MCP server `memex`
(`mcp__plugin_memex_memex__*`):

$ARGUMENTS

If no topic is given above, use the project of the current directory.

1. `list_brains`. Read the profile note of each brain that lists a `profile`, unless you
   already did in this session.
2. `search` each relevant brain: start with the most specific words, then try another
   wording. Set `neighbors` to follow links when the first results are thin.
3. Read the sections that matter (`read_note` with `outline`, then `section`). Follow
   `superseded_by` to the current note and leave archived notes out unless asked.
4. Answer with what the notes say, each point with the path of its note and the day it was
   last changed. Separate clearly what the notes say from what you infer.

Change nothing in Memex. If nothing is found, say so; if the Memex tools are missing or do
not answer, say so and do not retry.
