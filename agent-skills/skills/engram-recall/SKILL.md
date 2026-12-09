---
name: engram-recall
description: Load what engram already knows before working on a repository. Use at the start of a coding task, when the user asks why something was built a certain way, what was decided earlier, or what went wrong last time in this project.
metadata:
  engram_managed: true
---

# Recall project memory from engram

engram stores decisions, bug root causes, conventions, and reviewed lessons across every
AI tool the user works with. Read it before you change code, so you do not repeat a
mistake that is already recorded.

## Steps

1. Call the MCP tool `project_context` with `project` set to the repository name and
   `task` set to what you are about to do. Without MCP, run `engram recall "<topic>"`.
2. Read the lessons first (lines tagged `ls:<id>`). They are short rules that a person
   has approved; follow them unless the user says otherwise.
3. The result is an index, not full text. Fetch only the entries you need with
   `get_episodes(ids=[...])`.
4. For a narrower question, call `recall` with `query` and `project`.
5. To see what a past session actually ran (commands, edits, failures), use
   `session_activity` or `engram sessions show <session-id> --events`.

## Rules

- Every fact is labelled current or past. Never present a past fact as current.
- Cite the IDs you relied on (`ep:...`, `ls:...`) when you explain a decision.
- If engram has no record, say so. Do not fill the gap with a guess.
- When the user states a new decision, a root cause, or a convention, save it with
  `remember` (set `source` to `<client>:<project>` and `project` to the project name).
