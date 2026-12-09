---
name: engram-distill
description: Turn a finished agent session into reusable lessons that go through human review. Use when the user asks to learn from a session, to capture what went wrong and what fixed it, or to review pending lesson candidates.
metadata:
  engram_managed: true
---

# Distill a session into reviewed lessons

A lesson is a short rule future agents will read at the start of every session in this
project. A wrong lesson does damage each time it is read, so every lesson starts as a
`candidate` and reaches agents only after it is approved.

## Steps

1. Pick the session: `engram sessions list --project <name>`. Skip a session whose last
   activity is only a few minutes old; it is still being written.
2. Look at what happened: `engram sessions show <session-id>` for the summary (files
   changed, failures and whether the retry succeeded), then
   `engram sessions show <session-id> --events --failed` for the failing calls.
   With MCP: `session_activity` with `mode="summary"`, then `mode="event"` for the
   event IDs you need in full.
3. Check what is already known: `engram lessons list --project <name>`. Do not write a
   duplicate; if an active lesson is now wrong, plan to supersede it.
4. Write at most three candidates. Each needs:
   - `kind`: `pitfall`, `correction`, `convention`, `discovery`, `workflow`, or
     `debugging_pattern`;
   - `title`: one imperative sentence;
   - `detail`: what failed, what worked, how to verify it;
   - `applicability`: the trigger (a command, a path, or an error message);
   - evidence: the event IDs (`ev:...`) that show it.

   ```
   engram lessons create --kind pitfall --title "..." --detail "..." \
     --applicability "..." --session <session-id> --evidence ev:...
   ```
   With MCP: `curate_lesson` with `action="create"`.
5. Score the candidates: `engram lessons evaluate --dry-run` shows how many model calls
   it will make; `engram lessons evaluate` runs it.
6. Show the candidates to the user (`engram lessons list --status candidate`) and stop.
7. Apply the user's decision: `engram lessons approve <id>`,
   `engram lessons reject <id> --reason "..."`, or
   `engram lessons supersede <old-id> --by <new-id>`.

## Rules

- Never approve a candidate without the user's explicit consent, including one you wrote.
- Only write a lesson for something that will recur. A one-off typo is not a lesson.
- A lesson must come from a session where the fix was shown to work. If the session
  ended with the problem unsolved, record nothing or record it as an open question.
- Never put secrets, tokens, internal hostnames, or personal data in a title or detail.
  Describe the credential, do not include its value. engram refuses text that matches a
  secret pattern.
